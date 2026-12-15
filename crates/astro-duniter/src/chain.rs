//! Accès à la chaîne : soldes, virements, flux d'événements.

use std::future::Future;
use std::time::Duration;

use astro_g1_runtime::runtime;
use subxt::OnlineClient;
use subxt::backend::legacy::LegacyRpcMethods;
use subxt::backend::rpc::RpcClient;
use subxt::config::PolkadotConfig;
use subxt::utils::MultiAddress;
use tokio::sync::mpsc;

use crate::{Account, Amount, Ed25519Signer};

/// Erreurs d'accès à la chaîne. La distinction compte : seules les erreurs `Connection` peuvent être rejouées sur un
/// autre nœud sans risque de double paiement.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ChainError {
    /// Nœud injoignable ou connexion perdue **avant** envoi : on peut réessayer ailleurs.
    #[error("connexion : {0}")]
    Connection(String),
    /// La chaîne a refusé l'opération (fonds insuffisants, sous le dépôt existentiel…).
    #[error("refusé par la chaîne : {0}")]
    Rejected(String),
    /// Transaction envoyée mais statut inconnu : vérifier le solde avant de réessayer.
    #[error("issue inconnue après envoi : {0}")]
    UnknownOutcome(String),
    /// Entrée invalide.
    #[error("entrée invalide : {0}")]
    Invalid(String),
}

/// Soldes d'un compte (centimes de Ğ1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Balance {
    /// Total, dépôt existentiel compris.
    pub total: Amount,
    /// Dépensable : le total moins le dépôt existentiel et les montants bloqués.
    pub transferable: Amount,
    /// Dividendes universels non réclamés.
    pub unclaimed_uds: Amount,
}

impl Balance {
    /// Ce qu'on peut **envoyer** en laissant `reserve` sur le compte : le total moins la réserve, sans jamais dépasser
    /// ce que la chaîne déclare transférable. Un compte dont une partie est gelée (caution, verrou) ne promet donc pas
    /// un virement que l'extrinsic refuserait (`LiquidityRestrictions`). Toute décision de dépense passe par ici.
    pub fn spendable(&self, reserve: Amount) -> Amount {
        Amount(self.total.0.saturating_sub(reserve.0).min(self.transferable.0))
    }
}

/// Ce que la chaîne verse en dividende universel à un compte (pour promettre des DU à venir sans la chaîne).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdStatus {
    /// Le compte porte une identité **membre** de la toile de confiance : il reçoit le DU.
    pub member: bool,
    /// DU en vigueur (centimes de Ğ1), le même pour tous les membres.
    pub ud: Amount,
    /// Période de création du DU, en secondes.
    pub period_secs: u64,
    /// Secondes d'adhésion restantes à l'instant de la lecture (`None` : pas membre ou inconnu).
    pub membership_left_secs: Option<u64>,
}

/// Politique de virement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferMode {
    /// `transfer_allow_death` : peut vider le compte (équivalent du `DRAIN` legacy).
    AllowDeath,
    /// `transfer_keep_alive` : refuse de passer sous le dépôt existentiel.
    KeepAlive,
}

/// Virement confirmé dans un bloc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxOutcome {
    /// Hash du bloc d'inclusion.
    pub block_hash: [u8; 32],
    /// Montant effectivement transféré selon l'événement `Balances::Transfer` du bloc.
    pub transferred: Amount,
}

/// `Balances::Transfer` observé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferEvent {
    /// Numéro de bloc.
    pub block_number: u64,
    /// Hash du bloc.
    pub block_hash: [u8; 32],
    /// Émetteur.
    pub from: Account,
    /// Destinataire.
    pub to: Account,
    /// Montant.
    pub amount: Amount,
}

