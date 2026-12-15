//! Pool de nœuds RPC avec bascule automatique.
//!
//! - Un nœud en panne est mis de côté pendant un délai de grâce, puis réessayé.
//! - Les lectures et la surveillance rebasculent sans condition.
//! - Un **virement n'est jamais rejoué** une fois envoyé : seul un échec *avant* l'envoi (connexion, lecture du nonce)
//!   passe au nœud suivant. Après l'envoi, une perte de connexion est une issue inconnue à vérifier par le solde.
//! - Avec un [`IntentLog`], chaque virement est **noté avant d'être signé** (rapprochement comptable) : si la note échoue, le
//!   virement n'a pas lieu.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::chain::{Balance, Chain, ChainError, SubxtChain, TransferEvent, TransferMode, TxOutcome};
use crate::{Account, Amount, Ed25519Signer};

/// Fabrique de connexions (permet de simuler des nœuds dans les tests).
pub trait Connector: Send + Sync + 'static {
    /// Type de connexion produite.
    type Chain: Chain;
    /// Ouvre une connexion vers `url`.
    fn connect(&self, url: &str) -> impl Future<Output = Result<Self::Chain, ChainError>> + Send;
}

/// Connecteur `subxt` réel.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubxtConnector;

impl Connector for SubxtConnector {
    type Chain = SubxtChain;

    async fn connect(&self, url: &str) -> Result<SubxtChain, ChainError> {
        SubxtChain::connect(url).await
    }
}

/// Réglages du pool.
#[derive(Debug, Clone)]
pub struct PoolConfig {
    /// Nœuds, par ordre de préférence.
    pub urls: Vec<String>,
    /// Durée pendant laquelle un nœud en panne n'est pas réessayé.
    pub cooldown: Duration,
    /// Pause avant de rebasculer quand la surveillance perd sa connexion.
    pub reconnect_delay: Duration,
}

impl PoolConfig {
    /// Nœuds publics de la Ğ1 (liste de `gcli`, `data.rs`), avec 60 s de grâce.
    pub fn default_g1() -> Self {
        let urls = ["wss://g1.axiom-team.fr/ws", "wss://g1.p2p.legal/ws", "wss://g1.asycn.io/ws/", "wss://g1.coinduf.eu", "wss://g1.gyroi.de", "wss://archive-rpc.g1.brussels.ovh", "wss://g1.rendall.fr/ws"];
        Self { urls: urls.iter().map(|u| (*u).to_owned()).collect(), cooldown: Duration::from_secs(60), reconnect_delay: Duration::from_secs(2) }
    }
}

/// Future renvoyée par un [`IntentLog`].
pub type IntentFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Journal des intentions de virement (rapprochement comptable) : tout virement passe par le pool, donc par ce journal.
pub trait IntentLog: Send + Sync {
    /// Avant de signer : note l'émetteur, les destinataires et le mémo ; rend l'identifiant de l'intention. Une erreur
    /// **empêche** le virement (la trace réversible d'abord, l'acte irréversible ensuite).
    fn before<'a>(&'a self, from: &'a Account, legs: &'a [(Account, Amount)], memo: Option<&'a str>) -> IntentFuture<'a, Result<String, String>>;
    /// Après la tentative : envoyé (bloc), refusé, ou issue inconnue.
    fn after<'a>(&'a self, id: &'a str, outcome: Result<&'a TxOutcome, &'a ChainError>) -> IntentFuture<'a, ()>;
}

struct State<C> {
    active: Option<(String, Arc<C>)>,
    /// Nœuds mis de côté, par adresse (la liste peut changer en marche).
    down_until: std::collections::HashMap<String, Instant>,
}

/// Pool de nœuds : se comporte comme une [`Chain`] unique et résiliente.
pub struct RpcPool<K: Connector> {
    connector: K,
    cfg: PoolConfig,
    /// Nœuds par ordre de préférence ; remplaçable en marche ([`RpcPool::set_urls`]).
    urls: std::sync::RwLock<Vec<String>>,
    state: Mutex<State<K::Chain>>,
    ed: AtomicU64,
    intents: std::sync::OnceLock<Arc<dyn IntentLog>>,
}

