//! Inventaire des secrets de la station (P0.2 de `docs/design/COFFRE_STATION.md`) : **ce qui doit rester privé, où, avec quels
//! droits**. Lecture seule ; seule [`fix`] modifie, et seulement quand le Capitaine le demande (`astroportd doctor --fix`).
//!
//! Règles de la réparation :
//! - fichier par fichier, sur la liste finie de l'inventaire : **jamais** de `chmod` récursif ;
//! - un lien symbolique n'est **jamais** suivi pour changer des droits. Les `.pass` des UPlanet dérivées sont des liens vers
//!   le `.pass` d'ORIGIN (`hosting_payer::share_pass`) : on vérifie seulement que la cible est un fichier de la station ; la
//!   cible elle-même est réparée comme fichier d'ORIGIN ;
//! - un lien dont la cible sort des dossiers de la station est signalé, jamais touché ;
//! - le contenu des secrets n'est jamais lu.
//!
//! Le coffre (chiffrement par le TPM) viendra plus tard : ici, rien ne change d'éligibilité ni ne migre.

use std::path::{Path, PathBuf};

/// Nature d'une entrée de l'inventaire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Fichier secret : `0600` attendu.
    File,
    /// Dossier qui contient des secrets : `0700` attendu.
    Dir,
    /// Lien symbolique vers un secret (`.pass` partagé) : sa cible doit rester dans la station.
    Link,
}

/// Une entrée de l'inventaire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Chemin tel qu'il est sur le disque (jamais résolu pour un lien).
    pub path: PathBuf,
    /// Ce que c'est, en clair.
    pub what: &'static str,
    /// Fichier, dossier ou lien.
    pub kind: Kind,
}

/// Un écart trouvé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// Droits trop larges : `(entrée, mode actuel)`.
    Loose(Item, u32),
    /// Lien dont la cible n'est pas un fichier des dossiers de la station.
    StrayLink(Item, String),
}

/// Où chercher : le dossier `game` d'ORIGIN, les dossiers et `game` des plans, et les `swarm.key`.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// Dossiers `game` (comptes dans `nostr/`), ORIGIN d'abord.
    pub games: Vec<PathBuf>,
    /// Dossiers des plans (base, `station.conf`).
    pub stations: Vec<PathBuf>,
    /// Bases `uplanet.db` des plans.
    pub dbs: Vec<PathBuf>,
    /// Clés de réseau privé des plans.
    pub swarm_keys: Vec<PathBuf>,
}

