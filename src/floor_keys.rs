//! Clés d'étage : ce qui garde un article ou une note lisibles par les seuls étages cochés dans la tour (`proximity`).
//!
//! **Une clé par étage et par jour**, dérivée sur la station de l'auteur : `HKDF(secret du membre, étage, jour, compteur)`. Rien n'est
//! stocké côté auteur ; chaque personne reçoit la clé **de son étage** seulement (enveloppe NIP-59, comme un message), à la première
//! publication du jour qui la concerne (envoi paresseux : un membre inactif ne produit rien). Un texte est chiffré **une fois** par une
//! clé de contenu au hasard, puis cette clé est scellée sous chaque clé d'étage coché, et sous la clé de chaque personne nommée
//! (NIP-44). Rien ne dit **qui** lit : pas de tag `p`, et l'identifiant d'une clé est opaque (il ne porte ni l'étage ni la personne).
//!
//! - **Rotation** : une clé neuve chaque jour ; une personne qui change d'étage reçoit la clé de son nouvel étage. Quand quelqu'un
//!   **quitte** un étage, son compteur monte ([`revoke`]) : les textes suivants sont scellés sous une clé qu'il n'a jamais reçue.
//! - **Limites, dites telles quelles** : ce qu'une personne a déjà lu ne se reprend pas (elle garde les anciennes clés) ; la clé d'un
//!   étage ne protège pas contre un membre qui la recopie ; deux personnes qui comparent leurs identifiants de clé apprennent
//!   qu'elles partagent un étage. Écarter **quelqu'un** d'un étage coché passe par des enveloppes personnelles (la clé d'étage le
//!   laisserait lire).

use std::collections::HashMap;
use std::sync::Arc;

use astro_crypto::KeySource;
use astro_crypto::nip44;
use astro_crypto::nip59::{self, Rumor};
use astro_db::Db;
use astro_nostr_proto::kind;
use base64::Engine as _;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::chat::DeliverFn;
use crate::proximity::Ranks;

/// Valeur du tag `encrypted` d'un texte scellé.
pub const FORMAT: &str = "floors-v1";
/// Personnes au plus qui reçoivent une enveloppe personnelle pour un même texte.
pub const MAX_PERSONAL: usize = 400;
const SECS_PER_DAY: u64 = 86_400;
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// Jour (UTC) d'un instant.
pub fn day_of(now: u64) -> u64 {
    now / SECS_PER_DAY
}

/// Racine des clés d'étage d'un membre, tirée de son secret (jamais de sortie de la station).
fn master(secret: &[u8; 32]) -> [u8; 32] {
    let mut out = [0u8; 32];
    // Une sortie de 32 octets ne dépasse jamais la limite de HKDF-SHA256 : l'expansion ne peut pas échouer.
    let _ = Hkdf::<Sha256>::new(Some(b"astroportd/floor-keys/v1"), secret).expand(b"master", &mut out);
    out
}

fn info(level: u8, day: u64, rot: u32) -> String {
    format!("floor|{level}|{day}|{rot}")
}

/// Clé de l'étage `level` pour `day`, compteur `rot`.
fn floor_key(master: &[u8; 32], level: u8, day: u64, rot: u32) -> [u8; 32] {
    let mut out = [0u8; 32];
    let _ = Hkdf::<Sha256>::new(None, master).expand(info(level, day, rot).as_bytes(), &mut out);
    out
}

/// Identifiant opaque de cette clé : l'empreinte HMAC (16 octets) de son étiquette. Il ne dévoile pas l'étage.
fn key_id(master: &[u8; 32], level: u8, day: u64, rot: u32) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(master).unwrap_or_else(|_| unreachable!("HMAC accepte toute longueur de clé"));
    mac.update(b"kid|");
    mac.update(info(level, day, rot).as_bytes());
    hex::encode(&mac.finalize().into_bytes()[..16])
}

fn aead(key: &[u8; 32], plain: &[u8]) -> Result<String, String> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let ct = ChaCha20Poly1305::new(key.into()).encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| "chiffrement impossible".to_owned())?;
    Ok(B64.encode([nonce.as_slice(), &ct].concat()))
}

fn unaead(key: &[u8; 32], blob: &str) -> Option<Vec<u8>> {
    let raw = B64.decode(blob).ok()?;
    (raw.len() > 12 + 16).then_some(())?;
    ChaCha20Poly1305::new(key.into()).decrypt(Nonce::from_slice(&raw[..12]), &raw[12..]).ok()
}

