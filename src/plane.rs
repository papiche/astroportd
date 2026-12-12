//! **Plans** d'une station : ORIGIN et les UPlanet privées (ZEN1, ZEN2…) servis par **un seul processus**.
//!
//! **Une station démarre toujours sur ORIGIN** : c'est là que vivent le stockage (uCloud, IPFS public, N¹/N², sauvegardes)
//! et le réseau (port HTTP unique, nœud libp2p unique sur 4101, STUN/TURN, tunnels). Une UPlanet Ẑen n'y ajoute qu'une
//! **couche économique** (portefeuilles, facturation, régie, billets, île) et un salon : elle tourne sans port HTTP
//! (`--no-http`) ni nœud libp2p (`--no-p2p`) ; son relai passe par le nœud d'ORIGIN sous son propre nom de service
//! ([`crate::uplanet_mesh`]).
//!
//! Un plan = une UPlanet vue de cette machine : sa base (`uplanet.db`), son dossier de comptes, sa clé de réseau privé
//! (`swarm.key`, absente pour ORIGIN). Tous partagent **le même NODE** (même `IPFSNODEID`, mêmes fichiers `secret.nostr` et
//! `secret.NODE.dunikey`). Les fichiers des membres vivent dans le dossier de blobs d'ORIGIN (`pool`) ; une UPlanet Ẑen, qui
//! n'héberge pas de fichiers, garde ses quelques blobs (manifestes de ses comptes) dans son propre dossier : elle n'est jamais
//! un pair du bassin d'ORIGIN, et rien de ce qu'elle écrit ne dépend du ménage d'ORIGIN.
//!
//! Invariants vérifiés ici, avant de démarrer quoi que ce soit (I1 à I6 du plan, `docs/PLAN_DOUBLE_UPLANET.md`) :
//! - **Kubo n'appartient qu'à ORIGIN** : un plan à `swarm.key` qui demande Kubo est refusé ;
//! - **au plus un ORIGIN** (le plan sans `swarm.key`), et deux plans n'ont jamais la même `swarm.key`, ni la même base,
//!   ni le même dossier de comptes : l'étanchéité est **structurelle**, aucune requête ne peut mélanger
//!   deux plans ;
//! - les noms sont des mots simples (`a-z`, `0-9`, `-`) : ils servent de sous-domaine et de nom de dossier.
//!
//! Le fichier de configuration est du JSON (`planes.json`) :
//!
//! ```json
//! { "pool": "~/.zen/astroportd/pool", "game_dir": "~/.zen/game",
//!   "planes": [
//!     { "name": "origin", "dir": "~/.zen/astroportd", "http_listen": "127.0.0.1:8090", "kubo": "http://127.0.0.1:5001" },
//!     { "name": "zen1", "swarm_key": "~/.zen/game/zen1/swarm.key" }
//!   ] }
//! ```

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Erreur de configuration des plans.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PlaneError {
    /// Configuration illisible.
    #[error("configuration des plans illisible : {0}")]
    Config(String),
    /// Un plan viole une règle.
    #[error("plan « {plane} » : {why}")]
    Rule {
        /// Nom du plan.
        plane: String,
        /// Règle violée.
        why: String,
    },
}

fn rule(plane: &str, why: impl Into<String>) -> PlaneError {
    PlaneError::Rule { plane: plane.to_owned(), why: why.into() }
}

/// Fichier `planes.json`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanesFile {
    /// Dossier de blobs d'ORIGIN (défaut : `<racine>/pool`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Dossier `~/.zen/game` d'ORIGIN et du NODE (défaut : `~/.zen/game`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_dir: Option<String>,
    /// Racine des dossiers des plans (défaut : `~/.zen/astroportd`) ; un plan peut préciser le sien (`dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// Les plans.
    pub planes: Vec<PlaneSpec>,
    /// Ancien front HTTPS des plans (un domaine par UPlanet) : **ignoré**. ORIGIN tient seul l'adresse publique et ses
    /// certificats (`serve --domain`). Gardé pour qu'un ancien fichier reste lisible.
    #[serde(default, skip_serializing)]
    pub https: Option<serde_json::Value>,
}

/// Un plan tel que l'écrit le Capitaine.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaneSpec {
    /// Nom court : `origin`, `zen1`…
    pub name: String,
    /// Dossier du plan (base `uplanet.db`, snapshots) ; défaut : `<racine>/<nom>`. Pour ORIGIN déjà en service, son dossier actuel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Dossier `game` du plan (comptes dans `nostr/`) ; défaut : `game_dir` pour ORIGIN, `<game_dir>/<nom>` sinon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// Clé de réseau privé : sa présence fait de ce plan une UPlanet privée ; absente, c'est ORIGIN.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swarm_key: Option<String>,
    /// Écoute HTTP d'ORIGIN (défaut : `127.0.0.1:8090`). **Ignorée pour une UPlanet Ẑen**, qui n'a pas de port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_listen: Option<String>,
    /// Écoutes libp2p d'ORIGIN. **Ignorées pour une UPlanet Ẑen**, qui passe par le nœud d'ORIGIN.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub p2p_listen: Vec<String>,
    /// API de Kubo : **réservé à ORIGIN**.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubo: Option<String>,
    /// Autres options de `astroportd serve`, telles quelles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// Un plan prêt à servir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plane {
    /// Nom.
    pub name: String,
    /// ORIGIN (sans `swarm.key`) ?
    pub origin: bool,
    /// Base `uplanet.db`.
    pub db: PathBuf,
    /// Dossier `game` du plan.
    pub game: PathBuf,
    /// Écoute HTTP : celle d'ORIGIN ; `None` pour une UPlanet Ẑen (couche économique sans port).
    pub http: Option<String>,
    /// Arguments de `astroportd serve` (sans le nom du programme).
    pub args: Vec<String>,
}

