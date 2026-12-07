//! **Balayage d'`INTRUSION` vers `UPLANETNAME_G1`.** Le portefeuille `INTRUSION` de chaque UPlanet n'est qu'un puits :
//! il reçoit les virements indus ([`crate::intrusion_guard`]) et, pour ORIGIN, le balayage du NODE ([`crate::node_sweep`]).
//! Chaque semaine, ce qu'il détient au-dessus de sa réserve de 1 Ğ1 repart vers le portefeuille maître de **la même UPlanet**
//! (jamais d'une UPlanet à l'autre).
//!
//! Sa clé dérive de `UPLANETNAME` : toute station de l'UPlanet peut signer. Pour que **deux stations ne le vident pas en même
//! temps**, le tour de service vient de [`crate::roles`] : la station titulaire de la semaine balaie le lundi, la suivante le
//! mardi si le portefeuille n'est pas vide, la troisième le mercredi. Deux stations n'ont jamais leur tour le même jour, et le
//! montant est celui du **solde du moment** : un passage suivant ne trouve rien à envoyer. Des fonds arrivés après le lundi
//! peuvent donc partir dès le mardi : *au plus tard sous trois jours, au moins chaque semaine*.
//!
//! Garde-fous (ceux de [`crate::node_sweep`]) :
//! - **jamais la réserve** : plafonné à ce qui dépasse 1 Ğ1 (`KeepAlive`), jamais un vidage complet ;
//! - une **marque datée écrite AVANT la signature** : après une issue inconnue, rien n'est renvoyé pendant une heure et le
//!   Capitaine est prévenu de vérifier ;
//! - la clé dérivée doit être celle de l'adresse connue d'`INTRUSION` ([`crate::coop_wallets::Wallets::intrusion_signer`]) ;
//! - mémo `UPLANET:INTRUSION>G1:<semaine ISO>` et une ligne `intrusion_sweep` du journal (montant, bloc).
//!
//! Renvoyer vers le maître n'est pas définitif : `UPLANETNAME_G1` reste sous la garde de la coopérative.

use std::sync::Arc;
use std::time::Duration;

use astro_core::week::iso_week;
use astro_core::{ActivityBus, Audience};
use astro_db::Db;
use astro_duniter::{Amount, Chain, ChainError, TransferMode};
use serde_json::json;
use tokio::sync::watch;

use crate::coop_wallets::Wallets;
use crate::roles::{ROLE_INTRUSION, Roles};
use crate::station::RESERVE_G1_CENTS;

/// Espace `kv` de la marque.
pub const SCOPE: &str = "intrusion_sweep";
const PENDING: &str = "pending";
/// Intervalle entre deux passages.
const EVERY: Duration = Duration::from_secs(15 * 60);
/// Après une issue inconnue, rien n'est renvoyé pendant ce délai (secondes).
const COOLDOWN_SECS: i64 = 3_600;
/// Stations qui ont un tour de service dans la semaine : la titulaire (lundi) et deux suppléantes (mardi, mercredi).
pub const TURNS: usize = 3;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Balayage d'`INTRUSION` vers le maître.
pub struct IntrusionSweep<C: Chain> {
    db: Arc<Db>,
    chain: Arc<C>,
    wallets: Arc<Wallets>,
    roles: Arc<Roles>,
    activity: ActivityBus,
}

impl<C: Chain> IntrusionSweep<C> {
    /// `wallets` : ceux de l'UPlanet ; `roles` : les rôles de cette station dans cette UPlanet.
    pub fn new(db: Arc<Db>, chain: Arc<C>, wallets: Arc<Wallets>, roles: Arc<Roles>, activity: ActivityBus) -> Self {
        Self { db, chain, wallets, roles, activity }
    }

