//! `station.conf` : la configuration de la station, relue par `serve` au même titre que la ligne de commande.
//!
//! Règle unique : **la ligne de commande l'emporte sur le fichier, le fichier sur le défaut**. `serve` reprend donc de
//! `station.conf` chaque réglage que la commande ne donne pas (voir [`SERVE_FLAGS`]), et les chemins par défaut du dossier
//! de la station. Si la commande et le fichier divergent, le démarrage le dit. Une valeur vide dans le fichier ne règle rien.

use std::path::{Path, PathBuf};

/// Clés du fichier qui se donnent aussi en option de `serve` : (clé, option). Une seule valeur par clé.
pub const SERVE_FLAGS: &[(&str, &str)] = &[("kubo", "--kubo"), ("ai_index", "--ai-index"), ("face_threads", "--face-threads"), ("embed_threads", "--embed-threads")];

/// Options retirées de `serve` : le domaine, l'écoute et l'email ACME se règlent dans `station.conf` seulement.
pub const RETIRED_FLAGS: &[&str] = &["--domain", "--public-domain", "--acme-email", "--http-listen"];

/// La première option retirée figurant sur la ligne (`--flag` ou `--flag=valeur`), avec le message de migration.
pub fn retired_flag(argv: &[String]) -> Option<String> {
    argv.iter().find_map(|a| {
        let name = a.split('=').next().unwrap_or_default();
        RETIRED_FLAGS.contains(&name).then(|| {
            format!("{name} n'existe plus : le domaine et l'écoute se règlent dans station.conf (`domain`, et `web = proxy` derrière un reverse proxy) ; l'email Let's Encrypt est `acme_email`.")
        })
    })
}

/// Résultat : la ligne `serve` complétée, et ce que la ligne de commande a remplacé (à afficher au démarrage).
#[derive(Debug, PartialEq, Eq)]
pub struct Resolved {
    /// La ligne `serve` complète.
    pub argv: Vec<String>,
    /// Les réglages du fichier remplacés par la ligne de commande, à afficher au démarrage.
    pub notes: Vec<String>,
}

/// La valeur donnée à `flag` sur la ligne (`--flag valeur` ou `--flag=valeur`).
fn value_of(argv: &[String], flag: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    argv.iter().position(|a| a == flag).and_then(|i| argv.get(i + 1).cloned()).or_else(|| argv.iter().find_map(|a| a.strip_prefix(&prefix).map(str::to_owned)))
}

/// `flag` figure-t-il sur la ligne, avec ou sans valeur ?
fn present(argv: &[String], flag: &str) -> bool {
    argv.iter().any(|a| a == flag || a.starts_with(&format!("{flag}=")))
}

/// Dossier de la station quand la ligne ne donne pas `--db` : `~/.zen/astroportd`, comme `init`.
pub fn default_home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from(".zen/astroportd"), |h| PathBuf::from(h).join(".zen/astroportd"))
}