fn expand(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if p == "~" => home.to_owned(),
        None => PathBuf::from(p),
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 32 && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !n.starts_with('-') && !n.ends_with('-')
}

/// Lit `planes.json`.
pub fn parse(text: &str) -> Result<PlanesFile, PlaneError> {
    serde_json::from_str(text).map_err(|e| PlaneError::Config(e.to_string()))
}

/// Valide les plans et fabrique les arguments de chacun. `home` : `$HOME`, pour les chemins en `~/`.
pub fn plan(file: &PlanesFile, home: &Path) -> Result<Vec<Plane>, PlaneError> {
    if file.planes.is_empty() {
        return Err(PlaneError::Config("aucun plan".into()));
    }
    let root = file.root.as_deref().map_or_else(|| home.join(".zen/astroportd"), |r| expand(r, home));
    let pool = file.pool.as_deref().map_or_else(|| root.join("pool"), |p| expand(p, home));
    let game_root = file.game_dir.as_deref().map_or_else(|| home.join(".zen/game"), |g| expand(g, home));
    let (mut names, mut dbs, mut games, mut keys) = (HashSet::new(), HashSet::new(), HashSet::new(), HashSet::new());
    let mut out = Vec::new();
    let mut origins = 0;
    for s in &file.planes {
        if !valid_name(&s.name) {
            return Err(rule(&s.name, "nom invalide (lettres minuscules, chiffres et tirets, 32 caractères au plus)"));
        }
        if !names.insert(s.name.clone()) {
            return Err(rule(&s.name, "nom déjà pris"));
        }
        let origin = s.swarm_key.is_none();
        if origin {
            origins += 1;
            if origins > 1 {
                return Err(rule(&s.name, "un seul plan sans `swarm.key` (ORIGIN) par station"));
            }
        }
        if !origin && s.kubo.is_some() {
            return Err(rule(&s.name, "Kubo n'appartient qu'à ORIGIN : une UPlanet privée n'a jamais de Kubo (ses CID ne doivent pas sortir de son essaim)"));
        }
        if let Some(k) = &s.swarm_key {
            if !keys.insert(expand(k, home)) {
                return Err(rule(&s.name, "cette `swarm.key` sert déjà un autre plan : deux plans ne partagent jamais leur réseau privé"));
            }
        }
        let dir = s.dir.as_deref().map_or_else(|| root.join(&s.name), |d| expand(d, home));
        let db = dir.join("uplanet.db");
        if !dbs.insert(db.clone()) {
            return Err(rule(&s.name, format!("la base {} sert déjà un autre plan", db.display())));
        }
        let game = s.game.as_deref().map_or_else(|| if origin { game_root.clone() } else { game_root.join(&s.name) }, |g| expand(g, home));
        if !games.insert(game.clone()) {
            return Err(rule(&s.name, format!("le dossier de comptes {} sert déjà un autre plan", game.display())));
        }
        let blobs = if origin { pool.clone() } else { dir.join("blobs") };
        let mut args: Vec<String> = ["--db".into(), db.display().to_string(), "--blobs".into(), blobs.display().to_string(), "--game-dir".into(), game.display().to_string()].to_vec();
        // ORIGIN tient le port HTTP et le nœud libp2p de la station ; une UPlanet Ẑen n'a ni l'un ni l'autre.
        // Sans écoute écrite, ORIGIN décide comme `serve` : 8090 en local, ou 80/443 avec le domaine de son station.conf.
        let http = if origin {
            if let Some(why) = crate::station_conf::retired_flag(&s.args) {
                return Err(rule(&s.name, format!("args : {why}")));
            }
            // L'écoute d'ORIGIN vient de station.conf (`web = proxy` : toutes les interfaces ; sinon la boucle locale).
            let behind_proxy = crate::station_domain::proxy_from_conf(&dir.join("station.conf"));
            let http = if behind_proxy { crate::station_domain::proxy_listen().to_string() } else { "127.0.0.1:8090".to_owned() };
            for l in &s.p2p_listen {
                args.extend(["--p2p-listen".into(), l.clone()]);
            }
            Some(http)
        } else {
            args.extend(["--no-http".into(), "--no-p2p".into()]);
            None
        };
        if let Some(k) = &s.swarm_key {
            args.extend(["--swarm-key".into(), expand(k, home).display().to_string()]);
        }
        if let Some(k) = &s.kubo {
            args.extend(["--kubo".into(), k.clone()]);
        }
        args.extend(s.args.iter().cloned());
        out.push(Plane { name: s.name.clone(), origin, db, game, http, args });
    }
    if origins == 0 {
        return Err(PlaneError::Config("une station sert toujours ORIGIN (le plan sans `swarm.key`) : c'est lui qui tient le stockage, le port et le nœud libp2p".into()));
    }
    let boots = layer_bootstraps(&mut out);
    if let Some(o) = out.iter_mut().find(|p| p.origin) {
        for b in boots {
            if !o.args.windows(2).any(|w| w[0] == "--p2p-bootstrap" && w[1] == b) {
                o.args.extend(["--p2p-bootstrap".to_owned(), b]);
            }
        }
    }
    Ok(out)
}

