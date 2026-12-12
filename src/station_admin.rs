//! Réglages du Capitaine, changeables à chaud et conservés dans la base (`kv`, portée `options`).
//!
//! - **`face`** : moteur d'inférence faciale — ONNX local, Brain GPU distant ou arrêt — sans redémarrer le démon. Une
//!   option de ligne de commande (`--face-engine`, `--face-models`) verrouille ce réglage : l'interface le dit.
//! - **Relai** : défauts, puis lignes `kind.<n> = read=… write=… project=…` de `station.conf` ([`initial_policy`]). Plus de
//!   matrice ni de mode réglables depuis l'interface : les règles de synchro de la station suffisent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use astro_db::Db;
use astro_facecloud::{AnyFaceEngine, HttpFaceEngine, SwitchableEngine};
use astro_relay::{KindRule, Policy};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use crate::ui_backend::AdminFn;

const SCOPE: &str = "options";

async fn kv_get(db: &Db, key: &'static str) -> Option<Value> {
    let raw: Option<String> = db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", [SCOPE, key], |r| r.get(0)).optional()?)).await.ok().flatten();
    raw.and_then(|t| serde_json::from_str(&t).ok())
}

async fn kv_put(db: &Db, key: &'static str, value: &Value) -> Result<(), String> {
    let (value, at) = (value.to_string(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64));
    db.writer()
        .execute("INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at", vec![SCOPE.to_owned().into(), key.to_owned().into(), value.into(), at.into()])
        .await
        .map(|_| ())
        .map_err(|e| format!("réglage non enregistré : {e}"))
}

// ───────────────────────────── Moteur FaceID ─────────────────────────────

/// Mode du moteur d'inférence faciale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaceMode {
    /// Arrêté : les photos attendent.
    Off,
    /// ONNX Runtime dans le processus.
    Local,
    /// Brain GPU (service HTTP) à cette adresse.
    Remote(String),
}

impl FaceMode {
    fn to_json(&self) -> Value {
        match self {
            Self::Off => json!({ "mode": "off" }),
            Self::Local => json!({ "mode": "local" }),
            Self::Remote(url) => json!({ "mode": "remote", "url": url }),
        }
    }

    fn from_json(v: &Value) -> Result<Self, String> {
        match v["mode"].as_str() {
            Some("off") => Ok(Self::Off),
            Some("local") => Ok(Self::Local),
            Some("remote") => {
                let url = v["url"].as_str().map(str::trim).unwrap_or_default();
                if !url.starts_with("http://") || url.len() < 12 || url.len() > 256 || url.chars().any(char::is_whitespace) {
                    return Err("adresse du Brain : http://hôte:port/chemin attendu (HTTPS n'est pas pris en charge par le client d'inférence)".into());
                }
                Ok(Self::Remote(url.to_owned()))
            }
            _ => Err("mode attendu : off, local ou remote".into()),
        }
    }
}

/// Pilote le moteur FaceID : état, bascule à chaud, persistance.
pub struct FaceControl {
    db: Arc<Db>,
    engine: Arc<SwitchableEngine>,
    threads: usize,
    data_dir: PathBuf,
    locked: Option<String>,
    mode: Mutex<FaceMode>,
}

#[cfg(feature = "onnx")]
fn find_models(data: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    astro_facecloud::onnx::find_models(Some(data), home.as_deref())
}

#[cfg(not(feature = "onnx"))]
fn find_models(_: &Path) -> Option<PathBuf> {
    None
}

/// Modèles d'inférence locale aux emplacements habituels (à côté de la base de la station, ou `~/.insightface`).
pub fn local_models_found(db_path: &Path) -> Option<PathBuf> {
    db_path.parent().and_then(find_models)
}