    fn alert(&self, text: String) {
        self.activity.publish_to(Audience::Captain, "alert", "intrusion_sweep", text, None);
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
            self.alert(format!("balayage d'INTRUSION : marque non écrite ({e})"));
        }
    }

    /// Un passage à l'instant `at` : si c'est le tour de cette station, renvoie vers le maître ce qu'`INTRUSION` détient
    /// au-dessus de sa réserve. Rend les centimes de Ğ1 renvoyés (0 : pas son tour, ou rien à renvoyer).
    pub async fn run_once(&self, at: u64) -> Result<u64, String> {
        if !self.roles.my_turn(ROLE_INTRUSION, at, TURNS).await {
            return Ok(0);
        }
        if self.pending_since().await.is_some_and(|t| i64::try_from(at).unwrap_or(0) - t < COOLDOWN_SECS) {
            return Ok(0); // un renvoi d'issue inconnue est en cours de vérification
        }
        let signer = self.wallets.intrusion_signer().await?;
        let wallet = signer.account();
        let master = self.wallets.master().await?.account();
        let amount = match self.chain.balance(&wallet).await {
            Ok(b) => b.spendable(Amount(RESERVE_G1_CENTS)).0,
            Err(e) => return Err(format!("solde d'INTRUSION illisible : {e}")),
        };
        if amount == 0 {
            self.set_pending(None).await;
            return Ok(0);
        }
        let stamp = i64::try_from(at).unwrap_or(0);
        self.set_pending(Some(stamp)).await;
        let week = iso_week(at);
        let memo = format!("UPLANET:INTRUSION>G1:{week}");
        match self.chain.transfer(&signer, &master, Amount(amount), TransferMode::KeepAlive, Some(&memo)).await {
            Ok(out) => {
                self.set_pending(None).await;
                let record = json!({ "from": wallet.ss58(), "to": master.ss58(), "sent_cents": amount, "week": week, "block": hex::encode(out.block_hash) });
                let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('intrusion_sweep', ?1, ?2)", vec![stamp.into(), record.to_string().into()]).await;
                self.alert(format!("INTRUSION vidé : {} Ğ1 renvoyés vers UPLANETNAME_G1 (semaine {week})", Amount(amount)));
                Ok(amount)
            }
            Err(ChainError::Connection(why)) => {
                self.set_pending(None).await; // perdu avant l'envoi : réessayable
                Err(format!("nœud injoignable ({why}) : balayage d'INTRUSION à refaire"))
            }
            Err(ChainError::UnknownOutcome(why)) => {
                self.alert(format!("balayage d'INTRUSION : issue du renvoi inconnue ({why}) — vérifier le solde d'INTRUSION avant de rejouer (rien n'est renvoyé pendant une heure)"));
                Ok(0)
            }
            Err(other) => {
                self.set_pending(None).await;
                Err(format!("balayage d'INTRUSION refusé : {other}"))
            }
        }
    }

    /// Boucle de fond : un passage peu après le démarrage, puis toutes les 15 minutes.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut wait = Duration::from_secs(120);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            wait = EVERY;
            match self.run_once(now()).await {
                Ok(0) => {}
                Ok(sent) => println!("INTRUSION : {} Ğ1 renvoyés vers UPLANETNAME_G1", Amount(sent)),
                Err(why) => self.alert(why),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astro_duniter::{Account, Ed25519Signer};

    use super::*;
    use crate::coop_wallets::Coop;
    use crate::hosting_fee::tests::Node;
    use crate::roles::order;

    // Lundi 2026-12-07 00:00 UTC.
    const MONDAY: u64 = 1_796_601_600;
    const DAY: u64 = 86_400;
    const INTRUSION_SECRET: [u8; 32] = [0x55; 32];
    const MASTER_SECRET: [u8; 32] = [0x01; 32];

    struct Rig {
        dir: std::path::PathBuf,
        db: Arc<Db>,
        chain: Arc<Node>,
        master: Account,
        sweep: IntrusionSweep<Node>,
    }

    fn roles(me: &str, all: &[String]) -> Arc<Roles> {
        let all = all.to_vec();
        Arc::new(Roles::new("s".into(), me.to_owned(), Arc::new(move || {
            let all = all.clone();
            Box::pin(async move { all })
        })))
    }

    fn rig(tag: &str, intrusion_secret: [u8; 32], me: &str, all: &[String]) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-intrusion-sweep-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let chain = Arc::new(Node { total: Mutex::new(100 + 2_500), sent: Mutex::new(Vec::new()), fail: Mutex::new(None) });
        let master = Ed25519Signer::from_seed(MASTER_SECRET);
        let known = Ed25519Signer::from_seed(INTRUSION_SECRET).account();
        let coop = Coop { node: Account([1; 32]), captain: Account([2; 32]), impot: Account([3; 32]), treasury: Account([4; 32]), rnd: Account([5; 32]), assets: Account([6; 32]) };
        let wallets = Arc::new(Wallets::fixed(db.clone(), Ed25519Signer::from_seed([0x44; 32]), coop).with_target("INTRUSION", known).with_intrusion_signer(Ed25519Signer::from_seed(intrusion_secret)).with_master(Ed25519Signer::from_seed(MASTER_SECRET)));
        let sweep = IntrusionSweep::new(db.clone(), chain.clone(), wallets, roles(me, all), ActivityBus::new());
        Rig { dir, db, chain, master: master.account(), sweep }
    }

    fn lone() -> Vec<String> {
        vec!["12D3KooWsolo".to_owned()]
    }

    #[tokio::test]
    async fn the_holder_sends_everything_above_the_reserve_to_the_master_on_monday_and_nothing_is_left_to_resend() {
        let r = rig("monday", INTRUSION_SECRET, "12D3KooWsolo", &lone());
        assert_eq!(r.sweep.run_once(MONDAY + 3_600).await.unwrap(), 2_500, "tout ce qui dépasse la réserve de 1 Ğ1");
        let sent = r.chain.sent.lock().unwrap().clone();
        assert_eq!((sent[0].0, sent[0].1), (r.master, 2_500));
        assert_eq!(sent[0].2, "UPLANET:INTRUSION>G1:2026-W50");
        *r.chain.total.lock().unwrap() = 100; // le renvoi est arrivé : il ne reste que la réserve
        assert_eq!(r.sweep.run_once(MONDAY + 7_200).await.unwrap(), 0, "la réserve n'est jamais touchée");
        assert_eq!(r.chain.sent.lock().unwrap().len(), 1);
        let n: i64 = r.db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM journal WHERE stream = 'intrusion_sweep'", [], |x| x.get(0))?)).await.unwrap();
        assert_eq!(n, 1, "une ligne au journal");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_lone_station_waits_for_its_day_and_a_follower_never_sweeps_on_the_holders_day() {
        let solo = rig("tuesday", INTRUSION_SECRET, "12D3KooWsolo", &lone());
        assert_eq!(solo.sweep.run_once(MONDAY + DAY + 60).await.unwrap(), 0, "seule, elle est titulaire : son jour est le lundi");
        assert!(solo.chain.sent.lock().unwrap().is_empty());
        let week = order("s", ROLE_INTRUSION, "2026-W50", ["12D3KooWp", "12D3KooWq", "12D3KooWr"]);
        let follower = rig("follower", INTRUSION_SECRET, &week[1], &week);
        assert_eq!(follower.sweep.run_once(MONDAY + 60).await.unwrap(), 0, "le lundi, c'est la titulaire");
        assert!(follower.chain.sent.lock().unwrap().is_empty());
        assert_eq!(follower.sweep.run_once(MONDAY + DAY + 60).await.unwrap(), 2_500, "le mardi, la suppléante prend le relais si le portefeuille n'est pas vide");
        let third = rig("third", INTRUSION_SECRET, &week[2], &week);
        assert_eq!(third.sweep.run_once(MONDAY + 2 * DAY + 60).await.unwrap(), 2_500, "le mercredi, la troisième");
        assert_eq!(third.sweep.run_once(MONDAY + 3 * DAY + 60).await.unwrap(), 0, "le jeudi, plus personne n'a son tour");
        let _ = std::fs::remove_dir_all(&solo.dir);
        let _ = std::fs::remove_dir_all(&follower.dir);
        let _ = std::fs::remove_dir_all(&third.dir);
    }

    #[tokio::test]
    async fn an_unknown_outcome_blocks_a_second_sweep_for_an_hour() {
        let r = rig("unknown", INTRUSION_SECRET, "12D3KooWsolo", &lone());
        *r.chain.fail.lock().unwrap() = Some(ChainError::UnknownOutcome("délai".into()));
        assert_eq!(r.sweep.run_once(MONDAY + 60).await.unwrap(), 0);
        *r.chain.fail.lock().unwrap() = None;
        assert_eq!(r.sweep.run_once(MONDAY + 600).await.unwrap(), 0, "jamais rejoué tant que le Capitaine n'a pas vérifié");
        assert!(r.chain.sent.lock().unwrap().is_empty());
        assert_eq!(r.sweep.run_once(MONDAY + 60 + u64::try_from(COOLDOWN_SECS).unwrap() + 1).await.unwrap(), 2_500, "une heure plus tard, c'est le solde du moment qui décide");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_connection_error_before_sending_is_retried_and_a_wrong_key_signs_nothing() {
        let r = rig("conn", INTRUSION_SECRET, "12D3KooWsolo", &lone());
        *r.chain.fail.lock().unwrap() = Some(ChainError::Connection("coupé".into()));
        assert!(r.sweep.run_once(MONDAY + 60).await.is_err());
        *r.chain.fail.lock().unwrap() = None;
        assert_eq!(r.sweep.run_once(MONDAY + 120).await.unwrap(), 2_500, "perdu avant l'envoi : réessayable tout de suite");
        let wrong = rig("wrong", [0x99; 32], "12D3KooWsolo", &lone());
        let err = wrong.sweep.run_once(MONDAY + 60).await.unwrap_err();
        assert!(err.contains("n'est pas celle"), "{err}");
        assert!(wrong.chain.sent.lock().unwrap().is_empty());
        let _ = (std::fs::remove_dir_all(&r.dir), std::fs::remove_dir_all(&wrong.dir));
    }
}
