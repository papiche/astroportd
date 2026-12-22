//! **Salon d'une UPlanet Ẑen** : une seule conversation où se retrouvent tous ceux qui ont un portefeuille dans cette UPlanet,
//! qu'ils vivent sur cette station ou sur un autre Astroport. Chaque message est rangé **une fois** par station qui sert
//! l'UPlanet (l'hôte) ; personne ne reçoit de copie chiffrée pour lui, à la différence des groupes de la discussion privée
//! ([`crate::chat`]) qui envoient chaque message à chacun et s'arrêtent à 20.
//!
//! - **Stations sœurs** ([`Rooms::federate_once`]) : une UPlanet servie par plusieurs stations n'a qu'un salon. Chaque hôte
//!   relit chez ses sœurs (balises 30850 qui annoncent l'empreinte, [`crate::uplanet_mesh::sister_hosts`]) les messages de
//!   leurs membres, puis leur envoie ceux des siens : toutes les minutes, et tout de suite après un message. Une balise est
//!   publique : la preuve qu'une station sert l'UPlanet est la **clé de sa coopérative** ([`crate::coop_config::coop_keys`],
//!   dérivée du secret). Elle signe chaque appel (NIP-98) et chaque réponse ; un message n'est envoyé qu'à une sœur dont la
//!   réponse a été prouvée. Un message venu d'une sœur (`relayed`) n'est jamais renvoyé : chacun relit chez chacun. Une
//!   station sans adresse publique (derrière une box) relit et envoie : ses membres sont lus partout.
//!
//! - **Membres** : le Capitaine de l'UPlanet, les comptes de la station qui y ont un portefeuille (reconnus par leur adresse
//!   dans ORIGIN), et ceux qui ont accepté un portefeuille offert depuis leur station ([`crate::wallet_offer`], clé `holder`).
//!   Ils parlent avec leur clé d'ORIGIN : celle que leurs proches connaissent.
//! - **Hôte** ([`Rooms::read`], [`Rooms::post`]) : lire demande une signature NIP-98 d'un membre ; écrire, un événement
//!   kind 9 (comme NIP-29) signé par un membre, balise `h` = l'UPlanet. L'hôte garde les [`KEEP`] derniers messages.
//! - **Client** ([`Rooms::rooms`], [`Rooms::messages`], [`Rooms::send`]) : la station du membre lit et écrit pour lui. Elle ne
//!   joint que les stations de **ses** portefeuilles (sa liste chiffrée) : jamais une adresse donnée par le navigateur.
//! - **Sourdine** ([`Rooms::mute`]) : chacun choisit, salon par salon, les personnes qu'il ne veut plus lire. Le choix reste
//!   sur sa station ; l'hôte n'en sait rien et les autres non plus.
//! - **Non lus et réveil** : chaque lecture note le dernier message vu (`kv` `room_seen`). L'hôte prévient tout de suite ses
//!   propres membres d'un message (flux d'activité `room:msg` et Web Push sans contenu) ; la station d'un membre lointain
//!   regarde ses salons toutes les minutes ([`Rooms::run`]) et le prévient de même (`kv` `room_unread`). Les messages des
//!   personnes en sourdine ne comptent jamais.

use std::sync::Arc;

use astro_core::{ActivityBus, Audience};
use astro_crypto::KeySource;
use astro_db::Db;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use crate::fetch::{FetchError, FetchLimits};

/// Message du salon : kind 9 (message de groupe NIP-29), balise `h` = nom de l'UPlanet.
pub const KIND: u32 = 9;
/// Caractères au plus par message.
pub const MAX_CHARS: usize = 4000;
/// Messages gardés par salon chez l'hôte.
pub const KEEP: i64 = 2000;
/// Premier chargement : les derniers messages.
const PAGE: i64 = 80;
/// Suite (après un repère) : au plus.
const MORE: i64 = 200;
/// Écart toléré entre l'horloge de l'auteur et celle de l'hôte.
const SKEW: i64 = 600;
/// Sourdine (`kv`, clé = `<membre>|<station hôte ou vide>|<UPlanet>`) : tableau des clés tues.
const MUTE_SCOPE: &str = "room_mute";
/// Dernier message lu (`kv`, même clé que la sourdine).
const SEEN_SCOPE: &str = "room_seen";
/// Non lus d'un salon lointain, relevés par [`Rooms::run`] (`kv`, même clé).
const UNREAD_SCOPE: &str = "room_unread";
/// Relevé des salons lointains et échange avec les stations sœurs.
const WATCH_SECS: u64 = 60;
/// Dernier message relu chez une station sœur (`kv`, clé = `<adresse>|<empreinte>`).
const SISTER_PULL_SCOPE: &str = "room_sister_pulled";
/// Dernier message d'ici envoyé à une station sœur (`kv`, même clé).
const SISTER_PUSH_SCOPE: &str = "room_sister_pushed";
/// Dernier échange avec une station sœur (`kv`, même clé) : `{ ok, error?, at }`, lu par le Capitaine.
const SISTER_STATUS_SCOPE: &str = "room_sister_status";
/// Messages par envoi à une station sœur.
pub const PUSH_BATCH: usize = 20;
/// Taille au plus d'une page relue par une station sœur (le reste suit au tour d'après).
const SISTER_PAGE_BYTES: usize = 384 * 1024;
/// Caractères au plus du nom d'un auteur donné par sa station.
const MAX_NAME: usize = 80;
/// Personnes tues au plus par salon.
const MAX_MUTED: usize = 500;

