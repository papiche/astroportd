//! `astroportd doctor` : diagnostic de la station, sans rien modifier ni démarrer le démon (sauf `--fix`, demandé explicitement).
//!
//! Vérifie l'identité locale, l'inventaire des secrets (fichiers `0600`, dossiers `0700`, liens `.pass` partagés :
//! [`crate::secrets_audit`]), les secrets laissés dans l'environnement, l'état du matériel pour le futur coffre (TPM, Secure
//! Boot, systemd : informatif), l'état WAL et l'intégrité de
//! `uplanet.db`, la validité des certificats ACME et l'horloge (garde-fou RTC, prochain 20h12 solaire).
//! Code de sortie 1 si une vérification échoue ; un avertissement n'est pas un échec.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use astro_core::solar::{self, Coordinates};
use astro_lifecycle::discovery::{Layout, discover};
use clap::Args;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;

/// Options de `astroportd doctor`.
#[derive(Args)]
pub struct DoctorArgs {
    /// Base `uplanet.db` à examiner.
    #[arg(long)]
    db: Option<PathBuf>,
    /// Dossier `~/.zen/game` (défaut : `$ASTRO_GAME_DIR`, sinon `$HOME/.zen/game`).
    #[arg(long)]
    game_dir: Option<PathBuf>,
    /// Latitude de la station (calcul du 20h12 solaire) ; sinon lue dans la base.
    #[arg(long, allow_hyphen_values = true)]
    lat: Option<f64>,
    /// Longitude de la station.
    #[arg(long, allow_hyphen_values = true)]
    lon: Option<f64>,
    /// Sortie JSON (pour la supervision).
    #[arg(long)]
    json: bool,
    /// Répare les droits trop larges des secrets de l'inventaire, un chemin à la fois (`0600` fichiers, `0700` dossiers), sans
    /// suivre de lien ni descendre dans d'autres fichiers. Sans cette option, `doctor` ne modifie rien.
    #[arg(long)]
    fix: bool,
}

/// Sans `--db`, `--lat`, `--lon` : la base de la station (`<station>/uplanet.db`, si elle existe) et la position
/// de son `station.conf` (à côté de la base), pour qu'un simple `astroportd doctor` examine tout.
fn station_defaults(a: &mut DoctorArgs, station: Option<&std::path::Path>) {
    if a.db.is_none() {
        a.db = station.map(|s| s.join("uplanet.db")).filter(|p| p.is_file());
    }
    if a.lat.is_none() || a.lon.is_none() {
        let Some(conf) = a.db.as_ref().and_then(|d| d.parent()).or(station).map(|d| d.join("station.conf")) else { return };
        let kv = crate::init::read_conf(&conf);
        let num = |k: &str| kv.iter().find(|(key, _)| key == k).and_then(|(_, v)| v.parse::<f64>().ok());
        if let (Some(la), Some(lo)) = (num("lat"), num("lon")) {
            (a.lat, a.lon) = (Some(la), Some(lo));
        }
    }
}

/// Gravité d'une vérification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Conforme.
    Ok,
    /// À surveiller.
    Warn,
    /// Défaillant.
    Fail,
}

impl Level {
    fn mark(self) -> &'static str {
        match self {
            Self::Ok => "✔",
            Self::Warn => "⚠",
            Self::Fail => "✘",
        }
    }

    /// Nom stable (`ok`, `warn`, `fail`), repris par le JSON de `doctor` et par l'interface.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

/// Résultat d'une vérification.
#[derive(Debug, Clone)]
pub struct Check {
    /// Sujet.
    pub name: &'static str,
    /// Gravité.
    pub level: Level,
    /// Explication, avec la commande qui corrige quand il y en a une.
    pub detail: String,
}

fn check(name: &'static str, level: Level, detail: impl Into<String>) -> Check {
    Check { name, level, detail: detail.into() }
}

/// Une fenêtre de renouvellement de 30 jours : en deçà, le démon aurait déjà dû renouveler.
const RENEW_WINDOW_DAYS: i64 = 30;

/// Jugement sur un certificat dont la validité finit à `not_after` (secondes UNIX).
pub fn cert_level(not_after: i64, now: i64) -> (Level, String) {
    let days = (not_after - now).div_euclid(86_400);
    if not_after <= now {
        (Level::Fail, format!("expiré depuis {} jour(s)", (now - not_after) / 86_400))
    } else if days < RENEW_WINDOW_DAYS {
        (Level::Warn, format!("expire dans {days} jour(s), sous la fenêtre de renouvellement ({RENEW_WINDOW_DAYS} j) : consulter les journaux du démon"))
    } else {
        (Level::Ok, format!("valide encore {days} jour(s)"))
    }
}