impl Roots {
    /// Les plans de `planes.json` (ou ORIGIN seul sans ce fichier), plus `game` et la base données par `doctor`.
    pub fn of_station(home: &Path, game: &Path, db: Option<&Path>) -> Self {
        let mut r = Self { games: vec![game.to_owned()], ..Self::default() };
        if let Some(db) = db {
            r.dbs.push(db.to_owned());
            if let Some(dir) = db.parent() {
                r.stations.push(dir.to_owned());
            }
        }
        if let Ok((file, _)) = crate::plane::load(&crate::plane::default_path(home), home)
            && let Ok(planes) = crate::plane::plan(&file, home)
        {
            for p in planes {
                r.games.push(p.game.clone());
                r.dbs.push(p.db.clone());
                if let Some(dir) = p.db.parent() {
                    r.stations.push(dir.to_owned());
                }
                for w in p.args.windows(2).filter(|w| matches!(w[0].as_str(), "--swarm-key" | "--swarm-psk")) {
                    r.swarm_keys.push(PathBuf::from(&w[1]));
                }
            }
        }
        for s in r.stations.clone() {
            r.swarm_keys.push(s.join("swarm.key"));
            r.swarm_keys.push(s.join("swarm.psk"));
        }
        for v in [&mut r.games, &mut r.stations, &mut r.dbs, &mut r.swarm_keys] {
            v.sort();
            v.dedup();
        }
        r
    }
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

/// Liste finie des secrets présents sur le disque. Les entrées absentes ne sont pas listées.
pub fn inventory(roots: &Roots) -> Vec<Item> {
    let mut out = Vec::new();
    let mut push = |path: PathBuf, what: &'static str, kind: Kind| {
        let kind = if is_link(&path) { Kind::Link } else { kind };
        let present = match kind {
            Kind::Link => true,
            Kind::Dir => path.is_dir(),
            Kind::File => path.is_file(),
        };
        if present && !out.iter().any(|i: &Item| i.path == path) {
            out.push(Item { path, what, kind });
        }
    };
    for game in &roots.games {
        push(game.clone(), "dossier des identités", Kind::Dir);
        push(game.join("nostr"), "dossier des comptes", Kind::Dir);
        for f in std::fs::read_dir(game).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name.starts_with("secret.") {
                push(f.path(), "clé de la station (NODE, june)", Kind::File);
            } else if name.ends_with(".dunikey") {
                push(f.path(), "portefeuille Ğ1 (coopératif ou NODE)", Kind::File);
            }
        }
        for account in std::fs::read_dir(game.join("nostr")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir() && !is_link(p)) {
            push(account.clone(), "dossier d'un compte", Kind::Dir);
            for f in std::fs::read_dir(&account).into_iter().flatten().flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                if name.starts_with(".secret") {
                    push(f.path(), "clé d'un compte", Kind::File);
                } else if name == ".multipass.json" {
                    push(f.path(), "graines et secrets MULTIPASS", Kind::File);
                } else if name == ".pass" || name.starts_with(".pass.nouveau-") {
                    push(f.path(), "code PASS d'un compte", Kind::File);
                }
            }
            let ssss = account.join(astro_lifecycle::share::DIR);
            push(ssss.clone(), "parts de secours d'un compte", Kind::Dir);
            for f in std::fs::read_dir(&ssss).into_iter().flatten().flatten() {
                push(f.path(), "part de secours (P1, P2, P3)", Kind::File);
            }
        }
    }
    for s in &roots.stations {
        push(s.clone(), "dossier de la station", Kind::Dir);
        push(s.join("station.conf"), "configuration de la station", Kind::File);
    }
    for db in &roots.dbs {
        push(db.clone(), "base (dont les clés uCloud)", Kind::File);
        push(PathBuf::from(format!("{}-wal", db.display())), "journal de la base", Kind::File);
        push(PathBuf::from(format!("{}-shm", db.display())), "mémoire partagée de la base", Kind::File);
    }
    for k in &roots.swarm_keys {
        push(k.clone(), "clé de réseau privé (swarm.key)", Kind::File);
    }
    out
}

/// Est-ce un fichier qui appartient à la station (sous un de ses dossiers `game` ou de plan) ?
fn inside(roots: &Roots, target: &Path) -> bool {
    let canon = |p: &PathBuf| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
    roots.games.iter().chain(&roots.stations).map(canon).any(|r| target.starts_with(r))
}

/// Écarts de l'inventaire : droits trop larges (groupe ou autres), liens qui sortent de la station.
#[cfg(unix)]
pub fn audit(roots: &Roots, items: &[Item]) -> Vec<Finding> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = Vec::new();
    for i in items {
        match i.kind {
            Kind::Link => match std::fs::canonicalize(&i.path) {
                Ok(t) if t.is_file() && inside(roots, &t) => {}
                Ok(t) => out.push(Finding::StrayLink(i.clone(), t.display().to_string())),
                Err(e) => out.push(Finding::StrayLink(i.clone(), format!("cible illisible : {e}"))),
            },
            Kind::File | Kind::Dir => {
                if let Ok(m) = std::fs::symlink_metadata(&i.path) {
                    let mode = m.permissions().mode() & 0o777;
                    if mode & 0o077 != 0 {
                        out.push(Finding::Loose(i.clone(), mode));
                    }
                }
            }
        }
    }
    out
}

/// Sans Unix, pas de droits à vérifier.
#[cfg(not(unix))]
pub fn audit(_: &Roots, _: &[Item]) -> Vec<Finding> {
    Vec::new()
}