/// Accès à une chaîne Ğ1.
pub trait Chain: Send + Sync + 'static {
    /// Soldes d'un compte.
    fn balance(&self, who: &Account) -> impl Future<Output = Result<Balance, ChainError>> + Send;

    /// Virement. `memo` est ajouté en `system.remark_with_event` dans la **même** transaction (`utility.batch`).
    /// Ne rend `Ok` qu'une fois le virement inclus **et** son événement `Balances::Transfer` constaté :
    /// une soumission acceptée n'est pas un paiement (un premier virement sous le dépôt existentiel échoue en silence).
    fn transfer(&self, from: &Ed25519Signer, to: &Account, amount: Amount, mode: TransferMode, memo: Option<&str>) -> impl Future<Output = Result<TxOutcome, ChainError>> + Send;

    /// Lot de virements atomique (`utility.batch_all` sur `SubxtChain`) : tout passe dans un seul bloc ou rien ne part.
    /// Par défaut (tests/mocks), exécute les virements séquentiellement.
    fn transfer_batch(&self, from: &Ed25519Signer, transfers: &[(Account, Amount)], mode: TransferMode, memo: Option<&str>) -> impl Future<Output = Result<TxOutcome, ChainError>> + Send {
        async move {
            if transfers.is_empty() {
                return Err(ChainError::Invalid("lot de virements vide".into()));
            }
            let mut total = 0u64;
            let mut last_hash = [0u8; 32];
            for (idx, (to, amount)) in transfers.iter().enumerate() {
                let tag = memo.map(|m| format!("{m}:{idx}"));
                let out = self.transfer(from, to, *amount, mode, tag.as_deref()).await?;
                total = total.saturating_add(out.transferred.0);
                last_hash = out.block_hash;
            }
            Ok(TxOutcome { block_hash: last_hash, transferred: Amount(total) })
        }
    }

    /// Diffuse les `Balances::Transfer` des blocs au fil de l'eau jusqu'à erreur ou fermeture du canal.
    fn watch_transfers(&self, out: mpsc::Sender<TransferEvent>) -> impl Future<Output = Result<(), ChainError>> + Send;

    /// Dépôt existentiel.
    fn existential_deposit(&self) -> Amount;

    /// Dividende universel du compte : membre ou non, DU en vigueur, période, adhésion restante. Par défaut : non pris
    /// en charge (une île ne promet alors aucun DU, seulement le solde connu).
    fn ud_status(&self, _who: &Account) -> impl Future<Output = Result<UdStatus, ChainError>> + Send {
        async { Err(ChainError::Invalid("dividende universel : non pris en charge par ce client".into())) }
    }
}

/// Implémentation sur un nœud RPC (`wss://…` ou `ws://…`).
pub struct SubxtChain {
    client: OnlineClient<PolkadotConfig>,
    /// Même connexion, méthodes RPC du nœud : `system_accountNextIndex` (nonce qui compte la file d'attente du nœud).
    rpc: LegacyRpcMethods<PolkadotConfig>,
    existential_deposit: Amount,
}

fn connection(e: impl std::fmt::Display) -> ChainError {
    ChainError::Connection(e.to_string())
}

impl SubxtChain {
    /// Se connecte au nœud (délai de 15 s).
    pub async fn connect(url: &str) -> Result<Self, ChainError> {
        let connect = async {
            let rpc = RpcClient::from_url(url).await.map_err(connection)?;
            let client = OnlineClient::<PolkadotConfig>::from_rpc_client(rpc.clone()).await.map_err(connection)?;
            Ok::<_, ChainError>((client, LegacyRpcMethods::new(rpc)))
        };
        let (client, rpc) = tokio::time::timeout(Duration::from_secs(15), connect).await.map_err(|_| connection("délai de connexion dépassé"))??;
        // Dépôt existentiel lu dans le runtime, jamais codé en dur.
        let ed = client.constants().at(&runtime::constants().balances().existential_deposit()).map_err(connection)?;
        Ok(Self { client, rpc, existential_deposit: Amount(ed) })
    }

    /// Nonce du prochain virement de `from`. subxt le lit au dernier bloc **finalisé** : juste après un virement inclus mais
    /// pas encore finalisé (quelques blocs), le suivant reprendrait le même nonce et le nœud le refuserait (« priority too
    /// low ») — un seul virement par passage pour les tâches qui en enchaînent (transactions primales). Le nœud, lui, compte
    /// sa file d'attente (`system_accountNextIndex`) ; on garde le plus grand des deux.
    async fn next_nonce(&self, from: &Ed25519Signer) -> Result<u64, ChainError> {
        let id = from.account().account_id();
        let pending = self.rpc.system_account_next_index(&id).await.map_err(connection)?;
        let finalized = self.client.tx().account_nonce(&id).await.map_err(connection)?;
        Ok(next_nonce(pending, finalized))
    }
}

/// Le plus grand du nonce du nœud (file d'attente comprise) et de celui du dernier bloc finalisé.
fn next_nonce(pending: u64, finalized: u64) -> u64 {
    pending.max(finalized)
}

fn amount_of(v: u64) -> Result<Amount, ChainError> {
    Ok(Amount(v))
}

impl Chain for SubxtChain {
    async fn balance(&self, who: &Account) -> Result<Balance, ChainError> {
        let call = runtime::apis().universal_dividend_api().account_balances(who.account_id());
        let b = self.client.runtime_api().at_latest().await.map_err(connection)?.call(call).await.map_err(connection)?;
        Ok(Balance { total: amount_of(b.total)?, transferable: amount_of(b.transferable)?, unclaimed_uds: amount_of(b.unclaim_uds)? })
    }