fn db_checks(db: &Path, now: i64, out: &mut Vec<Check>) -> Option<Connection> {
    if !db.is_file() {
        out.push(check("base", Level::Fail, format!("{} introuvable", db.display())));
        return None;
    }
    astro_db::register_sqlite_vec();
    let conn = match Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(c) => c,
        Err(e) => {
            out.push(check("base", Level::Fail, format!("ouverture impossible : {e}")));
            return None;
        }
    };
    let mode: Result<String, _> = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0));
    match mode.as_deref() {
        Ok("wal") => {
            let wal = std::fs::metadata(format!("{}-wal", db.display())).map_or(0, |m| m.len());
            if wal > 256 << 20 {
                out.push(check("base WAL", Level::Warn, format!("journal WAL de {} Mo : points de contrôle en retard (lecteur bloquant ?)", wal >> 20)));
            } else {
                out.push(check("base WAL", Level::Ok, format!("mode WAL, journal de {} Ko", wal >> 10)));
            }
        }
        Ok(other) => out.push(check("base WAL", Level::Fail, format!("mode « {other} » : le démon exige le mode WAL"))),
        Err(e) => out.push(check("base WAL", Level::Fail, e.to_string())),
    }
    let quick: Result<String, _> = conn.query_row("PRAGMA quick_check", [], |r| r.get(0));
    match quick.as_deref() {
        Ok("ok") => {
            let version: String = conn.query_row("SELECT value FROM schema_info WHERE key = 'schema_version'", [], |r| r.get(0)).unwrap_or_else(|_| "inconnue".into());
            out.push(check("intégrité", Level::Ok, format!("quick_check ok, schéma v{version}")));
        }
        Ok(msg) => out.push(check("intégrité", Level::Fail, format!("{msg} : restaurer depuis `astroportd replay` (Nostr et IPFS sont la vérité)"))),
        Err(e) => out.push(check("intégrité", Level::Fail, e.to_string())),
    }
    match astro_ui::acme::stored_certs(&conn) {
        Ok(certs) if certs.is_empty() => {
            // Derrière un reverse proxy (`web = proxy`), c'est lui qui garde le certificat : rien à faire ici.
            if db.parent().is_some_and(|d| crate::station_domain::proxy_from_conf(&d.join("station.conf"))) {
                out.push(check("certificats", Level::Ok, "pas de certificat ici : le reverse proxy (`web = proxy`) garde celui du domaine"));
            } else {
                out.push(check("certificats", Level::Warn, format!("aucun certificat ACME stocké. Si la station doit servir elle-même HTTPS (domaine réglé dans le cockpit) :\n      {CAP_FIX}\n      systemctl --user restart astroportd")));
            }
        }
        Ok(certs) => {
            for (domains, not_after) in certs {
                let (level, text) = cert_level(not_after, now);
                out.push(check("certificat", level, format!("{} : {text}", domains.join(", "))));
            }
        }
        Err(e) => out.push(check("certificats", Level::Fail, e.to_string())),
    }
    Some(conn)
}

fn clock_checks(conn: Option<&Connection>, lat: Option<f64>, lon: Option<f64>, out: &mut Vec<Check>) {
    let now = match solar::system_now_checked() {
        Ok(n) => n,
        Err(e) => {
            out.push(check("horloge", Level::Fail, format!("{e} : régler l'heure (NTP) avant tout prélèvement ou purge")));
            return;
        }
    };
    let (mut lat, mut lon) = (lat, lon);
    if lat.is_none() || lon.is_none() {
        let found = conn.and_then(|c| c.query_row("SELECT lat, lon FROM identities WHERE lat IS NOT NULL AND lon IS NOT NULL ORDER BY (role = 'node') DESC, (role = 'captain') DESC LIMIT 1", [], |r| Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)?))).ok());
        if let Some((a, o)) = found {
            (lat, lon) = (Some(a), Some(o));
        }
    }
    let day = astro_core::week::date_string(now);
    match (lat, lon) {
        (Some(la), Some(lo)) => match Coordinates::new(la, lo).and_then(|c| solar::next_20h12(now, &c)) {
            Ok(t) => out.push(check("horloge solaire", Level::Ok, format!("{day} ; prochain 20h12 solaire : {} {:02}:{:02} UTC (dans {} min)", astro_core::week::date_string(t), t % 86_400 / 3600, t % 3600 / 60, (t - now) / 60))),
            Err(e) => out.push(check("horloge solaire", Level::Fail, e.to_string())),
        },
        _ => out.push(check("horloge solaire", Level::Warn, format!("{day} ; coordonnées inconnues : le 20h12 solaire n'est pas calculable (--lat et --lon)"))),
    }
}

/// Commande qui donne au binaire le droit d'ouvrir les ports 80 et 443 (à lancer une fois, puis après chaque remplacement du binaire).
const CAP_FIX: &str = "sudo setcap 'cap_net_bind_service=+ep' \"$(readlink -f \"$(command -v astroportd)\")\"";
/// Commande qui relève la limite de descripteurs du service (drop-in : l'unité d'`init` n'est pas modifiée).
const NOFILE_FIX: &str = "mkdir -p ~/.config/systemd/user/astroportd.service.d && printf '[Service]\\nLimitNOFILE=65536\\n' > ~/.config/systemd/user/astroportd.service.d/limites.conf && systemctl --user daemon-reload && systemctl --user restart astroportd";
/// Commande qui pose le plafond du journal et son stockage sur disque (un fichier dédié, sans toucher aux autres réglages).
const JOURNAL_FIX: &str = "sudo mkdir -p /var/log/journal /etc/systemd/journald.conf.d && printf '[Journal]\\nSystemMaxUse=500M\\nStorage=persistent\\n' | sudo tee /etc/systemd/journald.conf.d/astroportd.conf >/dev/null && sudo systemctl restart systemd-journald";

