//! **Balayage du NODE** (`docs/design/VENTILATION.md` §6.1). Le NODE est l'identité de la machine (clé Y-level, maillage
//! P2P) : la même adresse dans toutes les UPlanet de la station. Il **ne reçoit aucun Ẑen** : l'hébergement se paie au compte
//! technique (HOSTING), jamais au NODE.
//!
//! Règle unique, fondée sur le **destinataire** : tout ce que le NODE détient au-dessus de sa réserve (1 Ğ1) est renvoyé vers
//! le portefeuille `INTRUSION` d'**ORIGIN**. Pas d'examen de l'émetteur, de sa primale ni de son UPlanet : c'est ce qui rend la
//! règle simple et sûre. Ce n'est **pas** une détection d'intrusion (elle ne dépend d'aucune analyse) : la coupure du
//! déclenchement d'ORIGIN ([`crate::funds::FundsWatch::without_trigger`]) ne la touche pas.
//!
//! Garde-fous (ceux d'[`crate::intrusion_guard`]) :
//! - **jamais la réserve** : le renvoi est plafonné à ce qui dépasse 1 Ğ1 (`KeepAlive`), jamais un vidage complet ;
//! - le montant est celui du **solde du moment** : un second passage, une fois le premier arrivé, ne trouve rien à envoyer ;
//! - une **marque datée écrite AVANT la signature** (`kv('node_sweep', 'pending')`) : après une issue inconnue, rien n'est
//!   renvoyé avant une heure, et le Capitaine est prévenu de vérifier ;
//! - la clé du NODE doit être celle du portefeuille connu du NODE, sinon rien n'est signé ;
//! - ne tourne que dans le processus d'**ORIGIN** (le NODE appartient à la couche station) : pas de course entre plans.

use std::sync::Arc;
use std::time::Duration;

use astro_core::{ActivityBus, Audience};
use astro_db::Db;
use astro_duniter::{Amount, Chain, ChainError, Ed25519Signer, TransferMode};
use serde_json::json;
use tokio::sync::watch;

use crate::coop_wallets::Wallets;
use crate::station::RESERVE_G1_CENTS;

/// Espace `kv` de la marque.
pub const SCOPE: &str = "node_sweep";
const PENDING: &str = "pending";
/// Intervalle entre deux passages.
const EVERY: Duration = Duration::from_secs(10 * 60);
/// Après une issue inconnue, rien n'est renvoyé pendant ce délai (secondes).
const COOLDOWN_SECS: i64 = 3_600;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Balayage du NODE vers `INTRUSION` d'ORIGIN.
pub struct NodeSweep<C: Chain> {
    db: Arc<Db>,
    chain: Arc<C>,
    wallets: Arc<Wallets>,
    node_secret: [u8; 32],
    activity: ActivityBus,
}

impl<C: Chain> NodeSweep<C> {
    /// `wallets` : ceux d'ORIGIN (son `INTRUSION`, le portefeuille connu du NODE) ; `node_secret` : graine ed25519 du NODE (`secret.NODE.dunikey`, celle de son compte Ğ1 — pas sa clé Nostr).
    pub fn new(db: Arc<Db>, chain: Arc<C>, wallets: Arc<Wallets>, node_secret: [u8; 32], activity: ActivityBus) -> Self {
        Self { db, chain, wallets, node_secret, activity }
    }

    fn alert(&self, text: String) {
        self.activity.publish_to(Audience::Captain, "alert", "node_sweep", text, None);
    }