/// Retire des UPlanet Ẑen leurs `--p2p-bootstrap` et les rend : une couche économique n'a pas de nœud (`--no-p2p`, qui refuse
/// toute option P2P), c'est le nœud d'ORIGIN qui joint la station marraine. Un plan rejoint par parrainage en porte un.
pub fn layer_bootstraps(planes: &mut [Plane]) -> Vec<String> {
    let mut out = Vec::new();
    for p in planes.iter_mut().filter(|p| !p.origin) {
        let (mut kept, mut it) = (Vec::new(), std::mem::take(&mut p.args).into_iter());
        while let Some(a) = it.next() {
            if a == "--p2p-bootstrap" {
                out.extend(it.next());
            } else if let Some(v) = a.strip_prefix("--p2p-bootstrap=") {
                out.push(v.to_owned());
            } else {
                kept.push(a);
            }
        }
        p.args = kept;
    }
    out.dedup();
    out
}

fn failures() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static F: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    F.get_or_init(Default::default)
}

/// Note qu'un plan de ce processus s'est arrêté sur erreur : l'écran des UPlanet le dit tout de suite, sans attendre que tout
/// le processus s'arrête.
pub fn set_failed(name: &str, why: &str) {
    failures().lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.to_owned(), why.to_owned());
}

/// Raison de l'arrêt d'un plan de ce processus, s'il s'est arrêté sur erreur.
pub fn failure(name: &str) -> Option<String> {
    failures().lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(name).cloned()
}

/// Retire `--plane NOM` (ou `--plane=NOM`) des arguments : rend le nom demandé et le reste.
pub fn take_plane_flag(raw: Vec<String>) -> (Option<String>, Vec<String>) {
    let (mut name, mut rest, mut it) = (None, Vec::new(), raw.into_iter());
    while let Some(a) = it.next() {
        if a == "--plane" {
            name = it.next();
        } else if let Some(v) = a.strip_prefix("--plane=") {
            name = Some(v.to_owned());
        } else {
            rest.push(a);
        }
    }
    (name, rest)
}

/// Options que `--plane` ajoute à une commande, **sans jamais remplacer** une option déjà donnée. Pour `serve`, toute la configuration du plan
/// (`full`) : base, blobs, comptes, écoutes, `swarm.key`, pairs du bassin ; pour les autres commandes, seulement `--db`, `--blobs`, `--game-dir`
/// et `--swarm-key` (les commandes qui n'en connaissent pas certaines les ignorent : voir [`without_flag`]).
pub fn inject(raw: &[String], plane: &Plane, full: bool) -> Vec<String> {
    let given = |flag: &str| raw.iter().any(|a| a == flag || a.starts_with(&format!("{flag}=")));
    let mut out = raw.to_vec();
    let mut i = 0;
    while i < plane.args.len() {
        let flag = plane.args[i].as_str();
        let value = plane.args.get(i + 1).cloned();
        i += 2;
        let wanted = full || matches!(flag, "--db" | "--blobs" | "--game-dir" | "--swarm-key");
        // Options sans valeur (`--no-http`, `--no-p2p`) : un seul mot.
        if matches!(flag, "--no-http" | "--no-p2p") {
            i -= 1;
            if full && !given(flag) {
                out.push(flag.to_owned());
            }
            continue;
        }
        // `--pool-peer` et `--p2p-listen` se répètent ; les autres sont uniques.
        let repeatable = matches!(flag, "--pool-peer" | "--p2p-listen");
        if wanted && (repeatable || !given(flag)) && !(repeatable && given(flag) && !full) {
            if let Some(v) = value {
                out.extend([flag.to_owned(), v]);
            }
        }
    }
    out
}

/// `raw` sans l'option `flag` ni sa valeur (pour les commandes qui ne la connaissent pas).
pub fn without_flag(raw: &[String], flag: &str) -> Vec<String> {
    let (mut out, mut skip) = (Vec::new(), false);
    for a in raw {
        if skip {
            skip = false;
        } else if a == flag {
            skip = true;
        } else if !a.starts_with(&format!("{flag}=")) {
            out.push(a.clone());
        }
    }
    out
}

/// Plans servis par CE processus (renseigné par `astroportd planes`) ; vide quand le démon est lancé par `serve`.
static RUNNING: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Note les plans servis par ce processus.
pub fn set_running(names: Vec<String>) {
    let _ = RUNNING.set(names);
}

/// Plans servis par ce processus (vide : un seul plan, lancé par `serve`).
pub fn running() -> &'static [String] {
    RUNNING.get().map_or(&[], Vec::as_slice)
}

