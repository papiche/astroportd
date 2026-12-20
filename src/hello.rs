//! **Accueil en direct** (« 🙋 Un coup de main ? », `docs/design/ACCUEIL.md`) : un visiteur **sans compte** demande de l'aide sur
//! une page ; un **membre** la prend et l'accompagne en direct, sur une échelle où l'on ne monte qu'avec l'accord du visiteur :
//! ① écrire, ② guider sur la page (pointeur, surlignage, jamais les valeurs tapées), ③ montrer son écran et 📹 visio (WebRTC de
//! navigateur à navigateur : la station ne porte que la poignée de main). ④ « Naviguer ensemble » (navigateur prêté,
//! [`crate::cosurf`]) reste entre amis réciproques : « Garder le contact » ([`Hello::befriend_target`]) y mène.
//!
//! Deux portes :
//! - **la station** (`/register`…) : n'importe quel membre **volontaire** (`kv` `hello_helper`) dont l'application est ouverte ;
//! - **le site public d'un membre** (`for` = sa clé) : lui seul, s'il l'a choisi (`kv` `hello_site`) ; absent, le visiteur lui
//!   **laisse un mot** ([`Hello::leave_note`], `kv` `hello_note`).
//!
//! - Le jeton du visiteur (256 bits) n'est gardé qu'en empreinte SHA-256 ; il passe en en-tête, jamais dans une adresse.
//! - Tout est **éphémère** : salles en mémoire, détruites à la fin, à l'échéance ([`ROOM_SECS`]) ou quand le visiteur n'écoute
//!   plus ([`IDLE_SECS`]). Le journal `audit.hello` garde ouverture, prise en charge, guidage, médias, amitié et fin, **jamais** le
//!   texte des messages ni ce que montre la page. L'accompagnant se présente par le nom de son profil, jamais par son e-mail.
//! - Le guidage ne transmet que **où** est le visiteur (chemin, élément, défilement, champ valide ou non) et **où** montrer :
//!   jamais une valeur. Un « moment privé » de la page coupe tout (le module ne dit que `private`).
//! - Bornes : [`KNOCKS_PER_IP`] demandes par adresse et par [`KNOCK_WINDOW_SECS`], [`MAX_WAITING`] visiteurs en attente,
//!   [`MAX_TEXT`] caractères par message, [`MAX_MSGS`] messages par salle, [`MAX_ROOMS_PER_HELPER`] salles par accompagnant,
//!   [`LIVE_PER_SEC`] signaux en direct par seconde et par salle, [`MAX_NOTES`] mots laissés par membre.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use astro_core::{ActivityBus, Audience};
use astro_db::Db;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc};

/// Demandes (et mots laissés) au plus par adresse IP et par fenêtre.
pub const KNOCKS_PER_IP: usize = 3;
/// Fenêtre de la limite par adresse (secondes).
pub const KNOCK_WINDOW_SECS: u64 = 600;
/// Visiteurs en attente au plus (salles pas encore prises).
pub const MAX_WAITING: usize = 20;
/// Durée de vie d'une salle (secondes).
pub const ROOM_SECS: u64 = 3600;
/// Une salle où le visiteur n'écoute plus depuis ce temps est fermée (secondes).
pub const IDLE_SECS: u64 = 600;
/// Caractères au plus d'un message.
pub const MAX_TEXT: usize = 1000;
/// Messages au plus dans une salle.
pub const MAX_MSGS: usize = 300;
/// Salles ouvertes au plus par accompagnant.
pub const MAX_ROOMS_PER_HELPER: usize = 3;
/// Signaux en direct (guidage, poignée de main) au plus par seconde et par salle.
pub const LIVE_PER_SEC: u32 = 30;
/// Mots laissés au plus par membre (les plus anciens s'effacent).
pub const MAX_NOTES: usize = 50;
/// Après la fin, « Garder le contact » reste possible ce temps (secondes).
pub const AFTERGLOW_SECS: u64 = 1800;
/// Octets au plus d'un état de guidage (`view`) et d'un geste (`point`).
const MAX_VIEW: usize = 2048;
const MAX_POINT: usize = 512;
/// Octets au plus d'une description de session WebRTC.
const MAX_SDP: usize = 64 << 10;
/// Prénoms d'accompagnants montrés au plus par la bulle.
const MAX_NAMES: usize = 3;
/// Réponses automatiques (BRO) au plus par salle.
pub const MAX_AUTO: usize = 3;
/// Attente du visiteur sans réponse avant que BRO ne réponde (secondes).
pub const AUTO_AFTER_SECS: u64 = 20;
/// Sans accompagnant d'ici, une demande est offerte aux stations sœurs ; avec, seulement après ce temps sans réponse (secondes).
pub const OVERFLOW_SECS: u64 = 90;
/// Fraîcheur de ce que disent les stations sœurs (accompagnants disponibles, demandes en attente) (secondes).
const SISTERS_FRESH_SECS: u64 = 90;
const SCOPE: &str = "hello_helper";
const BOT: &str = "hello_bot";
const SITE: &str = "hello_site";
const NOTES: &str = "hello_note";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Échec d'une opération d'accueil.
#[derive(Debug, PartialEq, Eq)]
pub enum HelloError {
    /// Saisie refusée.
    Invalid(String),
    /// Salle inconnue, terminée, ou jeton qui n'est pas le sien.
    NotFound,
    /// Le membre n'a pas ce droit, ou le visiteur ne l'a pas accordé.
    Forbidden(String),
    /// Trop de demandes (adresse, file d'attente, salles de l'accompagnant, signaux).
    Busy(String),
    /// Personne n'est disponible pour accueillir.
    Closed,
    /// Panne de la station.
    Internal(String),
}

impl std::fmt::Display for HelloError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::Forbidden(m) | Self::Busy(m) | Self::Internal(m) => f.write_str(m),
            Self::NotFound => f.write_str("conversation introuvable ou terminée"),
            Self::Closed => f.write_str("personne n'est disponible pour l'instant"),
        }
    }
}

/// Événements d'un flux : `(genre, JSON)`. Visiteur : `state`, `msg`, `guide`, `point`, `rtc`. Accompagnant : `state`, `msg`,
/// `guide`, `view`, `rtc`.
pub type Feed = mpsc::Receiver<(String, Arc<str>)>;

/// Guidage sur la page : proposé par l'accompagnant, accordé (ou demandé) par le visiteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Guide {
    Off,
    Asked,
    On,
}

impl Guide {
    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Asked => "asked",
            Self::On => "on",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Visitor,
    Helper,
}

struct RoomState {
    /// Accompagnant : (clé, nom affiché).
    helper: Option<(String, String)>,
    msgs: Vec<Value>,
    ended: Option<&'static str>,
    /// Flux du visiteur ouverts ; `quiet_since` : depuis quand plus aucun.
    listening: usize,
    quiet_since: u64,
    guide: Guide,
    /// Signaux en direct de la seconde en cours : (seconde, nombre).
    beat: (u64, u32),
    /// Ce qui a été fait (pour le journal) : guidage accordé, médias ouverts.
    used: Vec<&'static str>,
    /// Réponses automatiques données, nombre de messages auxquels la dernière répondait, réponse en cours.
    auto: usize,
    auto_seen: usize,
    auto_busy: bool,
    /// Offerte aux stations sœurs (elles savent qu'elle est prise ou finie).
    offered: bool,
    /// Compte du visiteur qui a « gardé le contact » : l'accompagnant peut ouvrir sa fiche et lui écrire.
    friend: Option<String>,
}

struct Room {
    id: String,
    token: [u8; 32],
    topic: String,
    page: String,
    lang: String,
    /// Site d'un membre : lui seul peut prendre la demande.
    owner: Option<String>,
    opened: u64,
    until: u64,
    st: Mutex<RoomState>,
    tx: broadcast::Sender<(String, Arc<str>)>,
}

impl Room {
    fn state_json(&self, s: &RoomState) -> Value {
        let state = if s.ended.is_some() {
            "ended"
        } else if s.helper.is_some() {
            "joined"
        } else {
            "waiting"
        };
        json!({ "room": self.id, "state": state, "helper": s.helper.as_ref().map(|h| &h.1), "until": self.until, "reason": s.ended, "guide": s.guide.as_str() })
    }

    fn summary(&self, s: &RoomState) -> Value {
        json!({ "room": self.id, "topic": self.topic, "page": self.page, "lang": self.lang, "site": self.owner.is_some(), "since": self.opened, "until": self.until, "msgs": s.msgs, "here": s.listening > 0, "guide": s.guide.as_str(), "friend": s.friend })
    }

    fn emit(&self, kind: &str, data: &Value) {
        let _ = self.tx.send((kind.to_owned(), Arc::from(data.to_string())));
    }

    /// Un signal en direct de plus : refusé au-delà de [`LIVE_PER_SEC`] dans la seconde.
    fn live(&self) -> Result<(), HelloError> {
        let mut s = locked(&self.st);
        if s.ended.is_some() {
            return Err(HelloError::NotFound);
        }
        let t = now();
        if s.beat.0 != t {
            s.beat = (t, 0);
        }
        s.beat.1 += 1;
        if s.beat.1 > LIVE_PER_SEC {
            return Err(HelloError::Busy("trop de signaux : ralentissez".into()));
        }
        Ok(())
    }

    fn mark(&self, what: &'static str) {
        let mut s = locked(&self.st);
        if !s.used.contains(&what) {
            s.used.push(what);
        }
    }
}

/// Le flux d'un visiteur est ouvert : la salle n'est pas « silencieuse » tant que la garde vit.
struct Listening(Arc<Room>);

impl Drop for Listening {
    fn drop(&mut self) {
        let mut s = locked(&self.0.st);
        s.listening = s.listening.saturating_sub(1);
        if s.listening == 0 {
            s.quiet_since = now();
        }
    }
}

/// Visio et relais : port STUN/TURN de la station, secret du relais, serveurs supplémentaires (déjà au format `iceServers`).
#[derive(Default, Clone)]
struct Ice {
    port: Option<u16>,
    turn: Option<[u8; 32]>,
    servers: Vec<Value>,
}

/// Avenir envoyable (lien du maillage, IA) : le service ne dépend ni du maillage ni de l'IA, on les lui donne.
pub type Fut<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;

/// Lien vers les **stations sœurs** (`hello_p2p`) : celles à qui l'on offre une demande quand personne n'est là, et qui nous
/// offrent les leurs. Les réponses sont brutes (`{ ok }` ou `{ err, code }`, voir [`wire`]).
pub trait Link: Send + Sync {
    /// PeerID des stations sœurs de confiance.
    fn sisters(&self) -> Fut<Vec<String>>;
    /// Une demande à une station sœur.
    fn call(&self, peer: String, msg: Value) -> Fut<Result<Value, String>>;
    /// Un flux d'accompagnant ouvert sur une salle d'une station sœur.
    fn watch(&self, peer: String, msg: Value) -> Fut<Result<Feed, String>>;
}

/// Ce que BRO reçoit pour répondre à un visiteur qui attend : sujet, page, langue et la conversation (`true` : le visiteur).
pub struct AutoAsk {
    /// Sujet choisi dans la bulle.
    pub topic: String,
    /// Page d'où le visiteur écrit.
    pub page: String,
    /// Langue du visiteur.
    pub lang: String,
    /// Conversation, dans l'ordre : `(vient du visiteur, texte)`.
    pub msgs: Vec<(bool, String)>,
}

/// BRO premier répondant : une réponse courte, ou rien (IA absente, refus, panne).
pub type AutoReply = Arc<dyn Fn(AutoAsk) -> Fut<Option<String>> + Send + Sync>;
/// Amitié réciproque entre deux comptes d'ici (`Invites::befriend`) : avertissements éventuels.
pub type Befriend = Arc<dyn Fn(String, String) -> Fut<Vec<String>> + Send + Sync>;

/// Demande d'une station sœur, vue d'ici.
struct Remote {
    peer: String,
    summary: Value,
    /// Membre d'ici qui l'a prise.
    mine: Option<String>,
    seen: u64,
}

/// Réponse d'une demande de station sœur, sur le fil.
#[must_use]
pub fn wire(r: Result<Value, HelloError>) -> Value {
    match r {
        Ok(v) => json!({ "ok": v }),
        Err(e) => {
            let code = match &e {
                HelloError::NotFound => "not_found",
                HelloError::Forbidden(_) => "forbidden",
                HelloError::Busy(_) => "busy",
                HelloError::Closed => "closed",
                HelloError::Internal(_) => "internal",
                HelloError::Invalid(_) => "invalid",
            };
            let msg = if matches!(e, HelloError::Internal(_)) { "erreur interne de la station".to_owned() } else { e.to_string() };
            json!({ "err": msg, "code": code })
        }
    }
}

fn unwire(v: &Value) -> Result<Value, HelloError> {
    match (v["err"].as_str(), v["code"].as_str()) {
        (Some(_), Some("not_found")) => Err(HelloError::NotFound),
        (Some(_), Some("closed")) => Err(HelloError::Closed),
        (Some(e), Some("forbidden")) => Err(HelloError::Forbidden(e.to_owned())),
        (Some(e), Some("busy")) => Err(HelloError::Busy(e.to_owned())),
        (Some(e), _) => Err(HelloError::Invalid(e.to_owned())),
        (None, _) => Ok(v["ok"].clone()),
    }
}