    async fn transfer(&self, from: &Ed25519Signer, to: &Account, amount: Amount, mode: TransferMode, memo: Option<&str>) -> Result<TxOutcome, ChainError> {
        let dest = MultiAddress::Id(to.account_id());
        // Étape 1, SANS envoi : lecture du nonce (RPC) et signature. Toute erreur ici est rejouable sur un autre nœud.
        let params = subxt::config::DefaultExtrinsicParamsBuilder::<PolkadotConfig>::new().nonce(self.next_nonce(from).await?).build();
        let mut tx = self.client.tx();
        let signed = match (memo, mode) {
            (None, TransferMode::AllowDeath) => tx.create_signed(&runtime::tx().balances().transfer_allow_death(dest, amount.0), from, params).await,
            (None, TransferMode::KeepAlive) => tx.create_signed(&runtime::tx().balances().transfer_keep_alive(dest, amount.0), from, params).await,
            (Some(memo), mode) => tx.create_signed(&crate::offline::memo_batch(dest, amount, mode, memo), from, params).await,
        }
        .map_err(connection)?;
        // Étape 2 : envoi. Au-delà de ce point on ne rejoue plus jamais ailleurs (risque de double paiement).
        let progress = signed.submit_and_watch().await.map_err(|e| classify_submit(&e.to_string()))?;
        // À partir d'ici la transaction est partie : toute perte de statut est une issue INCONNUE.
        let in_block = tokio::time::timeout(Duration::from_secs(120), wait_in_block(progress)).await.map_err(|_| ChainError::UnknownOutcome("délai d'inclusion dépassé".into()))??;
        let block_hash = in_block.block_hash().0;
        let events = in_block.wait_for_success().await.map_err(|e| ChainError::Rejected(e.to_string()))?;
        let transfer = events
            .find::<runtime::balances::events::Transfer>()
            .filter_map(Result::ok)
            .find(|t| t.from == from.account().account_id() && t.to == to.account_id())
            .ok_or_else(|| ChainError::Rejected("aucun événement Balances::Transfer : le virement n'a pas eu lieu".into()))?;
        Ok(TxOutcome { block_hash, transferred: amount_of(transfer.amount)? })
    }

    async fn transfer_batch(&self, from: &Ed25519Signer, transfers: &[(Account, Amount)], mode: TransferMode, memo: Option<&str>) -> Result<TxOutcome, ChainError> {
        if transfers.is_empty() {
            return Err(ChainError::Invalid("lot de virements vide".into()));
        }
        if transfers.len() == 1 {
            let (to, amount) = transfers[0];
            return self.transfer(from, &to, amount, mode, memo).await;
        }
        let dests: Vec<(MultiAddress<subxt::utils::AccountId32, ()>, Amount)> = transfers.iter().map(|(to, amt)| (MultiAddress::Id(to.account_id()), *amt)).collect();
        let params = subxt::config::DefaultExtrinsicParamsBuilder::<PolkadotConfig>::new().nonce(self.next_nonce(from).await?).build();
        let signed = self.client.tx().create_signed(&crate::offline::atomic_batch(&dests, mode, memo), from, params).await.map_err(connection)?;
        let progress = signed.submit_and_watch().await.map_err(|e| classify_submit(&e.to_string()))?;
        let in_block = tokio::time::timeout(Duration::from_secs(120), wait_in_block(progress)).await.map_err(|_| ChainError::UnknownOutcome("délai d'inclusion dépassé".into()))??;
        let block_hash = in_block.block_hash().0;
        let events = in_block.wait_for_success().await.map_err(|e| ChainError::Rejected(e.to_string()))?;
        let from_id = from.account().account_id();
        let mut paid = 0u64;
        let mut matched = 0usize;
        for ev in events.find::<runtime::balances::events::Transfer>().filter_map(Result::ok) {
            if ev.from == from_id {
                paid = paid.saturating_add(ev.amount);
                matched += 1;
            }
        }
        if matched < transfers.len() {
            return Err(ChainError::Rejected(format!("lot incomplet : {matched}/{} virements constatés", transfers.len())));
        }
        Ok(TxOutcome { block_hash, transferred: amount_of(paid)? })
    }