#[cfg(feature = "onnx")]
fn library_found() -> Option<PathBuf> {
    astro_facecloud::onnx::find_library(std::env::var("ORT_DYLIB_PATH").ok().as_deref(), std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

#[cfg(not(feature = "onnx"))]
fn library_found() -> Option<PathBuf> {
    None
}

/// Charge SCRFD + ArcFace (hors de la boucle asynchrone : quelques secondes de lecture et d'optimisation).
#[cfg(feature = "onnx")]
pub async fn load_local_engine(dir: &Path, threads: usize) -> Result<AnyFaceEngine, String> {
    let dir = dir.to_owned();
    let engine = tokio::task::spawn_blocking(move || astro_facecloud::onnx::OrtFaceEngine::load(&dir, threads))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| {
            let lib = astro_facecloud::onnx::check_library(std::env::var("ORT_DYLIB_PATH").ok().as_deref(), std::env::var_os("HOME").map(PathBuf::from).as_deref());
            let more = lib.problem.map(|p| format!(" — {p}")).unwrap_or_default();
            format!("moteur FaceID local : {e} (modèles attendus : det_10g.onnx et w600k_r50.onnx){more}")
        })?;
    Ok(AnyFaceEngine::Local(engine))
}

/// Sans la fonction `onnx`, l'inférence locale n'existe pas.
#[cfg(not(feature = "onnx"))]
pub async fn load_local_engine(_: &Path, _: usize) -> Result<AnyFaceEngine, String> {
    Err("cette version d'astroportd n'inclut pas la reconnaissance locale (ONNX) : installez la version « onnx » (cargo build --release --features onnx)".into())
}

impl FaceControl {
    /// `locked` : option de ligne de commande qui impose le moteur (le réglage de l'interface est alors figé).
    pub fn new(db: Arc<Db>, engine: Arc<SwitchableEngine>, threads: usize, data_dir: PathBuf, locked: Option<String>, initial: FaceMode) -> Self {
        Self { db, engine, threads, data_dir, locked, mode: Mutex::new(initial) }
    }

    /// Choix enregistré par le Capitaine (sans option de ligne de commande, il l'emporte sur la détection automatique).
    pub async fn stored(db: &Db) -> Option<FaceMode> {
        FaceMode::from_json(&kv_get(db, "face_engine").await?).ok()
    }

    /// Construit le moteur d'un mode ; une erreur laisse l'état courant intact.
    pub async fn build(&self, mode: &FaceMode) -> Result<Option<(AnyFaceEngine, String)>, String> {
        match mode {
            FaceMode::Off => Ok(None),
            FaceMode::Remote(url) => {
                let authority = url.trim_start_matches("http://").split('/').next().unwrap_or_default();
                let target = if authority.contains(':') { authority.to_owned() } else { format!("{authority}:80") };
                match tokio::time::timeout(Duration::from_secs(4), tokio::net::TcpStream::connect(&target)).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => return Err(format!("Brain injoignable ({target}) : {e}")),
                    Err(_) => return Err(format!("Brain injoignable ({target}) : délai de 4 s dépassé")),
                }
                Ok(Some((AnyFaceEngine::Http(Box::new(HttpFaceEngine::new(url, Duration::from_secs(120)))), format!("moteur {url}"))))
            }
            FaceMode::Local => {
                let dir = find_models(&self.data_dir).ok_or_else(|| "modèles introuvables (det_10g.onnx et w600k_r50.onnx dans ~/.zen/astroportd/models ou ~/.insightface/models/buffalo_l)".to_owned())?;
                let engine = load_local_engine(&dir, self.threads).await?;
                Ok(Some((engine, format!("inférence locale ONNX ({})", dir.display()))))
            }
        }
    }

    /// État pour l'interface.
    pub async fn status(&self) -> Value {
        let mode = self.mode.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let (pending, failed): (i64, i64) = self
            .db
            .readers()
            .read(|c| Ok(c.query_row("SELECT COALESCE(SUM(status = 'pending'), 0), COALESCE(SUM(status = 'failed'), 0) FROM tasks WHERE kind = 'facecloud'", [], |r| Ok((r.get(0)?, r.get(1)?)))?))
            .await
            .unwrap_or((0, 0));
        let mut v = mode.to_json();
        v["label"] = json!(self.engine.label());
        v["locked"] = json!(self.locked);
        v["onnx_compiled"] = json!(cfg!(feature = "onnx"));
        v["models"] = json!(find_models(&self.data_dir).map(|p| p.display().to_string()));
        v["library"] = json!(library_found().map(|p| p.display().to_string()));
        v["pending"] = json!(pending);
        v["failed"] = json!(failed);
        v
    }

    /// Bascule à chaud : `{ "mode": "off" | "local" | "remote", "url": … }`.
    pub async fn set(&self, body: &Value) -> Result<Value, String> {
        if let Some(flag) = &self.locked {
            return Err(format!("moteur imposé par {flag} sur la ligne de commande : retirez l'option pour le régler ici"));
        }
        let mode = FaceMode::from_json(body)?;
        let built = self.build(&mode).await?;
        let (engine, label) = built.map_or((None, String::new()), |(e, l)| (Some(e), l));
        self.engine.set(engine, label);
        kv_put(&self.db, "face_engine", &mode.to_json()).await?;
        *self.mode.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = mode;
        Ok(self.status().await)
    }
}

