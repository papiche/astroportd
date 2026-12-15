//! Interface cryptographique commune (P0.5, `docs/design/KEYOPS.md`, COFFRE_STATION.md § 14.4). Le code applicatif ne lit
//! pas les secrets : il **demande** une opération, et la demande est jugée sur quatre points à la fois :
//!
//! - **qui** la fait : le canal et le compte de l'appelant ([`astro_core::keyops::current`]) — une tâche de la station, une
//!   requête web, WebDAV, BRO, un agent IA, un plugin, la ligne de commande ;
//! - **quoi** : signer tel kind, déchiffrer, virer ou promettre des Ğ1 ; une signature ne sert qu'à **son but** (balise,
//!   registre d'un plan, profil, page web…), jamais à des octets libres ([`LocalNode`], [`Member`]) ;
//! - **pour quel compte et quelle UPlanet** : la clé visée, et le plan servi par ce processus ([`astro_core::keyops::plane`]) ;
//!   le registre NODE d'un plan ne signe que pour ce plan ;
//! - **dans quelles limites** : débit par minute et montant engagé sur 24 h, comptés **en SQL** dans une seule transaction
//!   avec la note au journal (`keyops_log`) — deux demandes simultanées ne passent pas toutes deux sous la limite.
//!
//! Tout se juge sur la station seule, sans réseau, sans TPM ni gardien : une station isolée (île) autorise ses promesses et
//! leur règlement comme d'habitude. Aujourd'hui l'interface s'exécute dans le processus ; en P1.4 elle passera derrière
//! `astro-keyd`. Les lectures directes de secrets qui restent sont recensées par `tests/keyops_census.rs`.

use astro_core::keyops::{Caller, Decision, KeyRef, Op, current, plane, policy};
use astro_db::{Db, DbError};
use astro_nostr_proto::{Event, UnsignedEvent, kind};
use rusqlite::params;

/// Durée de conservation du journal.
pub const KEEP_SECS: i64 = 30 * 86_400;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn target(op: &Op) -> Option<String> {
    let key = |k: &KeyRef| match k {
        KeyRef::Node => "NODE".to_owned(),
        KeyRef::Account(a) | KeyRef::Wallet(a) => a.clone(),
    };
    match op {
        Op::SignNostr { key: k, .. } | Op::Decrypt { key: k } => Some(key(k)),
        Op::G1Transfer { from, .. } | Op::G1Promise { from, .. } => Some(from.clone()),
        Op::OpenUcloud { account } => Some(account.clone()),
    }
}

/// Demande l'opération `op` au nom de l'appelant en cours. `Ok` : permise et notée ; `Err` : refusée (la raison est notée
/// aussi), ou journal impossible à écrire — sans trace, pas d'opération.
pub async fn authorize(db: &Db, op: &Op) -> Result<(), String> {
    authorize_as(db, &current(), op, now()).await
}