/// Dossier de blobs du plan dont la base est `db`, d'après `planes.json` s'il existe (le bassin commun des plans) ; `None` sans
/// fichier, ou si aucun plan n'a cette base. Pour qu'une commande hors `serve` (`pull-webdav`) écrive là où le plan lit.
pub fn blobs_for_db(home: &Path, db: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(default_path(home)).ok()?;
    let planes = plan(&parse(&text).ok()?, home).ok()?;
    let want = std::fs::canonicalize(db).unwrap_or_else(|_| db.to_owned());
    let p = planes.iter().find(|p| std::fs::canonicalize(&p.db).unwrap_or_else(|_| p.db.clone()) == want)?;
    p.args.windows(2).find(|w| w[0] == "--blobs").map(|w| PathBuf::from(&w[1]))
}

/// Chemin de `planes.json` par défaut.
pub fn default_path(home: &Path) -> PathBuf {
    home.join(".zen/astroportd/planes.json")
}

/// Configuration actuelle : le fichier s'il existe, sinon **la station telle qu'elle tourne aujourd'hui** (un seul plan ORIGIN, dans son
/// dossier actuel) : ajouter un premier plan ne déplace donc rien. Le booléen dit si le fichier existait.
pub fn load(path: &Path, home: &Path) -> Result<(PlanesFile, bool), PlaneError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok((parse(&text)?, true)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let origin = PlaneSpec { name: "origin".into(), dir: Some("~/.zen/astroportd".into()), game: None, swarm_key: None, http_listen: None, p2p_listen: Vec::new(), kubo: Some(crate::init::DEFAULT_KUBO.into()), args: Vec::new() };
            let _ = home;
            Ok((PlanesFile { pool: None, game_dir: None, root: None, planes: vec![origin], https: None }, false))
        }
        Err(e) => Err(PlaneError::Config(format!("{} : {e}", path.display()))),
    }
}

/// Champs d'une UPlanet Ẑen que le code ignore : pas de port HTTP, pas de nœud libp2p, pas de Kubo (ORIGIN seul).
fn ignored_on_zen(p: &PlaneSpec) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if let Some(h) = &p.http_listen {
        v.push(("http_listen", h.clone()));
    }
    if !p.p2p_listen.is_empty() {
        v.push(("p2p_listen", p.p2p_listen.join(" ")));
    }
    if let Some(k) = &p.kubo {
        v.push(("kubo", k.clone()));
    }
    v
}

/// Ce que `planes.json` contient sans effet : un message par champ ignoré (vide pour un fichier propre).
pub fn ignored_fields(file: &PlanesFile) -> Vec<String> {
    file.planes
        .iter()
        .flat_map(|p| {
            let (ignored, why) = if p.swarm_key.is_some() {
                (ignored_on_zen(p), "une UPlanet Ẑen n'a ni port ni nœud propre")
            } else {
                (p.http_listen.iter().map(|h| ("http_listen", h.clone())).collect(), "l'écoute d'ORIGIN vient de station.conf (`web`)")
            };
            ignored.into_iter().map(move |(field, value)| format!("plan « {} » : {field} ({value}) est ignoré : {why}", p.name))
        })
        .collect()
}

/// Écrit `planes.json` (écriture atomique : fichier voisin puis renommage), tel quel.
pub fn save(path: &Path, file: &PlanesFile) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(file).map_err(std::io::Error::other)? + "\n")?;
    std::fs::rename(&tmp, path)
}

/// Un plan à ajouter.
#[derive(Debug, Clone, Default)]
pub struct NewPlane {
    /// Nom court.
    pub name: String,
    /// Contenu d'une `swarm.key` reçue d'un Capitaine ; `None` : en créer une neuve (on fonde cette UPlanet).
    pub swarm_key: Option<String>,
    /// Stations à joindre (`…/p2p/<PeerID>`), par exemple la marraine d'un jeton de parrainage : jointes par le nœud d'ORIGIN.
    pub bootstrap: Vec<String>,
    /// Relais Nostr du plan (celui de la marraine) : `--relay` de son `serve`.
    pub relays: Vec<String>,
}

/// Ce que l'ajout a fait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    /// Fichier de la clé de réseau privé du plan.
    pub swarm_key_path: PathBuf,
    /// Contenu de la clé **si elle vient d'être créée** : à copier sur chaque station qui rejoindra cette UPlanet.
    pub created_key: Option<String>,
}