/// Accompagnant d'une station sœur, tel qu'une salle d'ici le connaît : `<PeerID>/<clé>` (une clé d'ici n'a jamais de `/`).
fn remote_helper(peer: &str, hex: &str) -> String {
    format!("{peer}/{hex}")
}

/// Service d'accueil des visiteurs.
pub struct Hello {
    db: Arc<Db>,
    bus: ActivityBus,
    ice: Ice,
    rooms: Mutex<HashMap<String, Arc<Room>>>,
    knocks: Mutex<HashMap<IpAddr, Vec<u64>>>,
    /// Après la fin d'une salle prise : empreinte du jeton → (accompagnant, échéance), pour « Garder le contact ».
    afterglow: Mutex<HashMap<[u8; 32], (String, u64, String)>>,
    /// Stations sœurs : le lien du maillage (posé au démarrage, s'il y a un maillage).
    link: OnceLock<Arc<dyn Link>>,
    /// Accompagnants disponibles chez les sœurs : (relevé le, nombre).
    sister_help: Mutex<(u64, usize)>,
    /// Demandes des sœurs qu'un membre d'ici peut prendre, ou a prises : salle → demande.
    remote: Mutex<HashMap<String, Remote>>,
    /// BRO premier répondant, si l'IA de la station le permet (le Capitaine l'active : `kv` `hello_bot`).
    auto: OnceLock<AutoReply>,
    /// Amitié d'un membre d'ici avec un visiteur accueilli sur une station sœur.
    befriend_fn: OnceLock<Befriend>,
}