/// Descripteurs de fichiers : chaque tunnel, chaque pair libp2p et chaque client en consomme. Sous 8 192 la station
/// refuse des connexions dès qu'elle partage un peu de GPU.
pub fn nofile_level(limit: u64) -> (Level, String) {
    if limit >= 8192 {
        (Level::Ok, format!("{limit} descripteurs de fichiers"))
    } else {
        (Level::Warn, format!("{limit} descripteurs seulement (limite de ce shell ; le service a la sienne)\n      {NOFILE_FIX}"))
    }
}

/// Limite souple « Max open files » lue dans le texte de `/proc/<pid>/limits`.
pub fn parse_nofile(limits: &str) -> Option<u64> {
    let line = limits.lines().find(|l| l.starts_with("Max open files"))?;
    line.split_whitespace().nth(3)?.parse().ok().or(Some(u64::MAX)) // « unlimited »
}

/// `PasswordAuthentication` de `sshd_config` : la première valeur gagne et rien ne compte après un bloc `Match`.
/// `None` : la directive est absente (le défaut d'OpenSSH est `yes`).
pub fn sshd_password_auth(config: &str) -> Option<bool> {
    for line in config.lines() {
        let mut words = line.split('#').next().unwrap_or("").split_whitespace();
        match (words.next().map(str::to_ascii_lowercase).as_deref(), words.next().map(str::to_ascii_lowercase).as_deref()) {
            (Some("match"), _) => return None,
            (Some("passwordauthentication"), Some(v)) => return Some(v == "yes"),
            _ => {}
        }
    }
    None
}

/// Dernière valeur non vide de `key` dans un texte de configuration de journald (commentaires ignorés).
fn journald_value(config: &str, key: &str) -> Option<String> {
    config.lines().map(|l| l.split('#').next().unwrap_or("").trim()).filter_map(|l| l.strip_prefix(key)).filter_map(|r| r.trim_start().strip_prefix('=')).map(|v| v.trim().to_owned()).rfind(|v| !v.is_empty())
}

/// Plafond du journal systemd (`SystemMaxUse`) : sans lui, le journal peut occuper jusqu'à 10 % du disque.
pub fn journald_cap(config: &str) -> Option<String> {
    journald_value(config, "SystemMaxUse")
}

/// Le journal est-il gardé sur disque ? `Storage=persistent`, ou `auto` (le défaut) avec `/var/log/journal` présent.
/// Sinon il vit en mémoire : un redémarrage efface tout ce que la station a dit, et un incident ne s'explique plus après coup.
pub fn journald_persistent(config: &str, var_log_journal: bool) -> bool {
    match journald_value(config, "Storage").as_deref() {
        Some("persistent") => true,
        None | Some("auto") => var_log_journal,
        Some(_) => false,
    }
}

/// Texte de `fichier` et, avant lui, des `*.conf` de `fichier.d/` (l'ordre d'application d'OpenSSH et de systemd).
fn with_dropins(file: &str, dropins_first: bool) -> Option<String> {
    let main = std::fs::read_to_string(file).ok();
    let mut dropins: Vec<_> = std::fs::read_dir(format!("{}.d", file.trim_end_matches(".conf"))).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "conf")).collect();
    dropins.sort();
    let extra: String = dropins.iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect::<Vec<_>>().join("\n");
    match (main, extra.is_empty()) {
        (None, true) => None,
        (m, _) => Some(if dropins_first { format!("{extra}\n{}", m.unwrap_or_default()) } else { format!("{}\n{extra}", m.unwrap_or_default()) }),
    }
}

/// Réglages de la machine dont dépend la station et que le démon ne peut ni ne doit changer lui-même : lus, jamais modifiés.
/// ONNX Runtime : seulement dans un binaire compilé avec `onnx`. Sans la bibliothèque, FaceCloud et les embeddings de BRO retombent
/// sur un service externe ; on le dit ici plutôt que de laisser l'administrateur le deviner dans les journaux.
#[cfg(feature = "onnx")]
fn onnx_checks(out: &mut Vec<Check>) {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let lib = astro_facecloud::onnx::check_library(std::env::var("ORT_DYLIB_PATH").ok().as_deref(), home.as_deref());
    match (lib.path, lib.problem) {
        (Some(path), None) => match astro_facecloud::onnx::outdated_note(&path) {
            Some(note) => out.push(check("onnx", Level::Warn, format!("bibliothèque ONNX Runtime : {}\n      {note}", path.display()))),
            None => out.push(check("onnx", Level::Ok, format!("bibliothèque ONNX Runtime : {}", path.display()))),
        },
        (_, Some(why)) => out.push(check("onnx", Level::Warn, format!("{why}\n      (`astroportd face-check` et `embed-check` détaillent aussi les modèles)"))),
        (None, None) => {}
    }
}

#[cfg(not(feature = "onnx"))]
fn onnx_checks(_: &mut Vec<Check>) {}

/// Commande qui ajoute à l'unité utilisateur les réglages qui protègent les secrets (sans toucher au reste de l'unité).
const SECRETS_UNIT_FIX: &str = "mkdir -p ~/.config/systemd/user/astroportd.service.d && printf '[Service]\\nUMask=0077\\nLimitCORE=0\\n' > ~/.config/systemd/user/astroportd.service.d/secrets.conf && systemctl --user daemon-reload && systemctl --user restart astroportd";