/// Un texte scellé : le contenu chiffré et les tags à joindre à l'événement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// Contenu chiffré (base64).
    pub content: String,
    /// `encrypted`, un `wrap` par étage coché, un `pwrap` par personne (et un pour l'auteur).
    pub tags: Vec<Vec<String>>,
}

/// Scelle `plain` : clés d'étage `(identifiant, clé)` et personnes nommées `persons` (clés Nostr). L'auteur garde toujours une
/// enveloppe personnelle (il relit son texte avec son seul secret).
pub fn seal(author_secret: &[u8; 32], author_hex: &str, plain: &str, floors: &[(String, [u8; 32])], persons: &[String]) -> Result<Sealed, String> {
    let mut cek = [0u8; 32];
    getrandom::fill(&mut cek).map_err(|e| e.to_string())?;
    let mut tags = vec![vec!["encrypted".to_owned(), FORMAT.to_owned()]];
    for (kid, key) in floors {
        tags.push(vec!["wrap".into(), kid.clone(), aead(key, &cek)?]);
    }
    let cek_hex = hex::encode(cek);
    let mut seen = std::collections::HashSet::new();
    for p in persons.iter().map(String::as_str).chain(std::iter::once(author_hex)).filter(|p| seen.insert(*p)).take(MAX_PERSONAL + 1) {
        let ck = nip44::conversation_key(author_secret, p).map_err(|e| e.to_string())?;
        tags.push(vec!["pwrap".into(), nip44::encrypt(&ck, &cek_hex).map_err(|e| e.to_string())?]);
    }
    Ok(Sealed { content: aead(&cek, plain.as_bytes())?, tags })
}

/// Lit un texte scellé : avec la clé d'étage retrouvée par `lookup(identifiant)`, ou avec une enveloppe personnelle (NIP-44 entre
/// `author_hex` et le lecteur). `None` si le lecteur n'a aucune clé qui convienne, ou si le texte a été altéré.
pub fn open(content: &str, tags: &[Vec<String>], author_hex: &str, reader_secret: &[u8; 32], lookup: &dyn Fn(&str) -> Option<[u8; 32]>) -> Option<String> {
    let mut cek: Option<[u8; 32]> = None;
    for t in tags.iter().filter(|t| t.first().map(String::as_str) == Some("wrap")) {
        let (Some(kid), Some(blob)) = (t.get(1), t.get(2)) else { continue };
        if let Some(raw) = lookup(kid).and_then(|k| unaead(&k, blob)) {
            cek = raw.try_into().ok();
            break;
        }
    }
    if cek.is_none() {
        let ck = nip44::conversation_key(reader_secret, author_hex).ok()?;
        for t in tags.iter().filter(|t| t.first().map(String::as_str) == Some("pwrap")).take(MAX_PERSONAL + 1) {
            if let Some(raw) = t.get(1).and_then(|p| nip44::decrypt(&ck, p).ok()).and_then(|h| hex::decode(h).ok()) {
                cek = raw.try_into().ok();
                break;
            }
        }
    }
    String::from_utf8(unaead(&cek?, content)?).ok()
}

/// Le texte est-il scellé ?
pub fn is_sealed(tags: &[Vec<String>]) -> bool {
    tags.iter().any(|t| t.first().map(String::as_str) == Some("encrypted"))
}