impl<K: Connector> RpcPool<K> {
    /// Crée le pool (aucune connexion avant le premier appel).
    pub fn new(connector: K, cfg: PoolConfig) -> Self {
        let urls = std::sync::RwLock::new(cfg.urls.clone());
        Self { connector, cfg, urls, state: Mutex::new(State { active: None, down_until: std::collections::HashMap::new() }), ed: AtomicU64::new(100), intents: std::sync::OnceLock::new() }
    }

    /// Branche le journal des intentions (une seule fois ; un second appel est sans effet et rend `false`).
    pub fn set_intent_log(&self, log: Arc<dyn IntentLog>) -> bool {
        self.intents.set(log).is_ok()
    }

    /// Note l'intention ; sans journal branché, rien.
    async fn intend(&self, from: &Account, legs: &[(Account, Amount)], memo: Option<&str>) -> Result<Option<(Arc<dyn IntentLog>, String)>, ChainError> {
        let Some(log) = self.intents.get().cloned() else { return Ok(None) };
        let id = log.before(from, legs, memo).await.map_err(|e| ChainError::Invalid(format!("intention de virement non notée, virement annulé : {e}")))?;
        Ok(Some((log, id)))
    }

    /// Nœuds actuels, par ordre de préférence.
    pub fn urls(&self) -> Vec<String> {
        self.urls.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Remplace la liste des nœuds (découverte périodique). La connexion active est conservée tant qu'elle fonctionne ;
    /// à la prochaine bascule, c'est la nouvelle liste qui est parcourue. Une liste vide est ignorée : on ne se prive
    /// jamais de tous les nœuds.
    pub fn set_urls(&self, urls: Vec<String>) {
        if urls.is_empty() {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.down_until.retain(|u, _| urls.contains(u));
        *self.urls.write().unwrap_or_else(|e| e.into_inner()) = urls;
    }

    fn mark_down(&self, url: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.active.as_ref().is_some_and(|(u, _)| u == url) {
            st.active = None;
        }
        st.down_until.insert(url.to_owned(), Instant::now() + self.cfg.cooldown);
    }

    /// Connexion active, ou première connexion réussie parmi les nœuds non mis de côté.
    async fn acquire(&self) -> Result<(String, Arc<K::Chain>), ChainError> {
        if let Some((i, c)) = self.state.lock().unwrap_or_else(|e| e.into_inner()).active.clone() {
            return Ok((i, c));
        }
        let mut last = ChainError::Connection("aucun nœud configuré".into());
        let mut tried_any = false;
        for url in self.urls() {
            let available = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.down_until.get(&url).is_none_or(|t| Instant::now() >= *t)
            };
            if !available {
                continue;
            }
            tried_any = true;
            match self.connector.connect(&url).await {
                Ok(chain) => {
                    self.ed.store(chain.existential_deposit().0, Ordering::Relaxed);
                    let chain = Arc::new(chain);
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.down_until.remove(&url);
                    st.active = Some((url.clone(), chain.clone()));
                    return Ok((url, chain));
                }
                Err(e) => {
                    self.mark_down(&url);
                    last = e;
                }
            }
        }
        if !tried_any {
            return Err(ChainError::Connection("tous les nœuds sont en pause après des échecs récents".into()));
        }
        Err(last)
    }

    /// Exécute une lecture avec bascule : chaque nœud est tenté au plus une fois par appel.
    async fn read<T, F, Fut>(&self, op: F) -> Result<T, ChainError>
    where
        F: Fn(Arc<K::Chain>) -> Fut,
        Fut: Future<Output = Result<T, ChainError>>,
    {
        let mut last = ChainError::Connection("aucun nœud".into());
        for _ in 0..self.urls().len().max(1) {
            let (url, chain) = self.acquire().await?;
            match op(chain).await {
                Err(ChainError::Connection(e)) => {
                    self.mark_down(&url);
                    last = ChainError::Connection(e);
                }
                other => return other,
            }
        }
        Err(last)
    }
}

impl<K: Connector> RpcPool<K> {
    /// Un virement, avec bascule tant que rien n'est parti : seule une erreur `Connection` (avant envoi) autorise de passer au
    /// nœud suivant.
    async fn send_one(&self, from: &Ed25519Signer, to: &Account, amount: Amount, mode: TransferMode, memo: Option<&str>) -> Result<TxOutcome, ChainError> {
        let mut last = ChainError::Connection("aucun nœud".into());
        for _ in 0..self.urls().len().max(1) {
            let (url, chain) = self.acquire().await?;
            match chain.transfer(from, to, amount, mode, memo).await {
                Err(ChainError::Connection(e)) => {
                    self.mark_down(&url);
                    last = ChainError::Connection(e);
                }
                other => return other,
            }
        }
        Err(last)
    }