/// Réglages de l'unité qui protègent les secrets, absents ou différents : `UMask=0077` (fichiers et dossiers créés fermés),
/// `LimitCORE=0` (pas de fichier core avec les secrets en mémoire). La dernière valeur lue l'emporte (drop-ins compris).
pub fn unit_secret_gaps(unit: &str) -> Vec<&'static str> {
    let last = |key: &str| unit.lines().rev().find_map(|l| l.trim().strip_prefix(key).map(|v| v.trim().to_owned()));
    let mut gaps = Vec::new();
    if last("UMask=").is_none_or(|v| u32::from_str_radix(&v, 8).is_ok_and(|m| m & 0o077 != 0o077) || u32::from_str_radix(&v, 8).is_err()) {
        gaps.push("UMask=0077");
    }
    if last("LimitCORE=").as_deref() != Some("0") {
        gaps.push("LimitCORE=0");
    }
    gaps
}

fn system_checks(out: &mut Vec<Check>) {
    onnx_checks(out);
    if let Some(n) = std::fs::read_to_string("/proc/self/limits").ok().as_deref().and_then(parse_nofile) {
        let (level, detail) = nofile_level(n);
        out.push(check("système/fichiers", level, format!("{detail} (limite de ce shell ; le service a la sienne, voir son unité)")));
    }
    let unit = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/systemd/user/astroportd.service"));
    // Unité et drop-ins (`astroportd.service.d/*.conf`, où la commande de correction écrit la limite).
    if let Some(text) = unit.as_ref().and_then(|u| with_dropins(&u.to_string_lossy(), false)) {
        let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
        if !user.is_empty() && !Path::new(&format!("/var/lib/systemd/linger/{user}")).exists() {
            out.push(check("système/linger", Level::Warn, "l'unité utilisateur ne démarre qu'avec une session ouverte : `loginctl enable-linger $USER` pour qu'elle démarre au boot"));
        } else if !user.is_empty() {
            out.push(check("système/linger", Level::Ok, "l'unité démarre au boot sans session ouverte"));
        }
        let gaps = unit_secret_gaps(&text);
        if gaps.is_empty() {
            out.push(check("secrets/unité", Level::Ok, "UMask=0077, LimitCORE=0"));
        } else {
            out.push(check("secrets/unité", Level::Warn, format!("{} manquant(s) dans l'unité astroportd (fichiers créés trop ouverts, ou secrets dans un fichier core après un plantage)\n      {SECRETS_UNIT_FIX}", gaps.join(", "))));
        }
        let limit = text.lines().rev().find_map(|l| l.trim().strip_prefix("LimitNOFILE=").map(|v| v.trim().to_owned()));
        match limit {
            Some(v) => out.push(check("système/unité", Level::Ok, format!("LimitNOFILE={v}"))),
            None => out.push(check("système/unité", Level::Warn, format!("pas de LimitNOFILE dans l'unité astroportd : la limite par défaut de systemd (1 024 en souple) s'applique à la station\n      {NOFILE_FIX}"))),
        }
    }
    // sshd : mot de passe interdit dès qu'une station partage SSH par ses tunnels (le jumeau SSH de l'identité suffit).
    if let Some(cfg) = with_dropins("/etc/ssh/sshd_config", true) {
        match sshd_password_auth(&cfg) {
            Some(false) => out.push(check("système/sshd", Level::Ok, "PasswordAuthentication no")),
            Some(true) => out.push(check("système/sshd", Level::Warn, "PasswordAuthentication yes : `PasswordAuthentication no` dans sshd_config (clés seules : le tunnel SSH expose ce port à des amis)")),
            None => out.push(check("système/sshd", Level::Warn, "PasswordAuthentication non fixé (défaut d'OpenSSH : yes) : écrire `PasswordAuthentication no` dans sshd_config")),
        }
    }
    if let Some(cfg) = with_dropins("/etc/systemd/journald.conf", false) {
        match journald_cap(&cfg) {
            Some(v) => out.push(check("système/journal", Level::Ok, format!("SystemMaxUse={v}"))),
            None => out.push(check("système/journal", Level::Warn, format!("journal systemd sans plafond (il peut prendre 10 % du disque)\n      {JOURNAL_FIX}"))),
        }
        if journald_persistent(&cfg, Path::new("/var/log/journal").is_dir()) {
            out.push(check("système/journal", Level::Ok, "gardé sur disque"));
        } else {
            out.push(check("système/journal", Level::Warn, format!("journal en mémoire seulement : un redémarrage efface ce que la station a dit\n      {JOURNAL_FIX}")));
        }
    }
}