    async fn watch_transfers(&self, out: mpsc::Sender<TransferEvent>) -> Result<(), ChainError> {
        let mut blocks = self.client.blocks().subscribe_best().await.map_err(connection)?;
        while let Some(block) = blocks.next().await {
            let block = block.map_err(connection)?;
            let events = block.events().await.map_err(connection)?;
            for ev in events.find::<runtime::balances::events::Transfer>().filter_map(Result::ok) {
                let msg = TransferEvent { block_number: u64::from(block.number()), block_hash: block.hash().0, from: Account::from(&ev.from), to: Account::from(&ev.to), amount: amount_of(ev.amount)? };
                if out.send(msg).await.is_err() {
                    return Ok(()); // plus de lecteur : arrêt normal
                }
            }
        }
        Err(connection("flux de blocs terminé"))
    }

    fn existential_deposit(&self) -> Amount {
        self.existential_deposit
    }

    async fn ud_status(&self, who: &Account) -> Result<UdStatus, ChainError> {
        use astro_g1_runtime::runtime::runtime_types::pallet_identity::types::IdtyStatus;
        let storage = self.client.storage().at_latest().await.map_err(connection)?;
        let ud = storage.fetch(&runtime::storage().universal_dividend().current_ud()).await.map_err(connection)?.unwrap_or(0);
        let period_ms = self.client.constants().at(&runtime::constants().universal_dividend().ud_creation_period()).map_err(connection)?;
        let none = UdStatus { member: false, ud: Amount(ud), period_secs: period_ms / 1000, membership_left_secs: None };
        let Some(idx) = storage.fetch(&runtime::storage().identity().identity_index_of(who.account_id())).await.map_err(connection)? else { return Ok(none) };
        let member = storage.fetch(&runtime::storage().identity().identities(idx)).await.map_err(connection)?.is_some_and(|v| matches!(v.status, IdtyStatus::Member));
        if !member {
            return Ok(none);
        }
        let expire_on = storage.fetch(&runtime::storage().membership().membership(idx)).await.map_err(connection)?.map(|m| m.expire_on);
        let number = storage.fetch(&runtime::storage().system().number()).await.map_err(connection)?.unwrap_or(0);
        let block_ms = self.client.constants().at(&runtime::constants().babe().expected_block_time()).map_err(connection)?;
        let left = expire_on.map(|e| u64::from(e.saturating_sub(number)).saturating_mul(block_ms) / 1000);
        Ok(UdStatus { member: true, membership_left_secs: left, ..none })
    }
}

/// Après l'envoi : rejet explicite de la chaîne, ou issue inconnue (jamais « rejouable »).
fn classify_submit(msg: &str) -> ChainError {
    let lower = msg.to_ascii_lowercase();
    let rejected = ["invalid transaction", "inability to pay", "bad proof", "stale", "future", "payment", "priority", "banned", "dispatch"];
    if rejected.iter().any(|k| lower.contains(k)) { ChainError::Rejected(msg.to_owned()) } else { ChainError::UnknownOutcome(msg.to_owned()) }
}

async fn wait_in_block(mut progress: subxt::tx::TxProgress<PolkadotConfig, OnlineClient<PolkadotConfig>>) -> Result<subxt::tx::TxInBlock<PolkadotConfig, OnlineClient<PolkadotConfig>>, ChainError> {
    use subxt::tx::TxStatus;
    while let Some(status) = progress.next().await {
        match status.map_err(|e| ChainError::UnknownOutcome(e.to_string()))? {
            TxStatus::InBestBlock(b) | TxStatus::InFinalizedBlock(b) => return Ok(b),
            TxStatus::Error { message } | TxStatus::Invalid { message } | TxStatus::Dropped { message } => return Err(ChainError::Rejected(message)),
            _ => {}
        }
    }
    Err(ChainError::UnknownOutcome("flux de statut terminé sans inclusion".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonce_counts_the_node_queue() {
        // Virement inclus mais pas finalisé : le nœud compte déjà le suivant (8), le bloc finalisé pas encore (7).
        assert_eq!(next_nonce(8, 7), 8);
        // Nœud en retard sur la finalité (redémarré, file vidée) : jamais en dessous du finalisé.
        assert_eq!(next_nonce(5, 7), 7);
    }

    #[test]
    fn spendable_keeps_the_reserve_and_never_exceeds_transferable() {
        let b = |total, transferable| Balance { total: Amount(total), transferable: Amount(transferable), unclaimed_uds: Amount(0) };
        // Compte libre : total moins la réserve.
        assert_eq!(b(5_000, 4_900).spendable(Amount(100)), Amount(4_900));
        // 45 Ğ1 gelés sur 50 : seul le transférable compte, pas « 49 Ğ1 ».
        assert_eq!(b(5_000, 500).spendable(Amount(100)), Amount(500));
        // Sous la réserve : rien.
        assert_eq!(b(80, 80).spendable(Amount(100)), Amount(0));
    }
}