    /// Lot atomique, même bascule que [`Self::send_one`].
    async fn send_batch(&self, from: &Ed25519Signer, transfers: &[(Account, Amount)], mode: TransferMode, memo: Option<&str>) -> Result<TxOutcome, ChainError> {
        let mut last = ChainError::Connection("aucun nœud".into());
        for _ in 0..self.urls().len().max(1) {
            let (url, chain) = self.acquire().await?;
            match chain.transfer_batch(from, transfers, mode, memo).await {
                Err(ChainError::Connection(e)) => {
                    self.mark_down(&url);
                    last = ChainError::Connection(e);
                }
                other => return other,
            }
        }
        Err(last)
    }
}

/// Verrou d'un compte émetteur, partagé par tout le processus (plusieurs plans peuvent signer avec la même clé de NODE).
/// Les verrous qui ne servent plus sont retirés au passage : la table reste à la taille des virements en cours.
fn sender_lock(who: &Account) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<Mutex<std::collections::HashMap<Account, Arc<tokio::sync::Mutex<()>>>>> = std::sync::OnceLock::new();
    let mut map = LOCKS.get_or_init(Mutex::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|_, l| Arc::strong_count(l) > 1);
    map.entry(*who).or_default().clone()
}

impl<K: Connector> Chain for RpcPool<K> {
    async fn balance(&self, who: &Account) -> Result<Balance, ChainError> {
        self.read(|c| async move { c.balance(who).await }).await
    }

    async fn transfer(&self, from: &Ed25519Signer, to: &Account, amount: Amount, mode: TransferMode, memo: Option<&str>) -> Result<TxOutcome, ChainError> {
        // Un virement à la fois par compte émetteur : deux signatures simultanées liraient le même nonce, et la chaîne
        // en écarterait une (« priorité trop basse ») après qu'on l'a crue envoyée.
        let lock = sender_lock(&from.account());
        let _turn = lock.lock().await;
        let intent = self.intend(&from.account(), &[(*to, amount)], memo).await?;
        let out = self.send_one(from, to, amount, mode, memo).await;
        if let Some((log, id)) = intent {
            log.after(&id, out.as_ref()).await;
        }
        out
    }

    async fn transfer_batch(&self, from: &Ed25519Signer, transfers: &[(Account, Amount)], mode: TransferMode, memo: Option<&str>) -> Result<TxOutcome, ChainError> {
        let lock = sender_lock(&from.account());
        let _turn = lock.lock().await;
        let intent = self.intend(&from.account(), transfers, memo).await?;
        let out = self.send_batch(from, transfers, mode, memo).await;
        if let Some((log, id)) = intent {
            log.after(&id, out.as_ref()).await;
        }
        out
    }

    async fn watch_transfers(&self, out: mpsc::Sender<TransferEvent>) -> Result<(), ChainError> {
        loop {
            if out.is_closed() {
                return Ok(());
            }
            // Nœud injoignable ou flux coupé : on le met de côté et on rebascule après une pause.
            if let Ok((url, chain)) = self.acquire().await {
                if chain.watch_transfers(out.clone()).await.is_ok() {
                    return Ok(());
                }
                self.mark_down(&url);
            }
            tokio::time::sleep(self.cfg.reconnect_delay).await;
        }
    }

    fn existential_deposit(&self) -> Amount {
        Amount(self.ed.load(Ordering::Relaxed))
    }