/// Recherche multimédia : modèles installés (présence ; l'empreinte est vérifiée à l'installation), file d'indexation, ffmpeg.
/// Aucun modèle n'est un choix valable (profil léger) : le calcul peut être confié à un Capitaine ami.
fn search_checks(db: Option<&Path>, conn: Option<&Connection>, out: &mut Vec<Check>) {
    use astro_index::catalog::{CATALOG, State, models_dir};
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(dir) = models_dir(db.and_then(Path::parent), home.as_deref()) {
        let of = |s: State| CATALOG.iter().filter(|m| m.state(&dir) == s).map(|m| m.id).collect::<Vec<_>>().join(", ");
        match (of(State::Present), of(State::Partial)) {
            (_, part) if !part.is_empty() => out.push(check("recherche/modèles", Level::Warn, format!("incomplet(s) : {part} → `astroportd models add <id>`"))),
            (ok, _) if ok.is_empty() => out.push(check("recherche/modèles", Level::Ok, format!("aucun dans {} (calcul confiable à un Capitaine ami, ou `astroportd models list`)", dir.display()))),
            (ok, _) => out.push(check("recherche/modèles", Level::Ok, ok)),
        }
    }
    let counts: Option<(i64, i64, i64)> = conn.and_then(|c| c.query_row("SELECT count(*) FILTER (WHERE state = 'done'), count(*) FILTER (WHERE state = 'failed'), count(*) FILTER (WHERE via IS NOT NULL) FROM search_index WHERE task = 'ocr'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok());
    if let Some((done, failed, friend)) = counts {
        let level = if failed > 0 && failed * 10 > done { Level::Warn } else { Level::Ok };
        out.push(check("recherche/ocr", level, format!("{done} document(s) lus (dont {friend} par un Capitaine ami), {failed} en échec")));
    }
    let pdf = astro_index::pdf::available();
    out.push(check("recherche/pdf", Level::Ok, if pdf { "poppler présent (PDF scannés lus page par page)" } else { "poppler absent (facultatif : `sudo apt install poppler-utils` pour lire les PDF)" }));
    let ffmpeg = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("ffmpeg").is_file()));
    out.push(check("recherche/ffmpeg", Level::Ok, if ffmpeg { "présent (images clés des vidéos)" } else { "absent (facultatif : sans lui, les vidéos ne sont pas indexées image par image)" }));
}

/// Options pour examiner la station qui tourne (interface web) : sa base ; la position vient de `station.conf` à côté d'elle,
/// le dossier `game` de l'environnement.
impl DoctorArgs {
    /// Diagnostic de la station dont la base est `db`.
    pub fn for_station(db: PathBuf) -> Self {
        let mut a = Self { db: Some(db), game_dir: None, lat: None, lon: None, json: false, fix: false };
        station_defaults(&mut a, None);
        a
    }
}

/// Fait toutes les vérifications, sans rien afficher ni modifier.
pub fn collect(mut a: DoctorArgs) -> Result<Vec<Check>, Box<dyn std::error::Error + Send + Sync>> {
    let station = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".zen/astroportd"));
    station_defaults(&mut a, station.as_deref());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let layout = match &a.game_dir {
        Some(dir) => Layout::new(dir),
        None => Layout::from_env()?,
    };
    let game = match &a.game_dir {
        Some(d) => d.clone(),
        None => std::env::var_os("ASTRO_GAME_DIR").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".zen/game"))).unwrap_or_default(),
    };
    let mut checks = Vec::new();

    match discover(&layout) {
        Ok(d) => {
            checks.push(check("identité", Level::Ok, format!("NODE {} (PeerID {}), {} MULTIPASS hébergé(s){}", &d.node.nostr_hex[..8], d.node.peer_id, d.multipasses.len(), d.captain_email.as_deref().map(|c| format!(", Capitaine {c}")).unwrap_or_default())));
            for p in &d.problems {
                checks.push(check("identité", Level::Warn, format!("{} : {}", p.path.display(), p.what)));
            }
        }
        Err(e) => checks.push(check("identité", Level::Fail, format!("{e} (--game-dir ou ASTRO_GAME_DIR)"))),
    }

    // Y-Level : SSH ⇔ IPFSNODEID ⇔ Ğ1 ⇔ Nostr. Un lien SSH absent ou différent est signalé, pas bloquant (--no-ssh existe).
    let ssh = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ssh")).unwrap_or_default();
    for c in astro_lifecycle::ylevel::verify(&astro_lifecycle::ylevel::Paths { game: game.clone(), ssh }, None) {
        if c.name == "NODE" {
            continue; // déjà couvert par « identité »
        }
        let level = if c.ok { Level::Ok } else if c.name == "SSH" { Level::Warn } else { Level::Fail };
        checks.push(check(if c.name == "SSH" { "y-level/ssh" } else { "y-level" }, level, format!("{} : {}", c.name, c.detail)));
    }

    secret_checks(&game, a.db.as_deref(), a.fix, &mut checks);

    let conn = match &a.db {
        Some(db) => db_checks(db, now, &mut checks),
        None => {
            checks.push(check("base", Level::Warn, "non examinée (--db <uplanet.db>)"));
            None
        }
    };
    if let Some(c) = &conn {
        keyring_check(c, &mut checks);
        if let Ok(counts) = crate::g1_intents::counts(c) {
            checks.push(reconcile_check(counts));
        }
        if let Ok(refused) = crate::keyops::refusals(c, now.saturating_sub(7 * 86_400)) {
            checks.push(keyops_check(&refused));
        }
    }
    clock_checks(conn.as_ref(), a.lat, a.lon, &mut checks);
    system_checks(&mut checks);
    search_checks(a.db.as_deref(), conn.as_ref(), &mut checks);

    Ok(checks)
}

