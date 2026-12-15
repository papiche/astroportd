//! Rapprochement comptable Ğ1 (P0.3, `docs/design/RAPPROCHEMENT.md`) : chaque virement que la station signe est **noté avant
//! la signature** ([`DbIntents`], branché sur le pool RPC, seul passage de tous les virements) ; chaque sortie d'un portefeuille
//! coopératif lue chez l'indexeur (`coop_ledger`) cherche ensuite son intention ([`reconcile`]).
//!
//! **Stations sœurs** (P0.3b) : les portefeuilles dérivés de `UPLANETNAME` sont signés par toutes les stations de l'UPlanet.
//! Chacune publie donc ses intentions sur ces portefeuilles ([`publish_intents`], kind 30859 signé par son NODE, sur son relai :
//! le crawl des autres les rapatrie), avec un **repère** « tout ce qui a été noté avant est publié ». Une sortie que personne
//! n'explique est jugée d'après l'annuaire des balises ([`SharedRule`], [`judge`]) :
//!
//! | Verdict | Quand | Alerte |
//! |---|---|---|
//! | `matched` | une intention, d'ici ou d'une station sœur | non |
//! | `waiting` | une station sœur vivante n'a pas encore publié jusqu'à ce bloc (déconnectée ?) | non, réexaminée |
//! | `silent` | la même attente, depuis plus d'un jour | oui, une fois ; toujours réexaminée |
//! | `shared` | non jugeable : clé publique (ORIGIN), ou station sœur qui ne publie pas ses intentions | non, réexaminée |
//! | `orphan` | aucune station ne l'a voulue alors que toutes sont à jour, ou portefeuille que seule cette station signe | oui |
//!
//! Une intention envoyée qu'aucune sortie ne confirme au bout d'un jour est `unseen` (alerte), **sauf si l'indexeur est en
//! retard** : rien n'est déclaré invisible tant que l'indexeur n'a pas lu au-delà de son bloc. Rien n'est jamais bloqué :
//! le rapprochement prévient, les Capitaines décident.
//!
//! Les sorties antérieures au branchement (`kv(g1_intents, since)`) ne sont jamais examinées : pas d'avalanche d'alertes sur
//! l'historique d'une station existante.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use astro_db::{Db, Statement};
use astro_duniter::{Account, Amount, ChainError, IntentFuture, IntentLog, TxOutcome};
use crate::keyops::{KeyOps, LocalNode, Purpose};
use astro_nostr_proto::{Event, UnsignedEvent, kind};
use rusqlite::types::Value;

/// Portée `kv` : `since` (secondes Unix du premier branchement).
pub const SCOPE: &str = "g1_intents";
/// Une intention est notée avant la signature : le bloc qui la porte vient après, de quelques secondes à quelques minutes. On
/// accepte une intention notée jusqu'à 1 h avant le bloc, et 10 min après (horloges décalées).
const BEFORE_BLOCK: i64 = 3600;
const AFTER_BLOCK: i64 = 600;
/// Une intention envoyée que l'indexeur n'a pas montrée au bout d'un jour est signalée.
const UNSEEN_AFTER: i64 = 86_400;
/// Une sortie qui attend une station sœur depuis plus d'un jour : la station est dite muette (alerte).
const SILENT_AFTER: i64 = 86_400;
/// Les sorties en attente ou non jugeables sont réexaminées pendant 7 jours (une intention peut arriver tard).
const REVIEW_FOR: i64 = 7 * 86_400;
/// Une station sœur dont la dernière balise précède le virement de plus de 12 h n'était plus là : on ne l'attend pas
/// (même règle que l'annuaire, `beacon::MAX_AGE_SECS`).
const ALIVE_BEFORE: i64 = 12 * 3_600;
/// Indexeur en retard : son dernier bloc a plus de 15 min.
pub const INDEXER_LATE: i64 = 900;
/// Durée de vie d'une intention publiée (NIP-40) : au-delà, plus aucune sortie ne la réexamine.
const PUBLISHED_FOR: i64 = 30 * 86_400;
/// Préfixe du `d` du repère d'une station.
pub const UPTO_PREFIX: &str = "upto:";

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
            // Interface cryptographique (P0.5) : qui demande ce virement ? Un agent, un plugin, BRO ou WebDAV ne paient
            // jamais ; le débit est limité ; tout est journalisé. Un refus arrête le virement avant toute signature.
            let caller = astro_core::keyops::current();
            let total = legs.iter().fold(0u64, |t, (_, a)| t.saturating_add(a.0));
            crate::keyops::authorize(&self.db, &astro_core::keyops::Op::G1Transfer { from: from.ss58(), cents: total }).await?;
            let id = random_id()?;
            let at = now();
            let stmts = legs
                .iter()
                .enumerate()
                .map(|(i, (to, amount))| Statement {
                    sql: "INSERT INTO g1_intents(id, leg, at, from_id, to_id, cents, memo, state, caller) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8)".into(),
                    params: vec![id.clone().into(), Value::Integer(i as i64), Value::Integer(at), from.ss58().into(), to.ss58().into(), Value::Integer(amount.0 as i64), memo.map_or(Value::Null, |m| m.to_owned().into()), caller.label().into()],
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

/// Intention non encore rapprochée : de cette station (`station` vide) ou publiée par une station sœur.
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
    /// Clé NODE (hex) de la station sœur qui l'a publiée ; `None` : cette station.
    pub station: Option<String>,
}

impl Intent {
    /// Clé gardée dans `g1_reconcile.intent` : `id:leg`, ou `<NODE court>:id:leg` pour une station sœur.
    pub fn key(&self) -> String {
        match &self.station {
            None => format!("{}:{}", self.id, self.leg),
            Some(node) => format!("{}:{}:{}", short(node), self.id, self.leg),
        }
    }
}

fn short(node: &str) -> &str {
    &node[..node.len().min(16)]
}

/// Station sœur, telle que l'annuaire la voit au moment d'un jugement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sister {
    /// Clé Nostr du NODE (hex).
    pub node: String,
    /// Nom annoncé par sa balise (`station:name`), sinon le début de sa clé.
    pub name: String,
    /// Date de sa dernière balise (30850).
    pub beacon_at: i64,
    /// Son repère : toutes ses intentions notées avant sont publiées. `None` : elle n'en publie pas (ancienne version).
    pub upto: Option<i64>,
}

