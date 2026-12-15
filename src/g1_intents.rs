//! Rapprochement comptable Ğ1 (P0.3a, `docs/design/RAPPROCHEMENT.md`) : chaque virement que la station signe est **noté avant
//! la signature** ([`DbIntents`], branché sur le pool RPC, seul passage de tous les virements) ; chaque sortie d'un portefeuille
//! coopératif lue chez l'indexeur (`coop_ledger`) cherche ensuite son intention ([`reconcile`]).
//!
//! Verdicts : `matched` (intention trouvée), `orphan` (aucune intention, portefeuille que seule cette station signe : alerte),
//! `shared` (aucune intention locale, portefeuille partagé avec les stations sœurs : à confirmer par leurs intentions, P0.3b).
//! Une intention envoyée qu'aucune sortie ne confirme au bout d'un jour est `unseen` (alerte).
//!
//! Les sorties antérieures au branchement (`kv(g1_intents, since)`) ne sont jamais examinées : pas d'avalanche d'alertes sur
//! l'historique d'une station existante.

use std::collections::HashSet;
use std::sync::Arc;

use astro_db::{Db, Statement};
use rusqlite::types::Value;
use astro_duniter::{Account, Amount, ChainError, IntentFuture, IntentLog, TxOutcome};

/// Portée `kv` : `since` (secondes Unix du premier branchement).
pub const SCOPE: &str = "g1_intents";
/// Une intention est notée avant la signature : le bloc qui la porte vient après, de quelques secondes à quelques minutes. On
/// accepte une intention notée jusqu'à 1 h avant le bloc, et 10 min après (horloges décalées).
const BEFORE_BLOCK: i64 = 3600;
const AFTER_BLOCK: i64 = 600;
/// Une intention envoyée que l'indexeur n'a pas montrée au bout d'un jour est signalée.
const UNSEEN_AFTER: i64 = 86_400;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Journal des intentions dans la base de la station (un par plan : chaque plan a sa base et son pool).
pub struct DbIntents {
    db: Arc<Db>,
}

impl DbIntents {
    /// Branche le journal ; note la date de départ du rapprochement si elle ne l'est pas encore.
    pub async fn new(db: Arc<Db>) -> Arc<Self> {
        let at = now();
        if let Err(e) = db.writer().execute("INSERT OR IGNORE INTO kv(scope, key, value, updated_at) VALUES (?1, 'since', ?2, ?3)", vec![SCOPE.to_owned().into(), at.to_string().into(), Value::Integer(at)]).await {
            eprintln!("rapprochement Ğ1 : date de départ non notée : {e}");
        }
        Arc::new(Self { db })
    }
}

fn random_id() -> Result<String, String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| format!("aléa indisponible : {e}"))?;
    Ok(hex::encode(b))
}

impl IntentLog for DbIntents {
    fn before<'a>(&'a self, from: &'a Account, legs: &'a [(Account, Amount)], memo: Option<&'a str>) -> IntentFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let id = random_id()?;
            let at = now();
            let stmts = legs
                .iter()
                .enumerate()
                .map(|(i, (to, amount))| Statement {
                    sql: "INSERT INTO g1_intents(id, leg, at, from_id, to_id, cents, memo, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending')".into(),
                    params: vec![id.clone().into(), Value::Integer(i as i64), Value::Integer(at), from.ss58().into(), to.ss58().into(), Value::Integer(amount.0 as i64), memo.map_or(Value::Null, |m| m.to_owned().into())],
                })
                .collect();
            self.db.writer().batch(stmts).await.map_err(|e| e.to_string())?;
            Ok(id)
        })
    }

    fn after<'a>(&'a self, id: &'a str, outcome: Result<&'a TxOutcome, &'a ChainError>) -> IntentFuture<'a, ()> {
        Box::pin(async move {
            let (state, block) = match outcome {
                Ok(o) => ("sent", Value::Text(hex::encode(o.block_hash))),
                Err(ChainError::UnknownOutcome(_)) => ("unknown", Value::Null),
                Err(_) => ("failed", Value::Null),
            };
            let r = self.db.writer().execute("UPDATE g1_intents SET state = ?2, block = ?3, done_at = ?4 WHERE id = ?1", vec![id.to_owned().into(), state.to_owned().into(), block, Value::Integer(now())]).await;
            if let Err(e) = r {
                // Le virement est fait ou non, quoi qu'il en soit : l'intention reste « pending » et le rapprochement l'acceptera.
                eprintln!("rapprochement Ğ1 : issue de l'intention {id} non notée ({state}) : {e}");
            }
        })
    }
}