/// Erreur dite à l'humain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomError {
    /// Demande invalide.
    Invalid(String),
    /// Salon inconnu ici.
    NotFound(String),
    /// Pas membre.
    Forbidden(String),
    /// Station hôte injoignable.
    Unavailable(String),
    /// Erreur interne.
    Internal(String),
}

impl std::fmt::Display for RoomError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::NotFound(m) | Self::Forbidden(m) | Self::Unavailable(m) | Self::Internal(m) => f.write_str(m),
        }
    }
}

fn internal(e: impl std::fmt::Display) -> RoomError {
    RoomError::Internal(e.to_string())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Nom d'UPlanet admis dans une adresse : lettres, chiffres, `-`, `_`, `.`, 64 au plus.
pub fn valid_plane(p: &str) -> bool {
    !p.is_empty() && p.len() <= 64 && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) && p != "." && p != ".."
}

/// Un membre du salon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Sa clé d'ORIGIN (celle qui signe ses messages).
    pub hex: String,
    /// Nom montré.
    pub name: String,
    /// Station où vit son MULTIPASS, s'il vit ailleurs.
    pub home: Option<String>,
    /// Capitaine de l'UPlanet.
    pub captain: bool,
}

/// Nom public d'une clé (son profil kind 0), sinon la partie locale de l'adresse.
fn display(c: &rusqlite::Connection, hex: &str, email: Option<&str>) -> String {
    let raw: Option<String> = c.query_row("SELECT content FROM nostr_events WHERE kind = 0 AND pubkey = ?1 ORDER BY created_at DESC LIMIT 1", [hex], |r| r.get(0)).optional().ok().flatten();
    let v: Value = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default();
    let name = [&v["display_name"], &v["name"]].into_iter().filter_map(Value::as_str).map(str::trim).find(|n| !n.is_empty()).map(|n| n.chars().take(80).collect());
    name.unwrap_or_else(|| email.and_then(|e| e.split('@').next()).filter(|l| !l.is_empty()).map_or_else(|| hex.chars().take(8).collect(), str::to_owned))
}

/// Salons des UPlanet : côté hôte et côté station du membre.
pub struct Rooms {
    /// Base de cette station (celle d'ORIGIN : ses comptes, ses portefeuilles offerts, ses salons).
    db: Arc<Db>,
    keys: Arc<dyn KeySource>,
    wallets: Arc<crate::wallet_offer::WalletOffers>,
    fetch: FetchLimits,
    public_base: Option<String>,
    activity: Option<ActivityBus>,
    push: Option<Arc<crate::web_push::WebPush>>,
    /// Réveille l'échange avec les stations sœurs dès qu'un membre d'ici écrit.
    nudge: Arc<tokio::sync::Notify>,
    /// Preuves des stations sœurs déjà vues (une réponse signée ne se rejoue pas).
    proofs: Arc<astro_crypto::nip98::MemoryReplayStore>,
}

impl Rooms {
    /// `keys` : clés des comptes hébergés (ils signent leurs messages) ; `wallets` : les UPlanet servies et les portefeuilles
    /// de chacun ; `public_base` : l'adresse publique de cette station.
    pub fn new(db: Arc<Db>, keys: Arc<dyn KeySource>, wallets: Arc<crate::wallet_offer::WalletOffers>, public_base: Option<String>) -> Self {
        Self { db, keys, wallets, fetch: FetchLimits::new(512 * 1024), public_base: public_base.map(|b| b.trim_end_matches('/').to_owned()), activity: None, push: None, nudge: Arc::default(), proofs: Arc::default() }
    }

    /// Prévient les membres d'un nouveau message : flux d'activité (pastille) et réveil des navigateurs (Web Push).
    #[must_use]
    pub fn with_alerts(mut self, activity: ActivityBus, push: Option<Arc<crate::web_push::WebPush>>) -> Self {
        self.activity = Some(activity);
        self.push = push;
        self
    }

    /// Prévient `hex` qu'un salon a du nouveau.
    fn wake(&self, hex: &str, plane: &str) {
        if let Some(a) = &self.activity {
            a.publish_to(Audience::Owner(hex.to_owned()), "chat", "room:msg", plane.to_owned(), None);
        }
        if let Some(p) = &self.push {
            let (p, o) = (p.clone(), hex.to_owned());
            tokio::spawn(async move {
                p.notify(&o).await;
            });
        }
    }

    async fn kv_num(&self, scope: &'static str, key: &str) -> i64 {
        let k = key.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", [scope, &k], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten().and_then(|v| v.parse().ok()).unwrap_or(0)
    }