    async fn pending_since(&self) -> Option<i64> {
        self.db.readers().read(|c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![SCOPE, PENDING], |r| r.get::<_, String>(0)))?)).await.ok().flatten().and_then(|v| v.parse().ok())
    }

    async fn set_pending(&self, value: Option<i64>) {
        let w = self.db.writer();
        let r = match value {
            Some(t) => w.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![SCOPE.to_owned().into(), PENDING.to_owned().into(), t.to_string().into(), t.into()]).await,
            None => w.execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![SCOPE.to_owned().into(), PENDING.to_owned().into()]).await,
        };
        if let Err(e) = r {
            self.alert(format!("balayage du NODE : marque non écrite ({e})"));
        }
    }

    /// Un passage : renvoie vers `INTRUSION` ce que le NODE détient au-dessus de sa réserve. Rend les centimes de Ğ1 renvoyés.
    pub async fn run_once(&self) -> Result<u64, String> {
        let signer = Ed25519Signer::from_seed(self.node_secret);
        let node = self.wallets.coop().await?.node;
        if signer.account() != node {
            return Err("la clé de la station n'est pas celle du portefeuille connu du NODE : rien n'est balayé".to_owned());
        }
        let intrusion = self.wallets.targets().await?.iter().find(|(n, _)| n == "INTRUSION").map(|(_, a)| *a).ok_or("portefeuille INTRUSION inconnu : le NODE n'est pas balayé")?;
        if self.pending_since().await.is_some_and(|t| now() - t < COOLDOWN_SECS) {
            return Ok(0); // un renvoi d'issue inconnue est en cours de vérification
        }
        let amount = match self.chain.balance(&node).await {
            Ok(b) => b.spendable(Amount(RESERVE_G1_CENTS)).0,
            Err(e) => return Err(format!("solde du NODE illisible : {e}")),
        };
        if amount == 0 {
            self.set_pending(None).await;
            return Ok(0);
        }
        self.set_pending(Some(now())).await;
        let memo = format!("UPLANET:NODE>INTRUSION:{}", now());
        match self.chain.transfer(&signer, &intrusion, Amount(amount), TransferMode::KeepAlive, Some(&memo)).await {
            Ok(out) => {
                self.set_pending(None).await;
                let record = json!({ "from": node.ss58(), "to": intrusion.ss58(), "sent_cents": amount, "block": hex::encode(out.block_hash) });
                let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('node_sweep', ?1, ?2)", vec![now().into(), record.to_string().into()]).await;
                self.alert(format!("🚨 {} Ğ1 reçus par le NODE (qui ne reçoit pas de Ẑen : l'hébergement se paie au compte technique) renvoyés vers INTRUSION d'ORIGIN", Amount(amount)));
                Ok(amount)
            }
            Err(ChainError::Connection(why)) => {
                self.set_pending(None).await; // perdu avant l'envoi : réessayable
                Err(format!("nœud injoignable ({why}) : balayage du NODE à refaire"))
            }
            Err(ChainError::UnknownOutcome(why)) => {
                self.alert(format!("balayage du NODE : issue du renvoi inconnue ({why}) — vérifier le solde du NODE avant de rejouer (rien n'est renvoyé pendant une heure)"));
                Ok(0)
            }
            Err(other) => {
                self.set_pending(None).await;
                Err(format!("balayage du NODE refusé : {other}"))
            }
        }
    }

    /// Boucle de fond : un passage peu après le démarrage, puis toutes les 10 minutes.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut wait = Duration::from_secs(60);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            wait = EVERY;
            match self.run_once().await {
                Ok(0) => {}
                Ok(sent) => println!("NODE : {} Ğ1 renvoyés vers INTRUSION d'ORIGIN", Amount(sent)),
                Err(why) => self.alert(why),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astro_duniter::Account;

    use super::*;
    use crate::coop_wallets::Coop;
    use crate::hosting_fee::tests::Node;

    const SECRET: [u8; 32] = [0x21; 32];

    struct Rig {
        dir: std::path::PathBuf,
        db: Arc<Db>,
        node: Arc<Node>,
        intrusion: Account,
        sweep: NodeSweep<Node>,
    }

    fn rig(tag: &str, wallet_secret: [u8; 32]) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-nodesweep-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let node = Arc::new(Node { total: Mutex::new(100 + 500), sent: Mutex::new(Vec::new()), fail: Mutex::new(None) });
        let intrusion = Account([9; 32]);
        let coop = Coop { node: Ed25519Signer::from_seed(wallet_secret).account(), captain: Account([2; 32]), impot: Account([3; 32]), treasury: Account([4; 32]), rnd: Account([5; 32]), assets: Account([6; 32]) };
        let wallets = Arc::new(Wallets::fixed(db.clone(), Ed25519Signer::from_seed([0x44; 32]), coop).with_target("INTRUSION", intrusion));
        let sweep = NodeSweep::new(db.clone(), node.clone(), wallets, SECRET, ActivityBus::new());
        Rig { dir, db, node, intrusion, sweep }
    }

    #[tokio::test]
    async fn everything_above_the_reserve_goes_to_intrusion_and_nothing_is_left_to_resend() {
        let r = rig("sweep", SECRET);
        assert_eq!(r.sweep.run_once().await.unwrap(), 500, "tout ce qui dépasse la réserve de 1 Ğ1");
        let sent = r.node.sent.lock().unwrap().clone();
        assert_eq!((sent[0].0, sent[0].1), (r.intrusion, 500));
        assert!(sent[0].2.starts_with("UPLANET:NODE>INTRUSION:"));
        *r.node.total.lock().unwrap() = 100; // le renvoi est arrivé : il ne reste que la réserve
        assert_eq!(r.sweep.run_once().await.unwrap(), 0, "la réserve n'est jamais touchée");
        assert_eq!(r.node.sent.lock().unwrap().len(), 1);
        let n: i64 = r.db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM journal WHERE stream = 'node_sweep'", [], |x| x.get(0))?)).await.unwrap();
        assert_eq!(n, 1, "une ligne au journal");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn an_unknown_outcome_blocks_a_second_sweep_for_an_hour() {
        let r = rig("unknown", SECRET);
        *r.node.fail.lock().unwrap() = Some(ChainError::UnknownOutcome("délai".into()));
        assert_eq!(r.sweep.run_once().await.unwrap(), 0);
        *r.node.fail.lock().unwrap() = None;
        assert_eq!(r.sweep.run_once().await.unwrap(), 0, "jamais rejoué tant que le Capitaine n'a pas vérifié");
        assert!(r.node.sent.lock().unwrap().is_empty());
        // Une heure plus tard, c'est le solde du moment qui décide.
        r.db.writer().execute("UPDATE kv SET value = '1' WHERE scope = 'node_sweep'", vec![]).await.unwrap();
        assert_eq!(r.sweep.run_once().await.unwrap(), 500);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_connection_error_before_sending_is_retried_and_a_wrong_key_signs_nothing() {
        let r = rig("conn", SECRET);
        *r.node.fail.lock().unwrap() = Some(ChainError::Connection("coupé".into()));
        assert!(r.sweep.run_once().await.is_err());
        *r.node.fail.lock().unwrap() = None;
        assert_eq!(r.sweep.run_once().await.unwrap(), 500, "perdu avant l'envoi : réessayable tout de suite");
        let wrong = rig("wrong", [0x99; 32]);
        let err = wrong.sweep.run_once().await.unwrap_err();
        assert!(err.contains("n'est pas celle"), "{err}");
        assert!(wrong.node.sent.lock().unwrap().is_empty());
        let _ = (std::fs::remove_dir_all(&r.dir), std::fs::remove_dir_all(&wrong.dir));
    }
}