/// Sortie lue chez l'indexeur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out {
    /// Identifiant du virement chez l'indexeur.
    pub id: String,
    /// Secondes Unix du bloc.
    pub at: i64,
    /// Émetteur (ss58).
    pub from: String,
    /// Destinataire (ss58).
    pub to: String,
    /// Centimes de Ğ1.
    pub cents: i64,
}

/// Intention non encore rapprochée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intent {
    /// Identifiant de l'intention.
    pub id: String,
    /// Rang du destinataire dans un lot.
    pub leg: i64,
    /// Secondes Unix, avant la signature.
    pub at: i64,
    /// Émetteur (ss58).
    pub from: String,
    /// Destinataire (ss58).
    pub to: String,
    /// Centimes de Ğ1.
    pub cents: i64,
    /// `pending`, `sent`, `failed`, `unknown` ou `unseen`.
    pub state: String,
}

/// Verdict d'une sortie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Intention trouvée : `(id, leg)`.
    Matched(String, i64),
    /// Aucune intention ; seule cette station signe ce portefeuille.
    Orphan,
    /// Aucune intention locale ; portefeuille partagé.
    Shared,
}

/// Rapproche des sorties de leurs intentions (fonction pure). Chaque intention sert au plus une fois ; à égalité, la plus
/// proche du bloc. Les intentions refusées par la chaîne (`failed`) ne servent jamais.
pub fn match_outs(outs: &[Out], intents: &[Intent], local: &HashSet<String>) -> Vec<(Out, Verdict)> {
    let mut used: HashSet<(String, i64)> = HashSet::new();
    let mut sorted = outs.to_vec();
    sorted.sort_by_key(|o| (o.at, o.id.clone()));
    sorted
        .into_iter()
        .map(|o| {
            let best = intents
                .iter()
                .filter(|i| i.state != "failed" && i.from == o.from && i.to == o.to && i.cents == o.cents)
                .filter(|i| i.at >= o.at - BEFORE_BLOCK && i.at <= o.at + AFTER_BLOCK)
                .filter(|i| !used.contains(&(i.id.clone(), i.leg)))
                .min_by_key(|i| (i.at - o.at).abs());
            let v = match best {
                Some(i) => {
                    used.insert((i.id.clone(), i.leg));
                    Verdict::Matched(i.id.clone(), i.leg)
                }
                None if local.contains(&o.from) => Verdict::Orphan,
                None => Verdict::Shared,
            };
            (o, v)
        })
        .collect()
}

/// Bilan d'un passage.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Sorties rapprochées de leur intention.
    pub matched: usize,
    /// Sorties de portefeuilles partagés sans intention locale.
    pub shared: usize,
    /// Sorties sans intention d'un portefeuille que seule cette station signe.
    pub orphans: Vec<Out>,
    /// Intentions envoyées qu'aucune sortie ne confirme après un jour.
    pub unseen: Vec<Intent>,
}

impl Report {
    /// Phrases d'alerte pour le Capitaine (vide si rien d'anormal).
    pub fn alerts(&self, name_of: impl Fn(&str) -> String) -> Vec<String> {
        let mut out: Vec<String> = self
            .orphans
            .iter()
            .map(|o| format!("Rapprochement Ğ1 : virement SANS intention de la station depuis {} : {} Ğ1 vers {} (indexeur {}). Clé peut-être compromise : examinez-le avec les Capitaines.", name_of(&o.from), cents(o.cents), o.to, o.id))
            .collect();
        out.extend(self.unseen.iter().map(|i| format!("Rapprochement Ğ1 : virement voulu depuis {} ({} Ğ1 vers {}, intention {}) jamais vu sur la chaîne après un jour.", name_of(&i.from), cents(i.cents), i.to, i.id)));
        out
    }
}

fn cents(c: i64) -> String {
    format!("{},{:02}", c / 100, c % 100)
}