/// Complète une ligne `serve` (`argv[0]` = binaire, `argv[1]` = `serve`) avec les réglages de `station.conf`.
pub fn resolve_serve(argv: &[String]) -> Resolved {
    let home = value_of(argv, "--db").and_then(|d| Path::new(&d).parent().map(Path::to_path_buf)).unwrap_or_else(default_home);
    let conf = crate::init::read_conf(&home.join("station.conf"));
    // La dernière occurrence gagne, comme pour les autres lectures du fichier ; une valeur vide ne compte pas.
    let last = |k: &str| conf.iter().rev().find(|(key, _)| key == k).map(|(_, v)| v.trim().to_owned()).filter(|v| !v.is_empty());

    let mut out = argv.to_vec();
    let mut notes = Vec::new();
    for (flag, name) in [("--db", "uplanet.db"), ("--blobs", "blobs"), ("--snapshot-dir", "snapshots")] {
        if !present(argv, flag) {
            out.push(flag.to_owned());
            out.push(home.join(name).display().to_string());
        }
    }
    for (key, flag) in SERVE_FLAGS {
        let Some(v) = last(key) else { continue };
        match value_of(argv, flag) {
            Some(cli) if cli != v => notes.push(format!("station.conf : {key} = {v} ; la ligne de commande l'emporte ({flag} {cli})")),
            Some(_) => {}
            None if present(argv, flag) => {}
            None => {
                out.push((*flag).to_owned());
                out.push(v);
            }
        }
    }
    if let Some(ice) = last("ice_servers") {
        let list: Vec<&str> = ice.split_whitespace().collect();
        if present(argv, "--ice-server") {
            if !list.is_empty() {
                notes.push("station.conf : ice_servers ; la ligne de commande l'emporte (--ice-server)".to_owned());
            }
        } else {
            for s in list {
                out.push("--ice-server".to_owned());
                out.push(s.to_owned());
            }
        }
    }
    // Visio : « aucune » coupe STUN (et donc le relais), « stun » coupe le seul relais d'appel (TURN).
    let cut = match last("visio").as_deref() {
        Some("aucune") => Some("--no-stun"),
        Some("stun") => Some("--no-turn"),
        _ => None,
    };
    if let Some(flag) = cut {
        if flag == "--no-stun" && present(argv, "--stun-listen") {
            notes.push("station.conf : visio = aucune ; la ligne de commande l'emporte (--stun-listen)".to_owned());
        } else if !present(argv, flag) {
            out.push(flag.to_owned());
        }
    }
    Resolved { argv: out, notes }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un dossier de station de test, avec le `station.conf` donné.
    fn station(tag: &str, conf: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("astro-conf-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("station.conf"), conf).unwrap();
        dir
    }
    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_file_fills_what_the_command_does_not_give() {
        let dir = station("fill", "# commentaire\nkubo = http://127.0.0.1:5001\nai_index = friends\nice_servers = stun:a:3478 stun:b:3478\nkubo_vide =\n");
        let db = dir.join("uplanet.db").display().to_string();
        let r = resolve_serve(&args(&["astroportd", "serve", "--db", &db]));
        assert!(r.notes.is_empty(), "rien à signaler : la commande ne contredit pas le fichier");
        let pairs: Vec<(&str, &str)> = r.argv.windows(2).map(|w| (w[0].as_str(), w[1].as_str())).collect();
        assert!(pairs.contains(&("--kubo", "http://127.0.0.1:5001")));
        assert!(pairs.contains(&("--ai-index", "friends")));
        assert_eq!(pairs.iter().filter(|(f, _)| *f == "--ice-server").count(), 2, "deux serveurs ICE, un par mot");
        assert!(pairs.contains(&("--blobs", dir.join("blobs").display().to_string().as_str())), "blobs à côté de la base");
        assert!(pairs.contains(&("--snapshot-dir", dir.join("snapshots").display().to_string().as_str())));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_command_line_wins_and_says_so() {
        let dir = station("cli", "kubo = http://127.0.0.1:5001\n");
        let db = dir.join("uplanet.db").display().to_string();
        let r = resolve_serve(&args(&["astroportd", "serve", "--db", &db, "--kubo=http://autre:5001"]));
        assert_eq!(r.argv.iter().filter(|a| a.starts_with("--kubo")).count(), 1, "pas de doublon : la commande seule compte");
        assert_eq!(r.notes.len(), 1, "un avis pour le kubo : {:?}", r.notes);
        assert!(r.notes.iter().any(|n| n.contains("la ligne de commande l'emporte (--kubo http://autre:5001)")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_retired_domain_options_are_named_with_their_replacement() {
        assert!(retired_flag(&args(&["astroportd", "serve", "--public-domain", "x.org"])).unwrap().contains("station.conf"));
        assert!(retired_flag(&args(&["astroportd", "serve", "--domain=x.org"])).is_some());
        assert_eq!(retired_flag(&args(&["astroportd", "serve", "--kubo", "http://127.0.0.1:5001"])), None);
    }

    #[test]
    fn the_visio_choice_of_the_file_cuts_stun_unless_the_command_says_otherwise() {
        let dir = station("visio", "visio = aucune\n");
        let db = dir.join("uplanet.db").display().to_string();
        let r = resolve_serve(&args(&["astroportd", "serve", "--db", &db]));
        assert!(r.argv.contains(&"--no-stun".to_owned()), "visio « aucune » coupe STUN comme le faisait l'unité");
        let r = resolve_serve(&args(&["astroportd", "serve", "--db", &db, "--stun-listen", "0.0.0.0:3478"]));
        assert!(!r.argv.contains(&"--no-stun".to_owned()), "--stun-listen et --no-stun s'excluent : la commande gagne");
        assert_eq!(r.notes.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn without_a_conf_only_the_paths_are_added() {
        let dir = station("none", "");
        let db = dir.join("uplanet.db").display().to_string();
        let r = resolve_serve(&args(&["astroportd", "serve", "--db", &db, "--blobs", "/ailleurs"]));
        assert!(r.notes.is_empty());
        assert!(r.argv.contains(&"/ailleurs".to_owned()), "un chemin donné reste tel quel");
        assert_eq!(r.argv.iter().filter(|a| *a == "--blobs").count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