// ───────────────────────────── Règles des kinds (station.conf) ─────────────────────────────

/// Règles `kind.<n> = …` d'un `station.conf`.
pub fn conf_rules(path: &Path) -> BTreeMap<u32, String> {
    crate::init::read_conf(path).into_iter().filter_map(|(k, v)| Some((k.strip_prefix("kind.")?.parse().ok()?, v))).collect()
}

/// Politique = défauts, puis `station.conf`, puis réglages du Capitaine.
pub fn build_policy(conf: &BTreeMap<u32, String>, captain: &BTreeMap<u32, String>) -> Result<Policy, String> {
    let mut p = Policy::default();
    for (layer, rules) in [("station.conf", conf), ("réglage du Capitaine", captain)] {
        for (kind, spec) in rules {
            let rule = KindRule::parse(spec, p.rule(*kind)).map_err(|e| format!("kind {kind} ({layer}) : {e}"))?;
            p = p.with_rules([(*kind, rule)]).map_err(|e| format!("kind {kind} ({layer}) : {e}"))?;
        }
    }
    Ok(p)
}

/// Politique de départ du relai (à donner à `RelayConfig`) : défauts, puis lignes `kind.<n> = …` de `station.conf`.
/// Une règle invalide est signalée et la politique par défaut s'applique. Plus de réglage à chaud par kind : les règles de
/// synchro de la station suffisent, et un opérateur avancé garde `station.conf`.
pub fn initial_policy(conf_path: &Path) -> Policy {
    match build_policy(&conf_rules(conf_path), &BTreeMap::new()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("relai : matrice des kinds invalide ({e}) : politique par défaut appliquée");
            Policy::default()
        }
    }
}

// ───────────────────────────── Branchement ─────────────────────────────

/// Les réglages d'administration de la station.
pub struct Admin {
    /// Moteur FaceID.
    pub face: Arc<FaceControl>,
    /// Politique des tunnels P2P et services qu'elle règle.
    pub tunnels: Option<(Arc<crate::tunnel_policy::TunnelPolicy>, Vec<String>)>,
    /// Où écoute chaque service offert (`nom`, `hôte:port`) : sert à dire s'il répond (voir [`service_is_up`]).
    pub targets: Vec<(String, String)>,
    /// Adresses DNSLink de la coopérative (station et MULTIPASS) : bilan et passage à la demande.
    pub dnslink: Option<Arc<crate::dnslink::Dnslink>>,
    /// Demandes d'assistance entre Capitaines amis (lecture et actions).
    pub assist: Option<AdminFn>,
    /// Base, pour la santé de la file de tâches.
    pub tasks: Option<Arc<Db>>,
    /// Maillage P2P : stations jointes, ajout à chaud, bootstrap gardé.
    pub mesh: Option<AdminFn>,
    /// Capitaines : suivre, services des amis réciproques, accès à chaud.
    pub captains: Option<AdminFn>,
    /// Diagnostic de la visio (STUN, TURN, serveurs supplémentaires).
    pub visio: Option<Arc<crate::visio_diag::VisioDiag>>,
    /// Position de la station (UMAP) et présence de la machine.
    pub geo: Option<Arc<crate::station_geo::GeoSource>>,
    /// Lecture des documents (IA) : station, défaut des MULTIPASS, chacun, prêt aux amis.
    pub index: Option<Arc<crate::delegation::Delegation>>,
    /// Services que les stations amies nous ouvrent : vue, ouverture et fermeture d'un accès local ([`crate::swarm_route`]).
    pub route: Option<AdminFn>,
}

