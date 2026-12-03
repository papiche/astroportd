//! Plusieurs plans, un seul processus : deux UPlanet (ORIGIN et ZEN1) servies par `astroportd planes`, même NODE, bases séparées, un
//! seul port HTTP et un seul nœud (ceux d'ORIGIN), arrêt propre ; et `--plane` qui remplit les chemins d'une commande.

#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_astroportd");

struct Rig {
    home: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// ORIGIN écoute sur le port de la station (8090, en local) : les tests qui la lancent se suivent. Si une station tourne déjà
/// sur ce port, le test est sauté en le disant (il ne peut pas choisir un autre port).
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn station_port() -> Option<u16> {
    let port = 8090;
    if TcpListener::bind(("127.0.0.1", port)).is_ok() {
        Some(port)
    } else {
        eprintln!("test ignoré : le port {port} est occupé (arrêtez la station locale pour lancer ce test)");
        None
    }
}

fn astro(home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(BIN).args(args).env("HOME", home).env_remove("ASTRO_GAME_DIR").output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Requête HTTP/1.1 brute vers `addr` avec l'en-tête `Host` donné : rend (code, corps).
fn get(addr: SocketAddr, host: &str, path: &str) -> Option<(u16, String)> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").ok()?;
    let mut raw = String::new();
    s.read_to_string(&mut raw).ok()?;
    let code = raw.split_whitespace().nth(1)?.parse().ok()?;
    Some((code, raw.split_once("\r\n\r\n").map(|x| x.1).unwrap_or_default().to_owned()))
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(60), "trop long : {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn rig(tag: &str) -> Rig {
    let home = std::env::temp_dir().join(format!("astroportd-planes-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let h = home.to_str().unwrap();
    let (ok, out) = astro(&home, &["init", "--mode", "origin", "--lat", "43.6", "--lon", "1.44", "--home", h, "--game-dir", &format!("{h}/.zen/game"), "--no-ssh"]);
    assert!(ok, "init : {out}");
    Rig { home }
}

#[test]
fn two_planes_run_in_one_process_with_one_port_one_node_and_separate_databases() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(o_port) = station_port() else { return };
    let r = rig("run");
    // L'assistant fonde ZEN1 (clé neuve) : aucun port à choisir, elle passera par ceux d'ORIGIN.
    let (ok, out) = astro(&r.home, &["plane-setup", "add", "--name", "zen1", "--found"]);
    assert!(ok && out.contains("plan « zen1 » ajouté") && out.contains("couche économique"), "{out}");
    let cfg = r.home.join(".zen/astroportd/planes.json");
    let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    assert!(file["planes"][1].get("http_listen").is_none() && file["planes"][1].get("p2p_listen").is_none(), "{file}");
    file["planes"][0].as_object_mut().unwrap().remove("kubo"); // pas de Kubo dans l'essai
    std::fs::write(&cfg, file.to_string()).unwrap();
    let (ok, out) = astro(&r.home, &["planes", "--check"]);
    assert!(ok && out.contains("configuration valide : 2 plan(s)") && out.contains("plan zen1 (UPlanet Ẑen, couche économique sans port)"), "{out}");

    let mut proc = Proc(Command::new(BIN).arg("planes").env("HOME", &r.home).env_remove("ASTRO_GAME_DIR").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap());
    let o: SocketAddr = format!("127.0.0.1:{o_port}").parse().unwrap();
    wait_for("ORIGIN répond", || get(o, "x", "/api/v1/register").is_some_and(|r| r.0 == 200));
    let reg = serde_json::from_str::<serde_json::Value>(&get(o, "x", "/api/v1/register").unwrap().1).unwrap();
    assert_eq!(reg["constellation"], "ORIGIN", "une seule interface, celle d'ORIGIN : {reg}");

    // Deux bases, un seul bassin de blobs, un seul NODE (liens vers les fichiers d'ORIGIN).
    let root = r.home.join(".zen/astroportd");
    wait_for("la base de zen1 est créée", || root.join("zen1/uplanet.db").is_file());
    assert!(root.join("uplanet.db").is_file(), "ORIGIN garde sa base et son dossier actuels");
    assert!(root.join("pool").is_dir(), "le bassin d'ORIGIN");
    let link = std::fs::read_link(r.home.join(".zen/game/zen1/secret.nostr")).unwrap();
    assert_eq!(link, r.home.join(".zen/game/secret.nostr"), "même clé de NODE donc même IPFSNODEID");

    // Arrêt propre sur SIGINT : les deux plans s'arrêtent, code 0.
    let pid = proc.0.id().to_string();
    assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    wait_for("arrêt du processus", || proc.0.try_wait().unwrap().is_some());
    assert!(proc.0.wait().unwrap().success(), "arrêt propre");
    let mut said = String::new();
    proc.0.stdout.take().unwrap().read_to_string(&mut said).unwrap();
    assert!(said.contains("pas d'écoute HTTP propre"), "zen1 n'ouvre aucun port HTTP : {said}");
    assert!(!said.contains("visio : STUN") || said.matches("visio : STUN").count() == 1, "un seul STUN/TURN, celui d'ORIGIN : {said}");
    assert!(said.contains("couche économique sur le maillage d'ORIGIN") || said.contains("couche économique sans maillage"), "{said}");
    assert!(said.contains("ni FaceCloud, ni recherche") && said.matches("FaceCloud actif").count() == 1, "FaceCloud ne tourne que pour ORIGIN : {said}");
}

/// `serve` (l'unité systemd d'une station) sert aussi les UPlanet Ẑen de `planes.json` : ajouter une UPlanet ne demande plus de
/// remplacer `serve` par `planes`, seulement de redémarrer.
#[test]
fn serve_also_serves_the_zen_uplanets_of_planes_json() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(o_port) = station_port() else { return };
    let r = rig("serve");
    let (ok, out) = astro(&r.home, &["plane-setup", "add", "--name", "zen1", "--found"]);
    assert!(ok && out.contains("redémarrez la station"), "{out}");
    let root = r.home.join(".zen/astroportd");
    let game = r.home.join(".zen/game");
    let args = ["serve", "--db", &root.join("uplanet.db").display().to_string(), "--blobs", &root.join("pool").display().to_string(), "--game-dir", &game.display().to_string()].map(str::to_owned);
    let mut proc = Proc(Command::new(BIN).args(&args).env("HOME", &r.home).env_remove("ASTRO_GAME_DIR").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap());
    let o: SocketAddr = format!("127.0.0.1:{o_port}").parse().unwrap();
    wait_for("ORIGIN répond", || get(o, "x", "/api/v1/register").is_some_and(|r| r.0 == 200));
    wait_for("zen1 est servie par le même processus", || root.join("zen1/uplanet.db").is_file());
    let pid = proc.0.id().to_string();
    assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    wait_for("arrêt du processus", || proc.0.try_wait().unwrap().is_some());
    assert!(proc.0.wait().unwrap().success(), "arrêt propre de tous les plans");
    let mut said = String::new();
    proc.0.stdout.take().unwrap().read_to_string(&mut said).unwrap();
    assert!(said.contains("UPlanet zen1 : couche économique servie par ce processus") && said.contains("pas d'écoute HTTP propre"), "{said}");
}

/// Possède le processus d'essai : il est tué si le test échoue avant l'arrêt propre.
struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_plane_flag_fills_the_paths_of_a_command_and_refuses_an_unknown_plane() {
    let r = rig("flag");
    let (ok, out) = astro(&r.home, &["plane-setup", "add", "--name", "zen1", "--found"]);
    assert!(ok, "{out}");
    let (ok, out) = astro(&r.home, &["pool-status", "--plane", "zen1"]);
    assert!(ok, "{out}");
    assert!(out.contains("0 blob(s)") && out.contains(".zen/astroportd/zen1/blobs"), "une UPlanet Ẑen a son propre dossier de blobs, hors du bassin d'ORIGIN : {out}");
    assert!(out.contains("zen1/uplanet.db"), "la base est celle du plan : {out}");
    let (ok, out) = astro(&r.home, &["pool-status", "--plane", "zen9"]);
    assert!(!ok && out.contains("plan inconnu") && out.contains("origin, zen1"), "{out}");
    // Une option donnée n'est jamais remplacée.
    let (ok, out) = astro(&r.home, &["pool-status", "--plane=zen1", "--db", "/nulle/part.db"]);
    assert!(ok && out.contains("/nulle/part.db") && !out.contains("zen1/uplanet.db"), "{out}");
}