/// Nettoie un texte reçu : sans caractère de contrôle (sauf le retour à la ligne), sans espaces au bord, borné.
fn clean(raw: &str, max: usize) -> String {
    raw.chars().filter(|c| *c == '\n' || !c.is_control()).take(max + 1).collect::<String>().trim().to_owned()
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Un état de guidage reçu du visiteur, réduit à ce que le guidage a le droit de dire : **où** il est, jamais ce qu'il tape.
fn view_of(raw: &Value) -> Result<Value, HelloError> {
    if raw.to_string().len() > MAX_VIEW {
        return Err(HelloError::Invalid("état de guidage trop grand".into()));
    }
    let s = |k: &str, max: usize| raw[k].as_str().map(|v| clean(v, max)).filter(|v| v.chars().count() <= max);
    let ratio = |k: &str| raw[k].as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
    let v = if raw["private"].as_bool() == Some(true) {
        json!({ "private": true, "path": s("path", 200) })
    } else {
        json!({
            "path": s("path", 200), "scroll": ratio("scroll"), "el": s("el", 300), "label": s("label", 120),
            "valid": raw["valid"].as_bool(), "filled": raw["filled"].as_bool(), "step": s("step", 120),
        })
    };
    if v.to_string().len() > MAX_VIEW {
        return Err(HelloError::Invalid("état de guidage trop grand".into()));
    }
    Ok(v)
}

/// Un geste de l'accompagnant : un élément de la page (`el`, sélecteur) ou un point de l'écran partagé (`x`, `y` entre 0 et 1).
fn point_of(raw: &Value, name: &str) -> Result<Value, HelloError> {
    let el = raw["el"].as_str().map(|v| clean(v, 300));
    let at = |k: &str| raw[k].as_f64().filter(|v| v.is_finite() && (0.0..=1.0).contains(v));
    let v = match (el, at("x"), at("y")) {
        (Some(el), _, _) if !el.is_empty() => json!({ "el": el, "name": name }),
        (_, Some(x), Some(y)) => json!({ "x": x, "y": y, "name": name }),
        _ if raw["clear"].as_bool() == Some(true) => json!({ "clear": true }),
        _ => return Err(HelloError::Invalid("montrer : un élément de la page ou un point de l'écran".into())),
    };
    if v.to_string().len() > MAX_POINT {
        return Err(HelloError::Invalid("geste trop grand".into()));
    }
    Ok(v)
}

/// Un signal WebRTC : `{ type: offer | answer | hangup | ask | refuse, media?: visio | screen, sdp? }`.
fn rtc_of(raw: &Value) -> Result<Value, HelloError> {
    let ty = raw["type"].as_str().filter(|t| ["offer", "answer", "hangup", "ask", "refuse"].contains(t)).ok_or_else(|| HelloError::Invalid("signal inconnu".into()))?;
    let media = raw["media"].as_str().filter(|m| ["visio", "screen"].contains(m));
    let sdp = raw["sdp"].as_str();
    if matches!(ty, "offer" | "answer") != sdp.is_some_and(|d| !d.is_empty() && d.len() <= MAX_SDP) {
        return Err(HelloError::Invalid("description de session attendue pour une offre ou une réponse (64 Kio au plus), et seulement pour elles".into()));
    }
    let mut v = json!({ "type": ty, "media": media });
    if let Some(d) = sdp {
        v["sdp"] = json!(d);
    }
    Ok(v)
}

impl Hello {
    /// Service sur la base `db` (choix des accompagnants, mots laissés, journal) et le flux d'activité `bus`.
    #[must_use]
    pub fn new(db: Arc<Db>, bus: ActivityBus) -> Self {
        Self {
            db,
            bus,
            ice: Ice::default(),
            rooms: Mutex::default(),
            knocks: Mutex::default(),
            afterglow: Mutex::default(),
            link: OnceLock::new(),
            sister_help: Mutex::default(),
            remote: Mutex::default(),
            auto: OnceLock::new(),
            befriend_fn: OnceLock::new(),
        }
    }

    /// Branche les stations sœurs (une fois).
    pub fn set_link(&self, link: Arc<dyn Link>) {
        let _ = self.link.set(link);
    }

    /// Branche BRO premier répondant (une fois).
    pub fn set_auto(&self, auto: AutoReply) {
        let _ = self.auto.set(auto);
    }

    /// Branche l'amitié entre comptes d'ici, pour « Garder le contact » venu d'une station sœur (une fois).
    pub fn set_befriend(&self, f: Befriend) {
        let _ = self.befriend_fn.set(f);
    }

    /// Visio : port STUN/TURN de la station, secret du relais (identifiants bornés à chaque salle), serveurs supplémentaires
    /// (`{ urls, username?, credential? }`).
    #[must_use]
    pub fn with_ice(mut self, port: Option<u16>, turn: Option<[u8; 32]>, servers: Vec<Value>) -> Self {
        self.ice = Ice { port, turn, servers };
        self
    }

    async fn audit(&self, data: Value) {
        let at = i64::try_from(now()).unwrap_or(0);
        if let Err(e) = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('audit.hello', ?1, ?2)", vec![at.into(), data.to_string().into()]).await {
            eprintln!("accueil : journal indisponible : {e}");
        }
    }

    async fn keys_in(&self, scope: &'static str) -> Vec<String> {
        self.db
            .readers()
            .read(move |c| {
                let mut st = c.prepare_cached("SELECT key FROM kv WHERE scope = ?1 ORDER BY updated_at LIMIT 500")?;
                Ok(st.query_map([scope], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?)
            })
            .await
            .unwrap_or_default()
    }

    async fn has(&self, scope: &'static str, hex: &str) -> bool {
        let h = hex.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT 1 FROM kv WHERE scope = ?1 AND key = ?2", [scope, h.as_str()], |_| Ok(())).is_ok())).await.unwrap_or(false)
    }

    async fn set(&self, scope: &'static str, hex: &str, on: bool) -> Result<(), HelloError> {
        let w = self.db.writer();
        let r = if on {
            w.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, '1', ?3)", vec![scope.to_owned().into(), hex.to_owned().into(), i64::try_from(now()).unwrap_or(0).into()]).await
        } else {
            w.execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![scope.to_owned().into(), hex.to_owned().into()]).await
        };
        r.map(|_| ()).map_err(|e| HelloError::Internal(e.to_string()))
    }

    /// Qui peut répondre : pour le site d'un membre, lui seul (s'il l'a choisi et que son application est ouverte) ; pour la
    /// station, les volontaires dont l'application est ouverte.
    async fn available(&self, owner: Option<&str>) -> Vec<String> {
        match owner {
            Some(o) => {
                if self.has(SITE, o).await && self.bus.is_listening(o) { vec![o.to_owned()] } else { Vec::new() }
            }
            None => self.keys_in(SCOPE).await.into_iter().filter(|h| self.bus.is_listening(h)).collect(),
        }
    }

    /// Nom de l'accompagnant tel que le visiteur le voit : son profil, sinon une formule neutre (jamais son e-mail ni sa clé).
    async fn helper_name(&self, hex: &str) -> String {
        let n = crate::friends::display_name(&self.db, hex, None).await;
        if n.starts_with('…') { "Un membre de la station".to_owned() } else { n }
    }

    fn tell(&self, to: &str, source: &str, message: &str, data: Value) {
        self.bus.publish_to(Audience::Owner(to.to_owned()), "hello", source, message, Some(data));
    }

    fn allow_ip(&self, ip: Option<IpAddr>) -> Result<(), HelloError> {
        let t = now();
        let mut k = locked(&self.knocks);
        k.retain(|_, v| {
            v.retain(|at| t.saturating_sub(*at) < KNOCK_WINDOW_SECS);
            !v.is_empty()
        });
        let mine = k.entry(ip.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))).or_default();
        if mine.len() >= KNOCKS_PER_IP {
            return Err(HelloError::Busy("plusieurs demandes viennent déjà de votre réseau : patientez quelques minutes".into()));
        }
        mine.push(t);
        Ok(())
    }

    /// Y a-t-il quelqu'un pour accueillir ? `{ open, helpers, names, notes }` (public : prénoms des profils seulement ; `notes` :
    /// on peut laisser un mot au membre dont c'est le site).
    pub async fn status(&self, owner: Option<&str>) -> Value {
        let owner = owner.filter(|o| is_hex64(o));
        let here = self.available(owner).await;
        let mut names = Vec::new();
        for h in here.iter().take(MAX_NAMES) {
            let n = crate::friends::display_name(&self.db, h, None).await;
            if !n.starts_with('…') {
                names.push(n);
            }
        }
        let notes = match owner {
            Some(o) => self.has(SITE, o).await,
            None => false,
        };
        // Personne ici : les stations sœurs peuvent répondre (la station seulement ; le site d'un membre reste à lui).
        let sisters = if owner.is_none() { self.sister_helpers() } else { 0 };
        json!({ "open": !here.is_empty() || sisters > 0, "helpers": here.len() + sisters, "names": names, "notes": notes })
    }

    /// Un visiteur demande de l'aide. `topic` (sujet choisi) ou `text` (sa phrase) est requis ; `page` est le chemin de la page ;
    /// `owner` : la clé du membre dont c'est le site (lui seul répondra). Rend `{ room, token, until }` : le jeton n'est donné qu'ici.
    ///
    /// # Errors
    /// Saisie invalide, personne de disponible, trop de demandes depuis cette adresse ou trop de visiteurs en attente.
    pub async fn knock(&self, ip: Option<IpAddr>, topic: &str, text: &str, page: &str, lang: &str, owner: Option<&str>) -> Result<Value, HelloError> {
        let (topic, text) = (clean(topic, 120), clean(text, MAX_TEXT));
        if topic.chars().count() > 120 || text.chars().count() > MAX_TEXT {
            return Err(HelloError::Invalid(format!("message trop long ({MAX_TEXT} caractères au plus)")));
        }
        if topic.is_empty() && text.is_empty() {
            return Err(HelloError::Invalid("dites en quelques mots ce qui vous bloque".into()));
        }
        if owner.is_some_and(|o| !is_hex64(o)) {
            return Err(HelloError::Invalid("site inconnu".into()));
        }
        let page = if page.starts_with('/') && page.len() <= 200 && page.bytes().all(|b| b.is_ascii_graphic()) { page.split(['?', '#']).next().unwrap_or("/").to_owned() } else { "/".to_owned() };
        let lang = if (2..=5).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') { lang.to_ascii_lowercase() } else { "fr".to_owned() };
        let helpers = self.available(owner).await;
        let overflow = helpers.is_empty() && owner.is_none() && self.sister_helpers() > 0;
        if helpers.is_empty() && !overflow {
            return Err(HelloError::Closed);
        }
        self.allow_ip(ip)?;
        let t = now();
        let mut raw = [0u8; 40];
        getrandom::fill(&mut raw).map_err(|e| HelloError::Internal(format!("aléa du système indisponible : {e}")))?;
        let (id, token) = (hex::encode(&raw[..8]), hex::encode(&raw[8..]));
        let first: Vec<Value> = if text.is_empty() { Vec::new() } else { vec![json!({ "from": "visitor", "text": text, "at": t })] };
        let (tx, _) = broadcast::channel(256);
        let room = Arc::new(Room {
            id: id.clone(),
            token: hash(&token),
            topic: topic.clone(),
            page: page.clone(),
            lang,
            owner: owner.map(str::to_owned),
            opened: t,
            until: t + ROOM_SECS,
            st: Mutex::new(RoomState { helper: None, msgs: first, ended: None, listening: 0, quiet_since: t, guide: Guide::Off, beat: (0, 0), used: Vec::new(), auto: 0, auto_seen: 0, auto_busy: false, offered: false, friend: None }),
            tx,
        });
        {
            let mut rooms = locked(&self.rooms);
            if rooms.values().filter(|r| locked(&r.st).helper.is_none()).count() >= MAX_WAITING {
                return Err(HelloError::Busy("beaucoup de monde attend déjà : réessayez dans quelques minutes".into()));
            }
            rooms.insert(id.clone(), room.clone());
        }
        let what = if topic.is_empty() { text.chars().take(80).collect() } else { topic.clone() };
        let where_ = if owner.is_some() { "sur votre site" } else { "sur la station" };
        for h in &helpers {
            self.tell(h, "hello:knock", &format!("🙋 Un visiteur demande un coup de main {where_} : {what}"), json!({ "hello": id, "page": page }));
        }
        if overflow {
            self.offer_to_sisters(&room);
        }
        self.audit(json!({ "event": "knock", "room": id, "page": page, "site": owner, "rung": helpers.len(), "sisters": overflow })).await;
        Ok(json!({ "room": id, "token": token, "until": room.until }))
    }

    fn visitor_room(&self, room: &str, token: &str) -> Result<Arc<Room>, HelloError> {
        let r = locked(&self.rooms).get(room).cloned().ok_or(HelloError::NotFound)?;
        if token.len() != 64 || hash(token) != r.token {
            return Err(HelloError::NotFound);
        }
        Ok(r)
    }

    fn helper_room(&self, hex: &str, room: &str) -> Result<Arc<Room>, HelloError> {
        let r = locked(&self.rooms).get(room).cloned().ok_or(HelloError::NotFound)?;
        if locked(&r.st).helper.as_ref().is_some_and(|h| h.0 == hex) { Ok(r) } else { Err(HelloError::NotFound) }
    }

    /// Ouvre un flux sur la salle pour un côté : l'état et les messages, puis la suite filtrée. Se ferme à la fin de la salle.
    fn feed(r: Arc<Room>, side: Side) -> Feed {
        let (tx, rx) = mpsc::channel(128);
        let mut sub = r.tx.subscribe();
        let (state, backlog) = {
            let mut s = locked(&r.st);
            if side == Side::Visitor {
                s.listening += 1;
            }
            (r.state_json(&s), s.msgs.clone())
        };
        let guard = (side == Side::Visitor).then(|| Listening(r));
        tokio::spawn(async move {
            let _guard = guard;
            let mut ended = state["state"] == "ended";
            for (k, v) in std::iter::once(("state", state)).chain(backlog.into_iter().map(|m| ("msg", m))) {
                if tx.send((k.to_owned(), Arc::from(v.to_string()))).await.is_err() {
                    return;
                }
            }
            while !ended {
                tokio::select! {
                    ev = sub.recv() => match ev {
                        Ok((k, d)) => {
                            let out = match (k.as_str(), side) {
                                ("state" | "msg" | "guide", _) | ("point", Side::Visitor) | ("view", Side::Helper) => k.clone(),
                                ("rtc>v", Side::Visitor) | ("rtc>h", Side::Helper) => "rtc".to_owned(),
                                _ => continue,
                            };
                            ended = k == "state" && d.contains("\"state\":\"ended\"");
                            if tx.send((out, d)).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    () = tx.closed() => break,
                }
            }
        });
        rx
    }

    /// Flux du visiteur : état, messages, guidage, gestes de l'accompagnant, poignée de main WebRTC.
    ///
    /// # Errors
    /// Salle inconnue ou jeton faux.
    pub fn events(&self, room: &str, token: &str) -> Result<Feed, HelloError> {
        Ok(Self::feed(self.visitor_room(room, token)?, Side::Visitor))
    }

    /// Flux de l'accompagnant pour une salle qu'il a prise : état, messages, guidage, où en est le visiteur, poignée de main.
    ///
    /// # Errors
    /// Pas l'accompagnant de cette salle.
    pub async fn watch(&self, hex: &str, room: &str) -> Result<Feed, HelloError> {
        if let Some(peer) = self.remote_mine(hex, room) {
            let link = self.link.get().ok_or(HelloError::NotFound)?.clone();
            return link.watch(peer, json!({ "op": "watch", "room": room, "hex": hex })).await.map_err(|e| HelloError::Internal(format!("station du visiteur injoignable : {e}")));
        }
        Ok(Self::feed(self.helper_room(hex, room)?, Side::Helper))
    }

    fn push(&self, r: &Room, msg: Value) -> Result<(), HelloError> {
        {
            let mut s = locked(&r.st);
            if s.ended.is_some() {
                return Err(HelloError::NotFound);
            }
            if s.msgs.len() >= MAX_MSGS {
                return Err(HelloError::Busy("cette conversation est très longue : terminez-la et recommencez".into()));
            }
            s.msgs.push(msg.clone());
        }
        r.emit("msg", &msg);
        Ok(())
    }

    fn text_of(raw: &str) -> Result<String, HelloError> {
        let text = clean(raw, MAX_TEXT);
        if text.is_empty() {
            return Err(HelloError::Invalid("message vide".into()));
        }
        if text.chars().count() > MAX_TEXT {
            return Err(HelloError::Invalid(format!("message trop long ({MAX_TEXT} caractères au plus)")));
        }
        Ok(text)
    }

    /// Message du visiteur.
    ///
    /// # Errors
    /// Salle inconnue, jeton faux, message vide ou trop long, salle pleine.
    pub fn visitor_say(&self, room: &str, token: &str, text: &str) -> Result<Value, HelloError> {
        let r = self.visitor_room(room, token)?;
        let text = Self::text_of(text)?;
        let msg = json!({ "from": "visitor", "text": text, "at": now() });
        self.push(&r, msg.clone())?;
        if let Some((h, _)) = locked(&r.st).helper.clone() {
            self.tell(&h, "hello:msg", "💬 Nouveau message du visiteur", json!({ "hello": r.id, "msg": msg }));
        }
        Ok(json!({ "ok": true }))
    }

    /// Le visiteur s'en va : la salle est fermée.
    ///
    /// # Errors
    /// Salle inconnue ou jeton faux.
    pub async fn visitor_leave(&self, room: &str, token: &str) -> Result<Value, HelloError> {
        let r = self.visitor_room(room, token)?;
        self.end(&r, "left").await;
        Ok(json!({ "ended": true }))
    }

    /// Ferme la salle : état « terminé » aux deux côtés, nouvelle aux accompagnants concernés, salle oubliée ; si elle était
    /// prise, « Garder le contact » reste possible [`AFTERGLOW_SECS`].
    async fn end(&self, r: &Arc<Room>, reason: &'static str) {
        let (helper, used) = {
            let mut s = locked(&r.st);
            if s.ended.is_some() {
                return;
            }
            s.ended = Some(reason);
            s.guide = Guide::Off;
            let state = r.state_json(&s);
            let out = (s.helper.clone(), s.used.clone());
            drop(s);
            r.emit("state", &state);
            out
        };
        locked(&self.rooms).remove(&r.id);
        let t = now();
        if let Some((h, _)) = &helper {
            let mut glow = locked(&self.afterglow);
            glow.retain(|_, v| v.1 > t);
            glow.insert(r.token, (h.clone(), t + AFTERGLOW_SECS, r.id.clone()));
        }
        let to = match &helper {
            Some((h, _)) if !h.contains('/') => vec![h.clone()],
            Some(_) => Vec::new(), // accompagnant d'une station sœur : son flux lui dit « terminé »
            None => self.available(r.owner.as_deref()).await,
        };
        if locked(&r.st).offered {
            self.tell_sisters(json!({ "op": "taken", "room": r.id }));
        }
        for h in &to {
            self.tell(h, "hello:ended", "La conversation d'accueil est terminée", json!({ "hello": r.id, "reason": reason }));
        }
        self.audit(json!({ "event": "end", "room": r.id, "reason": reason, "helper": helper.map(|h| h.0), "used": used, "msgs": locked(&r.st).msgs.len(), "secs": t.saturating_sub(r.opened) })).await;
    }

    /// Ferme les salles échues ou abandonnées. Appelée régulièrement par [`Self::spawn_reaper`].
    pub async fn sweep(&self) {
        let t = now();
        let due: Vec<(Arc<Room>, &'static str)> = locked(&self.rooms)
            .values()
            .filter_map(|r| {
                let s = locked(&r.st);
                if t >= r.until {
                    Some((r.clone(), "expired"))
                } else if s.listening == 0 && t.saturating_sub(s.quiet_since) >= IDLE_SECS {
                    Some((r.clone(), "idle"))
                } else {
                    None
                }
            })
            .collect();
        for (r, why) in due {
            self.end(&r, why).await;
        }
        locked(&self.afterglow).retain(|_, v| v.1 > t);
        locked(&self.remote).retain(|_, v| t.saturating_sub(v.seen) < if v.mine.is_some() { ROOM_SECS + AFTERGLOW_SECS } else { SISTERS_FRESH_SECS * 2 });
        self.auto_replies().await;
    }

    /// Lance le balayage des salles et des réponses automatiques (toutes les 10 s) et la relève des stations sœurs (toutes
    /// les 30 s).
    #[must_use]
    pub fn spawn_reaper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(10));
            for n in 0u64.. {
                every.tick().await;
                let Some(me) = me.upgrade() else { break };
                me.sweep().await;
                if n % 3 == 0 {
                    me.refresh_sisters().await;
                }
            }
        })
    }

    // ── ② Guider sur la page ──

    /// L'accompagnant propose (`on`) ou arrête le guidage. Le visiteur doit l'accepter ([`Self::consent`]).
    ///
    /// # Errors
    /// Pas l'accompagnant de cette salle.
    pub async fn guide(&self, hex: &str, room: &str, on: bool) -> Result<Value, HelloError> {
        if let Some(peer) = self.remote_mine(hex, room) {
            return self.forward(peer, json!({ "op": "guide", "room": room, "hex": hex, "on": on })).await;
        }
        self.guide_here(hex, room, on)
    }

    fn guide_here(&self, hex: &str, room: &str, on: bool) -> Result<Value, HelloError> {
        let r = self.helper_room(hex, room)?;
        let g = {
            let mut s = locked(&r.st);
            s.guide = match (on, s.guide) {
                (true, Guide::On) => Guide::On,
                (true, _) => Guide::Asked,
                (false, _) => Guide::Off,
            };
            s.guide
        };
        r.emit("guide", &json!({ "guide": g.as_str(), "by": "helper" }));
        Ok(json!({ "guide": g.as_str() }))
    }

    /// Le visiteur accorde (ou retire) le guidage ; il peut aussi le demander lui-même (« Montrer mon écran » l'accorde).
    ///
    /// # Errors
    /// Salle inconnue, jeton faux, salle pas encore prise.
    pub fn consent(&self, room: &str, token: &str, yes: bool) -> Result<Value, HelloError> {
        let r = self.visitor_room(room, token)?;
        let g = {
            let mut s = locked(&r.st);
            if s.helper.is_none() && yes {
                return Err(HelloError::Forbidden("personne ne vous accompagne encore".into()));
            }
            s.guide = if yes { Guide::On } else { Guide::Off };
            s.guide
        };
        if yes {
            r.mark("guide");
        }
        r.emit("guide", &json!({ "guide": g.as_str(), "by": "visitor" }));
        Ok(json!({ "guide": g.as_str() }))
    }

    fn guided(r: &Room) -> Result<(), HelloError> {
        if locked(&r.st).guide == Guide::On { Ok(()) } else { Err(HelloError::Forbidden("le visiteur n'a pas accepté d'être guidé".into())) }
    }

    /// Où en est le visiteur sur sa page (guidage accordé seulement) : chemin, élément, défilement, champ rempli ou valide —
    /// jamais une valeur. `{ private: true }` pendant un moment privé.
    ///
    /// # Errors
    /// Salle inconnue, jeton faux, guidage non accordé, état invalide, trop de signaux.
    pub fn view(&self, room: &str, token: &str, raw: &Value) -> Result<Value, HelloError> {
        let r = self.visitor_room(room, token)?;
        Self::guided(&r)?;
        let v = view_of(raw)?;
        r.live()?;
        r.emit("view", &v);
        Ok(json!({ "ok": true }))
    }

    /// L'accompagnant montre un endroit (guidage accordé seulement).
    ///
    /// # Errors
    /// Pas l'accompagnant, guidage non accordé, geste invalide, trop de signaux.
    pub async fn point(&self, hex: &str, room: &str, raw: &Value) -> Result<Value, HelloError> {
        if let Some(peer) = self.remote_mine(hex, room) {
            return self.forward(peer, json!({ "op": "point", "room": room, "hex": hex, "body": raw })).await;
        }
        self.point_here(hex, room, raw)
    }

    fn point_here(&self, hex: &str, room: &str, raw: &Value) -> Result<Value, HelloError> {
        let r = self.helper_room(hex, room)?;
        Self::guided(&r)?;
        let name = locked(&r.st).helper.as_ref().map(|h| h.1.clone()).unwrap_or_default();
        let v = point_of(raw, &name)?;
        r.live()?;
        r.emit("point", &v);
        Ok(json!({ "ok": true }))
    }

    // ── ③ Montrer son écran, 📹 visio ──

    /// Signal WebRTC du visiteur vers l'accompagnant (salle prise seulement).
    ///
    /// # Errors
    /// Salle inconnue, jeton faux, pas encore d'accompagnant, signal invalide, trop de signaux.
    pub fn visitor_signal(&self, room: &str, token: &str, raw: &Value) -> Result<Value, HelloError> {
        let r = self.visitor_room(room, token)?;
        if locked(&r.st).helper.is_none() {
            return Err(HelloError::Forbidden("personne ne vous accompagne encore".into()));
        }
        let v = rtc_of(raw)?;
        r.live()?;
        if v["type"] == "offer" {
            r.mark(if v["media"] == "screen" { "screen" } else { "visio" });
        }
        r.emit("rtc>h", &v);
        Ok(json!({ "ok": true }))
    }

    /// Signal WebRTC de l'accompagnant vers le visiteur.
    ///
    /// # Errors
    /// Pas l'accompagnant, signal invalide, trop de signaux.
    pub async fn helper_signal(&self, hex: &str, room: &str, raw: &Value) -> Result<Value, HelloError> {
        if let Some(peer) = self.remote_mine(hex, room) {
            return self.forward(peer, json!({ "op": "signal", "room": room, "hex": hex, "body": raw })).await;
        }
        self.signal_here(hex, room, raw)
    }

    fn signal_here(&self, hex: &str, room: &str, raw: &Value) -> Result<Value, HelloError> {
        let r = self.helper_room(hex, room)?;
        let v = rtc_of(raw)?;
        r.live()?;
        r.emit("rtc>v", &v);
        Ok(json!({ "ok": true }))
    }

    /// Serveurs de traversée pour le visiteur : STUN de la station et, si le relais est actif, des identifiants valables pour
    /// **cette salle seule** et jusqu'à son échéance.
    ///
    /// # Errors
    /// Salle inconnue, jeton faux, pas encore d'accompagnant.
    pub fn ice(&self, room: &str, token: &str) -> Result<Value, HelloError> {
        let r = self.visitor_room(room, token)?;
        if locked(&r.st).helper.is_none() {
            return Err(HelloError::Forbidden("personne ne vous accompagne encore".into()));
        }
        let t = now();
        let turn = match (self.ice.port, self.ice.turn.as_ref()) {
            (Some(_), Some(secret)) => {
                let (u, c) = crate::turn::credentials(secret, &format!("hello-{}", r.id), t, r.until.saturating_sub(t).max(60));
                Some(json!({ "username": u, "credential": c }))
            }
            _ => None,
        };
        Ok(json!({ "stun_port": self.ice.port, "turn": turn, "servers": self.ice.servers }))
    }

    // ── La boucle : « Garder le contact » ──

    /// L'accompagnant du visiteur porteur de `token` (salle en cours, ou terminée depuis moins de [`AFTERGLOW_SECS`]) : la
    /// station en fait l'ami réciproque de `account` (compte que le visiteur vient de créer, ou le sien). Une seule fois.
    ///
    /// # Errors
    /// Jeton inconnu ou périmé, salle jamais prise, ou le compte est l'accompagnant lui-même.
    ///
    /// Rend `(clé de l'accompagnant, son nom)`. Accompagnant d'une station sœur : celle-ci est priée de faire sa part (il suit le
    /// nouveau compte) ; ici, le nouveau compte le suit (fait par l'appelant).
    pub async fn befriend_target(&self, token: &str, account: &str) -> Result<(String, String), HelloError> {
        if token.len() != 64 {
            return Err(HelloError::NotFound);
        }
        let h = hash(token);
        let live = locked(&self.rooms).values().find(|r| r.token == h).cloned();
        let (helper, name, room) = match live {
            Some(r) => locked(&r.st).helper.clone().map(|x| (x.0, x.1, r.id.clone())),
            None => {
                let t = now();
                let glow = locked(&self.afterglow).remove(&h).filter(|v| v.1 > t);
                match glow {
                    Some((helper, _, room)) => {
                        let name = if helper.contains('/') { "Votre accompagnant".to_owned() } else { self.helper_name(&helper).await };
                        Some((helper, name, room))
                    }
                    None => None,
                }
            }
        }
        .ok_or(HelloError::NotFound)?;
        let (via, hex) = match helper.split_once('/') {
            Some((peer, hex)) => (Some(peer.to_owned()), hex.to_owned()),
            None => (None, helper.clone()),
        };
        if hex == account {
            return Err(HelloError::Invalid("c'est votre propre compte".into()));
        }
        // Une seule fois, même salle encore ouverte.
        if let Some(r) = locked(&self.rooms).values().find(|r| r.token == h) {
            if r.st.lock().is_ok_and(|s| s.used.contains(&"friend")) {
                return Err(HelloError::NotFound);
            }
            r.mark("friend");
            locked(&r.st).friend = Some(account.to_owned());
        }
        match via {
            Some(peer) => {
                if let Some(link) = self.link.get().cloned() {
                    let msg = json!({ "op": "friend", "room": room, "hex": hex, "account": account });
                    tokio::spawn(async move {
                        if let Err(e) = link.call(peer, msg).await {
                            eprintln!("accueil : la station de l'accompagnant n'a pas reçu l'amitié : {e}");
                        }
                    });
                }
            }
            None => {
                let newcomer = crate::friends::display_name(&self.db, account, None).await;
                let who = if newcomer.starts_with('…') { "Le visiteur que vous avez accueilli".to_owned() } else { newcomer };
                self.tell(&hex, "hello:friend", &format!("🤝 {who} a gardé le contact : vous êtes maintenant amis"), json!({ "friend": account }));
            }
        }
        self.audit(json!({ "event": "befriend", "helper": helper, "account": account })).await;
        let name = if name.is_empty() { self.helper_name(&hex).await } else { name };
        Ok((hex, name))
    }

    // ── Côté membre ──

    /// Ce que voit un membre dans l'écran *Accueillir* : ses choix, la file d'attente, ses salles et les mots laissés sur son site.
    pub async fn overview(&self, hex: &str) -> Value {
        let (volunteer, site) = (self.has(SCOPE, hex).await, self.has(SITE, hex).await);
        let rooms: Vec<Arc<Room>> = locked(&self.rooms).values().cloned().collect();
        let (mut waiting, mut mine) = (Vec::new(), Vec::new());
        for r in rooms {
            let s = locked(&r.st);
            if s.ended.is_some() {
                continue;
            }
            match (&s.helper, r.owner.as_deref()) {
                (None, Some(o)) if o == hex => waiting.push(r.summary(&s)),
                (None, None) if volunteer => waiting.push(r.summary(&s)),
                (Some((h, _)), _) if h == hex => mine.push(r.summary(&s)),
                _ => {}
            }
        }
        // Demandes des stations sœurs : à prendre (volontaires d'ici), ou prises par ce membre (état relu chez elles).
        let (offered, taken): (Vec<_>, Vec<_>) = {
            let rem = locked(&self.remote);
            let fresh = |v: &&Remote| now().saturating_sub(v.seen) < SISTERS_FRESH_SECS * 2;
            (
                if volunteer { rem.values().filter(|v| v.mine.is_none()).filter(fresh).map(|v| v.summary.clone()).collect() } else { Vec::new() },
                rem.iter().filter(|(_, v)| v.mine.as_deref() == Some(hex) && !v.summary.is_null()).map(|(k, v)| (k.clone(), v.peer.clone())).collect(),
            )
        };
        waiting.extend(offered.into_iter().map(|mut v| {
            v["elsewhere"] = json!(true);
            v
        }));
        for (room, peer) in taken {
            match self.forward(peer, json!({ "op": "summary", "room": room, "hex": hex })).await {
                Ok(mut v) => {
                    v["elsewhere"] = json!(true);
                    mine.push(v);
                }
                // Salle terminée là-bas : plus montrée, mais gardée le temps de « Garder le contact » (balayage).
                Err(HelloError::NotFound) => {
                    if let Some(r) = locked(&self.remote).get_mut(&room) {
                        r.summary = Value::Null;
                    }
                }
                Err(_) => {}
            }
        }
        waiting.sort_by_key(|v| v["since"].as_u64());
        mine.sort_by_key(|v| v["since"].as_u64());
        // `named` : le profil porte un nom ; sinon le visiteur voit « Un membre de la station » et l'écran invite à en mettre un.
        let named = !crate::friends::display_name(&self.db, hex, None).await.starts_with('…');
        json!({ "available": volunteer, "site": site, "listening": self.bus.is_listening(hex), "name": self.helper_name(hex).await, "named": named, "waiting": waiting, "mine": mine, "notes": self.notes(hex).await, "bot": self.has(BOT, "station").await, "bot_ready": self.auto.get().is_some(), "captain": self.is_captain(hex).await })
    }

    /// Le membre choisit d'accueillir les visiteurs de la station (ou plus). En se retirant, il garde les salles déjà prises.
    ///
    /// # Errors
    /// Base indisponible.
    pub async fn set_available(&self, hex: &str, on: bool) -> Result<Value, HelloError> {
        self.set(SCOPE, hex, on).await?;
        Ok(self.overview(hex).await)
    }

    /// Le membre ouvre (ou ferme) la bulle de **son** site public : on lui écrit en direct, ou on lui laisse un mot.
    ///
    /// # Errors
    /// Base indisponible.
    pub async fn set_site(&self, hex: &str, on: bool) -> Result<Value, HelloError> {
        self.set(SITE, hex, on).await?;
        Ok(self.overview(hex).await)
    }


    /// Le membre prend une demande en attente : la première prise l'emporte. Sur un site, seul son auteur la prend.
    ///
    /// # Errors
    /// Membre non volontaire (ou pas l'auteur du site), salle inconnue ou déjà prise, trop de salles ouvertes.
    pub async fn take(&self, hex: &str, room: &str) -> Result<Value, HelloError> {
        if !locked(&self.rooms).contains_key(room) {
            return self.take_elsewhere(hex, room).await;
        }
        let owner = locked(&self.rooms).get(room).map(|r| r.owner.clone()).ok_or(HelloError::NotFound)?;
        match &owner {
            Some(o) if o != hex => return Err(HelloError::Forbidden("cette personne écrit à l'auteur du site".into())),
            None if !self.has(SCOPE, hex).await => return Err(HelloError::Forbidden("activez d'abord « Je suis disponible pour accueillir »".into())),
            _ => {}
        }
        let name = self.helper_name(hex).await;
        let r = {
            let rooms = locked(&self.rooms);
            if rooms.values().filter(|r| locked(&r.st).helper.as_ref().is_some_and(|h| h.0 == hex)).count() >= MAX_ROOMS_PER_HELPER {
                return Err(HelloError::Busy(format!("vous accueillez déjà {MAX_ROOMS_PER_HELPER} personnes")));
            }
            let r = rooms.get(room).cloned().ok_or(HelloError::NotFound)?;
            let mut s = locked(&r.st);
            if s.ended.is_some() {
                return Err(HelloError::NotFound);
            }
            if s.helper.is_some() {
                return Err(HelloError::Busy("un autre membre accueille déjà cette personne".into()));
            }
            s.helper = Some((hex.to_owned(), name));
            let state = r.state_json(&s);
            drop(s);
            r.emit("state", &state);
            r
        };
        if owner.is_none() {
            for h in self.available(None).await.iter().filter(|h| *h != hex) {
                self.tell(h, "hello:taken", "Une demande d'accueil a été prise", json!({ "hello": r.id }));
            }
        }
        if locked(&r.st).offered {
            self.tell_sisters(json!({ "op": "taken", "room": r.id }));
        }
        self.audit(json!({ "event": "take", "room": r.id, "helper": hex })).await;
        let s = locked(&r.st);
        Ok(r.summary(&s))
    }

    /// Réponse de l'accompagnant.
    ///
    /// # Errors
    /// Pas l'accompagnant de cette salle, message vide ou trop long, salle pleine.
    pub async fn helper_say(&self, hex: &str, room: &str, text: &str) -> Result<Value, HelloError> {
        self.helper_say_as(hex, room, text, false).await
    }

    /// Réponse au nom du membre ; `auto` : écrite par son agent (MCP), montrée comme « réponse automatique ».
    ///
    /// # Errors
    /// Comme [`Self::helper_say`].
    pub async fn helper_say_as(&self, hex: &str, room: &str, text: &str, auto: bool) -> Result<Value, HelloError> {
        if let Some(peer) = self.remote_mine(hex, room) {
            return self.forward(peer, json!({ "op": "say", "room": room, "hex": hex, "text": text, "auto": auto })).await;
        }
        self.say_here(hex, room, text, auto)
    }

    fn say_here(&self, hex: &str, room: &str, text: &str, auto: bool) -> Result<Value, HelloError> {
        let r = self.helper_room(hex, room)?;
        let text = Self::text_of(text)?;
        let name = locked(&r.st).helper.as_ref().map(|h| h.1.clone()).unwrap_or_default();
        let mut msg = json!({ "from": "helper", "name": name, "text": text, "at": now() });
        if auto {
            msg["auto"] = json!(true);
        }
        self.push(&r, msg)?;
        Ok(json!({ "ok": true }))
    }

    /// L'accompagnant termine la conversation.
    ///
    /// # Errors
    /// Pas l'accompagnant de cette salle.
    pub async fn helper_end(&self, hex: &str, room: &str) -> Result<Value, HelloError> {
        if let Some(peer) = self.remote_mine(hex, room) {
            return self.forward(peer, json!({ "op": "end", "room": room, "hex": hex })).await;
        }
        let r = self.helper_room(hex, room)?;
        self.end(&r, "closed").await;
        Ok(json!({ "ended": true }))
    }

    // ── Débordement vers les stations sœurs (`hello_p2p`) ──
    //
    // La salle reste sur la station du visiteur (A). Personne n'est là pour accueillir ? A l'offre à ses sœurs de confiance
    // (`ring`), qui la montrent à leurs volontaires ; l'un d'eux la prend (`take`) et l'accompagne d'ici : chaque geste passe à A
    // par le maillage. Anti-cascade : une station ne montre jamais à ses sœurs que ses **propres** visiteurs, et ne compte que ses
    // **propres** accompagnants.

    /// Accompagnants disponibles chez les sœurs (relevé récent seulement).
    fn sister_helpers(&self) -> usize {
        let (at, n) = *locked(&self.sister_help);
        if now().saturating_sub(at) <= SISTERS_FRESH_SECS { n } else { 0 }
    }

    /// Station sœur de la salle `room`, si ce membre d'ici l'a prise.
    fn remote_mine(&self, hex: &str, room: &str) -> Option<String> {
        locked(&self.remote).get(room).filter(|r| r.mine.as_deref() == Some(hex)).map(|r| r.peer.clone())
    }

    async fn forward(&self, peer: String, msg: Value) -> Result<Value, HelloError> {
        let link = self.link.get().ok_or(HelloError::NotFound)?.clone();
        let v = link.call(peer, msg).await.map_err(|e| HelloError::Internal(format!("station du visiteur injoignable : {e}")))?;
        unwire(&v)
    }

    /// Message à toutes les sœurs, sans attendre (prise, fin).
    fn tell_sisters(&self, msg: Value) {
        self.tell_sisters_but(msg, None);
    }

    /// Comme [`Self::tell_sisters`], sauf à `but` (la station qui vient de prendre la salle : elle le sait déjà).
    fn tell_sisters_but(&self, msg: Value, but: Option<String>) {
        let Some(link) = self.link.get().cloned() else { return };
        tokio::spawn(async move {
            for peer in link.sisters().await.into_iter().filter(|p| Some(p) != but.as_ref()) {
                let _ = link.call(peer, msg.clone()).await;
            }
        });
    }

    fn offer_to_sisters(&self, r: &Arc<Room>) {
        let summary = {
            let mut s = locked(&r.st);
            s.offered = true;
            r.summary(&s)
        };
        self.tell_sisters(json!({ "op": "ring", "room": summary }));
    }

    /// Relève ce que disent les sœurs : leurs accompagnants disponibles et les demandes qu'elles offrent.
    pub async fn refresh_sisters(&self) {
        let Some(link) = self.link.get().cloned() else { return };
        let sisters = link.sisters().await;
        let asks = sisters.iter().map(|p| {
            let (link, p) = (link.clone(), p.clone());
            async move {
                let status = link.call(p.clone(), json!({ "op": "status" })).await.ok().and_then(|v| unwire(&v).ok());
                let waiting = link.call(p.clone(), json!({ "op": "waiting" })).await.ok().and_then(|v| unwire(&v).ok());
                (p, status, waiting)
            }
        });
        let answers = futures_util::future::join_all(asks).await;
        let t = now();
        let mut helpers = 0;
        let mut fresh = Vec::new();
        {
            let mut rem = locked(&self.remote);
            for (peer, status, waiting) in answers {
                helpers += status.and_then(|v| v["helpers"].as_u64()).map_or(0, |n| usize::try_from(n.min(50)).unwrap_or(0));
                let Some(list) = waiting.and_then(|v| v.as_array().cloned()) else { continue };
                let offered: Vec<String> = list.iter().filter_map(|v| v["room"].as_str().map(str::to_owned)).collect();
                rem.retain(|k, v| v.peer != peer || v.mine.is_some() || offered.contains(k));
                for v in list.into_iter().take(MAX_WAITING) {
                    if let Some(room) = v["room"].as_str().filter(|r| r.len() <= 32).map(str::to_owned) {
                        match rem.get_mut(&room) {
                            Some(e) if e.peer == peer => {
                                e.summary = v;
                                e.seen = t;
                            }
                            Some(_) => {}
                            None => {
                                fresh.push(v.clone());
                                rem.insert(room, Remote { peer: peer.clone(), summary: v, mine: None, seen: t });
                            }
                        }
                    }
                }
            }
        }
        *locked(&self.sister_help) = (t, helpers);
        for v in fresh {
            self.ring_volunteers(&v).await;
        }
    }

    async fn ring_volunteers(&self, summary: &Value) {
        let what = summary["topic"].as_str().filter(|t| !t.is_empty()).map(str::to_owned).or_else(|| summary["msgs"][0]["text"].as_str().map(|t| t.chars().take(80).collect())).unwrap_or_default();
        for h in self.available(None).await {
            self.tell(&h, "hello:knock", &format!("🙋 Un visiteur d'une station voisine demande un coup de main : {what}"), json!({ "hello": summary["room"], "elsewhere": true }));
        }
    }

    /// Un membre d'ici prend la demande d'une station sœur.
    async fn take_elsewhere(&self, hex: &str, room: &str) -> Result<Value, HelloError> {
        let peer = locked(&self.remote).get(room).filter(|r| r.mine.is_none()).map(|r| r.peer.clone()).ok_or(HelloError::NotFound)?;
        if !self.has(SCOPE, hex).await {
            return Err(HelloError::Forbidden("activez d'abord « Je suis disponible pour accueillir »".into()));
        }
        let mine = locked(&self.remote).values().filter(|r| r.mine.as_deref() == Some(hex)).count() + locked(&self.rooms).values().filter(|r| locked(&r.st).helper.as_ref().is_some_and(|h| h.0 == hex)).count();
        if mine >= MAX_ROOMS_PER_HELPER {
            return Err(HelloError::Busy(format!("vous accueillez déjà {MAX_ROOMS_PER_HELPER} personnes")));
        }
        let name = self.helper_name(hex).await;
        let mut v = self.forward(peer, json!({ "op": "take", "room": room, "hex": hex, "name": name })).await?;
        if let Some(r) = locked(&self.remote).get_mut(room) {
            r.mine = Some(hex.to_owned());
            r.seen = now();
        }
        for h in self.available(None).await.iter().filter(|h| *h != hex) {
            self.tell(h, "hello:taken", "Une demande d'accueil a été prise", json!({ "hello": room }));
        }
        self.audit(json!({ "event": "take", "room": room, "helper": hex, "elsewhere": true })).await;
        v["elsewhere"] = json!(true);
        Ok(v)
    }

    /// Demandes d'ici offertes aux sœurs : en attente, et personne ici pour accueillir (ou personne n'a répondu à temps).
    async fn offered_here(&self) -> Vec<Value> {
        let alone = self.available(None).await.is_empty();
        let t = now();
        let rooms: Vec<Arc<Room>> = locked(&self.rooms).values().cloned().collect();
        rooms
            .into_iter()
            .filter_map(|r| {
                let mut s = locked(&r.st);
                let open = r.owner.is_none() && s.helper.is_none() && s.ended.is_none() && (alone || t.saturating_sub(r.opened) >= OVERFLOW_SECS);
                open.then(|| {
                    s.offered = true;
                    r.summary(&s)
                })
            })
            .collect()
    }

    /// Une station sœur (`peer`, prouvée par le maillage et reconnue de confiance par `hello_p2p`) s'adresse à nous. Rend la
    /// réponse sur le fil ([`wire`]).
    pub async fn sister(&self, peer: &str, msg: &Value) -> Value {
        let room = msg["room"].as_str().unwrap_or_default();
        let hex = msg["hex"].as_str().filter(|h| is_hex64(h));
        let who = hex.map(|h| remote_helper(peer, h));
        let r = match (msg["op"].as_str().unwrap_or_default(), who.as_deref()) {
            ("status", _) => Ok(json!({ "helpers": self.available(None).await.len() })),
            ("waiting", _) => Ok(json!(self.offered_here().await)),
            ("ring", _) => {
                let v = msg["room"].clone();
                match v["room"].as_str().filter(|r| r.len() <= 32 && !v["site"].as_bool().unwrap_or(false)).map(str::to_owned) {
                    Some(id) => {
                        let fresh = {
                            let mut rem = locked(&self.remote);
                            if rem.len() >= MAX_WAITING * 4 || rem.get(&id).is_some_and(|e| e.peer != peer) {
                                false
                            } else {
                                rem.insert(id, Remote { peer: peer.to_owned(), summary: v.clone(), mine: None, seen: now() }).is_none()
                            }
                        };
                        if fresh {
                            self.ring_volunteers(&v).await;
                        }
                        Ok(json!({ "ok": true }))
                    }
                    None => Err(HelloError::Invalid("demande illisible".into())),
                }
            }
            ("taken", _) => {
                locked(&self.remote).retain(|k, v| !(k == room && v.peer == peer && v.mine.is_none()));
                Ok(json!({ "ok": true }))
            }
            ("take", Some(w)) => self.take_for_sister(w, room, msg["name"].as_str().unwrap_or_default()).await,
            ("say", Some(w)) => self.say_here(w, room, msg["text"].as_str().unwrap_or_default(), msg["auto"].as_bool().unwrap_or(false)),
            ("end", Some(w)) => match self.helper_room(w, room) {
                Ok(r) => {
                    self.end(&r, "closed").await;
                    Ok(json!({ "ended": true }))
                }
                Err(e) => Err(e),
            },
            ("guide", Some(w)) => self.guide_here(w, room, msg["on"].as_bool().unwrap_or(false)),
            ("point", Some(w)) => self.point_here(w, room, &msg["body"]),
            ("signal", Some(w)) => self.signal_here(w, room, &msg["body"]),
            ("summary", Some(w)) => self.helper_room(w, room).map(|r| {
                let s = locked(&r.st);
                r.summary(&s)
            }),
            ("friend", Some(_)) => self.friend_from_sister(peer, room, hex.unwrap_or_default(), msg["account"].as_str().unwrap_or_default()).await,
            _ => Err(HelloError::Invalid("demande inconnue".into())),
        };
        wire(r)
    }

    /// Flux d'accompagnant demandé par une station sœur pour son membre.
    ///
    /// # Errors
    /// Ce membre de cette station n'accompagne pas cette salle.
    pub fn sister_watch(&self, peer: &str, msg: &Value) -> Result<Feed, HelloError> {
        let hex = msg["hex"].as_str().filter(|h| is_hex64(h)).ok_or(HelloError::NotFound)?;
        Ok(Self::feed(self.helper_room(&remote_helper(peer, hex), msg["room"].as_str().unwrap_or_default())?, Side::Helper))
    }

    async fn take_for_sister(&self, who: &str, room: &str, name: &str) -> Result<Value, HelloError> {
        let r = locked(&self.rooms).get(room).cloned().ok_or(HelloError::NotFound)?;
        if r.owner.is_some() || !locked(&r.st).offered {
            return Err(HelloError::Forbidden("cette demande n'est pas offerte aux stations voisines".into()));
        }
        let name = Some(clean(name, 60)).filter(|n| !n.is_empty() && n.chars().count() <= 60).unwrap_or_else(|| "Un membre d'une station voisine".to_owned());
        {
            let rooms = locked(&self.rooms);
            if rooms.values().filter(|x| locked(&x.st).helper.as_ref().is_some_and(|h| h.0 == who)).count() >= MAX_ROOMS_PER_HELPER {
                return Err(HelloError::Busy(format!("vous accueillez déjà {MAX_ROOMS_PER_HELPER} personnes")));
            }
        }
        let state = {
            let mut s = locked(&r.st);
            if s.ended.is_some() {
                return Err(HelloError::NotFound);
            }
            if s.helper.is_some() {
                return Err(HelloError::Busy("un autre membre accueille déjà cette personne".into()));
            }
            s.helper = Some((who.to_owned(), name));
            r.state_json(&s)
        };
        r.emit("state", &state);
        for h in self.available(None).await {
            self.tell(&h, "hello:taken", "Une demande d'accueil a été prise", json!({ "hello": r.id }));
        }
        self.tell_sisters_but(json!({ "op": "taken", "room": r.id }), who.split_once('/').map(|(p, _)| p.to_owned()));
        self.audit(json!({ "event": "take", "room": r.id, "helper": who })).await;
        let s = locked(&r.st);
        Ok(r.summary(&s))
    }

    /// La station du visiteur annonce « Garder le contact » : notre membre `hex`, qui a pris cette salle, suit le nouveau compte.
    async fn friend_from_sister(&self, peer: &str, room: &str, hex: &str, account: &str) -> Result<Value, HelloError> {
        let ok = locked(&self.remote).get(room).is_some_and(|r| r.peer == peer && r.mine.as_deref() == Some(hex));
        if !ok || !is_hex64(account) || account == hex {
            return Err(HelloError::NotFound);
        }
        locked(&self.remote).remove(room); // une seule fois
        let warnings = match self.befriend_fn.get() {
            Some(f) => f(hex.to_owned(), account.to_owned()).await,
            None => vec!["amitié indisponible sur cette station".to_owned()],
        };
        self.tell(hex, "hello:friend", "🤝 Le visiteur que vous avez accueilli a gardé le contact : vous êtes maintenant amis", json!({ "friend": account }));
        self.audit(json!({ "event": "befriend", "helper": hex, "account": account, "elsewhere": true })).await;
        Ok(json!({ "warnings": warnings }))
    }

    // ── BRO premier répondant ──

    async fn is_captain(&self, hex: &str) -> bool {
        let hex = hex.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT 1 FROM identities WHERE hex = ?1 AND hosted = 1 AND role = 'captain'", [hex], |_| Ok(())).is_ok())).await.unwrap_or(false)
    }

    /// Le Capitaine active (ou non) la réponse automatique de BRO pendant l'attente. Le message du visiteur est alors envoyé à
    /// l'IA de la station.
    ///
    /// # Errors
    /// Base indisponible.
    pub async fn set_bot(&self, on: bool) -> Result<(), HelloError> {
        self.set(BOT, "station", on).await
    }

    /// Visiteurs qui attendent depuis [`AUTO_AFTER_SECS`] sans réponse : BRO leur répond (au plus [`MAX_AUTO`] fois par salle).
    async fn auto_replies(&self) {
        let Some(auto) = self.auto.get().cloned() else { return };
        if !self.has(BOT, "station").await {
            return;
        }
        let t = now();
        let due: Vec<(Arc<Room>, AutoAsk)> = locked(&self.rooms)
            .values()
            .filter_map(|r| {
                let mut s = locked(&r.st);
                let last = s.msgs.last();
                let visitor_last = last.is_none_or(|m| m["from"] == "visitor");
                let since = last.and_then(|m| m["at"].as_u64()).unwrap_or(r.opened);
                let fresh = s.msgs.len() != s.auto_seen || (s.msgs.is_empty() && s.auto == 0);
                let go = s.helper.is_none() && s.ended.is_none() && !s.auto_busy && s.auto < MAX_AUTO && visitor_last && fresh && t.saturating_sub(since) >= AUTO_AFTER_SECS;
                go.then(|| {
                    s.auto_busy = true;
                    let msgs = s.msgs.iter().filter_map(|m| m["text"].as_str().map(|x| (m["from"] == "visitor", x.to_owned()))).collect();
                    (r.clone(), AutoAsk { topic: r.topic.clone(), page: r.page.clone(), lang: r.lang.clone(), msgs })
                })
            })
            .collect();
        for (r, ask) in due {
            let auto = auto.clone();
            tokio::spawn(async move {
                let text = auto(ask).await.map(|x| clean(&x, MAX_TEXT)).filter(|x| !x.is_empty());
                let msg = {
                    let mut s = locked(&r.st);
                    s.auto_busy = false;
                    match text {
                        Some(text) if s.helper.is_none() && s.ended.is_none() && s.msgs.len() < MAX_MSGS => {
                            let msg = json!({ "from": "bot", "name": "BRO", "auto": true, "text": text, "at": now() });
                            s.msgs.push(msg.clone());
                            s.auto += 1;
                            s.auto_seen = s.msgs.len();
                            if !s.used.contains(&"bot") {
                                s.used.push("bot");
                            }
                            Some(msg)
                        }
                        _ => {
                            s.auto_seen = s.msgs.len();
                            None
                        }
                    }
                };
                if let Some(m) = msg {
                    r.emit("msg", &m);
                }
            });
        }
    }

    // ── Mots laissés sur le site d'un membre absent ──

    /// Un visiteur laisse un mot au membre dont c'est le site (bulle ouverte, membre absent ou non). `contact` : comment lui
    /// répondre, s'il le souhaite (e-mail, téléphone…), donné par le visiteur lui-même.
    ///
    /// # Errors
    /// Site sans bulle, texte vide ou trop long, trop de demandes depuis cette adresse.
    pub async fn leave_note(&self, ip: Option<IpAddr>, owner: &str, text: &str, contact: &str, page: &str) -> Result<Value, HelloError> {
        if !is_hex64(owner) || !self.has(SITE, owner).await {
            return Err(HelloError::NotFound);
        }
        let text = Self::text_of(text)?;
        let contact = clean(contact, 120);
        if contact.chars().count() > 120 {
            return Err(HelloError::Invalid("contact trop long (120 caractères au plus)".into()));
        }
        self.allow_ip(ip)?;
        let page = if page.starts_with('/') && page.len() <= 200 { page.split(['?', '#']).next().unwrap_or("/").to_owned() } else { "/".to_owned() };
        let mut raw = [0u8; 6];
        getrandom::fill(&mut raw).map_err(|e| HelloError::Internal(format!("aléa du système indisponible : {e}")))?;
        let t = now();
        let id = format!("{owner}/{t:012}-{}", hex::encode(raw));
        let value = json!({ "text": text, "contact": contact, "page": page, "at": t }).to_string();
        let o = owner.to_owned();
        self.db
            .writer()
            .transaction(move |tx| {
                tx.execute("INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", rusqlite::params![NOTES, id, value, i64::try_from(t).unwrap_or(0)])?;
                // Les plus anciens s'effacent au-delà de MAX_NOTES.
                tx.execute(
                    "DELETE FROM kv WHERE scope = ?1 AND key LIKE ?2 || '/%' AND key NOT IN (SELECT key FROM kv WHERE scope = ?1 AND key LIKE ?2 || '/%' ORDER BY key DESC LIMIT ?3)",
                    rusqlite::params![NOTES, o, i64::try_from(MAX_NOTES).unwrap_or(50)],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| HelloError::Internal(e.to_string()))?;
        self.tell(owner, "hello:note", "✉️ Un visiteur de votre site vous a laissé un mot", json!({ "page": page }));
        self.audit(json!({ "event": "note", "owner": owner, "page": page })).await;
        Ok(json!({ "ok": true }))
    }

    /// Mots laissés au membre, du plus récent au plus ancien.
    pub async fn notes(&self, hex: &str) -> Vec<Value> {
        let h = hex.to_owned();
        self.db
            .readers()
            .read(move |c| {
                let mut st = c.prepare_cached("SELECT key, value FROM kv WHERE scope = ?1 AND key LIKE ?2 || '/%' ORDER BY key DESC LIMIT ?3")?;
                let rows = st.query_map(rusqlite::params![NOTES, h, i64::try_from(MAX_NOTES).unwrap_or(50)], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                let mut out = Vec::new();
                for row in rows {
                    let (k, v) = row?;
                    let mut v: Value = serde_json::from_str(&v).unwrap_or(Value::Null);
                    v["id"] = json!(k.rsplit('/').next().unwrap_or_default());
                    out.push(v);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    }

    /// Le membre efface un mot laissé.
    ///
    /// # Errors
    /// Identifiant invalide, base indisponible.
    pub async fn delete_note(&self, hex: &str, id: &str) -> Result<Value, HelloError> {
        if id.is_empty() || id.len() > 40 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(HelloError::Invalid("mot inconnu".into()));
        }
        self.db.writer().execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![NOTES.to_owned().into(), format!("{hex}/{id}").into()]).await.map_err(|e| HelloError::Internal(e.to_string()))?;
        Ok(json!({ "notes": self.notes(hex).await }))
    }
}

/// Le site public de ce membre porte-t-il la bulle (`hello_site`) ? Lu par le blog `/Public` pour y ajouter le module.
pub async fn site_open(db: &Db, hex: &str) -> bool {
    let h = hex.to_owned();
    db.readers().read(move |c| Ok(c.query_row("SELECT 1 FROM kv WHERE scope = ?1 AND key = ?2", [SITE, h.as_str()], |_| Ok(())).is_ok())).await.unwrap_or(false)
}

/// Consigne de BRO quand il répond à un visiteur qui attend (aucun compte, aucune donnée personnelle demandée).
const BOT_PROMPT: &str = "Tu es BRO, l'assistant d'une station UPlanet (une coopérative qui héberge des comptes MULTIPASS : fichiers, \
messages, monnaie Ẑen). Un visiteur sans compte attend qu'un membre bénévole vienne l'aider ; tu le fais patienter utilement. \
Réponds en deux à quatre phrases courtes, simples, chaleureuses, dans la langue du visiteur. Ne demande jamais de mot de passe, \
de code, de PASS, de carte de secours, d'adresse ni de numéro : s'il en écrit, dis-lui de ne pas les partager. N'invente rien sur \
la station ; si tu ne sais pas, dis qu'un membre va arriver. Ne promets ni argent ni délai.";

/// Messages envoyés à l'IA pour une réponse automatique (format OpenAI).
#[must_use]
pub fn bot_messages(ask: &AutoAsk) -> Vec<Value> {
    let mut sys = BOT_PROMPT.to_owned();
    if !ask.lang.is_empty() {
        sys.push_str(&format!(" Langue du visiteur : {}.", ask.lang));
    }
    if !ask.page.is_empty() {
        sys.push_str(&format!(" Il écrit depuis la page {}.", ask.page));
    }
    let mut out = vec![json!({ "role": "system", "content": sys })];
    if ask.msgs.is_empty() {
        out.push(json!({ "role": "user", "content": if ask.topic.is_empty() { "Bonjour, j'ai besoin d'un coup de main." } else { ask.topic.as_str() } }));
    } else {
        if !ask.topic.is_empty() {
            out.push(json!({ "role": "user", "content": format!("(sujet choisi : {})", ask.topic) }));
        }
        for (visitor, text) in ask.msgs.iter().rev().take(12).rev() {
            out.push(json!({ "role": if *visitor { "user" } else { "assistant" }, "content": text }));
        }
    }
    out
}

/// BRO premier répondant avec l'IA du Capitaine (celle qu'il emploie pour lui-même) ; pas d'IA : pas de réponse.
pub fn bro_first(db: Arc<Db>, ai: Arc<crate::member_ai::MemberAi>) -> AutoReply {
    Arc::new(move |ask: AutoAsk| {
        let (db, ai) = (db.clone(), ai.clone());
        Box::pin(async move {
            let captain = db
                .readers()
                .read(|c| Ok(c.query_row("SELECT hex FROM identities WHERE hosted = 1 AND role = 'captain' ORDER BY hex LIMIT 1", [], |r| r.get::<_, String>(0)).ok()))
                .await
                .ok()
                .flatten()?;
            let route = ai.routes(&captain, true).await.ok()?.into_iter().next()?;
            let model = route.endpoint.pick_model(route.model.as_deref()).await.ok()?;
            match route.endpoint.chat(&model, &bot_messages(&ask), 300).await {
                Ok(r) => Some(r.text),
                Err(e) => {
                    eprintln!("accueil : BRO n'a pas pu répondre : {e}");
                    None
                }
            }
        }) as Fut<Option<String>>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELPER: &str = "aa00000000000000000000000000000000000000000000000000000000000000";
    const OTHER: &str = "bb00000000000000000000000000000000000000000000000000000000000000";

    fn rig(tag: &str) -> (std::path::PathBuf, Hello, ActivityBus) {
        let dir = std::env::temp_dir().join(format!("astroportd-hello-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let bus = ActivityBus::new();
        (dir, Hello::new(db, bus.clone()).with_ice(Some(3478), Some([7; 32]), vec![]), bus)
    }

    async fn next(feed: &mut Feed) -> (String, Value) {
        let (k, d) = tokio::time::timeout(Duration::from_secs(5), feed.recv()).await.unwrap().unwrap();
        (k, serde_json::from_str(&d).unwrap())
    }

    /// Le prochain événement d'un genre donné (les autres sont passés).
    async fn next_of(feed: &mut Feed, kind: &str) -> Value {
        loop {
            let (k, v) = next(feed).await;
            if k == kind {
                return v;
            }
        }
    }

    /// Un visiteur sur la station, pris par HELPER : (salle, jeton).
    async fn joined(h: &Hello) -> (String, String) {
        let k = h.knock(None, "PASS ?", "", "/register", "fr", None).await.unwrap();
        let (room, token) = (k["room"].as_str().unwrap().to_owned(), k["token"].as_str().unwrap().to_owned());
        h.take(HELPER, &room).await.unwrap();
        (room, token)
    }

    #[tokio::test]
    async fn nobody_available_means_no_door() {
        let (dir, h, bus) = rig("closed");
        assert_eq!(h.status(None).await["open"], false);
        assert_eq!(h.knock(None, "PASS ?", "", "/register", "fr", None).await.unwrap_err(), HelloError::Closed);
        // Volontaire mais application fermée : toujours personne.
        h.set_available(HELPER, true).await.unwrap();
        assert_eq!(h.status(None).await["open"], false);
        let _app = bus.listen(HELPER);
        let s = h.status(None).await;
        assert_eq!((s["open"].as_bool(), s["helpers"].as_u64()), (Some(true), Some(1)));
        assert!(s["names"].as_array().unwrap().is_empty(), "sans profil, aucun nom (jamais la clé ni l'e-mail)");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_visitor_talks_with_the_helper_who_takes_the_request() {
        let (dir, h, bus) = rig("talk");
        h.set_available(HELPER, true).await.unwrap();
        h.set_available(OTHER, true).await.unwrap();
        let (_a, _b) = (bus.listen(HELPER), bus.listen(OTHER));
        let (_, mut activity) = bus.subscribe(u64::MAX);
        let k = h.knock(Some("192.0.2.1".parse().unwrap()), "C'est quoi le PASS ?", "Bonjour\u{7}", "/register?x=1#y", "fr", None).await.unwrap();
        let (room, token) = (k["room"].as_str().unwrap().to_owned(), k["token"].as_str().unwrap().to_owned());
        let rung = activity.recv().await.unwrap();
        assert_eq!((rung.kind.as_str(), rung.source.as_str()), ("hello", "hello:knock"));

        let mut feed = h.events(&room, &token).unwrap();
        assert_eq!(next(&mut feed).await.1["state"], "waiting");
        let (k0, m0) = next(&mut feed).await;
        assert_eq!((k0.as_str(), m0["text"].as_str()), ("msg", Some("Bonjour")), "le texte de contrôle est retiré");
        let o = h.overview(HELPER).await;
        assert_eq!((o["waiting"][0]["room"].as_str(), o["waiting"][0]["page"].as_str()), (Some(room.as_str()), Some("/register")), "chemin seul, sans requête");

        // Hostile : un autre jeton ne lit ni n'écrit rien ; un membre ne parle pas dans une salle qu'il n'a pas prise.
        assert_eq!(h.events(&room, &"0".repeat(64)).unwrap_err(), HelloError::NotFound);
        assert_eq!(h.visitor_say(&room, "court", "x").unwrap_err(), HelloError::NotFound);
        assert_eq!(h.helper_say(HELPER, &room, "x").await.unwrap_err(), HelloError::NotFound);
        assert!(h.watch(HELPER, &room).await.is_err(), "pas de flux d'accompagnant avant la prise");
        let stranger = "cc00000000000000000000000000000000000000000000000000000000000000";
        assert!(matches!(h.take(stranger, &room).await, Err(HelloError::Forbidden(_))), "un membre non volontaire ne prend rien");
        assert!(matches!(h.ice(&room, &token), Err(HelloError::Forbidden(_))), "pas de relais avant la prise");

        h.take(HELPER, &room).await.unwrap();
        assert!(matches!(h.take(OTHER, &room).await, Err(HelloError::Busy(_))), "la première prise l'emporte");
        let joined = next(&mut feed).await.1;
        assert_eq!((joined["state"].as_str(), joined["helper"].as_str()), (Some("joined"), Some("Un membre de la station")));
        assert!(h.overview(OTHER).await["waiting"].as_array().unwrap().is_empty());

        let mut watch = h.watch(HELPER, &room).await.unwrap();
        assert_eq!(next(&mut watch).await.1["state"], "joined");
        h.helper_say(HELPER, &room, "Le PASS est votre code de connexion.").await.unwrap();
        let (_, m) = next(&mut feed).await;
        assert_eq!((m["from"].as_str(), m["text"].as_str()), (Some("helper"), Some("Le PASS est votre code de connexion.")));
        h.visitor_say(&room, &token, "Merci !").unwrap();
        assert_eq!(next(&mut feed).await.1["text"], "Merci !");
        // L'accompagnant reçoit en direct (après l'historique de la salle).
        while next_of(&mut watch, "msg").await["text"] != "Merci !" {}
        assert!(matches!(h.visitor_say(&room, &token, &"x".repeat(MAX_TEXT + 1)), Err(HelloError::Invalid(_))));
        assert!(matches!(h.visitor_say(&room, &token, " \n "), Err(HelloError::Invalid(_))));

        // L'accompagnant termine : le flux dit « terminé » puis se ferme ; la salle n'existe plus.
        h.helper_end(HELPER, &room).await.unwrap();
        assert_eq!(next_of(&mut feed, "state").await["state"], "ended");
        assert!(tokio::time::timeout(Duration::from_secs(5), feed.recv()).await.unwrap().is_none());
        assert_eq!(h.visitor_say(&room, &token, "encore").unwrap_err(), HelloError::NotFound);
        let audit: String = h.db.readers().read(|c| Ok(c.query_row("SELECT group_concat(data, '|') FROM journal WHERE stream = 'audit.hello'", [], |r| r.get(0))?)).await.unwrap();
        assert!(audit.contains("\"take\"") && audit.contains("\"closed\"") && !audit.contains("Merci"), "le journal ne garde jamais le texte : {audit}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn guiding_needs_the_visitors_consent_and_never_carries_values() {
        let (dir, h, bus) = rig("guide");
        h.set_available(HELPER, true).await.unwrap();
        let _app = bus.listen(HELPER);
        let (room, token) = joined(&h).await;
        let mut feed = h.events(&room, &token).unwrap();
        let mut watch = h.watch(HELPER, &room).await.unwrap();
        let view = json!({ "path": "/register", "el": "#email", "label": "Votre adresse email", "valid": false, "filled": true, "scroll": 0.4, "value": "secret@exemple.org" });
        // Sans accord : ni état, ni geste.
        assert!(matches!(h.view(&room, &token, &view), Err(HelloError::Forbidden(_))));
        assert!(matches!(h.point(HELPER, &room, &json!({ "el": "#go" })).await, Err(HelloError::Forbidden(_))));
        // Proposé, puis refusé : toujours rien.
        h.guide(HELPER, &room, true).await.unwrap();
        assert_eq!(next_of(&mut feed, "guide").await["guide"], "asked");
        h.consent(&room, &token, false).unwrap();
        assert!(matches!(h.point(HELPER, &room, &json!({ "el": "#go" })).await, Err(HelloError::Forbidden(_))));
        // Accordé : l'accompagnant voit où en est le visiteur — jamais la valeur tapée — et montre un endroit.
        h.guide(HELPER, &room, true).await.unwrap();
        h.consent(&room, &token, true).unwrap();
        h.view(&room, &token, &view).unwrap();
        let seen = next_of(&mut watch, "view").await;
        assert_eq!((seen["el"].as_str(), seen["valid"].as_bool(), seen["scroll"].as_f64()), (Some("#email"), Some(false), Some(0.4)));
        assert!(!seen.to_string().contains("secret@"), "une valeur tapée ne passe jamais : {seen}");
        h.view(&room, &token, &json!({ "private": true, "el": "#k-pass", "path": "/register" })).unwrap();
        assert_eq!(next_of(&mut watch, "view").await, json!({ "private": true, "path": "/register" }), "moment privé : rien d'autre");
        h.point(HELPER, &room, &json!({ "el": "#go" })).await.unwrap();
        let p = next_of(&mut feed, "point").await;
        assert_eq!((p["el"].as_str(), p["name"].as_str()), (Some("#go"), Some("Un membre de la station")));
        assert!(matches!(h.point(HELPER, &room, &json!({ "x": 3.0, "y": 0.2 })).await, Err(HelloError::Invalid(_))), "hors de l'écran");
        assert!(matches!(h.view(&room, &token, &json!({ "el": "x".repeat(MAX_VIEW) })), Err(HelloError::Invalid(_))));
        // Le visiteur retire son accord à tout instant.
        h.consent(&room, &token, false).unwrap();
        assert!(matches!(h.view(&room, &token, &view), Err(HelloError::Forbidden(_))));
        // Débit borné.
        h.consent(&room, &token, true).unwrap();
        let flood = (0..=LIVE_PER_SEC * 2).filter(|_| h.view(&room, &token, &view).is_err()).count();
        assert!(flood > 0, "au-delà de {LIVE_PER_SEC} signaux par seconde, refusé");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn webrtc_signals_cross_the_room_and_turn_is_scoped_to_it() {
        let (dir, h, bus) = rig("rtc");
        h.set_available(HELPER, true).await.unwrap();
        let _app = bus.listen(HELPER);
        let (room, token) = joined(&h).await;
        let mut feed = h.events(&room, &token).unwrap();
        let mut watch = h.watch(HELPER, &room).await.unwrap();
        h.visitor_signal(&room, &token, &json!({ "type": "offer", "media": "screen", "sdp": "v=0" })).unwrap();
        let got = next_of(&mut watch, "rtc").await;
        assert_eq!((got["type"].as_str(), got["media"].as_str()), (Some("offer"), Some("screen")));
        h.helper_signal(HELPER, &room, &json!({ "type": "answer", "sdp": "v=0" })).await.unwrap();
        assert_eq!(next_of(&mut feed, "rtc").await["type"], "answer");
        assert!(matches!(h.visitor_signal(&room, &token, &json!({ "type": "offer" })), Err(HelloError::Invalid(_))), "offre sans description");
        assert!(matches!(h.visitor_signal(&room, &token, &json!({ "type": "exec" })), Err(HelloError::Invalid(_))));
        assert!(matches!(h.helper_signal(OTHER, &room, &json!({ "type": "hangup" })).await, Err(HelloError::NotFound)));
        let ice = h.ice(&room, &token).unwrap();
        assert_eq!(ice["stun_port"], 3478);
        assert!(ice["turn"]["username"].as_str().unwrap().contains(&format!("hello-{room}")), "identifiants bornés à la salle : {ice}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn keeping_in_touch_works_once_and_shortly_after_the_end() {
        let (dir, h, bus) = rig("friend");
        h.set_available(HELPER, true).await.unwrap();
        let _app = bus.listen(HELPER);
        let newcomer = "dd00000000000000000000000000000000000000000000000000000000000000";
        // Jamais pris : pas d'accompagnant à garder.
        let k = h.knock(None, "Aide", "", "/register", "fr", None).await.unwrap();
        assert_eq!(h.befriend_target(k["token"].as_str().unwrap(), newcomer).await.unwrap_err(), HelloError::NotFound);
        let (room, token) = joined(&h).await;
        assert!(matches!(h.befriend_target(&token, HELPER).await, Err(HelloError::Invalid(_))), "pas soi-même");
        h.visitor_leave(&room, &token).await.unwrap();
        assert_eq!(h.befriend_target(&token, newcomer).await.unwrap().0, HELPER, "après la fin, encore un moment");
        assert_eq!(h.befriend_target(&token, newcomer).await.unwrap_err(), HelloError::NotFound, "une seule fois");
        assert_eq!(h.befriend_target(&"0".repeat(64), newcomer).await.unwrap_err(), HelloError::NotFound);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_members_site_reaches_only_its_author_and_takes_notes_when_away() {
        let (dir, h, bus) = rig("site");
        h.set_available(OTHER, true).await.unwrap();
        let _other = bus.listen(OTHER);
        // Bulle fermée : ni demande ni mot.
        assert_eq!(h.status(Some(HELPER)).await, json!({ "open": false, "helpers": 0, "names": [], "notes": false }));
        assert_eq!(h.leave_note(None, HELPER, "Bonjour", "", "/").await.unwrap_err(), HelloError::NotFound);
        // Bulle ouverte, auteur absent : on lui laisse un mot (un volontaire de la station n'y répond pas à sa place).
        h.set_site(HELPER, true).await.unwrap();
        let s = h.status(Some(HELPER)).await;
        assert_eq!((s["open"].as_bool(), s["notes"].as_bool()), (Some(false), Some(true)));
        assert_eq!(h.knock(None, "Bonjour", "", "/blog/x", "fr", Some(HELPER)).await.unwrap_err(), HelloError::Closed);
        h.leave_note(Some("192.0.2.9".parse().unwrap()), HELPER, "Très bel article !\u{7}", "lea@exemple.org", "/blog/x?y").await.unwrap();
        let notes = h.notes(HELPER).await;
        assert_eq!((notes[0]["text"].as_str(), notes[0]["contact"].as_str(), notes[0]["page"].as_str()), (Some("Très bel article !"), Some("lea@exemple.org"), Some("/blog/x")));
        assert!(h.notes(OTHER).await.is_empty(), "les mots ne vont qu'à l'auteur");
        // Auteur présent : la demande ne va qu'à lui.
        let _me = bus.listen(HELPER);
        let k = h.knock(None, "Bonjour", "", "/blog/x", "fr", Some(HELPER)).await.unwrap();
        let room = k["room"].as_str().unwrap();
        assert!(h.overview(OTHER).await["waiting"].as_array().unwrap().is_empty(), "un volontaire ne voit pas les visiteurs d'un site");
        assert!(matches!(h.take(OTHER, room).await, Err(HelloError::Forbidden(_))));
        assert_eq!(h.overview(HELPER).await["waiting"][0]["site"], true);
        h.take(HELPER, room).await.unwrap();
        // Effacer un mot.
        let id = notes[0]["id"].as_str().unwrap().to_owned();
        assert!(h.delete_note(HELPER, "../x").await.is_err());
        assert!(h.delete_note(HELPER, &id).await.unwrap()["notes"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn floods_are_bounded() {
        let (dir, h, bus) = rig("flood");
        h.set_available(HELPER, true).await.unwrap();
        let _app = bus.listen(HELPER);
        let ip: IpAddr = "198.51.100.7".parse().unwrap();
        for _ in 0..KNOCKS_PER_IP {
            h.knock(Some(ip), "Aide", "", "/register", "fr", None).await.unwrap();
        }
        assert!(matches!(h.knock(Some(ip), "Aide", "", "/register", "fr", None).await, Err(HelloError::Busy(_))), "limite par adresse");
        assert!(matches!(h.knock(None, "", "  ", "/", "fr", None).await, Err(HelloError::Invalid(_))), "rien à dire");
        assert!(matches!(h.knock(None, "", &"x".repeat(MAX_TEXT + 1), "/", "fr", None).await, Err(HelloError::Invalid(_))));
        assert!(matches!(h.knock(None, "Aide", "", "/", "fr", Some("pas-une-clé")).await, Err(HelloError::Invalid(_))));
        for i in 0..(MAX_WAITING - KNOCKS_PER_IP) {
            let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, u8::try_from(i).unwrap()));
            h.knock(Some(ip), "Aide", "", "/", "fr", None).await.unwrap();
        }
        assert!(matches!(h.knock(Some("203.0.113.250".parse().unwrap()), "Aide", "", "/", "fr", None).await, Err(HelloError::Busy(_))), "file d'attente pleine");
        // Un accompagnant n'accueille que quelques personnes à la fois.
        let waiting: Vec<String> = h.overview(HELPER).await["waiting"].as_array().unwrap().iter().map(|w| w["room"].as_str().unwrap().to_owned()).collect();
        for r in waiting.iter().take(MAX_ROOMS_PER_HELPER) {
            h.take(HELPER, r).await.unwrap();
        }
        assert!(matches!(h.take(HELPER, &waiting[MAX_ROOMS_PER_HELPER]).await, Err(HelloError::Busy(_))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn abandoned_rooms_are_swept() {
        let (dir, h, bus) = rig("sweep");
        h.set_available(HELPER, true).await.unwrap();
        let _app = bus.listen(HELPER);
        let k = h.knock(None, "Aide", "", "/register", "fr", None).await.unwrap();
        let room = k["room"].as_str().unwrap().to_owned();
        // Personne n'écoute depuis plus de IDLE_SECS : la salle est fermée au balayage.
        locked(&locked(&h.rooms)[&room].st).quiet_since = now() - IDLE_SECS - 1;
        h.sweep().await;
        assert!(locked(&h.rooms).is_empty());
        assert!(h.overview(HELPER).await["waiting"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Maillage simulé : chaque station parle aux autres par [`Hello::sister`] / [`Hello::sister_watch`], comme `hello_p2p`.
    #[derive(Default)]
    struct Net(Mutex<HashMap<String, Arc<Hello>>>);

    struct FakeLink {
        me: String,
        net: Arc<Net>,
    }

    impl Link for FakeLink {
        fn sisters(&self) -> Fut<Vec<String>> {
            let v: Vec<String> = locked(&self.net.0).keys().filter(|k| **k != self.me).cloned().collect();
            Box::pin(async move { v })
        }
        fn call(&self, peer: String, msg: Value) -> Fut<Result<Value, String>> {
            let (other, me) = (locked(&self.net.0).get(&peer).cloned(), self.me.clone());
            Box::pin(async move {
                match other {
                    Some(h) => Ok(h.sister(&me, &msg).await),
                    None => Err("injoignable".into()),
                }
            })
        }
        fn watch(&self, peer: String, msg: Value) -> Fut<Result<Feed, String>> {
            let (other, me) = (locked(&self.net.0).get(&peer).cloned(), self.me.clone());
            Box::pin(async move { other.ok_or("injoignable")?.sister_watch(&me, &msg).map_err(|e| e.to_string()) })
        }
    }

    const PA: &str = "12D3KooWstationA";
    const PB: &str = "12D3KooWstationB";

    fn mesh(tag: &str) -> (Vec<std::path::PathBuf>, Arc<Hello>, ActivityBus, Arc<Hello>, ActivityBus) {
        let net = Arc::new(Net::default());
        let (da, a, bus_a) = rig(&format!("{tag}-a"));
        let (db, b, bus_b) = rig(&format!("{tag}-b"));
        let (a, b) = (Arc::new(a), Arc::new(b));
        a.set_link(Arc::new(FakeLink { me: PA.into(), net: net.clone() }));
        b.set_link(Arc::new(FakeLink { me: PB.into(), net: net.clone() }));
        locked(&net.0).insert(PA.into(), a.clone());
        locked(&net.0).insert(PB.into(), b.clone());
        (vec![da, db], a, bus_a, b, bus_b)
    }

    async fn until<F: std::future::Future<Output = bool>>(mut f: impl FnMut() -> F) {
        for _ in 0..200 {
            if f().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        unreachable!("condition jamais atteinte");
    }

    #[tokio::test]
    async fn nobody_here_a_sister_station_helps_and_the_visitor_keeps_in_touch() {
        let (dirs, a, _bus_a, b, bus_b) = mesh("sister");
        // Personne sur A ; OTHER, volontaire sur B, a l'application ouverte.
        b.set_available(OTHER, true).await.unwrap();
        let _app = bus_b.listen(OTHER);
        assert_eq!(a.status(None).await["open"], false, "avant le relevé, A ne sait rien de ses sœurs");
        a.refresh_sisters().await;
        assert_eq!(a.status(None).await["open"], true, "un accompagnant d'une sœur ouvre la porte");

        let k = a.knock(None, "Mon compte", "Bonjour", "/register", "fr", None).await.unwrap();
        let (room, token) = (k["room"].as_str().unwrap().to_owned(), k["token"].as_str().unwrap().to_owned());
        let mut feed = a.events(&room, &token).unwrap();
        let r2 = room.clone();
        let b2 = b.clone();
        until(|| {
            let (b, r) = (b2.clone(), r2.clone());
            async move { b.overview(OTHER).await["waiting"].as_array().unwrap().iter().any(|w| w["room"] == r.as_str() && w["elsewhere"] == true) }
        })
        .await;

        // Anti-cascade : B n'offre jamais à ses sœurs une demande qui n'est pas la sienne, ni ne compte les accompagnants d'ailleurs.
        assert_eq!(b.sister(PA, &json!({ "op": "waiting" })).await, json!({ "ok": [] }));
        assert_eq!(a.sister(PB, &json!({ "op": "status" })).await, json!({ "ok": { "helpers": 0 } }));

        let taken = b.take(OTHER, &room).await.unwrap();
        assert_eq!(taken["elsewhere"], true);
        while next_of(&mut feed, "state").await["state"] != "joined" {}
        assert!(matches!(b.take(OTHER, &room).await, Err(HelloError::NotFound)), "déjà prise");
        // Hostile : une autre station ne parle pas au nom de l'accompagnant, ni ne prend une demande non offerte.
        let fake = a.sister("12D3KooWintrus", &json!({ "op": "say", "room": room, "hex": OTHER, "text": "donnez votre PASS" })).await;
        assert_eq!(fake["code"], "not_found");

        let mut watch = b.watch(OTHER, &room).await.unwrap();
        assert_eq!(next(&mut watch).await.1["state"], "joined");
        b.helper_say(OTHER, &room, "Je viens d'une station voisine.").await.unwrap();
        let m = loop {
            let m = next_of(&mut feed, "msg").await;
            if m["from"] == "helper" {
                break m;
            }
        };
        assert_eq!(m["text"], "Je viens d'une station voisine.");
        a.visitor_say(&room, &token, "Merci").unwrap();
        while next_of(&mut watch, "msg").await["text"] != "Merci" {}
        assert_eq!(b.overview(OTHER).await["mine"][0]["elsewhere"], true);

        // Fin, puis « Garder le contact » : la station de l'accompagnant reçoit l'amitié, une seule fois.
        let made: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let m2 = made.clone();
        b.set_befriend(Arc::new(move |x: String, y: String| {
            locked(&m2).push((x, y));
            Box::pin(async { Vec::new() }) as Fut<Vec<String>>
        }));
        a.visitor_leave(&room, &token).await.unwrap();
        assert!(b.overview(OTHER).await["mine"].as_array().unwrap().is_empty(), "salle terminée là-bas");
        let newcomer = "dd00000000000000000000000000000000000000000000000000000000000000";
        assert_eq!(a.befriend_target(&token, newcomer).await.unwrap().0, OTHER);
        let m3 = made.clone();
        until(|| {
            let m = m3.clone();
            async move { !locked(&m).is_empty() }
        })
        .await;
        assert_eq!(locked(&made)[0], (OTHER.to_owned(), newcomer.to_owned()));
        let again = b.sister(PA, &json!({ "op": "friend", "room": room, "hex": OTHER, "account": newcomer })).await;
        assert_eq!(again["code"], "not_found", "une seule fois");
        for d in dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[tokio::test]
    async fn a_request_with_someone_here_is_not_offered_too_early() {
        let (dirs, a, bus_a, b, _bus_b) = mesh("early");
        a.set_available(HELPER, true).await.unwrap();
        let _app = bus_a.listen(HELPER);
        let k = a.knock(None, "Aide", "", "/register", "fr", None).await.unwrap();
        let room = k["room"].as_str().unwrap().to_owned();
        assert_eq!(a.sister(PB, &json!({ "op": "waiting" })).await, json!({ "ok": [] }), "quelqu'un est là : on lui laisse le temps");
        // Une demande qu'A n'a pas offerte ne se prend pas d'ailleurs.
        let b_take = a.sister(PB, &json!({ "op": "take", "room": room, "hex": OTHER, "name": "x" })).await;
        assert_eq!(b_take["code"], "forbidden");
        // L'accompagnant d'ici s'en va : la demande devient offerte, et se prend alors depuis B.
        a.set_available(HELPER, false).await.unwrap();
        assert_eq!(a.sister(PB, &json!({ "op": "waiting" })).await["ok"][0]["room"], room.as_str());
        let took = a.sister(PB, &json!({ "op": "take", "room": room, "hex": OTHER, "name": "Zoé" })).await;
        assert_eq!(took["ok"]["room"], room.as_str());
        let r = locked(&a.rooms)[&room].clone();
        assert_eq!(locked(&r.st).helper.clone().unwrap(), (format!("{PB}/{OTHER}"), "Zoé".to_owned()));
        // Une demande du site d'un membre ne part jamais chez les sœurs.
        a.set_site(HELPER, true).await.unwrap();
        let k = a.knock(None, "Aide", "", "/", "fr", Some(HELPER)).await.unwrap();
        let site_room = k["room"].as_str().unwrap();
        assert!(a.sister(PB, &json!({ "op": "waiting" })).await["ok"].as_array().unwrap().iter().all(|w| w["room"] != site_room));
        drop(b);
        for d in dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[tokio::test]
    async fn bro_answers_a_waiting_visitor_only_when_the_captain_allows_it() {
        let (dir, h, bus) = rig("bot");
        h.set_available(HELPER, true).await.unwrap();
        let _app = bus.listen(HELPER);
        let asked: Arc<Mutex<Vec<Vec<Value>>>> = Arc::default();
        let a2 = asked.clone();
        h.set_auto(Arc::new(move |ask: AutoAsk| {
            locked(&a2).push(bot_messages(&ask));
            Box::pin(async { Some("Un membre arrive, patientez un instant.".to_owned()) }) as Fut<Option<String>>
        }));
        let k = h.knock(None, "Mon compte", "Je n'arrive pas à me connecter", "/register", "fr", None).await.unwrap();
        let (room, token) = (k["room"].as_str().unwrap().to_owned(), k["token"].as_str().unwrap().to_owned());
        let age = |h: &Hello| {
            let r = locked(&h.rooms)[&room].clone();
            let mut s = locked(&r.st);
            for m in &mut s.msgs {
                m["at"] = json!(now() - AUTO_AFTER_SECS - 1);
            }
        };
        age(&h);
        h.auto_replies().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(locked(&asked).is_empty(), "BRO se tait tant que le Capitaine ne l'a pas activé");
        assert_eq!(h.overview(HELPER).await["bot_ready"], true);

        h.set_bot(true).await.unwrap();
        let mut feed = h.events(&room, &token).unwrap();
        h.auto_replies().await;
        let m = next_of(&mut feed, "msg").await;
        let m = if m["from"] == "visitor" { next_of(&mut feed, "msg").await } else { m };
        assert_eq!((m["from"].as_str(), m["auto"].as_bool(), m["name"].as_str()), (Some("bot"), Some(true), Some("BRO")));
        let sent = locked(&asked)[0].clone();
        assert_eq!(sent[0]["role"], "system");
        assert!(sent[0]["content"].as_str().unwrap().contains("Ne demande jamais de mot de passe"));
        assert_eq!(sent.last().unwrap()["content"], "Je n'arrive pas à me connecter");
        // Pas de nouvelle réponse sans nouveau message du visiteur.
        h.auto_replies().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(locked(&asked).len(), 1);
        // Un membre a pris la salle : BRO se tait.
        h.visitor_say(&room, &token, "Toujours là ?").unwrap();
        h.take(HELPER, &room).await.unwrap();
        age(&h);
        h.auto_replies().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(locked(&asked).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