/// Inventaire des secrets (P0.2) : fichiers trop ouverts = échec (comme avant), dossiers trop ouverts et liens hors station =
/// avertissement. Avec `fix`, répare d'abord puis vérifie de nouveau, et dit chaque geste.
fn secret_checks(game: &Path, db: Option<&Path>, fix: bool, out: &mut Vec<Check>) {
    use crate::secrets_audit::{Finding, Kind, Roots, audit, inventory};
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let roots = Roots::of_station(&home, game, db);
    let mut findings = audit(&roots, &inventory(&roots));
    if fix && !findings.is_empty() {
        for line in crate::secrets_audit::fix(&findings) {
            out.push(check("secrets/réparé", Level::Ok, line));
        }
        findings = audit(&roots, &inventory(&roots));
    }
    let items = inventory(&roots);
    let (files, dirs) = (items.iter().filter(|i| i.kind == Kind::File).count(), items.iter().filter(|i| i.kind == Kind::Dir).count());
    let loose = |kind: Kind| findings.iter().filter_map(move |f| match f {
        Finding::Loose(i, m) if i.kind == kind => Some(format!("{} ({m:04o}, {})", i.path.display(), i.what)),
        _ => None,
    });
    let bad_files: Vec<String> = loose(Kind::File).collect();
    let bad_dirs: Vec<String> = loose(Kind::Dir).collect();
    if bad_files.is_empty() {
        out.push(check("permissions", Level::Ok, format!("{files} fichier(s) secret(s) en 0600")));
    } else {
        out.push(check("permissions", Level::Fail, format!("{} : astroportd doctor --fix", bad_files.join(", "))));
    }
    if bad_dirs.is_empty() {
        out.push(check("secrets/dossiers", Level::Ok, format!("{dirs} dossier(s) de secrets en 0700")));
    } else {
        out.push(check("secrets/dossiers", Level::Warn, format!("{} : astroportd doctor --fix", bad_dirs.join(", "))));
    }
    for f in &findings {
        if let Finding::StrayLink(i, t) = f {
            out.push(check("secrets/liens", Level::Warn, format!("{} → {t} : lien hors des dossiers de la station, à examiner (jamais réparé seul)", i.path.display())));
        }
    }
    let env = crate::secrets_audit::secret_env(|k| std::env::var_os(k).is_some());
    if !env.is_empty() {
        out.push(check("secrets/env", Level::Warn, format!("{} dans l'environnement, lisible par tout processus du même utilisateur : préférez les fichiers de la station", env.join(", "))));
    }
    out.push(crash_check(std::fs::read_to_string("/proc/sys/kernel/core_pattern").ok().as_deref(), crate::secrets_audit::running_daemon_protected()));
    let tpm = crate::secrets_audit::TpmReport::probe();
    out.push(check("coffre/matériel", Level::Ok, tpm.verdict()));
}

/// Copies mémoire après un plantage : qui les reçoit (`core_pattern`), et si le démon en cours s'est déclaré non copiable.
pub fn crash_check(core_pattern: Option<&str>, daemon: Option<(u32, bool)>) -> Check {
    let who = match core_pattern.and_then(crate::secrets_audit::core_handler) {
        Some(prog) => format!("plantages confiés à {prog}, qui ignore LimitCORE=0"),
        None => "plantages écrits par le noyau (LimitCORE=0 s'applique)".to_owned(),
    };
    match daemon {
        Some((pid, true)) => check("secrets/plantage", Level::Ok, format!("{who} ; le démon (pid {pid}) est non copiable : aucune copie mémoire")),
        Some((pid, false)) => check("secrets/plantage", Level::Warn, format!("{who} ; le démon (pid {pid}) reste copiable : version antérieure à la protection, ou {}=1. Redémarrez la station après mise à jour", crate::secrets_audit::ALLOW_COREDUMP_ENV)),
        None => check("secrets/plantage", Level::Ok, format!("{who} ; astroportd serve et planes se déclarent non copiables au démarrage (démon non vu ici)")),
    }
}

/// Clés uCloud gardées en clair dans la base : signalées pour information, chiffrées seulement avec le coffre (P1.1).
/// Rapprochement comptable Ğ1 (`RAPPROCHEMENT.md`) : `(rapprochées, orphelines, à confirmer, jamais vues)`.
pub fn reconcile_check(n: crate::g1_intents::Counts) -> Check {
    let base = format!("{} sortie(s) rapprochée(s), {} en attente d'une station sœur, {} non jugeable(s) (clé publique d'ORIGIN ou station sans intentions)", n.matched, n.waiting, n.shared);
    if n.orphan + n.silent + n.unseen > 0 {
        check(
            "compta/rapprochement",
            Level::Warn,
            format!("{} virement(s) SANS intention d'aucune station, {} en attente d'une station muette depuis plus d'un jour, {} virement(s) voulu(s) jamais vu(s) sur la chaîne ; {base}. À examiner avec les Capitaines (Ma station › Économie)", n.orphan, n.silent, n.unseen),
        )
    } else {
        check("compta/rapprochement", Level::Ok, base)
    }
}