/// Un passage : examine les sorties nouvelles des portefeuilles `watched` (adresses ss58), dont `local` sont signés par cette
/// station seule ; garde les verdicts ; signale les intentions jamais vues. Rejouable : une sortie n'est examinée qu'une fois.
pub async fn reconcile(db: &Arc<Db>, watched: &[String], local: &HashSet<String>, at: i64) -> Result<Report, String> {
    let watched = watched.to_vec();
    let (outs, intents, unseen) = db
        .readers()
        .read(move |c| {
            let since: i64 = rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = 'since'", [SCOPE], |r| r.get::<_, String>(0)))?.and_then(|v| v.parse().ok()).unwrap_or(i64::MAX);
            let mut outs = Vec::new();
            let mut intents = Vec::new();
            let mut unseen = Vec::new();
            let mut st_out = c.prepare("SELECT l.id, l.at, l.from_id, l.to_id, l.cents FROM coop_ledger l LEFT JOIN g1_reconcile r ON r.ledger_id = l.id WHERE l.from_id = ?1 AND l.to_id IS NOT NULL AND l.at >= ?2 AND r.ledger_id IS NULL")?;
            let mut st_int = c.prepare("SELECT id, leg, at, from_id, to_id, cents, state FROM g1_intents WHERE from_id = ?1 AND ledger_id IS NULL AND state <> 'failed'")?;
            let row_intent = |r: &rusqlite::Row<'_>| Ok(Intent { id: r.get(0)?, leg: r.get(1)?, at: r.get(2)?, from: r.get(3)?, to: r.get(4)?, cents: r.get(5)?, state: r.get(6)? });
            for w in &watched {
                for o in st_out.query_map(rusqlite::params![w, since - AFTER_BLOCK], |r| Ok(Out { id: r.get(0)?, at: r.get(1)?, from: r.get(2)?, to: r.get(3)?, cents: r.get(4)? }))? {
                    outs.push(o?);
                }
                for i in st_int.query_map([w], row_intent)? {
                    intents.push(i?);
                }
            }
            let mut st_unseen = c.prepare("SELECT id, leg, at, from_id, to_id, cents, state FROM g1_intents WHERE state = 'sent' AND ledger_id IS NULL AND at < ?1")?;
            for i in st_unseen.query_map([at - UNSEEN_AFTER], row_intent)? {
                let i = i?;
                if watched.contains(&i.from) {
                    unseen.push(i);
                }
            }
            Ok((outs, intents, unseen))
        })
        .await
        .map_err(|e| e.to_string())?;
    let verdicts = match_outs(&outs, &intents, local);
    let matched_now: HashSet<(String, i64)> = verdicts.iter().filter_map(|(_, v)| if let Verdict::Matched(id, leg) = v { Some((id.clone(), *leg)) } else { None }).collect();
    let unseen: Vec<Intent> = unseen.into_iter().filter(|i| !matched_now.contains(&(i.id.clone(), i.leg))).collect();
    let mut report = Report::default();
    let mut stmts = Vec::new();
    for (o, v) in &verdicts {
        let (verdict, intent) = match v {
            Verdict::Matched(id, leg) => {
                report.matched += 1;
                stmts.push(Statement { sql: "UPDATE g1_intents SET ledger_id = ?3, state = CASE WHEN state IN ('pending', 'unknown') THEN 'sent' ELSE state END WHERE id = ?1 AND leg = ?2".into(), params: vec![id.clone().into(), Value::Integer(*leg), o.id.clone().into()] });
                ("matched", Value::Text(format!("{id}:{leg}")))
            }
            Verdict::Orphan => {
                report.orphans.push(o.clone());
                ("orphan", Value::Null)
            }
            Verdict::Shared => {
                report.shared += 1;
                ("shared", Value::Null)
            }
        };
        stmts.push(Statement { sql: "INSERT OR IGNORE INTO g1_reconcile(ledger_id, verdict, intent, at) VALUES (?1, ?2, ?3, ?4)".into(), params: vec![o.id.clone().into(), verdict.to_owned().into(), intent, Value::Integer(at)] });
    }
    // Une intention jamais vue n'est signalée qu'une fois.
    for i in &unseen {
        stmts.push(Statement { sql: "UPDATE g1_intents SET state = 'unseen' WHERE id = ?1 AND leg = ?2".into(), params: vec![i.id.clone().into(), Value::Integer(i.leg)] });
    }
    if !stmts.is_empty() {
        db.writer().batch(stmts).await.map_err(|e| e.to_string())?;
    }
    report.unseen = unseen;
    Ok(report)
}