/// Répare les droits trop larges trouvés par [`audit`] : `0600` pour un fichier, `0700` pour un dossier, **un chemin à la fois**,
/// sans suivre de lien (vérifié de nouveau juste avant). Les liens hors de la station ne sont jamais touchés. Rend une ligne par
/// action, réussie ou non.
#[cfg(unix)]
pub fn fix(findings: &[Finding]) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let mut done = Vec::new();
    for f in findings {
        match f {
            Finding::Loose(i, mode) => {
                if is_link(&i.path) {
                    done.push(format!("ignoré (lien) : {}", i.path.display()));
                    continue;
                }
                let want = if i.kind == Kind::Dir { 0o700 } else { 0o600 };
                match std::fs::set_permissions(&i.path, std::fs::Permissions::from_mode(want)) {
                    Ok(()) => done.push(format!("{} : {mode:04o} → {want:04o} ({})", i.path.display(), i.what)),
                    Err(e) => done.push(format!("échec sur {} : {e}", i.path.display())),
                }
            }
            Finding::StrayLink(i, target) => done.push(format!("non touché, à examiner : {} → {target}", i.path.display())),
        }
    }
    done
}

/// Sans Unix, rien à réparer.
#[cfg(not(unix))]
pub fn fix(_: &[Finding]) -> Vec<String> {
    Vec::new()
}

/// Variables d'environnement qui portent un secret, lisibles par tout processus du même utilisateur.
pub const SECRET_ENV: [&str; 2] = ["ASTRO_STATION_SECRET", "ASTRO_P2P_SEED"];

/// Celles qui sont définies dans l'environnement `env`.
pub fn secret_env(env: impl Fn(&str) -> bool) -> Vec<&'static str> {
    SECRET_ENV.into_iter().filter(|k| env(k)).collect()
}

/// Mis à `1`, laisse le démon copiable (débogage d'un plantage sur une machine d'essai seulement).
pub const ALLOW_COREDUMP_ENV: &str = "ASTRO_ALLOW_COREDUMP";

/// Déclare le processus non copiable (`PR_SET_DUMPABLE=0`) : aucune copie mémoire n'est écrite en cas de plantage, même quand
/// le noyau confie les plantages à un programme (`core_pattern` en `|…`, systemd-coredump ou Apport), qui ignore
/// `LimitCORE=0`. Bloque aussi l'examen de la mémoire par un autre processus du même utilisateur (ptrace, `/proc/<pid>/mem`).
/// Ne s'hérite pas : les programmes lancés par la station (navigateur, ffmpeg…) restent copiables.
/// `Ok(false)` quand `allow` le désactive.
#[cfg(target_os = "linux")]
pub fn forbid_core_dumps(allow: bool) -> std::io::Result<bool> {
    if allow {
        return Ok(false);
    }
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)?;
    Ok(true)
}

/// Hors Linux : rien à faire.
#[cfg(not(target_os = "linux"))]
pub fn forbid_core_dumps(_: bool) -> std::io::Result<bool> {
    Ok(false)
}

/// Au démarrage du démon (`serve`, `planes`) : [`forbid_core_dumps`], sauf `ASTRO_ALLOW_COREDUMP=1`. Un échec n'arrête pas
/// la station (le logiciel démarre toujours) : il est dit dans le journal, et `doctor` le signale.
pub fn protect_daemon() {
    let allow = std::env::var(ALLOW_COREDUMP_ENV).is_ok_and(|v| v == "1");
    match forbid_core_dumps(allow) {
        Ok(_) if allow => eprintln!("{ALLOW_COREDUMP_ENV}=1 : copies mémoire permises après un plantage (machine d'essai seulement)"),
        Ok(_) => {}
        Err(e) => eprintln!("protection contre les copies mémoire impossible ({e}) : un plantage pourrait garder des secrets sur le disque"),
    }
}

/// Programme qui reçoit les plantages, d'après `/proc/sys/kernel/core_pattern` : `Some("systemd-coredump")` pour
/// `|/usr/lib/systemd/systemd-coredump %P …`, `None` quand le noyau écrit lui-même un fichier (qui respecte `LimitCORE`).
pub fn core_handler(pattern: &str) -> Option<String> {
    let prog = pattern.trim().strip_prefix('|')?.split_whitespace().next()?;
    Some(prog.rsplit('/').next().unwrap_or(prog).to_owned())
}