/// Ajoute un plan à `file` : nom et clé de réseau privé (créée ou reçue, écrite en 0600 sous `<game>/<nom>/swarm.key`, jamais
/// écrasée). Aucun port : l'UPlanet passe par ceux d'ORIGIN. L'ensemble est **validé comme au démarrage** ; en cas de refus, rien n'est laissé sur le disque.
pub fn add(file: &mut PlanesFile, new: &NewPlane, home: &Path) -> Result<Added, PlaneError> {
    let name = new.name.trim();
    let game_root = file.game_dir.as_deref().map_or_else(|| home.join(".zen/game"), |g| expand(g, home));
    let key_path = game_root.join(name).join("swarm.key");
    if !valid_name(name) {
        return Err(rule(name, "nom invalide (lettres minuscules, chiffres et tirets, 32 caractères au plus)"));
    }
    if file.planes.iter().any(|p| p.name == name) {
        return Err(rule(name, "nom déjà pris"));
    }
    if key_path.exists() {
        return Err(rule(name, format!("{} existe déjà : on n'écrase jamais une clé de réseau privé", key_path.display())));
    }
    let (text, created) = match &new.swarm_key {
        Some(t) => (t.trim().to_owned() + "\n", None),
        None => {
            let t = astro_p2p::generate_swarm_key().map_err(|e| rule(name, e.to_string()))?;
            (t.clone(), Some(t))
        }
    };
    astro_p2p::parse_swarm_key(&text).map_err(|e| rule(name, format!("swarm.key illisible : {e}")))?;
    let mut args = Vec::new();
    for b in &new.bootstrap {
        b.parse::<astro_p2p::Multiaddr>().map_err(|e| rule(name, format!("adresse d'amorçage invalide « {b} » : {e}")))?;
        args.extend(["--p2p-bootstrap".to_owned(), b.clone()]);
    }
    for r in &new.relays {
        if !(r.starts_with("wss://") || r.starts_with("ws://")) {
            return Err(rule(name, format!("relai invalide « {r} » (wss://… attendu)")));
        }
        args.extend(["--relay".to_owned(), r.clone()]);
    }
    let spec = PlaneSpec { name: name.to_owned(), dir: None, game: None, swarm_key: Some(key_path.display().to_string()), http_listen: None, p2p_listen: Vec::new(), kubo: None, args };
    let mut candidate = file.clone();
    candidate.planes.push(spec.clone());
    plan(&candidate, home)?; // mêmes règles qu'au démarrage, avant d'écrire quoi que ce soit
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(key_path.parent().unwrap_or(&game_root))?;
        std::fs::write(&key_path, &text)?;
        #[cfg(unix)]
        std::fs::set_permissions(&key_path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Ok(())
    };
    write().map_err(|e| rule(name, format!("clé non écrite : {e}")))?;
    file.planes.push(spec);
    Ok(Added { swarm_key_path: key_path, created_key: created })
}

/// Retire un plan de la configuration. **Ne supprime aucune donnée** (base, comptes, clé) ; ORIGIN n'est jamais retiré.
pub fn remove(file: &mut PlanesFile, name: &str) -> Result<(), PlaneError> {
    let i = file.planes.iter().position(|p| p.name == name).ok_or_else(|| rule(name, "plan inconnu"))?;
    if file.planes[i].swarm_key.is_none() {
        return Err(rule(name, "ORIGIN est le plan de base de la station : il n'est jamais retiré"));
    }
    file.planes.remove(i);
    Ok(())
}

/// État d'un plan pour l'affichage.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PlaneInfo {
    /// Nom.
    pub name: String,
    /// ORIGIN ?
    pub origin: bool,
    /// Écoute HTTP (ORIGIN seulement).
    pub http: Option<String>,
    /// Base.
    pub db: String,
    /// La base existe déjà (le plan a déjà tourné).
    pub db_exists: bool,
    /// Servi par ce processus.
    pub running: bool,
}

/// Décrit les plans de `file` (sans rien créer).
pub fn describe(file: &PlanesFile, home: &Path) -> Result<Vec<PlaneInfo>, PlaneError> {
    let served = running();
    Ok(plan(file, home)?.into_iter().map(|p| PlaneInfo { running: served.contains(&p.name) || (served.is_empty() && p.origin), db_exists: p.db.exists(), name: p.name, origin: p.origin, http: p.http, db: p.db.display().to_string() }).collect())
}

/// `station.conf` d'un plan : celui de son dossier (là où `serve` le lit, à côté de sa base).
pub fn conf_of(p: &Plane) -> PathBuf {
    p.db.parent().map_or_else(|| PathBuf::from("station.conf"), |d| d.join("station.conf"))
}

/// Écoutes libp2p d'ORIGIN (`--p2p-listen`), celles du seul nœud de la station : vide = port choisi au démarrage (4101 d'abord).
pub fn origin_p2p(planes: &[Plane]) -> Vec<String> {
    planes.iter().filter(|p| p.origin).flat_map(|p| p.args.windows(2).filter(|w| w[0] == "--p2p-listen").map(|w| w[1].clone()).collect::<Vec<_>>()).collect()
}

/// `UPLANETNAME` d'un plan : 64 zéros pour ORIGIN, sinon le secret de sa `swarm.key` (`None` : clé illisible).
pub fn uplanet_name(p: &Plane) -> Option<String> {
    if p.origin {
        return Some(crate::init::ORIGIN_UPLANETNAME.to_owned());
    }
    let key = p.args.iter().position(|a| a == "--swarm-key").and_then(|i| p.args.get(i + 1))?;
    crate::init::uplanet_name_of(Some(Path::new(key))).ok()
}