/// [`authorize`] pour un appelant et une heure donnés (tests).
pub async fn authorize_as(db: &Db, caller: &Caller, op: &Op, at: i64) -> Result<(), String> {
    let decision = policy(caller, op);
    let (channel, account, name, target, plane) = (caller.channel.as_str(), caller.account.clone(), op.name(), target(op), plane());
    let amount = match op {
        Op::G1Transfer { cents, .. } | Op::G1Promise { cents, .. } => Some(i64::try_from(*cents).unwrap_or(i64::MAX)),
        _ => None,
    };
    let verdict = db
        .writer()
        .transaction(move |tx| -> Result<Result<(), String>, DbError> {
            let refusal = match decision {
                Decision::Deny(why) => Some(why.to_owned()),
                Decision::Allow { per_minute, per_day_cents } => {
                    let mut why = None;
                    if let Some(limit) = per_minute {
                        let recent: i64 = tx.query_row(
                            "SELECT count(*) FROM keyops_log WHERE op = ?1 AND channel = ?2 AND account IS ?3 AND at > ?4 AND allowed = 1",
                            params![name, channel, account, at - 60],
                            |r| r.get(0),
                        )?;
                        if recent >= i64::from(limit) {
                            why = Some(format!("débit dépassé : {limit} par minute pour {channel}"));
                        }
                    }
                    if let (None, Some(cap), Some(cents)) = (&why, per_day_cents, amount) {
                        // Virements et promesses comptent ensemble : une île ne contourne pas le plafond.
                        let engaged: i64 = tx.query_row(
                            "SELECT coalesce(sum(amount), 0) FROM keyops_log WHERE op IN ('g1_transfer', 'g1_promise') AND channel = ?1 AND account IS ?2 AND at > ?3 AND allowed = 1",
                            params![channel, account, at - 86_400],
                            |r| r.get(0),
                        )?;
                        let cap = i64::try_from(cap).unwrap_or(i64::MAX);
                        if engaged.saturating_add(cents) > cap {
                            why = Some(format!("plafond atteint : {},{:02} Ğ1 par 24 h depuis {channel} (déjà {},{:02} Ğ1)", cap / 100, cap % 100, engaged / 100, engaged % 100));
                        }
                    }
                    why
                }
            };
            tx.execute(
                "INSERT INTO keyops_log(at, channel, account, plane, op, target, amount, allowed, reason) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![at, channel, account, plane, name, target, amount, i64::from(refusal.is_none()), refusal],
            )?;
            tx.execute("DELETE FROM keyops_log WHERE at < ?1", params![at - KEEP_SECS])?;
            Ok(refusal.map_or(Ok(()), Err))
        })
        .await
        .map_err(|e| format!("journal des clés : {e}"))?;
    verdict.map_err(|why| format!("opération refusée ({name}, demandée par {}) : {why}", caller.label()))
}

/// Opérations refusées depuis `since` (pour `doctor` et l'écran du Capitaine) : (heure, appelant, opération, raison).
pub fn refusals(c: &rusqlite::Connection, since: i64) -> rusqlite::Result<Vec<(i64, String, String, String)>> {
    let mut st = c.prepare("SELECT at, channel || coalesce(':' || substr(account, 1, 8), ''), op, coalesce(reason, '') FROM keyops_log WHERE allowed = 0 AND at >= ?1 ORDER BY at DESC LIMIT 50")?;
    st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect()
}

/// Jugement d'une signature selon l'appelant en cours (sans journal : une signature est fréquente et ne déplace pas d'argent ;
/// un refus revient à l'appelant).
fn judge_signature(key: KeyRef, kind: u32) -> Result<(), String> {
    let caller = current();
    match policy(&caller, &Op::SignNostr { key, kind }) {
        Decision::Deny(why) => Err(format!("signature refusée (kind {kind}, demandée par {}) : {why}", caller.label())),
        Decision::Allow { .. } => Ok(()),
    }
}

/// But d'une signature du NODE : chaque appelant est limité au type de publication qui le concerne.
#[derive(Clone, Copy)]
pub(crate) enum Purpose<'a> {
    /// Balise de santé économique de la station.
    Beacon,
    /// Registre des intentions Ğ1 de ce plan (`swarm_id`).
    Ledger(&'a str),
}

/// Publication signée par une clé de la station, pour un but donné.
pub(crate) trait KeyOps {
    fn publish(&self, event: UnsignedEvent) -> Result<Event, String>;
}

/// Clé NODE, tenue par le processus en P0.
pub(crate) struct LocalNode<'a> {
    secret: &'a [u8; 32],
    purpose: Purpose<'a>,
}

impl<'a> LocalNode<'a> {
    pub(crate) fn new(secret: &'a [u8; 32], purpose: Purpose<'a>) -> Self {
        Self { secret, purpose }
    }
}