/// Comment juger la sortie d'un portefeuille partagé qu'aucune intention n'explique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedRule {
    /// ORIGIN : la clé des portefeuilles partagés est publique (64 zéros), n'importe qui peut les signer ; une sortie
    /// inexpliquée n'y apprend rien. Seuls les portefeuilles locaux (HOSTING, NODE) donnent l'alerte.
    PublicKeys,
    /// UPlanet Ẑen : les stations sœurs de l'annuaire et leurs repères.
    Sisters(Vec<Sister>),
}

/// Verdict d'une sortie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Intention trouvée : sa clé ([`Intent::key`]).
    Matched(String),
    /// Inexpliquée : alerte.
    Orphan,
    /// En attente de ces stations sœurs (noms), pas encore à jour.
    Waiting(Vec<String>),
    /// Non jugeable (raison).
    Shared(String),
}

/// Juge une sortie inexpliquée d'un portefeuille partagé, bloc à `at`. Une station sœur vivante à ce moment (balise de moins de
/// 12 h avant le bloc) dont le repère n'atteint pas le bloc est attendue ; une qui ne publie pas d'intentions rend la sortie
/// non jugeable ; si toutes sont à jour, la sortie est inexpliquée. Une station seule dans son UPlanet juge seule.
pub fn judge(at: i64, rule: &SharedRule) -> Verdict {
    match rule {
        SharedRule::PublicKeys => Verdict::Shared("ORIGIN : clé publique, signable par tous".into()),
        SharedRule::Sisters(list) => {
            let concerned: Vec<&Sister> = list.iter().filter(|s| s.beacon_at >= at - ALIVE_BEFORE).collect();
            let lagging: Vec<String> = concerned.iter().filter(|s| s.upto.is_some_and(|u| u < at + AFTER_BLOCK)).map(|s| s.name.clone()).collect();
            if !lagging.is_empty() {
                return Verdict::Waiting(lagging);
            }
            let mute: Vec<String> = concerned.iter().filter(|s| s.upto.is_none()).map(|s| s.name.clone()).collect();
            if mute.is_empty() { Verdict::Orphan } else { Verdict::Shared(format!("station(s) qui ne publient pas leurs intentions : {}", mute.join(", "))) }
        }
    }
}

/// Rapproche des sorties de leurs intentions (fonction pure). Chaque intention sert au plus une fois ; à égalité, la plus
/// proche du bloc, celle de cette station d'abord. Les intentions refusées par la chaîne (`failed`) ne servent jamais. Une
/// sortie sans intention d'un portefeuille `local` est orpheline ; d'un portefeuille partagé, elle est jugée par `rule`.
pub fn match_outs(outs: &[Out], intents: &[Intent], local: &HashSet<String>, rule: &SharedRule) -> Vec<(Out, Verdict)> {
    let mut used: HashSet<String> = HashSet::new();
    let mut sorted = outs.to_vec();
    sorted.sort_by_key(|o| (o.at, o.id.clone()));
    sorted
        .into_iter()
        .map(|o| {
            let best = intents
                .iter()
                .filter(|i| i.state != "failed" && i.from == o.from && i.to == o.to && i.cents == o.cents)
                .filter(|i| i.at >= o.at - BEFORE_BLOCK && i.at <= o.at + AFTER_BLOCK)
                .filter(|i| !used.contains(&i.key()))
                .min_by_key(|i| ((i.at - o.at).abs(), i.station.is_some()));
            let v = match best {
                Some(i) => {
                    used.insert(i.key());
                    Verdict::Matched(i.key())
                }
                None if local.contains(&o.from) => Verdict::Orphan,
                None => judge(o.at, rule),
            };
            (o, v)
        })
        .collect()
}

/// Ce qu'un passage de rapprochement doit savoir.
#[derive(Debug, Clone)]
pub struct Ctx {
    /// Portefeuilles surveillés (ss58).
    pub watched: Vec<String>,
    /// Ceux que seule cette station signe (HOSTING ; le NODE sur ORIGIN).
    pub local: HashSet<String>,
    /// Jugement des portefeuilles partagés.
    pub rule: SharedRule,
    /// Clé du NODE de cette station : ses propres intentions publiées ne comptent pas deux fois.
    pub own_node: Option<String>,
    /// `swarm_id` de l'UPlanet (intentions des stations sœurs de la même UPlanet seulement).
    pub swarm_id: Option<String>,
    /// Date du dernier bloc lu par l'indexeur (`None` : inconnue).
    pub indexer_head: Option<i64>,
}

/// Bilan d'un passage : ce qui a **changé**.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Sorties rapprochées ce passage (dont celles qu'une intention tardive explique).
    pub matched: usize,
    /// Sorties devenues non jugeables.
    pub shared: usize,
    /// Sorties devenues en attente d'une station sœur.
    pub waiting: usize,
    /// Sorties devenues inexpliquées (alerte).
    pub orphans: Vec<Out>,
    /// Sorties qui attendent depuis plus d'un jour des stations muettes (alerte une fois) : `(sortie, stations)`.
    pub silent: Vec<(Out, Vec<String>)>,
    /// Intentions envoyées qu'aucune sortie ne confirme après un jour.
    pub unseen: Vec<Intent>,
    /// Retard de l'indexeur en secondes quand il dépasse [`INDEXER_LATE`] ; `Some(-1)` : dernier bloc inconnu.
    pub indexer_late: Option<i64>,
}

impl Report {
    /// Phrases d'alerte pour le Capitaine (vide si rien d'anormal).
    pub fn alerts(&self, name_of: impl Fn(&str) -> String) -> Vec<String> {
        let mut out: Vec<String> = self
            .orphans
            .iter()
            .map(|o| format!("Rapprochement Ğ1 : virement SANS intention depuis {} : {} Ğ1 vers {} (indexeur {}). Aucune station ne l'a voulu : clé peut-être compromise, examinez-le avec les Capitaines.", name_of(&o.from), cents(o.cents), o.to, o.id))
            .collect();
        out.extend(self.silent.iter().map(|(o, who)| format!("Rapprochement Ğ1 : virement de {} ({} Ğ1 vers {}) encore inexpliqué après un jour : en attente de {} (station muette ou déconnectée).", name_of(&o.from), cents(o.cents), o.to, who.join(", "))));
        out.extend(self.unseen.iter().map(|i| format!("Rapprochement Ğ1 : virement voulu depuis {} ({} Ğ1 vers {}, intention {}) jamais vu sur la chaîne après un jour.", name_of(&i.from), cents(i.cents), i.to, i.id)));
        out
    }

    /// Rien n'a changé ce passage.
    pub fn is_empty(&self) -> bool {
        self.matched + self.shared + self.waiting + self.orphans.len() + self.silent.len() + self.unseen.len() == 0
    }
}