/// Compteur de rotation de l'étage `level` du membre `owner` (0 tant que personne n'en est parti).
pub async fn rot(db: &Db, owner: &str, level: u8) -> u32 {
    let key = format!("{owner}:{level}");
    db.readers()
        .read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = 'floor_rot' AND key = ?1", [key], |r| r.get::<_, String>(0)).optional()?))
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Quelqu'un a quitté l'étage `level` de `owner` : les clés suivantes de cet étage changent (les restants les recevront à la
/// prochaine publication). Ce que la personne a déjà reçu reste lisible pour elle.
pub async fn revoke(db: &Db, owner: &str, level: u8) {
    let next = rot(db, owner, level).await + 1;
    let _ = db
        .writer()
        .execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('floor_rot', ?1, ?2, ?3) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at", vec![format!("{owner}:{level}").into(), next.to_string().into(), 0i64.into()])
        .await;
}

/// Service des clés d'étage : envoi paresseux des clés du jour, réception, lecture.
pub struct FloorKeys {
    db: Arc<Db>,
    keys: Arc<dyn KeySource>,
    deliver: DeliverFn,
}

impl FloorKeys {
    /// `deliver` : la même remise que le chat (local si le destinataire est hébergé ici, sinon vers sa station).
    pub fn new(db: Arc<Db>, keys: Arc<dyn KeySource>, deliver: DeliverFn) -> Self {
        Self { db, keys, deliver }
    }

    /// Clés des étages `levels` pour aujourd'hui, **après** avoir remis à chaque membre de ces étages (`placed` : personne → étage)
    /// la clé de son étage s'il ne l'a pas encore reçue. Rend `(identifiant, clé)` par étage.
    pub async fn for_levels(&self, owner: &str, levels: &[u8], placed: &Ranks, now: u64) -> Result<Vec<(String, [u8; 32])>, String> {
        let secret = self.keys.secret(owner).ok_or("clé du compte introuvable sur cette station")?;
        let m = master(&secret);
        let day = day_of(now);
        let mut out = Vec::new();
        for &level in levels {
            let r = rot(&self.db, owner, level).await;
            let (kid, key) = (key_id(&m, level, day, r), floor_key(&m, level, day, r));
            let scope_key = format!("{owner}:{level}:{day}:{r}");
            let sent: Vec<String> = {
                let k = scope_key.clone();
                self.db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = 'floor_sent' AND key = ?1", [k], |r| r.get::<_, String>(0)).optional()?)).await.map_err(|e| e.to_string())?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
            };
            let mut done = sent.clone();
            for (member, _) in placed.iter().filter(|(k, l)| **l == level && !sent.contains(*k)) {
                let rumor = Rumor {
                    pubkey: owner.to_owned(),
                    created_at: now,
                    kind: kind::FLOOR_KEY,
                    tags: vec![vec!["p".into(), member.clone()]],
                    content: json!({ "kid": kid, "key": hex::encode(key), "day": day }).to_string(),
                };
                let wrap = nip59::gift_wrap(&secret, member, &rumor, now).map_err(|e| e.to_string())?;
                // Une remise qui échoue sera retentée à la prochaine publication : le membre n'est pas marqué.
                if (self.deliver)(member.clone(), wrap).await.is_ok() {
                    done.push(member.clone());
                }
            }
            if done.len() != sent.len() {
                let _ = self
                    .db
                    .writer()
                    .execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('floor_sent', ?1, ?2, ?3) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at", vec![scope_key.into(), serde_json::to_string(&done).unwrap_or_default().into(), i64::try_from(now).unwrap_or(0).into()])
                    .await;
            }
            out.push((kid, key));
        }
        Ok(out)
    }

    /// Une clé d'étage reçue de `sender` : rangée **sous son nom** (un autre auteur ne peut pas s'en servir). Rend `true` si elle est neuve.
    pub async fn receive(&self, owner: &str, sender: &str, rumor: &Rumor) -> bool {
        if sender == owner || rumor.kind != kind::FLOOR_KEY {
            return false;
        }
        let Ok(v) = serde_json::from_str::<Value>(&rumor.content) else { return false };
        let (Some(kid), Some(key)) = (v["kid"].as_str().filter(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit())), v["key"].as_str().filter(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))) else { return false };
        let at = i64::try_from(rumor.created_at).unwrap_or(0);
        self.db
            .writer()
            .execute("INSERT OR IGNORE INTO kv(scope, key, value, updated_at) VALUES ('floor_key', ?1, ?2, ?3)", vec![format!("{owner}:{sender}:{kid}").into(), key.to_owned().into(), at.into()])
            .await
            .is_ok_and(|r| r.changes > 0)
    }

    /// Lit un texte scellé de `author` pour `reader` : ses clés d'étage reçues, puis ses enveloppes personnelles.
    pub async fn unseal(&self, reader: &str, author: &str, content: &str, tags_json: &str) -> Option<String> {
        let tags: Vec<Vec<String>> = serde_json::from_str(tags_json).ok()?;
        let secret = self.keys.secret(reader)?;
        let kids: Vec<String> = tags.iter().filter(|t| t.first().map(String::as_str) == Some("wrap")).filter_map(|t| t.get(1).cloned()).take(8).collect();
        let (r, a) = (reader.to_owned(), author.to_owned());
        let known: HashMap<String, [u8; 32]> = self
            .db
            .readers()
            .read(move |c| {
                let mut out = HashMap::new();
                for kid in kids {
                    let k = format!("{r}:{a}:{kid}");
                    if let Some(v) = c.query_row("SELECT value FROM kv WHERE scope = 'floor_key' AND key = ?1", [k], |row| row.get::<_, String>(0)).optional()? {
                        if let Some(key) = hex::decode(v).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()) {
                            out.insert(kid, key);
                        }
                    }
                }
                Ok(out)
            })
            .await
            .ok()?;
        open(content, &tags, author, &secret, &|kid| known.get(kid).copied())
    }

    /// Scelle `plain` pour `owner` : étages cochés `levels` (clés d'étage), `persons` (enveloppes personnelles).
    pub async fn seal(&self, owner: &str, plain: &str, levels: &[u8], persons: &[String], placed: &Ranks, now: u64) -> Result<Sealed, String> {
        let secret = self.keys.secret(owner).ok_or("clé du compte introuvable sur cette station")?;
        let floors = self.for_levels(owner, levels, placed, now).await?;
        seal(&secret, owner, plain, &floors, persons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astro_crypto::StaticKeySource;
    use astro_nostr_proto::{Event, pubkey_of};
    use std::sync::Mutex;

    const ALICE: [u8; 32] = [0xA1; 32];
    const BOB: [u8; 32] = [0xB2; 32];
    const EVE: [u8; 32] = [0xE3; 32];

    #[test]
    fn keys_are_per_floor_and_day_and_ids_say_nothing() {
        let m = master(&ALICE);
        let (a, b, c, d) = (floor_key(&m, 3, 100, 0), floor_key(&m, 4, 100, 0), floor_key(&m, 3, 101, 0), floor_key(&m, 3, 100, 1));
        assert!(a != b && a != c && a != d, "étage, jour et compteur changent la clé");
        assert_eq!(a, floor_key(&m, 3, 100, 0), "dérivée, donc recalculable sans rien stocker");
        assert_ne!(floor_key(&master(&BOB), 3, 100, 0), a, "propre à chaque membre");
        let ids = [key_id(&m, 3, 100, 0), key_id(&m, 4, 100, 0), key_id(&m, 3, 101, 0)];
        assert!(ids.iter().all(|i| i.len() == 32) && ids[0] != ids[1] && ids[0] != ids[2]);
        assert!(!ids[0].contains('3') || ids[0] != "3".repeat(32), "l'identifiant n'est pas l'étage");
    }

    #[test]
    fn a_sealed_text_opens_with_a_floor_key_or_a_personal_wrap_only() {
        let (alice, bob, eve) = (pubkey_of(&ALICE).unwrap(), pubkey_of(&BOB).unwrap(), pubkey_of(&EVE).unwrap());
        let m = master(&ALICE);
        let key = floor_key(&m, 3, 100, 0);
        let kid = key_id(&m, 3, 100, 0);
        let sealed = seal(&ALICE, &alice, "Rendez-vous samedi.", &[(kid.clone(), key)], std::slice::from_ref(&bob)).unwrap();
        assert!(!sealed.content.contains("samedi") && !sealed.tags.iter().flatten().any(|t| t.contains(&bob) || t.contains(&eve)), "ni texte ni lecteur en clair");
        assert!(is_sealed(&sealed.tags));
        // Étage : celui qui a la clé lit, sans enveloppe personnelle.
        let only_floor: Vec<Vec<String>> = sealed.tags.iter().filter(|t| t[0] != "pwrap").cloned().collect();
        assert_eq!(open(&sealed.content, &only_floor, &alice, &EVE, &|k| (k == kid).then_some(key)).as_deref(), Some("Rendez-vous samedi."));
        // Personne nommée : lit avec son seul secret.
        assert_eq!(open(&sealed.content, &sealed.tags, &alice, &BOB, &|_| None).as_deref(), Some("Rendez-vous samedi."));
        // L'auteur se relit.
        assert_eq!(open(&sealed.content, &sealed.tags, &alice, &ALICE, &|_| None).as_deref(), Some("Rendez-vous samedi."));
        // Ève n'a rien : ni clé d'étage, ni enveloppe.
        assert_eq!(open(&sealed.content, &sealed.tags, &alice, &EVE, &|_| None), None);
        // Une mauvaise clé d'étage, ou un contenu altéré, ne donne rien.
        assert_eq!(open(&sealed.content, &only_floor, &alice, &EVE, &|_| Some([7; 32])), None);
        let mut broken = sealed.content.clone();
        broken.replace_range(10..12, if &broken[10..12] == "AA" { "BB" } else { "AA" });
        assert_eq!(open(&broken, &sealed.tags, &alice, &BOB, &|_| None), None);
    }

    struct Rig {
        dir: std::path::PathBuf,
        fk: FloorKeys,
        sent: Arc<Mutex<Vec<(String, Event)>>>,
    }

    async fn rig(tag: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-floorkeys-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let keys: Arc<dyn KeySource> = Arc::new(StaticKeySource::new().with(ALICE).with(BOB));
        let sent: Arc<Mutex<Vec<(String, Event)>>> = Arc::default();
        let log = sent.clone();
        let deliver: DeliverFn = Arc::new(move |to, ev| {
            let log = log.clone();
            Box::pin(async move {
                log.lock().unwrap().push((to, ev));
                Ok(())
            })
        });
        Rig { dir, fk: FloorKeys::new(db, keys, deliver), sent }
    }

    #[tokio::test]
    async fn the_day_key_goes_once_to_each_member_of_a_floor_and_changes_when_someone_leaves() {
        let r = rig("flow").await;
        let (alice, bob) = (pubkey_of(&ALICE).unwrap(), pubkey_of(&BOB).unwrap());
        let (paul, zoe) = (pubkey_of(&[0xC1; 32]).unwrap(), pubkey_of(&[0xD1; 32]).unwrap());
        let placed: Ranks = [(bob.clone(), 3), (paul.clone(), 3), (zoe.clone(), 1)].into_iter().collect();
        let now = 100 * SECS_PER_DAY + 50;
        let k1 = r.fk.for_levels(&alice, &[3], &placed, now).await.unwrap();
        let count = || r.sent.lock().unwrap().len();
        assert_eq!(count(), 2, "une enveloppe par membre de l'étage 3, personne d'autre (Zoé est à l'étage 1)");
        // Même jour, même clé, rien de plus à envoyer.
        let again = r.fk.for_levels(&alice, &[3], &placed, now + 60).await.unwrap();
        assert_eq!((again[0].clone(), count()), (k1[0].clone(), 2));
        // Bob (hébergé ici) reçoit : sa station range la clé sous le nom d'Alice, et il lit.
        let wrap = {
            let log = r.sent.lock().unwrap();
            log.iter().find(|(to, _)| to == &bob).unwrap().1.clone()
        };
        let opened = nip59::unwrap(&BOB, &wrap).unwrap();
        assert!(r.fk.receive(&bob, &opened.sender, &opened.rumor).await && !r.fk.receive(&bob, &opened.sender, &opened.rumor).await, "rangée une fois");
        let sealed = r.fk.seal(&alice, "Entre nous", &[3], &[], &placed, now).await.unwrap();
        let tags_json = serde_json::to_string(&sealed.tags).unwrap();
        assert_eq!(r.fk.unseal(&bob, &alice, &sealed.content, &tags_json).await.as_deref(), Some("Entre nous"));
        // Un autre auteur ne peut pas se servir de cette clé : elle est rangée sous le nom d'Alice.
        assert_eq!(r.fk.unseal(&bob, &"99".repeat(32), &sealed.content, &tags_json).await, None);
        // Paul quitte l'étage 3 : la clé change ; Bob la reçoit de nouveau, Paul non.
        revoke(&r.fk.db, &alice, 3).await;
        let placed2: Ranks = [(bob.clone(), 3), (paul.clone(), 2)].into_iter().collect();
        let k2 = r.fk.for_levels(&alice, &[3], &placed2, now + 120).await.unwrap();
        assert_ne!(k2[0].0, k1[0].0, "nouvelle clé après un départ");
        assert_eq!(count(), 3, "une seule enveloppe de plus : pour Bob");
        assert_eq!(r.sent.lock().unwrap()[2].0, bob);
        // Le lendemain : encore une clé neuve.
        let k3 = r.fk.for_levels(&alice, &[3], &placed2, now + SECS_PER_DAY).await.unwrap();
        assert_ne!(k3[0].0, k2[0].0);
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