/// Compte des verdicts gardés (pour `doctor` et l'écran du Capitaine) : `(rapprochées, orphelines, à confirmer, jamais vues)`.
pub fn counts(c: &rusqlite::Connection) -> rusqlite::Result<(i64, i64, i64, i64)> {
    let v = |k: &str| c.query_row("SELECT count(*) FROM g1_reconcile WHERE verdict = ?1", [k], |r| r.get::<_, i64>(0));
    let unseen = c.query_row("SELECT count(*) FROM g1_intents WHERE state = 'unseen'", [], |r| r.get::<_, i64>(0))?;
    Ok((v("matched")?, v("orphan")?, v("shared")?, unseen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(id: &str, at: i64, from: &str, to: &str, cents: i64) -> Out {
        Out { id: id.into(), at, from: from.into(), to: to.into(), cents }
    }

    fn intent(id: &str, at: i64, from: &str, to: &str, cents: i64, state: &str) -> Intent {
        Intent { id: id.into(), leg: 0, at, from: from.into(), to: to.into(), cents, state: state.into() }
    }

    #[test]
    fn outs_find_their_intentions() {
        let local: HashSet<String> = ["H".to_owned()].into();
        let outs = [out("o1", 1000, "H", "X", 500), out("o2", 1000, "H", "X", 501), out("o3", 1000, "T", "X", 500), out("o4", 9000, "H", "X", 500)];
        let intents = [intent("i1", 990, "H", "X", 500, "sent"), intent("i2", 980, "T", "Y", 500, "sent")];
        let v = match_outs(&outs, &intents, &local);
        assert_eq!(v[0].1, Verdict::Matched("i1".into(), 0));
        assert_eq!(v[1].1, Verdict::Orphan, "montant différent");
        assert_eq!(v[2].1, Verdict::Shared, "portefeuille partagé, autre destinataire");
        assert_eq!(v[3].1, Verdict::Orphan, "même virement rejoué plus tard : l'intention a déjà servi");
    }

    #[test]
    fn the_time_window_and_failed_intentions() {
        let local: HashSet<String> = ["H".to_owned()].into();
        let late = [intent("i", 1000 + AFTER_BLOCK + 1, "H", "X", 5, "sent")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &late, &local)[0].1, Verdict::Orphan, "intention notée après le bloc");
        let old = [intent("i", 1000 - BEFORE_BLOCK - 1, "H", "X", 5, "sent")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &old, &local)[0].1, Verdict::Orphan, "intention trop ancienne");
        let failed = [intent("i", 990, "H", "X", 5, "failed")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &failed, &local)[0].1, Verdict::Orphan, "refusée par la chaîne : ne justifie rien");
        let unknown = [intent("i", 990, "H", "X", 5, "unknown")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &unknown, &local)[0].1, Verdict::Matched("i".into(), 0), "issue inconnue, confirmée par la chaîne");
    }

    #[test]
    fn two_identical_transfers_need_two_intentions_and_the_closest_wins() {
        let local: HashSet<String> = ["H".to_owned()].into();
        let outs = [out("o1", 1000, "H", "X", 5), out("o2", 1100, "H", "X", 5)];
        let intents = [intent("a", 995, "H", "X", 5, "sent"), intent("b", 1090, "H", "X", 5, "sent")];
        let v = match_outs(&outs, &intents, &local);
        assert_eq!((v[0].1.clone(), v[1].1.clone()), (Verdict::Matched("a".into(), 0), Verdict::Matched("b".into(), 0)));
        let v = match_outs(&outs, &intents[..1], &local);
        assert_eq!(v[1].1, Verdict::Orphan, "doublon : une seule intention pour deux sorties");
    }

    async fn db() -> (std::path::PathBuf, Arc<Db>) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("astroportd-g1-intents-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("t.db"), 2).unwrap());
        (dir, db)
    }

    async fn ledger(db: &Db, id: &str, at: i64, from: &str, to: &str, cents: i64) {
        db.writer().execute("INSERT INTO coop_ledger(id, block, at, from_id, to_id, cents) VALUES (?1, 1, ?2, ?3, ?4, ?5)", vec![id.to_owned().into(), Value::Integer(at), from.to_owned().into(), to.to_owned().into(), Value::Integer(cents)]).await.unwrap();
    }

    #[tokio::test]
    async fn the_journal_notes_before_and_after_and_reconcile_keeps_its_verdicts() {
        let (_d, db) = db().await;
        let log = DbIntents::new(db.clone()).await;
        let (h, x) = (Account([7; 32]), Account([8; 32]));
        let id = log.before(&h, &[(x, Amount(500))], Some("UPLANET:TEST")).await.unwrap();
        let ok = TxOutcome { block_hash: [3; 32], transferred: Amount(500) };
        log.after(&id, Ok(&ok)).await;
        let t = now();
        // Sortie voulue, sortie sans intention, sortie antérieure au branchement (ignorée).
        ledger(&db, "o1", t + 5, &h.ss58(), &x.ss58(), 500).await;
        ledger(&db, "o2", t + 6, &h.ss58(), &x.ss58(), 777).await;
        ledger(&db, "old", t - 100_000, &h.ss58(), &x.ss58(), 9).await;
        let local: HashSet<String> = [h.ss58()].into();
        let r = reconcile(&db, &[h.ss58()], &local, t + 10).await.unwrap();
        assert_eq!((r.matched, r.orphans.len(), r.shared), (1, 1, 0));
        assert_eq!(r.orphans[0].cents, 777);
        assert!(r.alerts(|a| a[..4].to_owned())[0].contains("SANS intention"));
        // Rejoué : rien de nouveau.
        let r = reconcile(&db, &[h.ss58()], &local, t + 20).await.unwrap();
        assert_eq!(r, Report::default());
        let c = db.readers().read(|c| Ok(counts(c)?)).await.unwrap();
        assert_eq!(c, (1, 1, 0, 0));
        let (state, block): (String, String) = db.readers().read(move |c| Ok(c.query_row("SELECT state, block FROM g1_intents WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))?)).await.unwrap();
        assert_eq!((state.as_str(), block.as_str()), ("sent", hex::encode([3u8; 32]).as_str()));
    }

    #[tokio::test]
    async fn a_sent_intention_never_seen_is_reported_once() {
        let (_d, db) = db().await;
        let log = DbIntents::new(db.clone()).await;
        let (h, x) = (Account([7; 32]), Account([8; 32]));
        let id = log.before(&h, &[(x, Amount(5))], None).await.unwrap();
        log.after(&id, Ok(&TxOutcome { block_hash: [1; 32], transferred: Amount(5) })).await;
        let local: HashSet<String> = [h.ss58()].into();
        let later = now() + UNSEEN_AFTER + 10;
        let r = reconcile(&db, &[h.ss58()], &local, later).await.unwrap();
        assert_eq!(r.unseen.len(), 1);
        assert!(r.alerts(|a| a.to_owned())[0].contains("jamais vu"));
        assert!(reconcile(&db, &[h.ss58()], &local, later + 1).await.unwrap().unseen.is_empty(), "signalée une fois");
        // Une intention d'un portefeuille non surveillé (MULTIPASS d'un membre) n'est jamais signalée.
        let m = Account([9; 32]);
        let id = log.before(&m, &[(x, Amount(5))], None).await.unwrap();
        log.after(&id, Ok(&TxOutcome { block_hash: [1; 32], transferred: Amount(5) })).await;
        assert!(reconcile(&db, &[h.ss58()], &local, later).await.unwrap().unseen.is_empty());
    }

    #[tokio::test]
    async fn a_rejected_transfer_is_noted_failed() {
        let (_d, db) = db().await;
        let log = DbIntents::new(db.clone()).await;
        let id = log.before(&Account([7; 32]), &[(Account([8; 32]), Amount(5)), (Account([9; 32]), Amount(6))], None).await.unwrap();
        log.after(&id, Err(&ChainError::Rejected("fonds".into()))).await;
        let states: Vec<String> = db.readers().read(move |c| Ok(c.prepare("SELECT state FROM g1_intents WHERE id = ?1 ORDER BY leg")?.query_map([&id], |r| r.get(0))?.collect::<Result<_, _>>()?)).await.unwrap();
        assert_eq!(states, ["failed", "failed"], "un lot : une ligne par destinataire");
    }
}