fn cents(c: i64) -> String {
    format!("{},{:02}", c / 100, c % 100)
}

fn tag<'a>(tags: &'a [Vec<String>], name: &str) -> Option<&'a str> {
    tags.iter().find(|t| t.first().map(String::as_str) == Some(name)).and_then(|t| t.get(1)).map(String::as_str)
}

/// Intentions publiées par les stations sœurs `nodes` de l'UPlanet `swarm` (kind 30859 rangés par le crawl), publiées après
/// `since`, sauf celles déjà employées (`used`).
fn sister_intents(c: &rusqlite::Connection, nodes: &HashSet<String>, swarm: &str, since: i64, used: &HashSet<String>) -> rusqlite::Result<Vec<Intent>> {
    let mut out = Vec::new();
    let mut st = c.prepare("SELECT pubkey, d_tag, tags FROM nostr_events WHERE kind = ?1 AND created_at >= ?2 AND d_tag NOT LIKE 'upto:%'")?;
    let rows = st.query_map(rusqlite::params![kind::G1_INTENT, since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?)))?;
    for row in rows {
        let (node, d, tags) = row?;
        let Some(id) = d.filter(|_| nodes.contains(&node)) else { continue };
        let Ok(tags) = serde_json::from_str::<Vec<Vec<String>>>(&tags) else { continue };
        let (Some(from), Some(at), Some(state)) = (tag(&tags, "from"), tag(&tags, "at").and_then(|v| v.parse::<i64>().ok()), tag(&tags, "state")) else { continue };
        if tag(&tags, "swarm_id") != Some(swarm) {
            continue;
        }
        for (leg, t) in tags.iter().filter(|t| t.first().map(String::as_str) == Some("to")).enumerate() {
            let (Some(to), Some(cents)) = (t.get(1), t.get(2).and_then(|v| v.parse::<i64>().ok())) else { continue };
            let i = Intent { id: id.clone(), leg: leg as i64, at, from: from.to_owned(), to: to.clone(), cents, state: state.to_owned(), station: Some(node.clone()) };
            if !used.contains(&i.key()) {
                out.push(i);
            }
        }
    }
    Ok(out)
}