/// Un service local répond-il ? Une connexion TCP qui s'établit en 600 ms. Ne dit rien de ce qu'il y a derrière (un port
/// ouvert n'est pas un modèle chargé) : c'est un « est-ce démarré ? », pas une garantie.
pub async fn service_is_up(target: &str) -> bool {
    matches!(tokio::time::timeout(std::time::Duration::from_millis(600), tokio::net::TcpStream::connect(target)).await, Ok(Ok(_)))
}

/// Ajoute à chaque service de la vue des tunnels où il écoute (`target`) et s'il répond (`up`).
async fn annotate_services(view: &mut Value, targets: &[(String, String)]) {
    let Some(services) = view["services"].as_array_mut() else { return };
    let probes = services.iter().map(|s| {
        let target = targets.iter().find(|(n, _)| Some(n.as_str()) == s["name"].as_str()).map(|(_, t)| t.clone());
        async move {
            let up = match &target {
                Some(t) => Some(service_is_up(t).await),
                None => None,
            };
            (target, up)
        }
    });
    let results = futures_util::future::join_all(probes).await;
    for (s, (target, up)) in services.iter_mut().zip(results) {
        s["target"] = json!(target);
        s["up"] = json!(up);
    }
}

/// Services courants qu'un Capitaine peut vouloir partager : nom proposé, port local, description (affichée telle quelle).
/// Le bureau à distance passe par un serveur VNC (`wayvnc` sous Wayland, `x11vnc` sous X11) ou RDP (GNOME Remote Desktop,
/// `xrdp`) : la station ne capture pas l'écran elle-même, elle transporte le flux TCP derrière la politique des tunnels.
const SUGGESTIONS: [(&str, u16, &str); 6] = [
    ("bureau-vnc", 5900, "Bureau à distance (VNC)"),
    ("bureau-rdp", 3389, "Bureau à distance (RDP)"),
    ("jellyfin", 8096, "Films et musique (Jellyfin)"),
    ("home-assistant", 8123, "Maison (Home Assistant)"),
    ("open-webui", 3000, "IA en discussion (Open WebUI)"),
    ("imprimante", 631, "Imprimantes (CUPS)"),
];