    async fn ud_status(&self, who: &Account) -> Result<crate::UdStatus, ChainError> {
        self.read(|c| async move { c.ud_status(who).await }).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// Comportement d'un faux nœud.
    #[derive(Clone)]
    enum Node {
        Down,
        Up { transfer: Result<TxOutcome, ChainError>, watch_fails: bool },
    }

    #[derive(Default)]
    struct Log {
        connects: Mutex<Vec<String>>,
        transfers: AtomicUsize,
        /// Virements en vol en même temps (et le maximum observé).
        inflight: AtomicUsize,
        max_inflight: AtomicUsize,
    }

    struct MockChain {
        node: Node,
        log: Arc<Log>,
    }

    impl Chain for MockChain {
        async fn balance(&self, _: &Account) -> Result<Balance, ChainError> {
            Ok(Balance { total: Amount(500), transferable: Amount(400), unclaimed_uds: Amount(0) })
        }

        async fn transfer(&self, _: &Ed25519Signer, _: &Account, _: Amount, _: TransferMode, _: Option<&str>) -> Result<TxOutcome, ChainError> {
            self.log.transfers.fetch_add(1, Ordering::SeqCst);
            let now = self.log.inflight.fetch_add(1, Ordering::SeqCst) + 1;
            self.log.max_inflight.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await; // le temps de lire le nonce, signer et envoyer
            self.log.inflight.fetch_sub(1, Ordering::SeqCst);
            match &self.node {
                Node::Up { transfer, .. } => transfer.clone(),
                Node::Down => Err(ChainError::Connection("down".into())),
            }
        }

        async fn watch_transfers(&self, out: mpsc::Sender<TransferEvent>) -> Result<(), ChainError> {
            match &self.node {
                Node::Up { watch_fails: false, .. } => {
                    let ev = TransferEvent { block_number: 1, block_hash: [0; 32], from: Account([1; 32]), to: Account([2; 32]), amount: Amount(5) };
                    out.send(ev).await.map_err(|e| ChainError::Invalid(e.to_string()))?;
                    Ok(())
                }
                _ => Err(ChainError::Connection("flux coupé".into())),
            }
        }

        fn existential_deposit(&self) -> Amount {
            Amount(100)
        }
    }

    struct MockConnector {
        nodes: Mutex<HashMap<String, Node>>,
        log: Arc<Log>,
    }

    impl Connector for MockConnector {
        type Chain = MockChain;

        async fn connect(&self, url: &str) -> Result<MockChain, ChainError> {
            self.log.connects.lock().unwrap().push(url.to_owned());
            match self.nodes.lock().unwrap().get(url).cloned() {
                Some(Node::Down) | None => Err(ChainError::Connection(format!("{url} injoignable"))),
                Some(node) => Ok(MockChain { node, log: self.log.clone() }),
            }
        }
    }

    fn ok_tx() -> Result<TxOutcome, ChainError> {
        Ok(TxOutcome { block_hash: [9; 32], transferred: Amount(100) })
    }

    fn pool(nodes: &[(&str, Node)]) -> (RpcPool<MockConnector>, Arc<Log>) {
        let log = Arc::new(Log::default());
        let connector = MockConnector { nodes: Mutex::new(nodes.iter().map(|(u, n)| ((*u).to_owned(), n.clone())).collect()), log: log.clone() };
        let cfg = PoolConfig { urls: nodes.iter().map(|(u, _)| (*u).to_owned()).collect(), cooldown: Duration::from_millis(80), reconnect_delay: Duration::from_millis(5) };
        (RpcPool::new(connector, cfg), log)
    }

    fn signer() -> Ed25519Signer {
        Ed25519Signer::from_seed([1; 32])
    }

    /// Journal d'intentions de test : garde ce qu'il voit, refuse tout si `refuse`.
    #[derive(Default)]
    struct Intents {
        refuse: bool,
        seen: Mutex<Vec<String>>,
    }

    impl IntentLog for Intents {
        fn before<'a>(&'a self, from: &'a Account, legs: &'a [(Account, Amount)], memo: Option<&'a str>) -> IntentFuture<'a, Result<String, String>> {
            Box::pin(async move {
                if self.refuse {
                    return Err("base en lecture seule".into());
                }
                self.seen.lock().unwrap().push(format!("avant {}→{} {} {}", from.0[0], legs.iter().map(|(a, m)| format!("{}:{}", a.0[0], m.0)).collect::<Vec<_>>().join(","), legs.len(), memo.unwrap_or("-")));
                Ok("i1".into())
            })
        }

        fn after<'a>(&'a self, id: &'a str, outcome: Result<&'a TxOutcome, &'a ChainError>) -> IntentFuture<'a, ()> {
            Box::pin(async move {
                self.seen.lock().unwrap().push(format!("après {id} {}", outcome.map_or_else(|e| e.to_string(), |o| format!("bloc {}", o.block_hash[0]))));
            })
        }
    }

    #[tokio::test]
    async fn every_transfer_is_noted_before_and_after() {
        let (p, log) = pool(&[("a", Node::Down), ("b", Node::Up { transfer: ok_tx(), watch_fails: false })]);
        let intents = Arc::new(Intents::default());
        assert!(p.set_intent_log(intents.clone()));
        assert!(!p.set_intent_log(Arc::new(Intents::default())), "branché une seule fois");
        p.transfer(&signer(), &Account([2; 32]), Amount(100), TransferMode::KeepAlive, Some("UPLANET:X")).await.unwrap();
        let from = signer().account().0[0];
        assert_eq!(*intents.seen.lock().unwrap(), [format!("avant {from}→2:100 1 UPLANET:X"), "après i1 bloc 9".to_owned()]);
        assert_eq!(log.transfers.load(Ordering::SeqCst), 1, "noté une fois malgré la bascule de nœud");
    }

    #[tokio::test]
    async fn an_unknown_outcome_is_noted_too() {
        let (p, _) = pool(&[("a", Node::Up { transfer: Err(ChainError::UnknownOutcome("perdu".into())), watch_fails: false })]);
        let intents = Arc::new(Intents::default());
        p.set_intent_log(intents.clone());
        assert!(p.transfer(&signer(), &Account([2; 32]), Amount(100), TransferMode::KeepAlive, None).await.is_err());
        assert!(intents.seen.lock().unwrap()[1].contains("issue inconnue"));
    }

    #[tokio::test]
    async fn no_transfer_without_a_noted_intention() {
        let (p, log) = pool(&[("a", Node::Up { transfer: ok_tx(), watch_fails: false })]);
        p.set_intent_log(Arc::new(Intents { refuse: true, ..Default::default() }));
        let got = p.transfer(&signer(), &Account([2; 32]), Amount(100), TransferMode::KeepAlive, None).await;
        assert!(matches!(got, Err(ChainError::Invalid(ref e)) if e.contains("virement annulé")), "{got:?}");
        let got = p.transfer_batch(&signer(), &[(Account([2; 32]), Amount(100)), (Account([3; 32]), Amount(50))], TransferMode::KeepAlive, None).await;
        assert!(matches!(got, Err(ChainError::Invalid(_))));
        assert_eq!(log.transfers.load(Ordering::SeqCst), 0, "rien n'est parti");
        assert!(log.connects.lock().unwrap().is_empty(), "pas même une connexion");
    }

    #[tokio::test]
    async fn a_dead_first_node_fails_over_to_the_next_for_reads_and_transfers() {
        let (p, log) = pool(&[("a", Node::Down), ("b", Node::Up { transfer: ok_tx(), watch_fails: false })]);
        assert_eq!(p.balance(&Account([1; 32])).await.unwrap().transferable, Amount(400));
        let out = p.transfer(&signer(), &Account([2; 32]), Amount(100), TransferMode::KeepAlive, None).await.unwrap();
        assert_eq!(out.transferred, Amount(100));
        assert_eq!(log.transfers.load(Ordering::SeqCst), 1);
        assert_eq!(*log.connects.lock().unwrap(), ["a", "b"], "nœud actif réutilisé, nœud mort mis de côté");
        assert_eq!(p.existential_deposit(), Amount(100));
    }

    #[tokio::test]
    async fn a_transfer_whose_connection_dies_before_sending_is_replayed_once_on_another_node() {
        let (p, log) = pool(&[("a", Node::Up { transfer: Err(ChainError::Connection("nonce".into())), watch_fails: false }), ("b", Node::Up { transfer: ok_tx(), watch_fails: false })]);
        p.transfer(&signer(), &Account([2; 32]), Amount(100), TransferMode::KeepAlive, None).await.unwrap();
        assert_eq!(log.transfers.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_transfer_is_never_replayed_after_submission() {
        for err in [ChainError::UnknownOutcome("perdu".into()), ChainError::Rejected("fonds".into())] {
            let (p, log) = pool(&[("a", Node::Up { transfer: Err(err.clone()), watch_fails: false }), ("b", Node::Up { transfer: ok_tx(), watch_fails: false })]);
            let got = p.transfer(&signer(), &Account([2; 32]), Amount(100), TransferMode::KeepAlive, None).await;
            assert_eq!(got, Err(err));
            assert_eq!(log.transfers.load(Ordering::SeqCst), 1, "un seul envoi : pas de double paiement");
        }
    }

    #[tokio::test]
    async fn the_node_list_is_replaced_while_running_keeping_the_working_connection_and_using_new_nodes_on_failover() {
        let (p, log) = pool(&[("a", Node::Up { transfer: ok_tx(), watch_fails: false }), ("b", Node::Up { transfer: ok_tx(), watch_fails: false })]);
        assert!(p.balance(&Account([1; 32])).await.is_ok());
        assert_eq!(*log.connects.lock().unwrap(), ["a"]);
        // Découverte : « a » disparaît de la liste, « c » (meilleur) apparaît. La connexion qui marche n'est pas coupée.
        p.connector.nodes.lock().unwrap().insert("c".into(), Node::Up { transfer: ok_tx(), watch_fails: false });
        p.set_urls(vec!["c".into(), "b".into()]);
        assert_eq!(p.urls(), ["c", "b"]);
        assert!(p.balance(&Account([1; 32])).await.is_ok());
        assert_eq!(*log.connects.lock().unwrap(), ["a"], "aucune reconnexion inutile");
        // « a » tombe : la bascule suit la NOUVELLE liste, dans son ordre.
        p.connector.nodes.lock().unwrap().insert("a".into(), Node::Down);
        p.mark_down("a");
        assert!(p.balance(&Account([1; 32])).await.is_ok());
        assert_eq!(*log.connects.lock().unwrap(), ["a", "c"]);
        // Une liste vide est ignorée : on ne se prive jamais de tous les nœuds.
        p.set_urls(vec![]);
        assert_eq!(p.urls(), ["c", "b"]);
    }

    #[tokio::test]
    async fn all_nodes_down_is_a_connection_error_and_a_cooling_node_is_retried_later() {
        let (p, _) = pool(&[("a", Node::Down), ("b", Node::Down)]);
        assert!(matches!(p.balance(&Account([1; 32])).await, Err(ChainError::Connection(_))));
        assert!(matches!(p.balance(&Account([1; 32])).await, Err(ChainError::Connection(m)) if m.contains("en pause")));
        tokio::time::sleep(Duration::from_millis(100)).await;
        p.connector.nodes.lock().unwrap().insert("a".into(), Node::Up { transfer: ok_tx(), watch_fails: false });
        assert!(p.balance(&Account([1; 32])).await.is_ok(), "après la grâce, le nœud est réessayé");
    }

    #[tokio::test]
    async fn the_watch_reconnects_to_another_node_and_feeds_the_notifier() {
        let (p, _) = pool(&[("a", Node::Up { transfer: ok_tx(), watch_fails: true }), ("b", Node::Up { transfer: ok_tx(), watch_fails: false })]);
        let notifier = crate::FundsNotifier::new([Account([2; 32])]);
        let mut rx = notifier.subscribe();
        tokio::time::timeout(Duration::from_secs(5), notifier.run(&p)).await.unwrap().unwrap();
        assert_eq!(rx.try_recv().unwrap().amount, Amount(5));
    }
    #[tokio::test]
    async fn one_transfer_at_a_time_per_sender_but_senders_run_side_by_side() {
        let (p, log) = pool(&[("a", Node::Up { transfer: ok_tx(), watch_fails: false })]);
        let (alice, bob) = (Ed25519Signer::from_seed([0x51; 32]), Ed25519Signer::from_seed([0x52; 32]));
        let to = Account([2; 32]);
        let (x, y) = tokio::join!(p.transfer(&alice, &to, Amount(100), TransferMode::KeepAlive, None), p.transfer(&alice, &to, Amount(100), TransferMode::KeepAlive, None));
        assert!(x.is_ok() && y.is_ok());
        assert_eq!(log.max_inflight.load(Ordering::SeqCst), 1, "deux virements d'Alice ne lisent jamais le même nonce");
        let (x, y) = tokio::join!(p.transfer(&alice, &to, Amount(100), TransferMode::KeepAlive, None), p.transfer(&bob, &to, Amount(100), TransferMode::KeepAlive, None));
        assert!(x.is_ok() && y.is_ok());
        assert_eq!(log.max_inflight.load(Ordering::SeqCst), 2, "Alice et Bob ne s'attendent pas");
    }
}