    async fn kv_set_num(&self, scope: &'static str, key: &str, n: i64) {
        let _ = self.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![scope.to_owned().into(), key.to_owned().into(), n.to_string().into(), now().into()]).await;
    }

    /// Clé `kv` d'un salon pour un membre (sourdine, lu, non lus).
    fn room_key(&self, me: &str, origin: &str, plane: &str) -> String {
        Self::mute_key(me, origin, plane, self.local(origin))
    }

    async fn hosted_here(&self, hex: &str) -> bool {
        let h = hex.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT 1 FROM identities WHERE hex = ?1 AND hosted = 1", [&h], |_| Ok(())).optional()?.is_some())).await.unwrap_or(false)
    }

    /// Limites des appels vers d'autres stations (les tests admettent les adresses locales).
    #[must_use]
    pub fn with_fetch_limits(mut self, limits: FetchLimits) -> Self {
        self.fetch = limits;
        self
    }

    fn local(&self, origin: &str) -> bool {
        origin.is_empty() || self.public_base.as_deref() == Some(origin.trim_end_matches('/'))
    }

    // ── Hôte ─────────────────────────────────────────────────────────────────────────────────────────────────────────────

    /// Cette station sert-elle le salon de `plane` ? (une UPlanet Ẑen qui tourne dans ce processus)
    fn hosts(&self, plane: &str) -> Option<Arc<crate::hosting_payer::Guichet>> {
        if !valid_plane(plane) {
            return None;
        }
        self.held().into_iter().find(|(n, _)| n == plane).map(|(_, g)| g)
    }

    /// Les UPlanet Ẑen du processus (pas ORIGIN, pas ce plan-ci).
    fn held(&self) -> Vec<(String, Arc<crate::hosting_payer::Guichet>)> {
        crate::hosting_payer::others(&self.db).into_iter().filter(|(_, g)| g.registrar().uplanet_name() != crate::init::ORIGIN_UPLANETNAME).collect()
    }

    /// Les membres du salon de `plane`.
    ///
    /// # Errors
    /// UPlanet inconnue ici, base illisible.
    pub async fn members(&self, plane: &str) -> Result<Vec<Member>, RoomError> {
        let g = self.hosts(plane).ok_or_else(|| RoomError::NotFound(format!("pas de salon « {plane} » sur cette station")))?;
        let accounts: Vec<(String, String, String)> = g
            .db()
            .readers()
            .read(|c| Ok(c.prepare("SELECT hex, email, role FROM identities WHERE hosted = 1 AND role IN ('multipass', 'captain') AND email IS NOT NULL")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?))
            .await
            .map_err(internal)?;
        let prefix = format!("{plane}:");
        self.db
            .readers()
            .read(move |c| {
                let holders: Vec<(String, String)> = c.prepare("SELECT key, value FROM kv WHERE scope = 'wallet_holder' AND substr(key, 1, length(?1)) = ?1")?.query_map([&prefix], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                let mut out: Vec<Member> = Vec::new();
                for (hex, email, role) in accounts {
                    let captain = role == "captain";
                    let held = holders.iter().find(|(k, _)| k.strip_prefix(&prefix) == Some(hex.as_str())).and_then(|(_, v)| serde_json::from_str::<Value>(v).ok());
                    let m = match held.as_ref().and_then(|v| v["holder"].as_str().filter(|h| astro_nostr_proto::is_hex64(h)).map(|h| (h.to_owned(), v))) {
                        Some((holder, v)) => {
                            let name = v["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map_or_else(|| display(c, &holder, None), |n| n.chars().take(80).collect());
                            Member { hex: holder, name, home: v["home"].as_str().map(str::to_owned), captain }
                        }
                        None => {
                            // Même personne dans ORIGIN : son compte d'ici, retrouvé par son adresse.
                            let Some(origin): Option<String> = c.query_row("SELECT hex FROM identities WHERE lower(email) = lower(?1) AND hosted = 1 AND role IN ('multipass', 'captain')", [&email], |r| r.get(0)).optional()? else { continue };
                            Member { name: display(c, &origin, Some(&email)), hex: origin, home: None, captain }
                        }
                    };
                    match out.iter_mut().find(|x| x.hex == m.hex) {
                        Some(x) => x.captain |= m.captain,
                        None => out.push(m),
                    }
                }
                out.sort_by(|a, b| b.captain.cmp(&a.captain).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
                Ok(out)
            })
            .await
            .map_err(internal)
    }

    async fn member_of(&self, plane: &str, hex: &str) -> Result<Vec<Member>, RoomError> {
        let members = self.members(plane).await?;
        if !members.iter().any(|m| m.hex == hex) {
            return Err(RoomError::Forbidden(format!("vous n'avez pas de portefeuille dans « {plane} » : ce salon est celui de ses membres")));
        }
        Ok(members)
    }

    /// Le salon de `plane` lu par le membre `signer` : `{ plane, look, members, messages, last }`. `after` : repère du dernier
    /// message déjà lu (0 : les derniers).
    ///
    /// # Errors
    /// Salon inconnu, lecteur qui n'est pas membre.
    pub async fn read(&self, signer: &str, plane: &str, after: i64) -> Result<Value, RoomError> {
        let members = self.member_of(plane, signer).await?;
        let p = plane.to_owned();
        let rows: Vec<(i64, String, String, i64, String, String)> = self
            .db
            .readers()
            .read(move |c| {
                let map = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get::<_, Option<String>>(5)?));
                let mut v: Vec<(i64, String, String, i64, String, Option<String>)> = if after > 0 {
                    c.prepare("SELECT n, id, author, at, text, name FROM room_messages WHERE plane = ?1 AND n > ?2 ORDER BY n LIMIT ?3")?.query_map(rusqlite::params![p, after, MORE], map)?.collect::<rusqlite::Result<_>>()?
                } else {
                    c.prepare("SELECT n, id, author, at, text, name FROM room_messages WHERE plane = ?1 ORDER BY n DESC LIMIT ?2")?.query_map(rusqlite::params![p, PAGE], map)?.collect::<rusqlite::Result<_>>()?
                };
                if after <= 0 {
                    v.reverse();
                }
                // Auteur d'une station sœur : le nom donné par sa station ; sinon son profil connu ici.
                Ok(v.into_iter().map(|(n, id, author, at, text, name)| {
                    let name = name.unwrap_or_else(|| display(c, &author, None));
                    (n, id, author, at, text, name)
                }).collect())
            })
            .await
            .map_err(internal)?;
        let look = match crate::hosting_payer::guichet(plane) {
            Some(g) => g.look().await,
            None => json!({ "name": plane }),
        };
        let last = rows.last().map_or(after.max(0), |r| r.0);
        Ok(json!({
            "plane": plane, "look": look, "last": last,
            "members": members.iter().map(|m| json!({ "hex": m.hex, "name": m.name, "home": m.home, "captain": m.captain })).collect::<Vec<_>>(),
            "messages": rows.into_iter().map(|(n, id, author, at, text, name)| json!({ "n": n, "id": id, "author": author, "name": name, "at": at, "text": text })).collect::<Vec<_>>(),
        }))
    }

    /// Range un message signé par un membre : kind 9, balise `h` = `plane`, daté à dix minutes près.
    ///
    /// # Errors
    /// Événement invalide ou mal signé, auteur qui n'est pas membre.
    pub async fn post(&self, plane: &str, ev: &astro_nostr_proto::Event) -> Result<Value, RoomError> {
        if ev.kind != KIND || !ev.tags.iter().any(|t| t.first().map(String::as_str) == Some("h") && t.get(1).map(String::as_str) == Some(plane)) {
            return Err(RoomError::Invalid(format!("message attendu : kind {KIND}, balise h = « {plane} »")));
        }
        ev.verify().map_err(|_| RoomError::Invalid("signature du message invalide".into()))?;
        let at = i64::try_from(ev.created_at).unwrap_or(0);
        if (at - now()).abs() > SKEW {
            return Err(RoomError::Invalid("message mal daté : l'horloge de la station de l'auteur est-elle juste ?".into()));
        }
        let text = ev.content.trim();
        if text.is_empty() || text.chars().count() > MAX_CHARS {
            return Err(RoomError::Invalid(format!("un message fait de 1 à {MAX_CHARS} caractères")));
        }
        let members = self.member_of(plane, &ev.pubkey).await?;
        let raw = serde_json::to_string(ev).map_err(internal)?;
        let (p, id, author, txt) = (plane.to_owned(), ev.id.clone(), ev.pubkey.clone(), text.to_owned());
        let n = self
            .db
            .writer()
            .transaction(move |tx| {
                tx.execute("INSERT OR IGNORE INTO room_messages(plane, id, author, at, text, event) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", rusqlite::params![p, id, author, at, txt, raw])?;
                let n: i64 = tx.query_row("SELECT n FROM room_messages WHERE id = ?1", [&id], |r| r.get(0))?;
                tx.execute("DELETE FROM room_messages WHERE plane = ?1 AND n <= (SELECT n FROM room_messages WHERE plane = ?1 ORDER BY n DESC LIMIT 1 OFFSET ?2)", rusqlite::params![p, KEEP])?;
                Ok(n)
            })
            .await
            .map_err(internal)?;
        // Les membres hébergés ici sont prévenus tout de suite (pas l'auteur, ni qui l'a mis en sourdine) ; les autres, par
        // leur station ([`Self::run`]).
        for m in members.iter().filter(|m| m.hex != ev.pubkey) {
            if self.hosted_here(&m.hex).await && !self.muted(&m.hex, "", plane).await.contains(&ev.pubkey) {
                self.wake(&m.hex, plane);
            }
        }
        // Les stations sœurs le reçoivent tout de suite ([`Self::run`]).
        self.nudge.notify_one();
        Ok(json!({ "n": n, "id": ev.id, "author": ev.pubkey, "at": at, "text": text }))
    }

    // ── Stations sœurs ───────────────────────────────────────────────────────────────────────────────────────────────────

    /// Le salon d'empreinte courte `fp` servi ici, si `signer` est bien la clé de sa coopérative : `(nom local, secret)`.
    /// Deux stations peuvent nommer différemment la même UPlanet ; l'empreinte, elle, est la même partout.
    fn sister_plane(&self, fp: &str, signer: &str) -> Result<(String, zeroize::Zeroizing<[u8; 32]>), RoomError> {
        for (plane, g) in self.held() {
            let name = g.registrar().uplanet_name();
            if crate::uplanet_mesh::short_fingerprint(name) != fp {
                continue;
            }
            let (secret, coop) = crate::coop_config::coop_keys(name).map_err(internal)?;
            let secret = zeroize::Zeroizing::new(secret);
            if coop != signer {
                return Err(RoomError::Forbidden("seule une station qui sert cette UPlanet échange son salon".into()));
            }
            return Ok((plane, secret));
        }
        Err(RoomError::NotFound("cette UPlanet n'est pas servie ici".into()))
    }

    /// Ce qu'une station sœur relit : les messages des membres **d'ici** (jamais ceux venus d'ailleurs) après le repère `after`,
    /// `{ body, proof }` : `body` est la page en texte JSON (`{ last, messages: [{ n, event, name }] }`), `proof` un en-tête
    /// NIP-98 signé par la clé de la coopérative sur `url` (l'adresse demandée) et ce texte. La sœur sait ainsi qu'elle parle à
    /// une station de l'UPlanet, et pas à qui se serait seulement dit station dans une balise.
    ///
    /// # Errors
    /// Empreinte inconnue ici, appel qui n'est pas signé par la clé de la coopérative.
    pub async fn sister_read(&self, signer: &str, fp: &str, after: i64, url: &str) -> Result<Value, RoomError> {
        let (plane, secret) = self.sister_plane(fp, signer)?;
        let rows: Vec<(i64, String, String)> = self
            .db
            .readers()
            .read(move |c| {
                let rows: Vec<(i64, String, String)> = c
                    .prepare("SELECT n, event, author FROM room_messages WHERE plane = ?1 AND relayed = 0 AND event IS NOT NULL AND n > ?2 ORDER BY n LIMIT ?3")?
                    .query_map(rusqlite::params![plane, after.max(0), MORE], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(rows.into_iter().map(|(n, event, author)| (n, event, display(c, &author, None))).collect())
            })
            .await
            .map_err(internal)?;
        let (mut list, mut size, mut last) = (Vec::new(), 0_usize, after.max(0));
        for (n, event, name) in rows {
            let Ok(ev) = serde_json::from_str::<Value>(&event) else { continue };
            size += event.len() + name.len() + 32;
            if size > SISTER_PAGE_BYTES && !list.is_empty() {
                break;
            }
            list.push(json!({ "n": n, "event": ev, "name": name }));
            last = n;
        }
        let body = json!({ "last": last, "messages": list }).to_string();
        let proof = astro_crypto::nip98::authorization_header(&secret, "GET", url, Some(body.as_bytes()), u64::try_from(now()).unwrap_or(0)).map_err(internal)?;
        Ok(json!({ "body": body, "proof": proof }))
    }

    /// Messages envoyés par une station sœur (`{ messages: [{ event, name }] }`, [`PUSH_BATCH`] au plus), l'appel signé par la
    /// clé de la coopérative. Rend `{ stored }`.
    ///
    /// # Errors
    /// Empreinte inconnue ici, appel qui n'est pas signé par la clé de la coopérative, corps illisible.
    pub async fn sister_post(&self, signer: &str, fp: &str, body: &[u8]) -> Result<Value, RoomError> {
        let (plane, _) = self.sister_plane(fp, signer)?;
        let v: Value = serde_json::from_slice(body).map_err(|_| RoomError::Invalid("JSON attendu : { \"messages\": [{ \"event\", \"name\" }] }".into()))?;
        let items = v["messages"].as_array().cloned().unwrap_or_default();
        if items.len() > PUSH_BATCH {
            return Err(RoomError::Invalid(format!("{PUSH_BATCH} messages au plus par envoi")));
        }
        let stored = self.ingest(&plane, &items).await?;
        Ok(json!({ "stored": stored }))
    }

    /// Range les messages venus d'une station sœur : chacun doit être un kind 9 bien signé par son auteur, daté sans avance, de
    /// 1 à [`MAX_CHARS`] caractères ; les autres sont ignorés. La balise `h` n'est pas comparée : elle porte le nom que la
    /// station de l'auteur donne à l'UPlanet, que l'empreinte a déjà désignée. Les membres d'ici sont prévenus. Rend le nombre
    /// de messages nouveaux.
    async fn ingest(&self, plane: &str, items: &[Value]) -> Result<usize, RoomError> {
        let mut rows: Vec<(String, String, i64, String, Option<String>)> = Vec::new();
        for it in items.iter().take(usize::try_from(MORE).unwrap_or(0)) {
            let Ok(ev) = serde_json::from_value::<astro_nostr_proto::Event>(it["event"].clone()) else { continue };
            if ev.kind != KIND || ev.verify().is_err() {
                continue;
            }
            let at = i64::try_from(ev.created_at).unwrap_or(i64::MAX);
            let text = ev.content.trim();
            if at > now() + SKEW || text.is_empty() || text.chars().count() > MAX_CHARS {
                continue;
            }
            let name = it["name"].as_str().map(|n| n.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect::<String>()).filter(|n| !n.is_empty());
            rows.push((ev.id, ev.pubkey, at, text.to_owned(), name));
        }
        if rows.is_empty() {
            return Ok(0);
        }
        let p = plane.to_owned();
        let fresh: Vec<String> = self
            .db
            .writer()
            .transaction(move |tx| {
                let mut fresh = Vec::new();
                for (id, author, at, text, name) in rows {
                    if tx.execute("INSERT OR IGNORE INTO room_messages(plane, id, author, at, text, name, relayed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)", rusqlite::params![p, id, author, at, text, name])? > 0 {
                        fresh.push(author);
                    }
                }
                tx.execute("DELETE FROM room_messages WHERE plane = ?1 AND n <= (SELECT n FROM room_messages WHERE plane = ?1 ORDER BY n DESC LIMIT 1 OFFSET ?2)", rusqlite::params![p, KEEP])?;
                Ok(fresh)
            })
            .await
            .map_err(internal)?;
        if !fresh.is_empty() {
            for m in self.members(plane).await.unwrap_or_default() {
                if !self.hosted_here(&m.hex).await {
                    continue;
                }
                let muted = self.muted(&m.hex, "", plane).await;
                if fresh.iter().any(|a| *a != m.hex && !muted.contains(a)) {
                    self.wake(&m.hex, plane);
                }
            }
        }
        Ok(fresh.len())
    }

    /// Un échange avec chaque station sœur de chaque UPlanet servie ici ([`Self::run`]). L'issue de chacun est notée (`kv`
    /// `room_sister_status`) : une sœur injoignable est réessayée au tour suivant.
    pub async fn federate_once(&self) {
        let now_u = u64::try_from(now()).unwrap_or(0);
        let mut done: Vec<String> = Vec::new();
        for (plane, g) in self.held() {
            let name = g.registrar().uplanet_name().to_owned();
            let fp = crate::uplanet_mesh::short_fingerprint(&name);
            // Une empreinte, un salon : le premier plan qui la porte (comme [`Self::sister_plane`] le choisit pour les sœurs).
            if done.contains(&fp) {
                continue;
            }
            done.push(fp.clone());
            let Ok((secret, coop)) = crate::coop_config::coop_keys(&name) else { continue };
            let secret = zeroize::Zeroizing::new(secret);
            for host in crate::uplanet_mesh::sister_hosts(&self.db, &fp, self.public_base.as_deref(), now_u).await {
                let key = format!("{host}|{fp}");
                let status = match self.sync_sister(&plane, &fp, &secret, &coop, &host).await {
                    Ok((got, sent)) => json!({ "ok": true, "received": got, "sent": sent, "at": now() }),
                    Err(e) => json!({ "ok": false, "error": e.to_string(), "at": now() }),
                };
                let _ = self.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![SISTER_STATUS_SCOPE.to_owned().into(), key.into(), status.to_string().into(), now().into()]).await;
            }
        }
    }

    /// Relit chez `host` les messages de ses membres, puis, si sa réponse prouve qu'elle sert l'UPlanet, lui envoie ceux d'ici.
    /// Rend `(reçus, envoyés)`.
    async fn sync_sister(&self, plane: &str, fp: &str, secret: &[u8; 32], coop: &str, host: &str) -> Result<(usize, usize), RoomError> {
        let key = format!("{host}|{fp}");
        let after = self.kv_num(SISTER_PULL_SCOPE, &key).await;
        let url = format!("{host}/api/v1/room-sister/{fp}?after={after}");
        let now_u = u64::try_from(now()).unwrap_or(0);
        let auth = astro_crypto::nip98::authorization_header(secret, "GET", &url, None, now_u).map_err(internal)?;
        let got = crate::fetch::fetch_with(&url, &[("authorization", auth)], &self.fetch).await.map_err(Self::far)?;
        let mut raw = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut tokio::io::AsyncReadExt::take(got.body, self.fetch.max_bytes + 1), &mut raw).await.map_err(|e| RoomError::Unavailable(format!("lecture : {e}")))?;
        if raw.len() as u64 > self.fetch.max_bytes {
            return Err(RoomError::Unavailable("réponse trop volumineuse".into()));
        }
        let v: Value = serde_json::from_slice(&raw).map_err(|_| RoomError::Unavailable("réponse illisible de la station sœur".into()))?;
        let (Some(body), Some(proof)) = (v["body"].as_str(), v["proof"].as_str()) else {
            return Err(RoomError::Unavailable("réponse sans preuve : la station sœur n'échange pas encore son salon".into()));
        };
        // Sans preuve signée par la clé de la coopérative, rien n'est cru et rien ne part chez elle.
        let req = astro_crypto::nip98::Nip98Request { method: "GET", url: &url, body: Some(body.as_bytes()) };
        let proved = astro_crypto::nip98::verify_authorization(proof, &req, now_u, &*self.proofs).map_err(|e| RoomError::Forbidden(format!("preuve de la station sœur refusée : {e}")))?;
        if proved.pubkey != coop {
            return Err(RoomError::Forbidden("cette station ne sert pas cette UPlanet".into()));
        }
        let page: Value = serde_json::from_str(body).map_err(|_| RoomError::Unavailable("page illisible de la station sœur".into()))?;
        let received = self.ingest(plane, page["messages"].as_array().map_or(&[][..], Vec::as_slice)).await?;
        let last = page["last"].as_i64().unwrap_or(after);
        if last > after {
            self.kv_set_num(SISTER_PULL_SCOPE, &key, last).await;
        }
        // Les messages des membres d'ici, par lots, à partir du dernier envoyé.
        let mut sent = 0;
        let mut pushed = self.kv_num(SISTER_PUSH_SCOPE, &key).await;
        loop {
            let (p, from) = (plane.to_owned(), pushed);
            let batch: Vec<(i64, String, String)> = self
                .db
                .readers()
                .read(move |c| {
                    let rows: Vec<(i64, String, String)> = c
                        .prepare("SELECT n, event, author FROM room_messages WHERE plane = ?1 AND relayed = 0 AND event IS NOT NULL AND n > ?2 ORDER BY n LIMIT ?3")?
                        .query_map(rusqlite::params![p, from, i64::try_from(PUSH_BATCH).unwrap_or(20)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(rows.into_iter().map(|(n, event, author)| (n, event, display(c, &author, None))).collect())
                })
                .await
                .map_err(internal)?;
            let Some(top) = batch.last().map(|b| b.0) else { break };
            let full = batch.len() >= PUSH_BATCH;
            let list: Vec<Value> = batch.into_iter().filter_map(|(_, event, name)| serde_json::from_str::<Value>(&event).ok().map(|ev| json!({ "event": ev, "name": name }))).collect();
            let count = list.len();
            let body = json!({ "messages": list }).to_string();
            let post = format!("{host}/api/v1/room-sister/{fp}");
            let auth = astro_crypto::nip98::authorization_header(secret, "POST", &post, Some(body.as_bytes()), u64::try_from(now()).unwrap_or(0)).map_err(internal)?;
            crate::fetch::post_json_with(&post, &body, &[("authorization", auth)], &self.fetch).await.map_err(Self::far)?;
            pushed = top;
            sent += count;
            self.kv_set_num(SISTER_PUSH_SCOPE, &key, pushed).await;
            if !full {
                break;
            }
        }
        Ok((received, sent))
    }

    // ── Station du membre ────────────────────────────────────────────────────────────────────────────────────────────────

    /// Les salons du membre `me` : ceux des UPlanet de cette station où il a un portefeuille (`origin` vide), puis ceux des
    /// portefeuilles qu'il a reçus d'autres stations.
    ///
    /// # Errors
    /// Base illisible.
    pub async fn rooms(&self, me: &str) -> Result<Value, RoomError> {
        let mut out = Vec::new();
        for (p, g) in self.held() {
            if self.members(&p).await.is_ok_and(|m| m.iter().any(|x| x.hex == me)) {
                let look = g.look().await;
                let unread = self.local_unread(me, &p).await;
                out.push(json!({ "origin": "", "plane": p, "name": look["name"], "symbol": look["symbol"], "logo": look["logo"], "unread": unread }));
            }
        }
        for w in self.wallets.mine(me).await.unwrap_or_default() {
            let (Some(origin), Some(plane)) = (w["origin"].as_str(), w["plane"].as_str()) else { continue };
            if self.local(origin) || !valid_plane(plane) || out.iter().any(|r| r["origin"] == origin && r["plane"] == plane) {
                continue;
            }
            let unread = self.kv_num(UNREAD_SCOPE, &self.room_key(me, origin, plane)).await;
            out.push(json!({ "origin": origin, "host": w["host"], "plane": plane, "name": w["name"], "symbol": w["symbol"], "unread": unread }));
        }
        let total: i64 = out.iter().filter_map(|r| r["unread"].as_i64()).sum();
        Ok(json!({ "rooms": out, "unread": total }))
    }

    /// Non lus de `me` dans le salon d'une UPlanet de cette station : après son dernier lu, ni les siens, ni ceux des personnes
    /// qu'il a mises en sourdine.
    async fn local_unread(&self, me: &str, plane: &str) -> i64 {
        let seen = self.kv_num(SEEN_SCOPE, &self.room_key(me, "", plane)).await;
        let muted = json!(self.muted(me, "", plane).await).to_string();
        let (p, m) = (plane.to_owned(), me.to_owned());
        self.db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT COUNT(*) FROM room_messages WHERE plane = ?1 AND n > ?2 AND author <> ?3 AND author NOT IN (SELECT value FROM json_each(?4))", rusqlite::params![p, seen, m, muted], |r| r.get(0))?))
            .await
            .unwrap_or(0)
    }

    /// Lit un salon lointain chez son hôte, avec une signature NIP-98 de `me`.
    async fn fetch_remote(&self, me: &str, origin: &str, plane: &str, after: i64) -> Result<Value, RoomError> {
        let url = format!("{}?after={}", self.remote(me, origin, plane).await?, after.max(0));
        let auth = astro_crypto::nip98::authorization_header(&*self.secret(me)?, "GET", &url, None, u64::try_from(now()).unwrap_or(0)).map_err(|e| internal(format!("signature : {e}")))?;
        let got = crate::fetch::fetch_with(&url, &[("authorization", auth)], &self.fetch).await.map_err(Self::far)?;
        let mut raw = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut tokio::io::AsyncReadExt::take(got.body, self.fetch.max_bytes + 1), &mut raw).await.map_err(|e| RoomError::Unavailable(format!("lecture : {e}")))?;
        if raw.len() as u64 > self.fetch.max_bytes {
            return Err(RoomError::Unavailable("réponse trop volumineuse".into()));
        }
        serde_json::from_slice(&raw).map_err(|_| RoomError::Unavailable("réponse illisible de la station de cette UPlanet".into()))
    }

    /// Relève, toutes les minutes, les salons lointains des membres hébergés ici : de nouveaux messages (d'autres qu'eux, hors
    /// sourdine) mettent à jour leurs non lus et les préviennent. Une station injoignable est réessayée au tour suivant.
    pub async fn run(self: Arc<Self>, mut stop: tokio::sync::watch::Receiver<bool>) {
        loop {
            tokio::select! {
                () = tokio::time::sleep(std::time::Duration::from_secs(WATCH_SECS)) => {}
                () = self.nudge.notified() => {}
                _ = stop.changed() => return,
            }
            if *stop.borrow() {
                return;
            }
            self.watch_once().await;
            self.federate_once().await;
        }
    }

    /// Un tour de [`Self::run`] (rendu public pour les essais).
    pub async fn watch_once(&self) {
        let hosted: Vec<String> = self.db.readers().read(|c| Ok(c.prepare("SELECT hex FROM identities WHERE hosted = 1 AND role IN ('multipass', 'captain')")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)).await.unwrap_or_default();
        for me in hosted {
            for w in self.wallets.mine(&me).await.unwrap_or_default() {
                let (Some(origin), Some(plane)) = (w["origin"].as_str(), w["plane"].as_str()) else { continue };
                if self.local(origin) || !valid_plane(plane) {
                    continue;
                }
                let key = self.room_key(&me, origin, plane);
                let seen = self.kv_num(SEEN_SCOPE, &key).await;
                let Ok(v) = self.fetch_remote(&me, origin, plane, seen).await else { continue };
                let muted = self.muted(&me, origin, plane).await;
                let count = v["messages"].as_array().map_or(0, |l| l.iter().filter(|m| m["author"].as_str().is_some_and(|a| a != me && !muted.iter().any(|x| x == a))).count());
                let count = i64::try_from(count).unwrap_or(0);
                let before = self.kv_num(UNREAD_SCOPE, &key).await;
                if count != before {
                    self.kv_set_num(UNREAD_SCOPE, &key, count).await;
                }
                if count > before {
                    self.wake(&me, plane);
                }
            }
        }
    }

    /// Station hôte d'un salon lointain : seulement celle d'un portefeuille du membre.
    async fn remote(&self, me: &str, origin: &str, plane: &str) -> Result<String, RoomError> {
        let mine = self.wallets.mine(me).await.map_err(|e| RoomError::Internal(e.to_string()))?;
        mine.iter().any(|w| w["origin"].as_str() == Some(origin) && w["plane"].as_str() == Some(plane)).then(|| format!("{}/api/v1/room/{plane}", origin.trim_end_matches('/'))).ok_or_else(|| RoomError::Forbidden("ce salon n'est pas celui d'un de vos portefeuilles".into()))
    }

    fn secret(&self, me: &str) -> Result<zeroize::Zeroizing<[u8; 32]>, RoomError> {
        self.keys.secret(me).ok_or_else(|| RoomError::Invalid("ce compte n'est pas hébergé sur cette station".into()))
    }

    fn far(e: FetchError) -> RoomError {
        match e {
            FetchError::Status(404) => RoomError::NotFound("la station de cette UPlanet n'a pas (ou plus) ce salon".into()),
            FetchError::Status(401 | 403) => RoomError::Forbidden("la station de cette UPlanet ne vous compte pas parmi les membres du salon".into()),
            FetchError::Status(400) => RoomError::Invalid("la station de cette UPlanet a refusé le message".into()),
            other => RoomError::Unavailable(format!("station de cette UPlanet injoignable ({other})")),
        }
    }

    fn validate(origin: &str, plane: &str) -> Result<(), RoomError> {
        if !valid_plane(plane) || origin.len() > 300 {
            return Err(RoomError::Invalid("salon inconnu".into()));
        }
        Ok(())
    }

    /// Ce que `me` lit du salon (`origin` vide : celui d'une UPlanet de cette station), sa sourdine appliquée : les messages
    /// des personnes tues sont retirés (`hidden` : combien), chaque membre porte `muted`.
    ///
    /// # Errors
    /// Salon inconnu, pas membre, station hôte injoignable.
    pub async fn messages(&self, me: &str, origin: &str, plane: &str, after: i64) -> Result<Value, RoomError> {
        Self::validate(origin, plane)?;
        let mut v = if self.local(origin) { self.read(me, plane, after).await? } else { self.fetch_remote(me, origin, plane, after).await? };
        // Lu jusqu'au dernier message rendu : plus de non lus pour ce salon.
        let key = self.room_key(me, origin, plane);
        let last = v["last"].as_i64().unwrap_or(0);
        if last > self.kv_num(SEEN_SCOPE, &key).await {
            self.kv_set_num(SEEN_SCOPE, &key, last).await;
        }
        if !self.local(origin) {
            self.kv_set_num(UNREAD_SCOPE, &key, 0).await;
        }
        let muted = self.muted(me, origin, plane).await;
        if let Some(list) = v["messages"].as_array_mut() {
            let before = list.len();
            list.retain(|m| !m["author"].as_str().is_some_and(|a| muted.iter().any(|x| x == a)));
            v["hidden"] = json!(before - list.len());
        }
        if let Some(list) = v["members"].as_array_mut() {
            for m in list {
                let on = m["hex"].as_str().is_some_and(|a| muted.iter().any(|x| x == a));
                m["muted"] = json!(on);
            }
        }
        v["me"] = json!(me);
        v["origin"] = json!(if self.local(origin) { "" } else { origin });
        Ok(v)
    }

    /// `me` écrit `text` dans le salon : l'événement est signé ici, avec sa clé, et rangé chez l'hôte.
    ///
    /// # Errors
    /// Texte vide ou trop long, pas membre, station hôte injoignable.
    pub async fn send(&self, me: &str, origin: &str, plane: &str, text: &str) -> Result<Value, RoomError> {
        Self::validate(origin, plane)?;
        let text = text.trim();
        if text.is_empty() || text.chars().count() > MAX_CHARS {
            return Err(RoomError::Invalid(format!("un message fait de 1 à {MAX_CHARS} caractères")));
        }
        let ev = astro_nostr_proto::UnsignedEvent { created_at: u64::try_from(now()).unwrap_or(0), kind: KIND, tags: vec![vec!["h".into(), plane.to_owned()]], content: text.to_owned() }.sign(&*self.secret(me)?).map_err(internal)?;
        if self.local(origin) {
            return self.post(plane, &ev).await;
        }
        let url = self.remote(me, origin, plane).await?;
        let body = serde_json::to_string(&ev).map_err(internal)?;
        let raw = crate::fetch::post_json_with(&url, &body, &[], &self.fetch).await.map_err(Self::far)?;
        serde_json::from_slice(&raw).map_err(|_| RoomError::Unavailable("réponse illisible de la station de cette UPlanet".into()))
    }

    fn mute_key(me: &str, origin: &str, plane: &str, local: bool) -> String {
        format!("{me}|{}|{plane}", if local { "" } else { origin.trim_end_matches('/') })
    }

    async fn muted(&self, me: &str, origin: &str, plane: &str) -> Vec<String> {
        let k = Self::mute_key(me, origin, plane, self.local(origin));
        let raw: Option<String> = self.db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", [MUTE_SCOPE, &k], |r| r.get(0)).optional()?)).await.ok().flatten();
        raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default()
    }

    /// `me` tait (`on`) ou écoute de nouveau `author` dans ce salon. Rend `{ muted: [clés] }`.
    ///
    /// # Errors
    /// Clé invalide, soi-même, base illisible.
    pub async fn mute(&self, me: &str, origin: &str, plane: &str, author: &str, on: bool) -> Result<Value, RoomError> {
        Self::validate(origin, plane)?;
        if !astro_nostr_proto::is_hex64(author) || author == me {
            return Err(RoomError::Invalid("personne inconnue".into()));
        }
        let mut list = self.muted(me, origin, plane).await;
        list.retain(|x| x != author);
        if on {
            if list.len() >= MAX_MUTED {
                return Err(RoomError::Invalid(format!("{MAX_MUTED} personnes en sourdine au plus dans un salon")));
            }
            list.push(author.to_owned());
        }
        let k = Self::mute_key(me, origin, plane, self.local(origin));
        self.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![MUTE_SCOPE.to_owned().into(), k.into(), json!(list).to_string().into(), now().into()]).await.map_err(internal)?;
        Ok(json!({ "muted": list }))
    }
}