/// Ajoute à la vue les services courants qui répondent sur cette machine et ne sont pas encore offerts (`suggest`).
async fn suggest_services(view: &mut Value) {
    let taken: Vec<String> = view["services"].as_array().into_iter().flatten().flat_map(|s| [s["name"].as_str().map(str::to_owned), s["target"].as_str().map(str::to_owned)]).flatten().collect();
    let probes = SUGGESTIONS.iter().map(|(name, port, label)| {
        let target = format!("127.0.0.1:{port}");
        async move { service_is_up(&target).await.then(|| json!({ "name": name, "target": target, "label": label })) }
    });
    let found: Vec<Value> = futures_util::future::join_all(probes).await.into_iter().flatten().filter(|s| !taken.iter().any(|t| Some(t.as_str()) == s["name"].as_str() || Some(t.as_str()) == s["target"].as_str())).collect();
    view["suggest"] = json!(found);
    // Tous les ports TCP qui écoutent ici (hors ceux de la station et ceux déjà offerts) : le Capitaine choisit dans la
    // liste au lieu de connaître ses ports par cœur.
    let taken_ports: Vec<u16> = taken.iter().filter_map(|t| t.parse::<std::net::SocketAddr>().ok()).map(|a| a.port()).collect();
    let listening = tokio::task::spawn_blocking(|| crate::local_ports::list(Path::new("/proc"), std::process::id())).await.unwrap_or_default();
    view["listening"] = json!(listening.into_iter().filter(|l| !taken_ports.contains(&l.port)).map(|l| {
        let (name, label) = port_name(l.port, l.program.as_deref());
        json!({ "port": l.port, "target": l.target, "local_only": l.loopback_only, "program": l.program, "name": name, "label": label })
    }).collect::<Vec<_>>());
}

/// Libellés des ports courants qui ne sont pas dans [`SUGGESTIONS`] (affichés tels quels, comme eux).
const KNOWN_PORTS: [(u16, &str, &str); 9] = [
    (22, "ssh", "Console (SSH)"),
    (80, "web", "Site web"),
    (443, "web-https", "Site web (HTTPS)"),
    (8080, "web-8080", "Site web"),
    (5432, "postgresql", "Base de données (PostgreSQL)"),
    (3306, "mysql", "Base de données (MySQL)"),
    (11434, "ollama", "IA de discussion (Ollama)"),
    (8188, "comfyui", "Images par IA (ComfyUI)"),
    (1883, "mqtt", "Objets connectés (MQTT)"),
];

/// Nom de service proposé et libellé d'un port : le port connu d'abord, sinon le programme qui écoute, sinon `port-<n>`.
fn port_name(port: u16, program: Option<&str>) -> (String, Option<&'static str>) {
    if let Some((n, _, l)) = SUGGESTIONS.iter().find(|s| s.1 == port) {
        return ((*n).to_owned(), Some(l));
    }
    if let Some((_, n, l)) = KNOWN_PORTS.iter().find(|s| s.0 == port) {
        return ((*n).to_owned(), Some(l));
    }
    let clean: String = program.unwrap_or_default().to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).take(32).collect();
    let clean = clean.trim_matches('-');
    (if clean.is_empty() || clean.starts_with('_') { format!("port-{port}") } else { clean.to_owned() }, None)
}