/// Stations sœurs de l'UPlanet `swarm` d'après les balises (30850) et les repères (30859 `upto:`) rangés ici, sauf `own`.
pub fn sisters(c: &rusqlite::Connection, swarm: &str, own: Option<&str>) -> rusqlite::Result<Vec<Sister>> {
    let mut upto: HashMap<String, i64> = HashMap::new();
    let mut st = c.prepare("SELECT pubkey, tags FROM nostr_events WHERE kind = ?1 AND d_tag = ?2")?;
    for row in st.query_map(rusqlite::params![kind::G1_INTENT, format!("{UPTO_PREFIX}{swarm}")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (node, tags) = row?;
        if let Some(u) = serde_json::from_str::<Vec<Vec<String>>>(&tags).ok().and_then(|t| tag(&t, "upto").and_then(|v| v.parse::<i64>().ok())) {
            upto.insert(node, u);
        }
    }
    let mut out = Vec::new();
    let mut st = c.prepare("SELECT pubkey, created_at, tags FROM nostr_events WHERE kind = ?1 AND d_tag = 'economic-health'")?;
    for row in st.query_map([kind::ECONOMIC_HEALTH], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))? {
        let (node, beacon_at, tags) = row?;
        let Ok(tags) = serde_json::from_str::<Vec<Vec<String>>>(&tags) else { continue };
        if tag(&tags, "swarm_id") != Some(swarm) || Some(node.as_str()) == own {
            continue;
        }
        let name = tag(&tags, "station:name").map_or_else(|| short(&node).to_owned(), str::to_owned);
        out.push(Sister { upto: upto.get(&node).copied(), node, name, beacon_at });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Une ligne lue pour examen : la sortie et son verdict précédent (`None` : jamais examinée).
type Examined = (Out, Option<String>);

/// Un passage : examine les sorties nouvelles des portefeuilles surveillés et réexamine celles qui attendaient ; garde les
/// verdicts ; signale les intentions jamais vues. Rejouable : un verdict définitif (`matched`, `orphan`) n'est jamais rejugé.
pub async fn reconcile(db: &Arc<Db>, ctx: &Ctx, at: i64) -> Result<Report, String> {
    let c2 = ctx.clone();
    let (outs, intents, unseen) = db
        .readers()
        .read(move |c| {
            let ctx = c2;
            let since: i64 = rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = 'since'", [SCOPE], |r| r.get::<_, String>(0)))?.and_then(|v| v.parse().ok()).unwrap_or(i64::MAX);
            let mut outs: Vec<Examined> = Vec::new();
            let mut intents = Vec::new();
            let mut unseen = Vec::new();
            let mut st_out = c.prepare(
                "SELECT l.id, l.at, l.from_id, l.to_id, l.cents, r.verdict FROM coop_ledger l LEFT JOIN g1_reconcile r ON r.ledger_id = l.id \
                 WHERE l.from_id = ?1 AND l.to_id IS NOT NULL AND l.at >= ?2 \
                   AND (r.ledger_id IS NULL OR (r.verdict IN ('waiting', 'silent', 'shared') AND l.at >= ?3))",
            )?;
            let mut st_int = c.prepare("SELECT id, leg, at, from_id, to_id, cents, state FROM g1_intents WHERE from_id = ?1 AND ledger_id IS NULL AND state <> 'failed'")?;
            let row_intent = |r: &rusqlite::Row<'_>| Ok(Intent { id: r.get(0)?, leg: r.get(1)?, at: r.get(2)?, from: r.get(3)?, to: r.get(4)?, cents: r.get(5)?, state: r.get(6)?, station: None });
            for w in &ctx.watched {
                for o in st_out.query_map(rusqlite::params![w, since.saturating_sub(AFTER_BLOCK), at - REVIEW_FOR], |r| Ok((Out { id: r.get(0)?, at: r.get(1)?, from: r.get(2)?, to: r.get(3)?, cents: r.get(4)? }, r.get::<_, Option<String>>(5)?)))? {
                    outs.push(o?);
                }
                for i in st_int.query_map([w], row_intent)? {
                    intents.push(i?);
                }
            }
            if let (SharedRule::Sisters(list), Some(swarm)) = (&ctx.rule, ctx.swarm_id.as_deref()) {
                let nodes: HashSet<String> = list.iter().map(|s| s.node.clone()).filter(|n| Some(n.as_str()) != ctx.own_node.as_deref()).collect();
                if !nodes.is_empty() {
                    let used: HashSet<String> = c.prepare("SELECT intent FROM g1_reconcile WHERE verdict = 'matched' AND intent IS NOT NULL")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
                    intents.extend(sister_intents(c, &nodes, swarm, at - REVIEW_FOR - PUBLISHED_FOR, &used)?);
                }
            }
            let mut st_unseen = c.prepare("SELECT id, leg, at, from_id, to_id, cents, state FROM g1_intents WHERE state = 'sent' AND ledger_id IS NULL AND at < ?1")?;
            for i in st_unseen.query_map([at - UNSEEN_AFTER], row_intent)? {
                let i = i?;
                if ctx.watched.contains(&i.from) {
                    unseen.push(i);
                }
            }
            Ok((outs, intents, unseen))
        })
        .await
        .map_err(|e| e.to_string())?;
    let mut report = Report {
        indexer_late: match ctx.indexer_head {
            None => Some(-1),
            Some(h) if at - h > INDEXER_LATE => Some(at - h),
            Some(_) => None,
        },
        ..Report::default()
    };
    let before: HashMap<String, Option<String>> = outs.iter().map(|(o, v)| (o.id.clone(), v.clone())).collect();
    let outs: Vec<Out> = outs.into_iter().map(|(o, _)| o).collect();
    let verdicts = match_outs(&outs, &intents, &ctx.local, &ctx.rule);
    let matched_now: HashSet<String> = verdicts.iter().filter_map(|(_, v)| if let Verdict::Matched(k) = v { Some(k.clone()) } else { None }).collect();
    // Jamais vue : seulement si l'indexeur a lu au-delà de son bloc ; un indexeur en retard ne rend rien « invisible ».
    let unseen: Vec<Intent> = unseen.into_iter().filter(|i| !matched_now.contains(&i.key()) && ctx.indexer_head.is_some_and(|h| h > i.at + AFTER_BLOCK)).collect();
    let mut stmts = Vec::new();
    for (o, v) in &verdicts {
        let old = before.get(&o.id).cloned().flatten();
        let (verdict, intent, note) = match v {
            Verdict::Matched(k) => {
                if let Some(i) = intents.iter().find(|i| &i.key() == k && i.station.is_none()) {
                    stmts.push(Statement { sql: "UPDATE g1_intents SET ledger_id = ?3, state = CASE WHEN state IN ('pending', 'unknown') THEN 'sent' ELSE state END WHERE id = ?1 AND leg = ?2".into(), params: vec![i.id.clone().into(), Value::Integer(i.leg), o.id.clone().into()] });
                }
                report.matched += 1;
                ("matched", Value::Text(k.clone()), Value::Null)
            }
            Verdict::Orphan => {
                report.orphans.push(o.clone());
                ("orphan", Value::Null, Value::Null)
            }
            Verdict::Waiting(who) => {
                let note = Value::Text(format!("en attente de : {}", who.join(", ")));
                if at - o.at > SILENT_AFTER {
                    if old.as_deref() != Some("silent") {
                        report.silent.push((o.clone(), who.clone()));
                    }
                    ("silent", Value::Null, note)
                } else {
                    if old.as_deref() != Some("waiting") {
                        report.waiting += 1;
                    }
                    ("waiting", Value::Null, note)
                }
            }
            Verdict::Shared(why) => {
                if old.as_deref() != Some("shared") {
                    report.shared += 1;
                }
                ("shared", Value::Null, Value::Text(why.clone()))
            }
        };
        stmts.push(Statement {
            sql: "INSERT INTO g1_reconcile(ledger_id, verdict, intent, at, note) VALUES (?1, ?2, ?3, ?4, ?5) \
                  ON CONFLICT(ledger_id) DO UPDATE SET verdict = excluded.verdict, intent = excluded.intent, at = excluded.at, note = excluded.note"
                .into(),
            params: vec![o.id.clone().into(), verdict.to_owned().into(), intent, Value::Integer(at), note],
        });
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

/// Compte des verdicts gardés (pour `doctor` et l'écran du Capitaine).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Counts {
    /// Sorties rapprochées.
    pub matched: i64,
    /// Inexpliquées.
    pub orphan: i64,
    /// En attente d'une station sœur (moins d'un jour).
    pub waiting: i64,
    /// En attente d'une station muette (plus d'un jour).
    pub silent: i64,
    /// Non jugeables.
    pub shared: i64,
    /// Intentions jamais vues sur la chaîne.
    pub unseen: i64,
}

/// Compte des verdicts gardés.
pub fn counts(c: &rusqlite::Connection) -> rusqlite::Result<Counts> {
    let v = |k: &str| c.query_row("SELECT count(*) FROM g1_reconcile WHERE verdict = ?1", [k], |r| r.get::<_, i64>(0));
    let unseen = c.query_row("SELECT count(*) FROM g1_intents WHERE state = 'unseen'", [], |r| r.get::<_, i64>(0))?;
    Ok(Counts { matched: v("matched")?, orphan: v("orphan")?, waiting: v("waiting")?, silent: v("silent")?, shared: v("shared")?, unseen })
}

/// Mouvements qui demandent l'attention du Capitaine (écran *Économie*), les plus récents d'abord : sorties inexpliquées,
/// muettes ou en attente, puis intentions jamais vues. Ni ce qui est rapproché, ni ce qui n'est pas jugeable.
pub fn unexplained(c: &rusqlite::Connection, limit: i64) -> rusqlite::Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    let mut st = c.prepare(
        "SELECT l.id, l.at, l.from_id, l.to_id, l.cents, r.verdict, r.note FROM g1_reconcile r JOIN coop_ledger l ON l.id = r.ledger_id \
         WHERE r.verdict IN ('orphan', 'silent', 'waiting') ORDER BY l.at DESC LIMIT ?1",
    )?;
    for row in st.query_map([limit], |r| {
        Ok(serde_json::json!({ "kind": "out", "id": r.get::<_, String>(0)?, "at": r.get::<_, i64>(1)?, "from": r.get::<_, String>(2)?, "to": r.get::<_, String>(3)?, "g1_cents": r.get::<_, i64>(4)?, "verdict": r.get::<_, String>(5)?, "note": r.get::<_, Option<String>>(6)? }))
    })? {
        out.push(row?);
    }
    let mut st = c.prepare("SELECT id, at, from_id, to_id, cents, memo FROM g1_intents WHERE state = 'unseen' ORDER BY at DESC LIMIT ?1")?;
    for row in st.query_map([limit], |r| {
        Ok(serde_json::json!({ "kind": "intent", "id": r.get::<_, String>(0)?, "at": r.get::<_, i64>(1)?, "from": r.get::<_, String>(2)?, "to": r.get::<_, String>(3)?, "g1_cents": r.get::<_, i64>(4)?, "verdict": "unseen", "note": r.get::<_, Option<String>>(5)? }))
    })? {
        out.push(row?);
    }
    Ok(out)
}

/// Ligne d'intention à publier aux stations sœurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// Identifiant de l'intention.
    pub id: String,
    /// Secondes Unix, avant la signature.
    pub at: i64,
    /// Émetteur (ss58).
    pub from: String,
    /// Destinataire (ss58).
    pub to: String,
    /// Centimes de Ğ1.
    pub cents: i64,
    /// État de l'intention.
    pub state: String,
    /// Mémo du virement.
    pub memo: Option<String>,
    /// Hash du bloc (hex), une fois envoyé.
    pub block: Option<String>,
}

/// Événement kind 30859 d'une intention (toutes ses lignes, dans l'ordre) : `d` = id, `swarm_id`, `from`, `at`, `state`, un
/// `to` par destinataire, mémo et bloc s'ils sont connus ; expire après 30 jours (NIP-40).
pub fn intent_event(swarm: &str, legs: &[Pending], node_secret: &[u8; 32], created_at: i64) -> Result<Event, String> {
    let first = legs.first().ok_or("intention vide")?;
    let mut tags = vec![
        vec!["d".to_owned(), first.id.clone()],
        vec!["swarm_id".into(), swarm.to_owned()],
        vec!["from".into(), first.from.clone()],
        vec!["at".into(), first.at.to_string()],
        vec!["state".into(), first.state.clone()],
        vec!["expiration".into(), (first.at + PUBLISHED_FOR).to_string()],
    ];
    tags.extend(legs.iter().map(|l| vec!["to".to_owned(), l.to.clone(), l.cents.to_string()]));
    if let Some(m) = &first.memo {
        tags.push(vec!["memo".into(), m.chars().take(140).collect()]);
    }
    if let Some(b) = &first.block {
        tags.push(vec!["block".into(), b.clone()]);
    }
    let created_at = u64::try_from(created_at.max(first.at)).map_err(|e| e.to_string())?;
    LocalNode::new(node_secret, Purpose::Ledger(swarm)).publish(UnsignedEvent { created_at, kind: kind::G1_INTENT, tags, content: String::new() })
}

/// Repère d'une station (kind 30859, `d` = `upto:<swarm_id>`) : toutes ses intentions notées avant `upto` sont publiées.
pub fn upto_event(swarm: &str, upto: i64, node_secret: &[u8; 32], created_at: i64) -> Result<Event, String> {
    let tags = vec![vec!["d".to_owned(), format!("{UPTO_PREFIX}{swarm}")], vec!["swarm_id".into(), swarm.to_owned()], vec!["upto".into(), upto.to_string()]];
    let created_at = u64::try_from(created_at).map_err(|e| e.to_string())?;
    LocalNode::new(node_secret, Purpose::Ledger(swarm)).publish(UnsignedEvent { created_at, kind: kind::G1_INTENT, tags, content: String::new() })
}

/// Publie les intentions de cette station sur les portefeuilles partagés `shared` (pas encore publiées, ou dont l'état a
/// changé), puis son repère : tout ce qui a été noté avant est publié. Une publication refusée retient le repère avant
/// l'intention qui manque : les stations sœurs attendent au lieu de conclure. Rend `(intentions publiées, repère)`.
pub async fn publish_intents(db: &Arc<Db>, swarm: &str, shared: &[String], node_secret: &[u8; 32], publish: &crate::register::PublishFn, at: i64) -> Result<(usize, i64), String> {
    let list = shared.to_vec();
    let rows: Vec<Pending> = db
        .readers()
        .read(move |c| {
            let since: i64 = rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = 'since'", [SCOPE], |r| r.get::<_, String>(0)))?.and_then(|v| v.parse().ok()).unwrap_or(i64::MAX);
            let mut st = c.prepare("SELECT id, at, from_id, to_id, cents, state, memo, block FROM g1_intents WHERE from_id = ?1 AND at >= ?2 AND state <> 'failed' AND (published IS NULL OR published <> state) ORDER BY id, leg")?;
            let mut out = Vec::new();
            for w in &list {
                for r in st.query_map(rusqlite::params![w, since], |r| Ok(Pending { id: r.get(0)?, at: r.get(1)?, from: r.get(2)?, to: r.get(3)?, cents: r.get(4)?, state: r.get(5)?, memo: r.get(6)?, block: r.get(7)? }))? {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())?;
    let mut groups: BTreeMap<String, Vec<Pending>> = BTreeMap::new();
    for r in rows {
        groups.entry(r.id.clone()).or_default().push(r);
    }
    // Marge : une intention notée juste avant ce passage peut ne pas être encore écrite.
    let mut upto = at - 60;
    let (mut done, mut stmts, mut errors) = (0usize, Vec::new(), Vec::new());
    for (id, legs) in groups {
        let first_at = legs.first().map_or(at, |l| l.at);
        let state = legs.first().map(|l| l.state.clone()).unwrap_or_default();
        let sent = match intent_event(swarm, &legs, node_secret, at) {
            Ok(event) => publish(event).await,
            Err(e) => Err(e),
        };
        match sent {
            Ok(()) => {
                done += 1;
                stmts.push(Statement { sql: "UPDATE g1_intents SET published = state WHERE id = ?1 AND state = ?2".into(), params: vec![id.into(), state.into()] });
            }
            Err(e) => {
                upto = upto.min(first_at - 1);
                errors.push(format!("{id} : {e}"));
            }
        }
    }
    if !stmts.is_empty() {
        db.writer().batch(stmts).await.map_err(|e| e.to_string())?;
    }
    publish(upto_event(swarm, upto, node_secret, at)?).await.map_err(|e| format!("repère des intentions non publié : {e}"))?;
    if !errors.is_empty() {
        return Err(format!("{} intention(s) non publiée(s), les stations sœurs attendront : {}", errors.len(), errors.join(" ; ")));
    }
    Ok((done, upto))
}

/// Clés NODE des stations sœurs, lues par le crawl pour rapatrier leurs intentions ; tenue à jour par la constellation.
pub type SisterNodes = Arc<std::sync::RwLock<Vec<String>>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn out(id: &str, at: i64, from: &str, to: &str, cents: i64) -> Out {
        Out { id: id.into(), at, from: from.into(), to: to.into(), cents }
    }

    fn intent(id: &str, at: i64, from: &str, to: &str, cents: i64, state: &str) -> Intent {
        Intent { id: id.into(), leg: 0, at, from: from.into(), to: to.into(), cents, state: state.into(), station: None }
    }

    fn sister(name: &str, beacon_at: i64, upto: Option<i64>) -> Sister {
        Sister { node: format!("{name:0>64}"), name: name.into(), beacon_at, upto }
    }

    /// Les NODE des stations sœurs sont des clés du maillage pour le crawl : leurs intentions (30859) doivent être demandées,
    /// et chaque kind demandé à une clé du maillage doit être lisible sans authentification par le relai d'en face (sinon il
    /// refuse le lot entier). Trouvé au laboratoire : sans 30859 dans `mesh_kinds`, aucune intention ne voyageait.
    #[test]
    fn sister_intentions_travel_with_the_crawl() {
        let crawl = astro_sync::CrawlConfig::default();
        let relay = astro_relay::policy::Policy::default();
        // Une station sœur peut aussi être une amie (cercle N¹) : son lot prend alors `kinds`.
        assert!(crawl.mesh_kinds.contains(&kind::G1_INTENT) && crawl.public_kinds.contains(&kind::G1_INTENT) && crawl.kinds.contains(&kind::G1_INTENT));
        for k in &crawl.mesh_kinds {
            assert!(relay.public_kinds.contains(k), "kind {k} demandé au maillage mais fermé par le relai");
        }
        for k in &crawl.public_kinds {
            assert!(relay.public_kinds.contains(k), "kind {k} cru public par le crawl mais fermé par le relai");
        }
    }

    #[test]
    fn outs_find_their_intentions() {
        let local: HashSet<String> = ["H".to_owned()].into();
        let outs = [out("o1", 1000, "H", "X", 500), out("o2", 1000, "H", "X", 501), out("o3", 1000, "T", "X", 500), out("o4", 9000, "H", "X", 500)];
        let intents = [intent("i1", 990, "H", "X", 500, "sent"), intent("i2", 980, "T", "Y", 500, "sent")];
        let v = match_outs(&outs, &intents, &local, &SharedRule::PublicKeys);
        assert_eq!(v[0].1, Verdict::Matched("i1:0".into()));
        assert_eq!(v[1].1, Verdict::Orphan, "montant différent");
        assert!(matches!(v[2].1, Verdict::Shared(_)), "portefeuille partagé d'ORIGIN : clé publique");
        assert_eq!(v[3].1, Verdict::Orphan, "même virement rejoué plus tard : l'intention a déjà servi");
    }

    #[test]
    fn the_time_window_and_failed_intentions() {
        let local: HashSet<String> = ["H".to_owned()].into();
        let r = SharedRule::PublicKeys;
        let late = [intent("i", 1000 + AFTER_BLOCK + 1, "H", "X", 5, "sent")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &late, &local, &r)[0].1, Verdict::Orphan, "intention notée après le bloc");
        let old = [intent("i", 1000 - BEFORE_BLOCK - 1, "H", "X", 5, "sent")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &old, &local, &r)[0].1, Verdict::Orphan, "intention trop ancienne");
        let failed = [intent("i", 990, "H", "X", 5, "failed")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &failed, &local, &r)[0].1, Verdict::Orphan, "refusée par la chaîne : ne justifie rien");
        let unknown = [intent("i", 990, "H", "X", 5, "unknown")];
        assert_eq!(match_outs(&[out("o", 1000, "H", "X", 5)], &unknown, &local, &r)[0].1, Verdict::Matched("i:0".into()), "issue inconnue, confirmée par la chaîne");
    }

    #[test]
    fn two_identical_transfers_need_two_intentions_and_the_closest_wins() {
        let local: HashSet<String> = ["H".to_owned()].into();
        let r = SharedRule::PublicKeys;
        let outs = [out("o1", 1000, "H", "X", 5), out("o2", 1100, "H", "X", 5)];
        let intents = [intent("a", 995, "H", "X", 5, "sent"), intent("b", 1090, "H", "X", 5, "sent")];
        let v = match_outs(&outs, &intents, &local, &r);
        assert_eq!((v[0].1.clone(), v[1].1.clone()), (Verdict::Matched("a:0".into()), Verdict::Matched("b:0".into())));
        let v = match_outs(&outs, &intents[..1], &local, &r);
        assert_eq!(v[1].1, Verdict::Orphan, "doublon : une seule intention pour deux sorties");
    }

    #[test]
    fn a_shared_out_is_judged_by_the_sisters() {
        let t = 100_000;
        // Seule dans son UPlanet : elle juge seule.
        assert_eq!(judge(t, &SharedRule::Sisters(vec![])), Verdict::Orphan);
        // Toutes à jour : inexpliquée.
        assert_eq!(judge(t, &SharedRule::Sisters(vec![sister("b", t - 60, Some(t + AFTER_BLOCK))])), Verdict::Orphan);
        // Une station pas encore à jour : on l'attend, nommée.
        assert_eq!(judge(t, &SharedRule::Sisters(vec![sister("b", t - 60, Some(t + AFTER_BLOCK)), sister("c", t - 60, Some(t - 5))])), Verdict::Waiting(vec!["c".into()]));
        // Une station qui ne publie pas ses intentions : non jugeable, sans alerte.
        assert!(matches!(judge(t, &SharedRule::Sisters(vec![sister("old", t - 60, None)])), Verdict::Shared(w) if w.contains("old")));
        // Une station déjà muette 12 h avant le virement n'est pas attendue.
        assert_eq!(judge(t, &SharedRule::Sisters(vec![sister("gone", t - ALIVE_BEFORE - 1, Some(0))])), Verdict::Orphan);
        // Une sortie expliquée par une station sœur.
        let mut i = intent("x", t - 5, "T", "X", 7, "sent");
        i.station = Some("b".repeat(64));
        let v = match_outs(&[out("o", t, "T", "X", 7)], &[i], &HashSet::new(), &SharedRule::Sisters(vec![]));
        assert_eq!(v[0].1, Verdict::Matched(format!("{}:x:0", "b".repeat(16))));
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

    fn ctx(watched: &[String], local: &[String], rule: SharedRule, head: Option<i64>) -> Ctx {
        Ctx { watched: watched.to_vec(), local: local.iter().cloned().collect(), rule, own_node: None, swarm_id: Some("g1SWARM".into()), indexer_head: head }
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
        let c = ctx(&[h.ss58()], &[h.ss58()], SharedRule::PublicKeys, Some(t));
        let r = reconcile(&db, &c, t + 10).await.unwrap();
        assert_eq!((r.matched, r.orphans.len(), r.shared), (1, 1, 0));
        assert_eq!(r.orphans[0].cents, 777);
        assert!(r.alerts(|a| a[..4].to_owned())[0].contains("SANS intention"));
        // Rejoué : rien de nouveau.
        let r = reconcile(&db, &c, t + 20).await.unwrap();
        assert!(r.is_empty());
        let n = db.readers().read(|c| Ok(counts(c)?)).await.unwrap();
        assert_eq!((n.matched, n.orphan, n.shared, n.unseen), (1, 1, 0, 0));
        let (state, block): (String, String) = db.readers().read(move |c| Ok(c.query_row("SELECT state, block FROM g1_intents WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))?)).await.unwrap();
        assert_eq!((state.as_str(), block.as_str()), ("sent", hex::encode([3u8; 32]).as_str()));
    }

    #[tokio::test]
    async fn a_sent_intention_never_seen_is_reported_once_unless_the_indexer_is_late() {
        let (_d, db) = db().await;
        let log = DbIntents::new(db.clone()).await;
        let (h, x) = (Account([7; 32]), Account([8; 32]));
        let id = log.before(&h, &[(x, Amount(5))], None).await.unwrap();
        log.after(&id, Ok(&TxOutcome { block_hash: [1; 32], transferred: Amount(5) })).await;
        let later = now() + UNSEEN_AFTER + 10;
        // Indexeur arrêté avant le virement : rien n'est déclaré invisible, le retard est dit.
        let late = reconcile(&db, &ctx(&[h.ss58()], &[h.ss58()], SharedRule::PublicKeys, Some(now() - 3600)), later).await.unwrap();
        assert!(late.unseen.is_empty());
        assert!(late.indexer_late.is_some_and(|s| s > INDEXER_LATE));
        assert_eq!(reconcile(&db, &ctx(&[h.ss58()], &[h.ss58()], SharedRule::PublicKeys, None), later).await.unwrap().indexer_late, Some(-1), "dernier bloc inconnu");
        let fresh = ctx(&[h.ss58()], &[h.ss58()], SharedRule::PublicKeys, Some(later));
        let r = reconcile(&db, &fresh, later).await.unwrap();
        assert_eq!(r.unseen.len(), 1);
        assert!(r.alerts(|a| a.to_owned())[0].contains("jamais vu"));
        assert!(reconcile(&db, &fresh, later + 1).await.unwrap().unseen.is_empty(), "signalée une fois");
        // Une intention d'un portefeuille non surveillé (MULTIPASS d'un membre) n'est jamais signalée.
        let m = Account([9; 32]);
        let id = log.before(&m, &[(x, Amount(5))], None).await.unwrap();
        log.after(&id, Ok(&TxOutcome { block_hash: [1; 32], transferred: Amount(5) })).await;
        assert!(reconcile(&db, &fresh, later).await.unwrap().unseen.is_empty());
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

    /// P0.5 : le journal des intentions est le seul passage des virements ; c'est là que l'interface cryptographique juge
    /// qui les demande. Un agent IA n'en obtient aucun (rien n'est noté, le pool ne signe pas) ; un compte web est inscrit
    /// comme demandeur de son virement.
    #[tokio::test]
    async fn the_intent_journal_asks_keyops_who_is_paying() {
        use astro_core::keyops::{Caller, Channel, scope};
        let (_d, db) = db().await;
        let log = DbIntents::new(db.clone()).await;
        let (from, to) = (Account([7; 32]), Account([8; 32]));
        let agent = scope(Caller::for_account(Channel::Agent, &"ab".repeat(32)), log.before(&from, &[(to, Amount(5))], None)).await;
        assert!(agent.unwrap_err().contains("un agent IA ne fait jamais de virement"));
        let n: i64 = db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM g1_intents", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(n, 0, "refusé avant d'être noté : le pool ne signera pas");
        let id = scope(Caller::for_account(Channel::Web, &"cd".repeat(32)), log.before(&from, &[(to, Amount(5))], None)).await.unwrap();
        let caller: String = db.readers().read(move |c| Ok(c.query_row("SELECT caller FROM g1_intents WHERE id = ?1", [&id], |r| r.get(0))?)).await.unwrap();
        assert_eq!(caller, "web:cdcdcdcd");
        let station = log.before(&from, &[(to, Amount(5))], None).await.unwrap();
        let caller: String = db.readers().read(move |c| Ok(c.query_row("SELECT caller FROM g1_intents WHERE id = ?1", [&station], |r| r.get(0))?)).await.unwrap();
        assert_eq!(caller, "station", "une tâche de fond : la station");
    }

    /// Publication capturée (aucun relai) : les événements signés, ou un refus.
    fn capture(refuse: bool) -> (crate::register::PublishFn, Arc<std::sync::Mutex<Vec<Event>>>) {
        let seen: Arc<std::sync::Mutex<Vec<Event>>> = Arc::default();
        let s = seen.clone();
        let f: crate::register::PublishFn = Arc::new(move |e: Event| {
            let s = s.clone();
            Box::pin(async move {
                if refuse && e.tag_value("d").is_some_and(|d| !d.starts_with(UPTO_PREFIX)) {
                    return Err("relai injoignable".to_owned());
                }
                s.lock().unwrap().push(e);
                Ok(())
            })
        });
        (f, seen)
    }

    async fn store(db: &Db, e: Event) {
        astro_sync::ingest_event(db.writer(), e, "crawl").await.unwrap();
    }

    fn beacon(secret: &[u8; 32], name: &str, swarm: &str, at: i64) -> Event {
        let tags = vec![vec!["d".to_owned(), "economic-health".into()], vec!["swarm_id".into(), swarm.into()], vec!["station:name".into(), name.into()]];
        UnsignedEvent { created_at: u64::try_from(at).unwrap(), kind: kind::ECONOMIC_HEALTH, tags, content: String::new() }.sign(secret).unwrap()
    }

    #[tokio::test]
    async fn intentions_are_published_once_with_a_mark_and_a_refusal_holds_the_mark_back() {
        let (_d, db) = db().await;
        let log = DbIntents::new(db.clone()).await;
        let (t, x) = (Account([4; 32]), Account([8; 32]));
        let id = log.before(&t, &[(x, Amount(5)), (Account([9; 32]), Amount(6))], Some("UPLANET:EXPENSE")).await.unwrap();
        log.after(&id, Ok(&TxOutcome { block_hash: [1; 32], transferred: Amount(11) })).await;
        let at = now() + 120;
        // Refus du relai : le repère reste avant l'intention, qui sera republiée.
        let (refuse, seen) = capture(true);
        assert!(publish_intents(&db, "g1SWARM", &[t.ss58()], &[5; 32], &refuse, at).await.is_err());
        let mark = seen.lock().unwrap().pop().unwrap();
        assert!(mark.tag_value("upto").unwrap().parse::<i64>().unwrap() < at - 120, "repère retenu");
        let (ok, seen) = capture(false);
        assert_eq!(publish_intents(&db, "g1SWARM", &[t.ss58()], &[5; 32], &ok, at).await.unwrap(), (1, at - 60));
        let events = seen.lock().unwrap().clone();
        assert_eq!(events.len(), 2, "l'intention puis le repère");
        let tos: Vec<&Vec<String>> = events[0].tags.iter().filter(|t| t[0] == "to").collect();
        assert_eq!((tos.len(), events[0].tag_value("state"), events[0].tag_value("swarm_id")), (2, Some("sent"), Some("g1SWARM")));
        assert_eq!(events[1].tag_value("d"), Some("upto:g1SWARM"));
        // Déjà publiée : seul le repère avance.
        let (ok, seen) = capture(false);
        assert_eq!(publish_intents(&db, "g1SWARM", &[t.ss58()], &[5; 32], &ok, at + 900).await.unwrap().0, 0);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_sister_out_waits_for_her_then_her_late_intention_explains_it() {
        let (_d, db) = db().await;
        DbIntents::new(db.clone()).await;
        let (treasury, x) = (Account([4; 32]).ss58(), Account([8; 32]).ss58());
        let (b, c) = ([0xbb; 32], [0xcc; 32]);
        let t = now() + 60;
        store(&db, beacon(&b, "b", "g1SWARM", t - 60)).await;
        store(&db, beacon(&c, "c", "g1SWARM", t - 60)).await;
        store(&db, upto_event("g1SWARM", t - 3600, &b, t - 3600).unwrap()).await; // b : en retard
        store(&db, upto_event("g1SWARM", t + 3600, &c, t).unwrap()).await; // c : à jour
        ledger(&db, "o1", t, &treasury, &x, 300).await;
        ledger(&db, "o2", t, &treasury, &x, 400).await;
        let rule = |db: &Arc<Db>| {
            let db = db.clone();
            async move { db.readers().read(|c| Ok(sisters(c, "g1SWARM", None)?)).await.unwrap() }
        };
        let r = reconcile(&db, &ctx(std::slice::from_ref(&treasury), &[], SharedRule::Sisters(rule(&db).await), Some(t)), t + 10).await.unwrap();
        assert_eq!((r.waiting, r.orphans.len()), (2, 0), "b n'a pas encore tout publié : on l'attend");
        let list = db.readers().read(|c| Ok(unexplained(c, 10)?)).await.unwrap();
        assert!(list.iter().all(|v| v["verdict"] == "waiting" && v["note"].as_str().is_some_and(|n| n.contains('b'))));
        // b revient : elle publie son intention pour o1 et son repère ; o2 n'est voulue par personne.
        let legs = [Pending { id: "i1".into(), at: t - 5, from: treasury.clone(), to: x.clone(), cents: 300, state: "sent".into(), memo: None, block: None }];
        store(&db, intent_event("g1SWARM", &legs, &b, t + 100).unwrap()).await;
        store(&db, upto_event("g1SWARM", t + 3600, &b, t + 200).unwrap()).await;
        let r = reconcile(&db, &ctx(std::slice::from_ref(&treasury), &[], SharedRule::Sisters(rule(&db).await), Some(t + 3600)), t + 3700).await.unwrap();
        assert_eq!(r.matched, 1, "intention tardive : réexaminée et rapprochée");
        assert_eq!(r.orphans.len(), 1, "toutes à jour, personne ne l'a voulue");
        assert!(r.alerts(|a| a.to_owned())[0].contains("Aucune station"));
        let n = db.readers().read(|c| Ok(counts(c)?)).await.unwrap();
        assert_eq!((n.matched, n.orphan, n.waiting), (1, 1, 0));
        // Une intention ne sert qu'une fois, même relue.
        ledger(&db, "o3", t + 1, &treasury, &x, 300).await;
        let r = reconcile(&db, &ctx(std::slice::from_ref(&treasury), &[], SharedRule::Sisters(rule(&db).await), Some(t + 3600)), t + 3800).await.unwrap();
        assert_eq!(r.orphans.len(), 1);
    }

    #[tokio::test]
    async fn a_sister_silent_for_a_day_is_reported_once() {
        let (_d, db) = db().await;
        DbIntents::new(db.clone()).await;
        let (treasury, x) = (Account([4; 32]).ss58(), Account([8; 32]).ss58());
        let b = [0xbb; 32];
        let t = now() + 60;
        store(&db, beacon(&b, "b", "g1SWARM", t - 60)).await;
        store(&db, upto_event("g1SWARM", t - 3600, &b, t - 3600).unwrap()).await;
        ledger(&db, "o1", t, &treasury, &x, 300).await;
        let list = db.readers().read(|c| Ok(sisters(c, "g1SWARM", None)?)).await.unwrap();
        let c = ctx(std::slice::from_ref(&treasury), &[], SharedRule::Sisters(list), Some(t + SILENT_AFTER));
        let r = reconcile(&db, &c, t + SILENT_AFTER + 10).await.unwrap();
        assert_eq!(r.silent.len(), 1);
        assert!(r.alerts(|a| a.to_owned())[0].contains("muette"));
        assert!(reconcile(&db, &c, t + SILENT_AFTER + 20).await.unwrap().silent.is_empty(), "dite une fois");
        let n = db.readers().read(|c| Ok(counts(c)?)).await.unwrap();
        assert_eq!(n.silent, 1);
    }

    #[tokio::test]
    async fn sisters_of_another_uplanet_and_this_station_are_ignored() {
        let (_d, db) = db().await;
        store(&db, beacon(&[0xbb; 32], "b", "g1SWARM", 1_800_000_000)).await;
        store(&db, beacon(&[0xcc; 32], "autre", "g1OTHER", 1_800_000_000)).await;
        let own = astro_nostr_proto::pubkey_of(&[0xdd; 32]).unwrap();
        store(&db, beacon(&[0xdd; 32], "moi", "g1SWARM", 1_800_000_000)).await;
        let list = db.readers().read(move |c| Ok(sisters(c, "g1SWARM", Some(&own))?)).await.unwrap();
        assert_eq!(list.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["b"]);
        assert_eq!(list[0].upto, None, "pas de repère : ancienne version");
    }
}