/// Le démon `astroportd serve` ou `planes` en cours (s'il y en a un) est-il non copiable ? Linux rend alors `/proc/<pid>/environ` propriété
/// de root : `Some((pid, true))` si c'est le cas pour un processus d'un autre propriétaire que root, `None` sans démon visible.
#[cfg(target_os = "linux")]
pub fn running_daemon_protected() -> Option<(u32, bool)> {
    use std::os::unix::fs::MetadataExt;
    let me = std::process::id();
    for e in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == me || std::fs::read_to_string(e.path().join("comm")).map(|c| c.trim() != "astroportd").unwrap_or(true) {
            continue;
        }
        let cmd = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
        if !cmd.split(|b| *b == 0).any(|a| a == b"serve" || a == b"planes") {
            continue;
        }
        // Le vrai propriétaire est dans `status` (lisible même non copiable). Les entrées de `/proc/<pid>` (`environ`, `mem`,
        // `fd`…) passent à root si non copiable ; le dossier lui-même garde son propriétaire en cache (mesuré sur 6.8).
        let status = std::fs::read_to_string(e.path().join("status")).unwrap_or_default();
        let uid = status.lines().find_map(|l| l.strip_prefix("Uid:")).and_then(|v| v.split_whitespace().next()?.parse::<u32>().ok());
        let owner = std::fs::metadata(e.path().join("environ")).ok()?.uid();
        return Some((pid, uid.is_some_and(|u| u != 0) && owner == 0));
    }
    None
}

/// Hors Linux : inconnu.
#[cfg(not(target_os = "linux"))]
pub fn running_daemon_protected() -> Option<(u32, bool)> {
    None
}

/// Ce que dit le matériel sur le futur coffre : **informatif**, rien n'est exigé ni activé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpmReport {
    /// `/dev/tpmrm0` existe.
    pub device: bool,
    /// L'utilisateur peut l'ouvrir (groupe `tss`).
    pub usable: bool,
    /// Secure Boot : `Some(true/false)` en UEFI, `None` en démarrage BIOS ou illisible.
    pub secure_boot: Option<bool>,
    /// Version de systemd.
    pub systemd: Option<u32>,
    /// `systemd-creds` est présent.
    pub creds: bool,
}

/// Version de systemd lue dans la sortie de `systemctl --version` (`systemd 255 (255.4-1ubuntu8)`).
pub fn parse_systemd_version(text: &str) -> Option<u32> {
    text.lines().next()?.split_whitespace().nth(1)?.parse().ok()
}

/// Secure Boot d'après la variable EFI `SecureBoot-…` : 4 octets d'attributs, puis l'état.
pub fn parse_secure_boot(efivar: &[u8]) -> Option<bool> {
    efivar.get(4).map(|b| *b == 1)
}

impl TpmReport {
    /// Lit l'état de cette machine (aucune écriture ; ouvre `/dev/tpmrm0` sans rien lui envoyer).
    pub fn probe() -> Self {
        let dev = Path::new("/dev/tpmrm0");
        let usable = std::fs::OpenOptions::new().read(true).write(true).open(dev).is_ok();
        let secure_boot = std::fs::read("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c").ok().and_then(|v| parse_secure_boot(&v));
        let systemd = std::process::Command::new("systemctl").arg("--version").output().ok().and_then(|o| parse_systemd_version(&String::from_utf8_lossy(&o.stdout)));
        let creds = std::process::Command::new("systemd-creds").arg("--version").output().is_ok_and(|o| o.status.success());
        Self { device: dev.exists(), usable, secure_boot, systemd, creds }
    }

    /// Phrase d'éligibilité, sans conséquence aujourd'hui : rien ne change tant que le coffre n'est pas activé.
    pub fn verdict(&self) -> String {
        let sd = self.systemd.map_or_else(|| "systemd inconnu".to_owned(), |v| format!("systemd {v}"));
        let sb = match self.secure_boot {
            Some(true) => "Secure Boot actif",
            Some(false) => "Secure Boot désactivé",
            None => "Secure Boot inconnu (BIOS ou illisible)",
        };
        let tpm = match (self.device, self.usable) {
            (false, _) => "pas de TPM 2.0 (vérifier le BIOS : Intel PTT / AMD fTPM)",
            (true, false) => "TPM 2.0 présent mais inaccessible (ajouter l'utilisateur au groupe tss)",
            (true, true) => "TPM 2.0 accessible",
        };
        let creds = if self.creds { "systemd-creds présent" } else { "systemd-creds absent" };
        let future = if self.device && self.creds { "éligible au futur coffre" } else { "ORIGIN seulement pour le futur coffre" };
        format!("{tpm} ; {sb} ; {sd}, {creds} → {future}. Information seulement : rien ne change aujourd'hui.")
    }