impl KeyOps for LocalNode<'_> {
    fn publish(&self, event: UnsignedEvent) -> Result<Event, String> {
        let allowed = match self.purpose {
            Purpose::Beacon => event.kind == kind::ECONOMIC_HEALTH,
            Purpose::Ledger(plan) => {
                let mut plans = event.tags.iter().filter(|t| t.first().is_some_and(|k| k == "swarm_id"));
                event.kind == kind::G1_INTENT && event.content.is_empty() && !plan.is_empty()
                    // Le registre d'un processus ne parle que de la UPlanet qu'il sert.
                    && plane().is_none_or(|p| p == plan)
                    && plans.next().and_then(|t| t.get(1)).is_some_and(|p| p == plan)
                    && plans.next().is_none()
            }
        };
        if !allowed {
            return Err("signature NODE refusée pour cette opération ou ce plan".into());
        }
        judge_signature(KeyRef::Node, event.kind)?;
        event.sign(self.secret).map_err(|e| e.to_string())
    }
}

/// But d'une signature MULTIPASS faite par la station pour son membre.
pub(crate) enum MemberUse<'a> {
    /// Publication demandée par le membre depuis l'interface web (ni argent, ni messages privés, ni événements de station).
    Web,
    /// Son profil (kind 0).
    Profile,
    /// Son document DID, rattaché à la station `home` (restauration).
    RestoreHome(&'a str),
}

/// Clé d'un compte hébergé : l'appelant fournit l'identité publique et le but.
pub(crate) struct Member<'a> {
    pub(crate) source: &'a dyn astro_crypto::KeySource,
    pub(crate) owner: &'a str,
    pub(crate) purpose: MemberUse<'a>,
}