/// Interface cryptographique (P0.5) : opérations sur une clé refusées ces 7 derniers jours (un agent, BRO, un plugin ou
/// WebDAV qui demande un virement, un débit dépassé…). Rien n'est passé, mais la demande dit qu'un canal a essayé.
pub fn keyops_check(refused: &[(i64, String, String, String)]) -> Check {
    match refused.first() {
        None => check("cles/demandes", Level::Ok, "aucune opération sur une clé refusée ces 7 derniers jours"),
        Some((_, who, op, why)) => check(
            "cles/demandes",
            Level::Warn,
            format!("{} opération(s) sur une clé refusée(s) ces 7 derniers jours, la dernière : {op} demandée par {who} ({why}). Rien n'est passé ; voir la table keyops_log", refused.len()),
        ),
    }
}

fn keyring_check(conn: &Connection, out: &mut Vec<Check>) {
    if let Ok(n) = conn.query_row("SELECT count(*) FROM ucloud_keyring", [], |r| r.get::<_, i64>(0))
        && n > 0
    {
        out.push(check("coffre/uCloud", Level::Ok, format!("{n} clé(s) de fichiers uCloud en clair dans la base : une copie de la base les expose ; elles seront chiffrées avec le coffre (P1.1)")));
    }
}

/// Exécute le diagnostic.
pub fn run(a: DoctorArgs) -> Result<(), Box<dyn std::error::Error>> {
    let json_out = a.json;
    let checks = collect(a).map_err(|e| e.to_string())?;
    let fails = checks.iter().filter(|c| c.level == Level::Fail).count();
    if json_out {
        let list: Vec<_> = checks.iter().map(|c| json!({ "check": c.name, "level": c.level.name(), "detail": c.detail })).collect();
        println!("{}", serde_json::to_string_pretty(&json!({ "ok": fails == 0, "checks": list }))?);
    } else {
        for c in &checks {
            println!("{} {:<16} {}", c.level.mark(), c.name, c.detail);
        }
        let warns = checks.iter().filter(|c| c.level == Level::Warn).count();
        println!("\n{} vérification(s), {fails} échec(s), {warns} avertissement(s)", checks.len());
    }
    if fails > 0 { Err(format!("{fails} vérification(s) en échec").into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;

    #[test]
    fn keyops_check_warns_on_refusals() {
        assert_eq!(keyops_check(&[]).level, Level::Ok);
        let c = keyops_check(&[(1, "agent:abababab".into(), "g1_transfer".into(), "un agent IA ne fait jamais de virement Ğ1".into())]);
        assert_eq!(c.level, Level::Warn);
        assert!(c.detail.contains("agent:abababab") && c.detail.contains("g1_transfer"), "{}", c.detail);
    }

    #[test]
    fn reconcile_check_warns_on_orphans_silent_and_unseen() {
        use crate::g1_intents::Counts;
        assert_eq!(reconcile_check(Counts { matched: 3, waiting: 1, shared: 2, ..Counts::default() }).level, Level::Ok, "une attente de moins d'un jour n'est pas une anomalie");
        let c = reconcile_check(Counts { matched: 3, orphan: 1, ..Counts::default() });
        assert_eq!(c.level, Level::Warn);
        assert!(c.detail.starts_with("1 virement(s) SANS intention"));
        assert_eq!(reconcile_check(Counts { unseen: 1, ..Counts::default() }).level, Level::Warn);
        assert_eq!(reconcile_check(Counts { silent: 1, ..Counts::default() }).level, Level::Warn);
    }

    #[test]
    fn crash_check_says_who_keeps_core_dumps() {
        let pipe = Some("|/usr/lib/systemd/systemd-coredump %P");
        let c = crash_check(pipe, Some((42, true)));
        assert_eq!(c.level, Level::Ok);
        assert!(c.detail.contains("systemd-coredump") && c.detail.contains("non copiable"));
        let c = crash_check(pipe, Some((42, false)));
        assert_eq!(c.level, Level::Warn);
        assert!(c.detail.contains("reste copiable"));
        let c = crash_check(Some("core"), None);
        assert_eq!(c.level, Level::Ok);
        assert!(c.detail.contains("LimitCORE=0 s'applique"));
    }

    #[test]
    fn sans_option_la_base_et_la_position_de_la_station_sont_reprises() {
        let dir = std::env::temp_dir().join(format!("doctor-defaults-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let blank = || DoctorArgs { db: None, game_dir: None, lat: None, lon: None, json: false, fix: false };

        let mut a = blank();
        station_defaults(&mut a, Some(&dir));
        assert!(a.db.is_none() && a.lat.is_none(), "rien à reprendre : rien d'inventé");

        std::fs::write(dir.join("uplanet.db"), b"").unwrap();
        std::fs::write(dir.join("station.conf"), "# commentaire\nlat = 43.6046\nlon = -1.4451\n").unwrap();
        let mut a = blank();
        station_defaults(&mut a, Some(&dir));
        assert_eq!(a.db.as_deref(), Some(dir.join("uplanet.db").as_path()));
        assert_eq!((a.lat, a.lon), (Some(43.6046), Some(-1.4451)));

        let mut a = DoctorArgs { lat: Some(1.0), lon: Some(2.0), ..blank() };
        station_defaults(&mut a, Some(&dir));
        assert_eq!((a.lat, a.lon), (Some(1.0), Some(2.0)), "les options données l'emportent");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn certificates_are_judged_against_the_renewal_window() {
        assert_eq!(cert_level(NOW - 2 * DAY, NOW).0, Level::Fail);
        assert_eq!(cert_level(NOW + 10 * DAY, NOW).0, Level::Warn);
        assert_eq!(cert_level(NOW + 29 * DAY + 3600, NOW).0, Level::Warn);
        let (level, text) = cert_level(NOW + 60 * DAY + 5, NOW);
        assert_eq!((level, text.as_str()), (Level::Ok, "valide encore 60 jour(s)"));
    }

    #[test]
    fn a_database_that_is_not_in_wal_mode_or_is_missing_fails() {
        let dir = std::env::temp_dir().join(format!("astro-doctor-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut out = Vec::new();
        assert!(db_checks(&dir.join("absente.db"), NOW, &mut out).is_none());
        assert_eq!(out[0].level, Level::Fail);

        let plain = dir.join("delete-mode.db");
        let c = Connection::open(&plain).unwrap();
        c.execute_batch("CREATE TABLE t(x)").unwrap();
        drop(c);
        let mut out = Vec::new();
        db_checks(&plain, NOW, &mut out);
        assert!(out.iter().any(|c| c.name == "base WAL" && c.level == Level::Fail), "{out:?}");

        let good = dir.join("uplanet.db");
        drop(astro_db::open(&good).unwrap());
        let mut out = Vec::new();
        db_checks(&good, NOW, &mut out);
        assert!(out.iter().any(|c| c.name == "base WAL" && c.level == Level::Ok), "{out:?}");
        assert!(out.iter().any(|c| c.name == "intégrité" && c.level == Level::Ok), "{out:?}");
        assert!(out.iter().any(|c| c.name == "certificats" && c.level == Level::Warn), "{out:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_solar_clock_check_reports_the_next_20h12() {
        let mut out = Vec::new();
        clock_checks(None, Some(45.76), Some(4.83), &mut out);
        assert_eq!(out[0].level, Level::Ok, "{out:?}");
        assert!(out[0].detail.contains("prochain 20h12 solaire"));
        let mut out = Vec::new();
        clock_checks(None, None, None, &mut out);
        assert_eq!(out[0].level, Level::Warn);
    }

    #[test]
    fn the_unit_must_create_closed_files_and_no_core_dump() {
        assert!(unit_secret_gaps("[Service]\nUMask=0077\nLimitCORE=0\n").is_empty());
        assert_eq!(unit_secret_gaps("[Service]\nUMask=0077\n"), ["LimitCORE=0"]);
        assert_eq!(unit_secret_gaps("[Service]\nUMask=0022\nLimitCORE=0\n"), ["UMask=0077"]);
        assert_eq!(unit_secret_gaps("[Service]\nLimitCORE=infinity\n"), ["UMask=0077", "LimitCORE=0"]);
        // Un drop-in lu après l'unité corrige : la dernière valeur l'emporte.
        assert!(unit_secret_gaps("[Service]\nUMask=0022\n[Service]\nUMask=0077\nLimitCORE=0\n").is_empty());
        assert!(unit_secret_gaps(&crate::systemd_unit::render("x", "/bin/astroportd serve")).is_empty(), "l'unité générée est conforme");
    }

    #[test]
    fn system_settings_are_read_from_their_text() {
        assert_eq!(nofile_level(1024).0, Level::Warn);
        assert_eq!(nofile_level(65536).0, Level::Ok);
        let limits = "Limit                     Soft Limit           Hard Limit           Units\nMax open files            1024                 524288               files\n";
        assert_eq!(parse_nofile(limits), Some(1024));
        assert_eq!(parse_nofile("Max open files            unlimited            unlimited            files\n"), Some(u64::MAX));
        assert_eq!(parse_nofile("rien"), None);
        // sshd : la première valeur gagne ; après `Match`, on ne juge plus ; commentaires ignorés ; casse indifférente.
        assert_eq!(sshd_password_auth("# PasswordAuthentication yes\nPasswordAuthentication no\nPasswordAuthentication yes\n"), Some(false));
        assert_eq!(sshd_password_auth("passwordauthentication YES\n"), Some(true));
        assert_eq!(sshd_password_auth("Port 22\nMatch User bob\n  PasswordAuthentication no\n"), None, "dans un bloc Match : ne vaut pas pour tous");
        assert_eq!(sshd_password_auth(""), None);
        // journald : la dernière valeur non vide gagne.
        assert_eq!(journald_cap("[Journal]\n#SystemMaxUse=\nSystemMaxUse=200M\nSystemMaxUse=500M # plafond\n").as_deref(), Some("500M"));
        assert_eq!(journald_cap("[Journal]\n#SystemMaxUse=\nSystemKeepFree=2G\n"), None);
        assert!(journald_persistent("[Journal]\nStorage=persistent\n", false));
        assert!(journald_persistent("[Journal]\n#Storage=volatile\n", true), "auto par défaut, dossier présent");
        assert!(!journald_persistent("[Journal]\n#Storage=auto\n", false), "auto sans /var/log/journal : en mémoire");
        assert!(!journald_persistent("[Journal]\nStorage=volatile\n", true));
    }
}