/// Prépare le dossier `game` d'un plan : il reçoit, par **liens symboliques**, les fichiers du NODE d'ORIGIN (`secret.nostr`,
/// `secret.NODE.dunikey`) : tous les plans ont donc le même `IPFSNODEID` et la même clé de NODE. Ne remplace jamais un fichier.
pub fn prepare(plane: &Plane, node_game: &Path) -> std::io::Result<Vec<String>> {
    std::fs::create_dir_all(plane.game.join("nostr"))?;
    let mut linked = Vec::new();
    if plane.game != node_game {
        for file in ["secret.nostr", "secret.NODE.dunikey"] {
            let (src, dst) = (node_game.join(file), plane.game.join(file));
            if dst.symlink_metadata().is_err() && src.exists() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&src, &dst)?;
                linked.push(file.to_owned());
            }
        }
    }
    if let Some(parent) = plane.db.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Le bassin de blobs commun existe dès que le premier plan est préparé.
    if let Some(pool) = plane.args.windows(2).find(|w| w[0] == "--blobs").map(|w| &w[1]) {
        std::fs::create_dir_all(pool)?;
    }
    Ok(linked)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/home/fred")
    }

    fn file(json: &str) -> PlanesFile {
        parse(json).unwrap()
    }

    fn arg_of(p: &Plane, flag: &str) -> Vec<String> {
        p.args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].clone()).collect()
    }

    #[test]
    fn origin_keeps_its_pool_and_a_private_plane_its_own_blobs() {
        let planes = plan(
            &file(r#"{ "planes": [ { "name": "origin", "dir": "~/.zen/astroportd", "kubo": "http://127.0.0.1:5001" }, { "name": "zen1", "swarm_key": "~/.zen/game/zen1/swarm.key", "http_listen": "127.0.0.1:8091", "p2p_listen": ["/ip4/0.0.0.0/tcp/4102"] } ] }"#),
            &home(),
        )
        .unwrap();
        let (o, z) = (&planes[0], &planes[1]);
        assert!(o.origin && !z.origin);
        assert_eq!(o.db, PathBuf::from("/home/fred/.zen/astroportd/uplanet.db"), "ORIGIN garde sa base actuelle : aucune migration");
        assert_eq!(z.db, PathBuf::from("/home/fred/.zen/astroportd/zen1/uplanet.db"));
        assert_eq!((arg_of(o, "--blobs"), arg_of(z, "--blobs")), (vec!["/home/fred/.zen/astroportd/pool".to_owned()], vec!["/home/fred/.zen/astroportd/zen1/blobs".to_owned()]), "ORIGIN garde son bassin, l'UPlanet Ẑen a le sien");
        assert!(arg_of(o, "--pool-peer").is_empty() && arg_of(z, "--pool-peer").is_empty(), "aucun pair de bassin entre plans");
        assert_eq!(arg_of(o, "--game-dir"), ["/home/fred/.zen/game"]);
        assert_eq!(arg_of(z, "--game-dir"), ["/home/fred/.zen/game/zen1"]);
        assert!(arg_of(o, "--http-listen").is_empty(), "ORIGIN décide de son écoute comme `serve` (8090, ou 80/443 avec un domaine)");
        assert_eq!((o.http.as_deref(), z.http.as_deref()), (Some("127.0.0.1:8090"), None));
        assert_eq!((arg_of(o, "--kubo").len(), arg_of(z, "--kubo").len()), (1, 0));
        assert!(arg_of(z, "--p2p-listen").is_empty() && arg_of(z, "--http-listen").is_empty(), "une UPlanet Ẑen n'a ni port HTTP ni port libp2p, même écrits");
        assert!(z.args.contains(&"--no-http".to_owned()) && z.args.contains(&"--no-p2p".to_owned()));
        assert!(!o.args.contains(&"--no-http".to_owned()) && !o.args.contains(&"--no-p2p".to_owned()), "ORIGIN tient le port et le nœud de la station");
        assert_eq!(arg_of(z, "--swarm-key"), ["/home/fred/.zen/game/zen1/swarm.key"]);
    }

    #[test]
    fn a_private_plane_never_gets_kubo_and_planes_never_overlap() {
        let e = |json: &str| plan(&file(json), &home()).unwrap_err().to_string();
        assert!(e(r#"{ "planes": [ { "name": "zen1", "swarm_key": "/k1", "kubo": "http://127.0.0.1:5001" } ] }"#).contains("Kubo n'appartient qu'à ORIGIN"));
        assert!(e(r#"{ "planes": [ { "name": "a" }, { "name": "b" } ] }"#).contains("un seul plan sans `swarm.key`"));
        assert!(e(r#"{ "planes": [ { "name": "z1", "swarm_key": "/k" }, { "name": "z2", "swarm_key": "/k" } ] }"#).contains("ne partagent jamais leur réseau privé"));
        assert!(e(r#"{ "planes": [ { "name": "z1", "swarm_key": "/k1", "dir": "/d" }, { "name": "z2", "swarm_key": "/k2", "dir": "/d" } ] }"#).contains("sert déjà un autre plan"));
        assert!(e(r#"{ "planes": [ { "name": "Zen 1", "swarm_key": "/k" } ] }"#).contains("nom invalide"));
        assert!(e(r#"{ "planes": [ { "name": "z", "swarm_key": "/k" }, { "name": "z", "swarm_key": "/k2" } ] }"#).contains("nom déjà pris"));
        assert!(e(r#"{ "planes": [] }"#).contains("aucun plan"));
        assert!(parse(r#"{ "planes": [ { "name": "z", "kubo_url": "x" } ] }"#).is_err(), "une faute de frappe dans la configuration est refusée");
    }

    #[test]
    fn a_station_always_starts_on_origin() {
        let e = plan(&file(r#"{ "planes": [ { "name": "zen1", "swarm_key": "/k1" }, { "name": "zen2", "swarm_key": "/k2" } ] }"#), &home()).unwrap_err().to_string();
        assert!(e.contains("toujours ORIGIN"), "{e}");
        // Un ancien fichier (front HTTPS, ports d'une UPlanet Ẑen) reste lisible : ces réglages sont ignorés.
        let old = plan(&file(r#"{ "https": { "email": "cap@exemple.org" }, "planes": [ { "name": "origin" }, { "name": "zen1", "swarm_key": "/k1", "http_listen": "127.0.0.1:8091", "p2p_listen": ["/ip4/0.0.0.0/tcp/4102"] } ] }"#), &home()).unwrap();
        assert_eq!(old[1].http, None);
    }

    #[test]
    fn adding_a_plane_creates_or_takes_the_key_picks_free_ports_and_refuses_what_the_startup_would_refuse() {
        let home = std::env::temp_dir().join(format!("astroportd-planeadd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let path = default_path(&home);
        let (mut file, existed) = load(&path, &home).unwrap();
        assert!(!existed && file.planes.len() == 1 && file.planes[0].name == "origin", "sans fichier : la station actuelle, ORIGIN seul");
        // Fonder une UPlanet : clé neuve, aucun port (elle passe par ceux d'ORIGIN).
        let a = add(&mut file, &NewPlane { name: "zen1".into(), ..NewPlane::default() }, &home).unwrap();
        assert!(file.planes[1].http_listen.is_none() && file.planes[1].p2p_listen.is_empty());
        let key = a.created_key.clone().unwrap();
        assert_eq!(std::fs::read_to_string(&a.swarm_key_path).unwrap(), key);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&a.swarm_key_path).unwrap().permissions()) & 0o777, 0o600, "clé de réseau en 0600");
        // Rejoindre une UPlanet existante avec la clé reçue.
        let other = astro_p2p::generate_swarm_key().unwrap();
        let b = add(&mut file, &NewPlane { name: "zen2".into(), swarm_key: Some(other.clone()), ..NewPlane::default() }, &home).unwrap();
        assert_eq!(b.created_key, None);
        assert_eq!(std::fs::read_to_string(&b.swarm_key_path).unwrap().trim(), other.trim());
        // Refus : doublon, nom invalide, clé illisible (rien n'est écrit), clé existante jamais écrasée.
        assert!(add(&mut file, &NewPlane { name: "zen1".into(), ..NewPlane::default() }, &home).unwrap_err().to_string().contains("nom déjà pris"));
        assert!(add(&mut file, &NewPlane { name: "Zen 3".into(), ..NewPlane::default() }, &home).unwrap_err().to_string().contains("nom invalide"));
        let bad = add(&mut file, &NewPlane { name: "zen3".into(), swarm_key: Some("pas une clé".into()), ..NewPlane::default() }, &home).unwrap_err().to_string();
        assert!(bad.contains("swarm.key illisible") && !home.join(".zen/game/zen3").exists(), "{bad}");
        // Rejoindre par un jeton de parrainage : la marraine devient la station d'amorçage du plan et son relai, son relai Nostr.
        let boot = "/dns4/marraine.example.org/tcp/4102/p2p/12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTN".to_owned();
        let bad_boot = add(&mut file, &NewPlane { name: "zen4".into(), swarm_key: Some(astro_p2p::generate_swarm_key().unwrap()), bootstrap: vec!["pas une adresse".into()], ..NewPlane::default() }, &home).unwrap_err().to_string();
        assert!(bad_boot.contains("adresse d'amorçage invalide") && !home.join(".zen/game/zen4").exists(), "{bad_boot}");
        let c = add(&mut file, &NewPlane { name: "zen5".into(), swarm_key: Some(astro_p2p::generate_swarm_key().unwrap()), bootstrap: vec![boot.clone()], relays: vec!["wss://marraine.example.org".into()] }, &home).unwrap();
        let spec = file.planes.iter().find(|p| p.name == "zen5").unwrap();
        assert_eq!(spec.args, ["--p2p-bootstrap", boot.as_str(), "--relay", "wss://marraine.example.org"]);
        // Le même plan, décrit comme au démarrage, fait une offre de parrainage : sa clé, et le nœud d'ORIGIN de la station.
        let planes = plan(&file, &home).unwrap();
        let zen5 = planes.iter().find(|p| p.name == "zen5").unwrap();
        // La couche économique n'a pas de nœud (`--no-p2p` refuse toute option P2P) : c'est ORIGIN qui joint la marraine.
        assert!(!zen5.args.iter().any(|x| x.contains("p2p-bootstrap")) && zen5.args.contains(&"--no-p2p".to_owned()), "{:?}", zen5.args);
        let origin = planes.iter().find(|p| p.origin).unwrap();
        assert_eq!(origin.args.windows(2).filter(|w| w[0] == "--p2p-bootstrap" && w[1] == boot).count(), 1, "{:?}", origin.args);
        let offer = crate::sponsor::offer_for_plane(zen5, &origin_p2p(&planes), Some("bons.example.org"), "12D3KooWTest").unwrap();
        assert_eq!(offer.swarm_key.as_deref().map(str::trim), std::fs::read_to_string(&c.swarm_key_path).ok().as_deref().map(str::trim));
        assert_eq!(offer.bootstrap, ["/dns4/bons.example.org/tcp/4101/p2p/12D3KooWTest"], "le port libp2p d'ORIGIN, 4101 par défaut");
        assert_eq!(offer.relay, None, "le relai de l'UPlanet se joint par le maillage");
        assert!(crate::sponsor::offer_for_plane(zen5, &origin_p2p(&planes), None, "12D3KooWTest").is_err(), "sans domaine, la filleule ne saurait pas joindre la station");
        assert!(crate::sponsor::offer_for_plane(&planes[0], &[], Some("bons.example.org"), "12D3KooWTest").is_err(), "ORIGIN n'a pas de clé à donner");
        remove(&mut file, "zen5").unwrap();
        assert_eq!(file.planes.len(), 3);
        // Enregistrement puis relecture identiques, et description.
        save(&path, &file).unwrap();
        let (again, existed) = load(&path, &home).unwrap();
        assert!(existed);
        assert_eq!(again.planes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["origin", "zen1", "zen2"]);
        let info = describe(&again, &home).unwrap();
        assert_eq!((info[0].origin, info[0].running, info[1].running), (true, true, false), "hors `planes`, seul ORIGIN est servi");
        // Retrait : ORIGIN jamais ; la clé et les données restent.
        assert!(remove(&mut file, "origin").unwrap_err().to_string().contains("plan de base"));
        remove(&mut file, "zen2").unwrap();
        assert!(b.swarm_key_path.exists() && file.planes.len() == 2);
        assert!(remove(&mut file, "zen9").unwrap_err().to_string().contains("plan inconnu"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn plane_flag_is_taken_out_and_its_paths_are_added_without_replacing_what_was_given() {
        let planes = plan(&file(r#"{ "planes": [ { "name": "origin", "dir": "/o" }, { "name": "zen1", "swarm_key": "/k1", "dir": "/z" } ] }"#), &home()).unwrap();
        let z = &planes[1];
        let argv = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(take_plane_flag(argv(&["doctor", "--plane", "zen1", "-x"])), (Some("zen1".into()), argv(&["doctor", "-x"])));
        assert_eq!(take_plane_flag(argv(&["doctor", "--plane=zen1"])).0.as_deref(), Some("zen1"));
        assert_eq!(take_plane_flag(argv(&["doctor"])).0, None);
        let short = inject(&argv(&["pool-status"]), z, false);
        assert_eq!(short, argv(&["pool-status", "--db", "/z/uplanet.db", "--blobs", "/z/blobs", "--game-dir", "/home/fred/.zen/game/zen1", "--swarm-key", "/k1"]));
        let given = inject(&argv(&["pool-status", "--db", "/autre.db"]), z, false);
        assert!(given.windows(2).any(|w| w == ["--db", "/autre.db"]) && !given.contains(&"/z/uplanet.db".to_owned()), "une option donnée n'est jamais remplacée");
        let full = inject(&argv(&["serve"]), z, true);
        assert!(!full.contains(&"--pool-peer".to_owned()) && full.contains(&"--no-http".to_owned()) && full.contains(&"--no-p2p".to_owned()) && full.windows(2).any(|w| w == ["--swarm-key", "/k1"]), "serve reçoit toute la configuration du plan : {full:?}");
        assert_eq!(without_flag(&short, "--swarm-key"), argv(&["pool-status", "--db", "/z/uplanet.db", "--blobs", "/z/blobs", "--game-dir", "/home/fred/.zen/game/zen1"]));
    }

    #[test]
    fn the_node_files_are_linked_never_copied_and_never_replaced() {
        let dir = std::env::temp_dir().join(format!("astroportd-plane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let node = dir.join("game");
        std::fs::create_dir_all(&node).unwrap();
        std::fs::write(node.join("secret.nostr"), "NSEC=…").unwrap();
        std::fs::write(node.join("secret.NODE.dunikey"), "pub: …").unwrap();
        let p = Plane { name: "zen1".into(), origin: false, db: dir.join("zen1/uplanet.db"), game: node.join("zen1"), http: None, args: Vec::new() };
        assert_eq!(prepare(&p, &node).unwrap(), ["secret.nostr", "secret.NODE.dunikey"]);
        assert_eq!(std::fs::read_link(p.game.join("secret.nostr")).unwrap(), node.join("secret.nostr"), "même clé de NODE : même IPFSNODEID");
        assert!(p.game.join("nostr").is_dir() && dir.join("zen1").is_dir());
        assert!(prepare(&p, &node).unwrap().is_empty(), "rejouable : rien n'est refait");
        std::fs::remove_file(p.game.join("secret.nostr")).unwrap();
        std::fs::write(p.game.join("secret.nostr"), "propre à ce plan").unwrap();
        prepare(&p, &node).unwrap();
        assert_eq!(std::fs::read_to_string(p.game.join("secret.nostr")).unwrap(), "propre à ce plan", "un fichier existant n'est jamais remplacé");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