/// Santé de la file `tasks` : par genre de tâche, combien attendent, tournent, ont réussi ou ont été abandonnées, et les
/// dernières abandonnées avec leur raison. Une tâche abandonnée n'est jamais perdue en silence : le Capitaine la voit ici.
pub async fn tasks_view(db: &Db) -> Result<Value, String> {
    db.readers()
        .read(|c| {
            let mut stmt = c.prepare("SELECT kind, COALESCE(SUM(status = 'pending'), 0), COALESCE(SUM(status = 'running'), 0), COALESCE(SUM(status = 'done'), 0), COALESCE(SUM(status = 'failed'), 0), MIN(CASE WHEN status = 'pending' THEN created_at END) FROM tasks GROUP BY kind ORDER BY kind")?;
            let kinds = stmt
                .query_map([], |r| Ok(json!({ "kind": r.get::<_, String>(0)?, "pending": r.get::<_, i64>(1)?, "running": r.get::<_, i64>(2)?, "done": r.get::<_, i64>(3)?, "failed": r.get::<_, i64>(4)?, "oldest_pending": r.get::<_, Option<i64>>(5)? })))?
                .collect::<Result<Vec<_>, _>>()?;
            let mut stmt = c.prepare(
                "SELECT t.id, t.kind, t.attempts, t.created_at, json_extract(t.payload, '$.result.error'), json_extract(t.payload, '$.result'), \
                        json_extract(t.payload, '$.name'), json_extract(t.payload, '$.source'), i.email \
                 FROM tasks t LEFT JOIN identities i ON i.hex = json_extract(t.payload, '$.owner') \
                 WHERE t.status = 'failed' ORDER BY t.id DESC LIMIT 20",
            )?;
            let failed = stmt
                .query_map([], |r| {
                    let why: Option<String> = r.get::<_, Option<String>>(4)?.or(r.get::<_, Option<String>>(5)?);
                    let (retry, advice) = why.as_deref().map_or((true, ADVICE_DEFAULT), task_advice);
                    let subject = r.get::<_, Option<String>>(6)?.filter(|n| !n.trim().is_empty()).or(r.get::<_, Option<String>>(7)?.map(|u| short_source(&u)));
                    Ok(json!({ "id": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "attempts": r.get::<_, i64>(2)?, "created_at": r.get::<_, i64>(3)?,
                               "why": why.map(|w| w.chars().take(200).collect::<String>()), "subject": subject, "member": r.get::<_, Option<String>>(8)?,
                               "retry_helps": retry, "advice": advice }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({ "kinds": kinds, "failed": failed }))
        })
        .await
        .map_err(|e| e.to_string())
}

const ADVICE_DEFAULT: &str = "Relancer peut suffire si la cause était passagère.";

/// Ce que veut dire l'échec d'une tâche, pour le Capitaine : relancer peut-il servir, et quoi faire sinon.
fn task_advice(why: &str) -> (bool, &'static str) {
    let status = why.split("répond ").nth(1).and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next()).and_then(|s| s.parse::<u16>().ok());
    match status {
        Some(401 | 403) => (false, "Le site refuse de donner ce document à la station (il exige une connexion, ou bloque les robots) : relancer n'y changera rien. Le membre peut le télécharger lui-même, puis le déposer dans ses Fichiers."),
        Some(404 | 410) => (false, "Le document n'existe plus à cette adresse : relancer n'y changera rien. Vérifiez le lien avec le membre."),
        Some(429) => (true, "Le site a limité les demandes de la station : relancez plus tard."),
        Some(s) if s >= 500 => (true, "Le site était en panne ou surchargé : relancez plus tard."),
        Some(_) => (false, "Le site a refusé la demande : relancer n'y changera probablement rien."),
        None if why.contains("quota") || why.contains("plafond") || why.contains("volumineux") => (false, "Le document dépasse ce que le compte du membre peut recevoir : agrandissez son espace, puis relancez."),
        None if why.contains("adresse") && why.contains("refus") => (false, "L'adresse est refusée par la station (réseau privé ou non permise) : relancer n'y changera rien."),
        None => (true, ADVICE_DEFAULT),
    }
}

/// Une adresse de document raccourcie pour l'écran : `site/…/fichier`.
fn short_source(url: &str) -> String {
    let Ok(u) = url::Url::parse(url) else { return url.chars().take(80).collect() };
    let last = u.path_segments().and_then(|mut s| s.rfind(|x| !x.is_empty())).unwrap_or_default();
    let last = percent_encoding::percent_decode_str(last).decode_utf8_lossy().chars().take(60).collect::<String>();
    format!("{}{}", u.host_str().unwrap_or_default(), if last.is_empty() { String::new() } else { format!("/…/{last}") })
}

/// Choix de tâches abandonnées : une précise (`id`), un genre (`kind`), ou toutes.
fn failed_filter(kind: Option<&str>, id: Option<i64>) -> (&'static str, Vec<rusqlite::types::Value>) {
    match (id, kind) {
        (Some(i), _) => ("status = 'failed' AND id = ?1", vec![i.into()]),
        (None, Some(k)) => ("status = 'failed' AND kind = ?1", vec![k.to_owned().into()]),
        (None, None) => ("status = 'failed' AND ?1 IS NULL", vec![rusqlite::types::Value::Null]),
    }
}

/// Remet en file les tâches abandonnées (une précise, un genre, ou toutes) avec un compteur d'essais remis à zéro.
pub async fn tasks_retry(db: &Db, kind: Option<&str>, id: Option<i64>) -> Result<Value, String> {
    let (cond, args) = failed_filter(kind, id);
    let n = db.writer().execute(&format!("UPDATE tasks SET status = 'pending', attempts = 0, not_before = NULL WHERE {cond}"), args).await.map_err(|e| e.to_string())?.changes;
    let mut view = tasks_view(db).await?;
    view["retried"] = json!(n);
    Ok(view)
}

/// Oublie des tâches abandonnées (une précise, un genre, ou toutes) : vues, comprises, et qu'on ne relancera pas. La file est un
/// état local de la station : rien d'autre n'en dépend.
pub async fn tasks_forget(db: &Db, kind: Option<&str>, id: Option<i64>) -> Result<Value, String> {
    let (cond, args) = failed_filter(kind, id);
    let n = db.writer().execute(&format!("DELETE FROM tasks WHERE {cond}"), args).await.map_err(|e| e.to_string())?.changes;
    let mut view = tasks_view(db).await?;
    view["forgotten"] = json!(n);
    Ok(view)
}

impl Admin {
    /// Fonction à donner à `StationUi::with_admin`.
    pub fn handler(self: Arc<Self>) -> AdminFn {
        Arc::new(move |section, body| {
            let me = self.clone();
            Box::pin(async move {
                match (section.as_str(), body) {
                    ("face", None) => Ok(me.face.status().await),
                    ("face", Some(b)) => me.face.set(&b).await,
                    ("index", body) => {
                        let d = me.index.as_ref().ok_or("lecture des documents non câblée sur cette station")?;
                        match body {
                            None => d.admin_view().await,
                            Some(b) => d.admin_set(&b).await,
                        }
                    }
                    ("visio", body) => {
                        let v = me.visio.as_ref().ok_or("visio non câblée sur cette station")?;
                        v.run(body.as_ref()).await
                    }
                    ("geo", body) => {
                        let g = me.geo.as_ref().ok_or("position non câblée sur cette station")?;
                        match body {
                            None => Ok(g.view().await),
                            Some(b) => g.act(&b).await,
                        }
                    }
                    ("mesh", body) => match &me.mesh {
                        Some(f) => f(section, body).await,
                        None => Err("maillage non câblé sur cette station".to_owned()),
                    },
                    ("captains", body) => match &me.captains {
                        Some(f) => f(section, body).await,
                        None => Err("écran des Capitaines non câblé sur cette station".to_owned()),
                    },
                    ("route", body) => match &me.route {
                        Some(f) => f(section, body).await,
                        None => Err("maillage P2P coupé : aucun service d'une station amie ne peut être ouvert".to_owned()),
                    },
                    ("assist", body) => match &me.assist {
                        Some(f) => f(section, body).await,
                        None => Err("assistance non activée sur cette station".to_owned()),
                    },
                    ("tasks", body) => {
                        let db = me.tasks.as_ref().ok_or("file de tâches indisponible")?;
                        match body {
                            None => tasks_view(db).await,
                            Some(b) if b["action"] == "retry" => tasks_retry(db, b["kind"].as_str().filter(|k| !k.is_empty()), b["id"].as_i64()).await,
                            Some(b) if b["action"] == "forget" => tasks_forget(db, b["kind"].as_str().filter(|k| !k.is_empty()), b["id"].as_i64()).await,
                            Some(_) => Err("action attendue : retry ou forget".to_owned()),
                        }
                    }
                    ("dnslink", body) => {
                        let d = me.dnslink.as_ref().ok_or("adresses de la coopérative non activées sur cette station")?;
                        match body {
                            None => Ok(d.status().await.unwrap_or_else(|| json!({ "configured": null }))),
                            Some(b) if b["action"] == "sync" => Ok(d.sync().await),
                            // Essai de connexion en lecture seule, avec la saisie de l'écran par-dessus la configuration publiée.
                            Some(b) if b["action"] == "test" => Ok(d.test(b.get("values")).await),
                            Some(_) => Err("action attendue : sync ou test".to_owned()),
                        }
                    }
                    ("tunnels", body) => {
                        let (policy, exposed) = me.tunnels.as_ref().ok_or("tunnels P2P non activés sur cette station")?;
                        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
                        let targets = || me.targets.iter().cloned().chain(policy.shared_targets()).collect::<Vec<_>>();
                        match body {
                            None => {
                                let mut v = policy.view(exposed, at).await;
                                annotate_services(&mut v, &targets()).await;
                                suggest_services(&mut v).await;
                                Ok(v)
                            }
                            Some(b) => {
                                let mut v = policy.set(&b, exposed, at).await?;
                                annotate_services(&mut v, &targets()).await;
                                suggest_services(&mut v).await;
                                Ok(v)
                            }
                        }
                    }
                    _ => Err(format!("section inconnue : {section}")),
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_service_is_up_only_when_something_listens() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = listener.local_addr().unwrap().to_string();
        assert!(super::service_is_up(&open).await);
        drop(listener);
        assert!(!super::service_is_up(&open).await, "port refermé : ne répond plus");
        assert!(!super::service_is_up("pas un hôte").await);
    }

    use super::*;

    #[test]
    fn a_listening_port_gets_a_valid_service_name() {
        assert_eq!(port_name(5900, Some("wayvnc")), ("bureau-vnc".to_owned(), Some("Bureau à distance (VNC)")));
        assert_eq!(port_name(11434, None).0, "ollama");
        assert_eq!(port_name(7000, Some("Navidrome.bin")).0, "navidrome-bin");
        assert_eq!(port_name(7001, Some("__")).0, "port-7001", "un nom qui commencerait par _ est refusé ailleurs");
        assert_eq!(port_name(7002, None).0, "port-7002");
        for (n, _) in [port_name(1, Some("Ünïcode prog")), port_name(2, Some(&"x".repeat(80)))] {
            assert!(!n.is_empty() && n.len() <= 32 && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'), "{n}");
        }
    }

    fn map(items: &[(u32, &str)]) -> BTreeMap<u32, String> {
        items.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
    }

    #[test]
    fn layers_apply_in_order_and_the_captain_wins() {
        let p = build_policy(&map(&[(7, "write=deny"), (1, "read=deny")]), &map(&[(1, "read=public"), (30_078, "write=open")])).unwrap();
        assert_eq!(p.rule(7).write.name(), "deny", "station.conf");
        assert_eq!(p.rule(1).read.name(), "public", "le Capitaine l'emporte sur station.conf");
        assert_eq!(p.rule(30_078).write.name(), "open");
        assert_eq!(p.rule(30_078).read.name(), "circle", "les clés omises gardent la valeur inférieure");
    }

    #[test]
    fn an_invalid_layer_names_its_origin() {
        let e = build_policy(&map(&[(7, "write=tous")]), &BTreeMap::new()).unwrap_err();
        assert!(e.contains("kind 7") && e.contains("station.conf"), "{e}");
        assert!(build_policy(&BTreeMap::new(), &map(&[(22_242, "read=public")])).is_err());
    }

    #[test]
    fn face_modes_validate_their_input() {
        assert_eq!(FaceMode::from_json(&json!({ "mode": "off" })), Ok(FaceMode::Off));
        assert_eq!(FaceMode::from_json(&json!({ "mode": "remote", "url": "http://brain.local:8190/faces" })), Ok(FaceMode::Remote("http://brain.local:8190/faces".into())));
        for bad in [json!({}), json!({ "mode": "gpu" }), json!({ "mode": "remote" }), json!({ "mode": "remote", "url": "https://x.example/faces" }), json!({ "mode": "remote", "url": "http://a b" })] {
            assert!(FaceMode::from_json(&bad).is_err(), "{bad}");
        }
    }
}