impl KeyOps for Member<'_> {
    fn publish(&self, event: UnsignedEvent) -> Result<Event, String> {
        let allowed = match &self.purpose {
            MemberUse::Web => {
                let payment = event.kind == 7 && event.content.strip_prefix('+').is_some_and(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit));
                !matches!(event.kind, 30_800 | 30_852 | 1059 | 13 | kind::G1_INTENT | kind::ECONOMIC_HEALTH) && !payment
            }
            MemberUse::Profile => event.kind == kind::METADATA,
            MemberUse::RestoreHome(home) => {
                let mut homes = event.tags.iter().filter(|t| t.first().is_some_and(|k| k == "home_station"));
                event.kind == kind::DID && !home.is_empty()
                    && homes.next().and_then(|t| t.get(1)).map(String::as_str) == Some(*home)
                    && homes.next().is_none()
            }
        };
        if !allowed {
            return Err("opération de signature MULTIPASS refusée".into());
        }
        judge_signature(KeyRef::Account(self.owner.to_owned()), event.kind)?;
        let secret = self.source.secret(self.owner).ok_or("clé du compte indisponible")?;
        if astro_nostr_proto::pubkey_of(&secret).map_err(|e| e.to_string())? != self.owner {
            return Err("clé étrangère au compte".into());
        }
        event.sign(&secret).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astro_core::keyops::Channel;

    fn g1(cents: u64) -> Op {
        Op::G1Transfer { from: "g1Maitre".into(), cents }
    }

    async fn db() -> (std::path::PathBuf, Db) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("astroportd-keyops-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("t.db"), 2).unwrap();
        (dir, db)
    }

    #[test]
    fn ledger_is_bound_to_one_plan_and_one_kind() {
        let ledger = LocalNode::new(&[7; 32], Purpose::Ledger("a"));
        let event = |plans: &[&str]| UnsignedEvent {
            created_at: 1, kind: kind::G1_INTENT, content: String::new(),
            tags: plans.iter().map(|p| vec!["swarm_id".to_owned(), (*p).to_owned()]).collect(),
        };
        assert!(ledger.publish(event(&["a"])).is_ok());
        assert!(ledger.publish(event(&["b"])).is_err());
        assert!(ledger.publish(event(&["a", "a"])).is_err());
        assert!(ledger.publish(event(&[])).is_err());
        assert!(LocalNode::new(&[7; 32], Purpose::Beacon).publish(event(&["a"])).is_err());
    }

    #[tokio::test]
    async fn an_agent_never_signs_with_the_node() {
        let beacon = || LocalNode::new(&[7; 32], Purpose::Beacon).publish(UnsignedEvent { created_at: 1, kind: kind::ECONOMIC_HEALTH, tags: vec![], content: String::new() });
        assert!(beacon().is_ok(), "la station signe sa balise");
        let err = astro_core::keyops::scope(Caller::of(Channel::Agent), async { beacon() }).await.unwrap_err();
        assert!(err.contains("agent IA"), "{err}");
    }

    #[tokio::test]
    async fn every_request_is_judged_and_written_down() {
        let (_d, db) = db().await;
        let agent = Caller::for_account(Channel::Agent, &"ab".repeat(32));
        let err = authorize_as(&db, &agent, &g1(500), 1_000).await.unwrap_err();
        assert!(err.contains("agent IA") && err.contains("agent:abababab"), "{err}");
        authorize_as(&db, &Caller::station(), &g1(100), 1_000).await.unwrap();
        let rows = db.readers().read(|c| Ok(refusals(c, 0)?)).await.unwrap();
        assert_eq!(rows, vec![(1_000, "agent:abababab".into(), "g1_transfer".into(), "un agent IA ne fait jamais de virement Ğ1".into())]);
        let n: i64 = db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM keyops_log WHERE allowed = 1 AND amount = 100 AND target = 'g1Maitre'", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn the_rate_is_counted_per_account_and_per_minute() {
        let (_d, db) = db().await;
        let alice = Caller::for_account(Channel::Web, &"a1".repeat(32));
        let bob = Caller::for_account(Channel::Web, &"b2".repeat(32));
        for _ in 0..astro_core::keyops::WEB_G1_PER_MINUTE {
            authorize_as(&db, &alice, &g1(1), 2_000).await.unwrap();
        }
        assert!(authorize_as(&db, &alice, &g1(1), 2_030).await.unwrap_err().contains("débit dépassé"));
        authorize_as(&db, &bob, &g1(1), 2_030).await.unwrap();
        // Une minute plus tard, Alice peut de nouveau ; ses refus ne comptent pas dans le débit.
        authorize_as(&db, &alice, &g1(1), 2_061).await.unwrap();
    }

    #[tokio::test]
    async fn a_member_commits_at_most_the_daily_cap_with_transfers_and_promises_together() {
        let (_d, db) = db().await;
        let cap = astro_core::keyops::WEB_G1_CENTS_PER_DAY;
        let alice = Caller::for_account(Channel::Web, &"a1".repeat(32));
        authorize_as(&db, &alice, &g1(cap - 100), 1_000).await.unwrap();
        let promise = |cents| Op::G1Promise { from: "a1".repeat(32), cents };
        let err = authorize_as(&db, &alice, &promise(101), 1_100).await.unwrap_err();
        assert!(err.contains("plafond atteint"), "{err}");
        authorize_as(&db, &alice, &promise(100), 1_100).await.unwrap();
        // Le Capitaine et la station ne sont pas plafonnés ; 24 h plus tard, Alice non plus.
        let mut captain = Caller::for_account(Channel::Web, &"c3".repeat(32));
        captain.captain = true;
        authorize_as(&db, &captain, &g1(cap * 3), 1_200).await.unwrap();
        authorize_as(&db, &Caller::station(), &g1(cap * 3), 1_200).await.unwrap();
        authorize_as(&db, &alice, &g1(cap), 1_100 + 86_401).await.unwrap();
    }

    #[tokio::test]
    async fn the_journal_keeps_thirty_days() {
        let (_d, db) = db().await;
        authorize_as(&db, &Caller::station(), &g1(1), 10).await.unwrap();
        authorize_as(&db, &Caller::station(), &g1(1), 10 + KEEP_SECS + 1).await.unwrap();
        let n: i64 = db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM keyops_log", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(n, 1);
    }
}