    /// Tout est réuni pour le futur coffre ?
    pub fn ready(&self) -> bool {
        self.device && self.usable && self.creds
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn core_handler_reads_the_pipe_program() {
        assert_eq!(core_handler("|/usr/lib/systemd/systemd-coredump %P %u %g %s %t 9223372036854775808 %h %d\n").as_deref(), Some("systemd-coredump"));
        assert_eq!(core_handler("|/usr/share/apport/apport -p%p -s%s -c%c").as_deref(), Some("apport"));
        assert_eq!(core_handler("core"), None);
        assert_eq!(core_handler("/var/crash/core.%e.%p"), None);
        assert_eq!(core_handler("|"), None);
    }

    /// Le processus de test devient non copiable : c'est ce que fait `serve` au démarrage.
    #[cfg(target_os = "linux")]
    #[test]
    fn forbid_core_dumps_marks_the_process() {
        assert!(!forbid_core_dumps(true).unwrap(), "désactivé : rien n'est changé");
        assert!(forbid_core_dumps(false).unwrap());
        assert_eq!(rustix::process::dumpable_behavior().unwrap(), rustix::process::DumpableBehavior::NotDumpable);
        // Le processus lit toujours ses propres fichiers de /proc.
        assert!(std::fs::read_to_string("/proc/self/status").is_ok_and(|s| s.contains("Uid:")));
    }

    fn mode(p: &Path, m: u32) {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    }

    fn station(tag: &str) -> (PathBuf, Roots) {
        let base = std::env::temp_dir().join(format!("astro-secrets-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let game = base.join("game");
        let acc = game.join("nostr").join("alice@example.org");
        std::fs::create_dir_all(acc.join(".ssss")).unwrap();
        for f in [game.join("secret.june"), game.join("secret.nostr"), game.join("uplanet.CASH.dunikey"), acc.join(".secret.nostr"), acc.join(".pass"), acc.join(".multipass.json"), acc.join(".pass.nouveau-test"), acc.join(".ssss/1"), acc.join("HEX")] {
            std::fs::write(&f, "x").unwrap();
            mode(&f, 0o600);
        }
        mode(&acc.join("HEX"), 0o644);
        let st = base.join("astroportd");
        std::fs::create_dir_all(&st).unwrap();
        std::fs::write(st.join("station.conf"), "x").unwrap();
        std::fs::write(st.join("uplanet.db"), "x").unwrap();
        for d in [&game, &game.join("nostr"), &acc, &acc.join(".ssss"), &st] {
            mode(d, 0o700);
        }
        mode(&st.join("station.conf"), 0o600);
        mode(&st.join("uplanet.db"), 0o600);
        let roots = Roots { games: vec![game], stations: vec![st.clone()], dbs: vec![st.join("uplanet.db")], swarm_keys: vec![st.join("swarm.key")] };
        (base, roots)
    }

    #[test]
    fn the_inventory_lists_every_secret_and_nothing_public() {
        let (base, roots) = station("list");
        let items = inventory(&roots);
        let names: Vec<String> = items.iter().map(|i| i.path.strip_prefix(&base).unwrap().display().to_string()).collect();
        for want in ["game", "game/nostr", "game/secret.june", "game/uplanet.CASH.dunikey", "game/nostr/alice@example.org", "game/nostr/alice@example.org/.pass", "game/nostr/alice@example.org/.multipass.json", "game/nostr/alice@example.org/.pass.nouveau-test", "game/nostr/alice@example.org/.ssss", "game/nostr/alice@example.org/.ssss/1", "astroportd/station.conf", "astroportd/uplanet.db"] {
            assert!(names.contains(&want.to_owned()), "{want} manquant dans {names:?}");
        }
        assert!(!names.iter().any(|n| n.ends_with("HEX")), "une clé publique n'est pas un secret");
        assert!(!names.iter().any(|n| n.ends_with("swarm.key")), "absente : pas listée");
        assert!(audit(&roots, &items).is_empty(), "station propre");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn loose_rights_are_reported_and_fixed_one_path_at_a_time_without_recursing() {
        let (base, roots) = station("fix");
        let acc = roots.games[0].join("nostr/alice@example.org");
        mode(&roots.games[0], 0o775);
        mode(&acc.join(".pass"), 0o644);
        // Un fichier quelconque dans un dossier de compte n'est pas un secret : `--fix` n'y touche pas.
        let other = acc.join("photo.jpg");
        std::fs::write(&other, "x").unwrap();
        mode(&other, 0o644);
        let findings = audit(&roots, &inventory(&roots));
        assert_eq!(findings.len(), 2, "{findings:?}");
        let done = fix(&findings);
        assert_eq!(done.len(), 2, "{done:?}");
        assert_eq!(std::fs::metadata(&roots.games[0]).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(acc.join(".pass")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&other).unwrap().permissions().mode() & 0o777, 0o644, "pas de réparation récursive");
        assert!(audit(&roots, &inventory(&roots)).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_shared_pass_link_is_checked_but_never_followed_and_a_stray_link_is_left_alone() {
        let (base, mut roots) = station("links");
        let origin_pass = roots.games[0].join("nostr/alice@example.org/.pass");
        // UPlanet dérivée : `.pass` lié vers celui d'ORIGIN (comme `share_pass`).
        let zen = base.join("game-zen1");
        let zacc = zen.join("nostr/alice@example.org");
        std::fs::create_dir_all(&zacc).unwrap();
        for d in [&zen, &zen.join("nostr"), &zacc] {
            mode(d, 0o700);
        }
        std::os::unix::fs::symlink(&origin_pass, zacc.join(".pass")).unwrap();
        roots.games.push(zen.clone());
        let items = inventory(&roots);
        assert!(items.iter().any(|i| i.path == zacc.join(".pass") && i.kind == Kind::Link));
        assert!(audit(&roots, &items).is_empty(), "lien vers un fichier de la station : conforme");
        // La cible trop ouverte est signalée **une fois**, comme fichier d'ORIGIN, pas à travers le lien.
        mode(&origin_pass, 0o644);
        let findings = audit(&roots, &inventory(&roots));
        assert_eq!(findings, vec![Finding::Loose(Item { path: origin_pass.clone(), what: "code PASS d'un compte", kind: Kind::File }, 0o644)]);
        mode(&origin_pass, 0o600);
        // Un lien qui sort de la station est signalé, jamais touché.
        let outside = base.join("ailleurs");
        std::fs::write(&outside, "x").unwrap();
        mode(&outside, 0o644);
        std::fs::remove_file(zacc.join(".pass")).unwrap();
        std::os::unix::fs::symlink(&outside, zacc.join(".pass")).unwrap();
        let findings = audit(&roots, &inventory(&roots));
        assert!(matches!(findings.as_slice(), [Finding::StrayLink(..)]), "{findings:?}");
        let done = fix(&findings);
        assert!(done[0].starts_with("non touché"));
        assert_eq!(std::fs::metadata(&outside).unwrap().permissions().mode() & 0o777, 0o644, "cible extérieure intacte");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn hardware_facts_are_read_from_their_text() {
        assert_eq!(parse_systemd_version("systemd 255 (255.4-1ubuntu8.19)\n+PAM +AUDIT"), Some(255));
        assert_eq!(parse_systemd_version(""), None);
        assert_eq!(parse_secure_boot(&[6, 0, 0, 0, 1]), Some(true));
        assert_eq!(parse_secure_boot(&[6, 0, 0, 0, 0]), Some(false));
        assert_eq!(parse_secure_boot(&[6, 0]), None);
        let r = TpmReport { device: true, usable: false, secure_boot: Some(false), systemd: Some(255), creds: true };
        assert!(r.verdict().contains("groupe tss") && r.verdict().contains("rien ne change"));
        assert!(!r.ready());
        assert_eq!(secret_env(|k| k == "ASTRO_P2P_SEED"), vec!["ASTRO_P2P_SEED"]);
    }
}
