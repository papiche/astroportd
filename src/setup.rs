//! `astroportd setup` : la mise en ligne guidée d'une station déjà installée.
//!
//! Un Capitaine qui vient d'installer sa station veut savoir une chose : « mes amis peuvent-ils y entrer, et sinon,
//! qu'est-ce qui bloque ? ». Ce parcours enchaîne cinq étapes, chacune dite en constat / cause / remède :
//! 1. la station (configuration lue, interface locale qui répond) ;
//! 2. le domaine (il se résout, vers une adresse publique et non privée ou CGNAT) ;
//! 3. les ports 80 et 443, vus **depuis cette machine** par le domaine public ;
//! 4. `doctor` (clés, base, certificats, horloge) ;
//! 5. l'invitation : adresse à donner, QR, texte à copier.
//!
//! Lecture seule : rien n'est modifié ni démarré, aucun service tiers n'est interrogé (pas de « quelle est mon IP »).
//! Ce qu'on ne peut pas prouver depuis l'intérieur (la joignabilité depuis Internet) est dit comme tel.
//! Code de sortie 1 si une étape bloquante échoue ; un avertissement n'est pas un échec.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Options de `astroportd setup`.
#[derive(Args)]
pub struct SetupArgs {
    /// Dossier de la station (`station.conf`) ; défaut `~/.zen/astroportd`.
    #[arg(long)]
    home: Option<PathBuf>,
    /// Domaine à vérifier (défaut : celui de `station.conf`).
    #[arg(long)]
    domain: Option<String>,
    /// Sortie JSON, une ligne par étape (pour provisionner ou superviser plusieurs stations).
    #[arg(long)]
    json: bool,
    /// Ne lance pas `doctor` (plus rapide ; il reste conseillé).
    #[arg(long)]
    no_doctor: bool,
}

/// Gravité d'une étape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// En ordre.
    Ok,
    /// À regarder, rien ne bloque.
    Warn,
    /// Bloquant : les amis n'entreront pas.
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
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "avertissement",
            Self::Fail => "échec",
        }
    }
}

/// Résultat d'une étape : constat, et si elle ne va pas, la cause probable et le remède.
#[derive(Debug, Clone)]
pub struct Step {
    /// Titre court de l'étape.
    pub title: &'static str,
    /// Gravité.
    pub level: Level,
    /// Ce qui a été constaté.
    pub found: String,
    /// Cause probable (vide si tout va bien).
    pub cause: String,
    /// Remède (vide si tout va bien).
    pub remedy: String,
}

impl Step {
    pub(crate) fn ok(title: &'static str, found: impl Into<String>) -> Self {
        Self { title, level: Level::Ok, found: found.into(), cause: String::new(), remedy: String::new() }
    }
    pub(crate) fn problem(title: &'static str, level: Level, found: impl Into<String>, cause: impl Into<String>, remedy: impl Into<String>) -> Self {
        Self { title, level, found: found.into(), cause: cause.into(), remedy: remedy.into() }
    }
}

/// Nature d'une adresse IP pour la mise en ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpKind {
    /// Adresse publique routable : un domaine peut y mener.
    Public,
    /// Réseau local (RFC 1918, lien local, ULA, boucle locale) : invisible depuis Internet.
    Private,
    /// Espace partagé de l'opérateur (100.64.0.0/10, RFC 6598) : aucun port ne s'y ouvre.
    Cgnat,
}

/// Range une adresse dans l'une des trois familles qui décident de la mise en ligne.
pub fn classify_ip(ip: IpAddr) -> IpKind {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if o[0] == 100 && (64..=127).contains(&o[1]) {
                IpKind::Cgnat
            } else if v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() {
                IpKind::Private
            } else {
                IpKind::Public
            }
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            // fc00::/7 (ULA), fe80::/10 (lien local), ::1 et :: ne sortent pas du réseau local.
            if v6.is_loopback() || v6.is_unspecified() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80 {
                IpKind::Private
            } else {
                IpKind::Public
            }
        }
    }
}

/// Étape 2, une fois le domaine résolu : les adresses trouvées mènent-elles quelque part d'accessible ?
pub fn domain_step(domain: &str, ips: &[IpAddr]) -> Step {
    const T: &str = "Domaine";
    if ips.is_empty() {
        return Step::problem(
            T,
            Level::Fail,
            format!("{domain} ne se résout pas"),
            "aucun enregistrement A ou AAAA chez votre fournisseur de domaine, ou il n'est pas encore propagé (jusqu'à quelques heures).",
            format!("créez un enregistrement A de {domain} vers l'adresse publique de votre connexion, puis relancez `astroportd setup`."),
        );
    }
    let list = ips.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
    if ips.iter().any(|ip| classify_ip(*ip) == IpKind::Cgnat) {
        return Step::problem(
            T,
            Level::Fail,
            format!("{domain} pointe vers {list} : espace CGNAT de l'opérateur"),
            "votre opérateur partage une adresse publique entre ses abonnés : aucun port ne peut être ouvert pour vous.",
            "demandez une adresse IP publique à l'opérateur, ou placez la station derrière un relais (VPS + proxy, `astroportd init --proxy`).",
        );
    }
    if ips.iter().all(|ip| classify_ip(*ip) == IpKind::Private) {
        return Step::problem(
            T,
            Level::Fail,
            format!("{domain} pointe vers {list} : adresse du réseau local"),
            "l'enregistrement DNS contient une adresse privée, invisible depuis Internet (Let's Encrypt ne pourra pas vous joindre).",
            "faites pointer l'enregistrement A vers l'adresse **publique** de votre box, et redirigez-y les ports 80 et 443 vers cette machine.",
        );
    }
    Step::ok(T, format!("{domain} → {list}"))
}

/// Étape 3 : le résultat d'une connexion TCP à `domaine:port`, vue depuis cette machine.
pub fn port_step(domain: &str, port: u16, reached: Result<(), String>, behind_proxy: bool) -> Step {
    const T: &str = "Ports";
    match reached {
        Ok(()) => Step::ok(T, format!("{domain}:{port} répond (vu depuis cette machine)")),
        Err(e) if behind_proxy => Step::problem(
            T,
            Level::Warn,
            format!("{domain}:{port} ne répond pas ({e})"),
            "la station est derrière votre proxy : c'est lui qui doit écouter ici.",
            "vérifiez la redirection de votre proxy (Nginx Proxy Manager) vers la station, puis relancez.",
        ),
        Err(e) => Step::problem(
            T,
            Level::Fail,
            format!("{domain}:{port} ne répond pas ({e})"),
            "le port n'est pas redirigé vers cette machine, est filtré par un pare-feu, ou la station n'écoute pas.",
            format!("redirigez le port {port} de votre box vers cette machine, ouvrez-le dans le pare-feu (`sudo ufw allow {port}/tcp`) et vérifiez `astroportd serve`."),
        ),
    }
}

/// Texte à copier pour inviter des amis : sans jargon, une adresse, une phrase.
pub fn invitation_text(url: &str, captain: &str) -> String {
    let who = if captain.is_empty() { "votre Capitaine".to_owned() } else { captain.to_owned() };
    format!("Bonjour ! J'héberge un espace privé pour mes proches (photos, fichiers, messages) : {url}\nCréez votre compte en une minute, sans publicité ni suivi. Question ? Écrivez à {who}.")
}

fn is_blocking(steps: &[Step]) -> bool {
    steps.iter().any(|s| s.level == Level::Fail)
}

/// Une connexion TCP en cinq secondes au plus.
async fn reach(domain: &str, port: u16) -> Result<(), String> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((domain, port)).await.map_err(|e| e.to_string())?.collect();
    let mut last = "aucune adresse".to_owned();
    for a in addrs {
        match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(a)).await {
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(e)) => last = e.to_string(),
            Err(_) => last = "délai dépassé".to_owned(),
        }
    }
    Err(last)
}

/// `GET /health` sur l'interface locale : la station tourne-t-elle ?
async fn local_health(addr: SocketAddr) -> Result<String, String> {
    let mut s = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr)).await.map_err(|_| "délai dépassé".to_owned())?.map_err(|e| e.to_string())?;
    s.write_all(format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes()).await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(3), s.read(&mut buf)).await.map_err(|_| "pas de réponse".to_owned())?.map_err(|e| e.to_string())?;
    let head = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
    let status = head.lines().next().unwrap_or_default().to_owned();
    if status.contains(" 200") { Ok(status) } else { Err(status) }
}

/// Le démon tourne-t-il ? Le socket de contrôle le prouve quel que soit son port (station seule, `planes`, proxy) ;
/// sinon l'interface locale, puis le HTTPS de cette machine quand la station a un domaine.
async fn station_running(home: &std::path::Path, local: SocketAddr, has_domain: bool) -> Result<String, String> {
    if tokio::net::UnixStream::connect(home.join("control.sock")).await.is_ok() {
        return Ok("socket de contrôle".to_owned());
    }
    let first = match local_health(local).await {
        Ok(_) => return Ok(format!("interface {local}")),
        Err(e) => e,
    };
    if has_domain && tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(("127.0.0.1", 443))).await.is_ok_and(|r| r.is_ok()) {
        return Ok("HTTPS sur 443".to_owned());
    }
    Err(first)
}

/// Le diagnostic `doctor`, lancé comme sous-processus : on en garde le verdict et les lignes à regarder.
async fn doctor_step() -> Step {
    const T: &str = "Diagnostic";
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return Step::problem(T, Level::Warn, format!("`doctor` non lancé : {e}"), "exécutable introuvable.", "lancez `astroportd doctor` à la main."),
    };
    match tokio::process::Command::new(exe).arg("doctor").output().await {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let bad: Vec<&str> = text.lines().filter(|l| l.contains('✘') || l.contains('⚠')).collect();
            if out.status.success() && bad.is_empty() {
                Step::ok(T, "`doctor` : tout est vert")
            } else {
                let level = if out.status.success() { Level::Warn } else { Level::Fail };
                Step::problem(T, level, format!("`doctor` signale {} point(s)", bad.len()), bad.iter().map(|l| l.trim()).collect::<Vec<_>>().join("\n                  "), "lancez `astroportd doctor` pour le détail et suivez le remède de chaque ligne.")
            }
        }
        Err(e) => Step::problem(T, Level::Warn, format!("`doctor` non lancé : {e}"), "sous-processus impossible.", "lancez `astroportd doctor` à la main."),
    }
}

/// Un QR dessiné au terminal (deux lignes de points par ligne de texte).
fn terminal_qr(url: &str) -> Option<String> {
    use qrcode::render::unicode::Dense1x2;
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    Some(code.render::<Dense1x2>().quiet_zone(true).build())
}

/// Topologie déduite : sans domaine, une **maison** ; avec un domaine, un **gîte** (derrière une box, adresse privée) ou un
/// **hôtel** (la machine porte elle-même une adresse publique : machine louée chez un hébergeur).
pub fn infer_topology(has_domain: bool, machine_has_public_ip: bool) -> &'static str {
    if !has_domain {
        "maison"
    } else if machine_has_public_ip {
        "hotel"
    } else {
        "gite"
    }
}

fn topology_label(t: &str) -> &'static str {
    match t {
        "maison" => "maison (réseau local : rien n'est ouvert vers Internet)",
        "gite" => "gîte (chez vous, derrière la box : les ports se redirigent)",
        "hotel" => "hôtel (machine louée, adresse publique ; l'énergie n'est pas mesurable dans une machine virtuelle)",
        _ => "inconnue",
    }
}

/// Étape « Topologie » : celle que le Capitaine a déclarée (`topology` de station.conf), ou celle qu'on déduit.
pub fn topology_step(declared: &str, inferred: &'static str) -> Step {
    const T: &str = "Topologie";
    if !declared.is_empty() && !["maison", "gite", "hotel"].contains(&declared) {
        return Step::problem(T, Level::Warn, format!("« {declared} » n'est pas une topologie"), "valeurs permises : maison, gite, hotel.", "astroportd init --topology maison|gite|hotel");
    }
    if declared.is_empty() {
        return Step::ok(T, format!("{} — déduite ; la fixer : `astroportd init --topology {inferred}`", topology_label(inferred)));
    }
    if declared == inferred {
        return Step::ok(T, topology_label(declared));
    }
    Step::problem(
        T,
        Level::Warn,
        format!("déclarée « {declared} », mais cette machine ressemble à un « {inferred} »"),
        match inferred {
            "maison" => "aucun domaine n'est configuré : la station n'est pas jointe depuis Internet.",
            "hotel" => "la machine porte une adresse publique : elle est directement sur Internet, comme chez un hébergeur.",
            _ => "un domaine est configuré et la machine n'a qu'une adresse privée : elle est derrière une box.",
        },
        format!("si la déclaration est la bonne, ignorez ; sinon `astroportd init --topology {inferred}`."),
    )
}

/// Étape « Position » : la case UMAP et la présence de la machine, accordées à la topologie.
pub fn position_step(topology: &str, geo: Option<&crate::station_geo::StationGeo>) -> Step {
    const T: &str = "Position";
    let Some(g) = geo else {
        return Step::problem(T, Level::Warn, "aucune position déclarée", "sans elle la station n'apparaît pas sur la carte et ne tient aucun quartier.", "Ma station › Réseau › Essaim › Position de la station (GPS, ville ou saisie), ou `astroportd init --lat … --lon …`.");
    };
    let here = if g.present { "la machine y est" } else { "machine hébergée ailleurs" };
    match (topology, g.present) {
        ("hotel", true) => Step::problem(T, Level::Warn, format!("case {} : {here}", g.umap()), "une machine louée chez un hébergeur n'est pas dans la case de ses membres.", "décochez « la machine est vraiment dans cette case » (Position de la station) : une machine sur place tiendra le quartier."),
        ("maison" | "gite", false) => Step::problem(T, Level::Warn, format!("case {} : {here}", g.umap()), "chez vous, la machine est dans la case.", "cochez « la machine est vraiment dans cette case » (Position de la station)."),
        _ => Step::ok(T, format!("case {} : {here}", g.umap())),
    }
}

/// Étape « Visio » : résumé du diagnostic STUN/TURN (jamais bloquant : une visio qui manque ne retient pas la mise en ligne).
async fn visio_step(port: u16, conf_visio: &str, ice: &[String], domain: &str) -> Step {
    const T: &str = "Visio";
    let servers: Vec<crate::visio_diag::IceServer> = ice.iter().filter_map(|u| crate::visio_diag::IceServer::parse(u).ok()).collect();
    let diag = crate::visio_diag::VisioDiag { stun_port: (conf_visio != "aucune").then_some(port), turn: conf_visio != "aucune" && conf_visio != "stun", servers, domain: (!domain.is_empty()).then(|| domain.to_owned()) };
    let mut steps = diag.steps(false).await;
    steps.pop(); // dernière étape : l'ouverture du port depuis Internet, que seul un test extérieur prouve.
    match steps.iter().find(|s| s.level != Level::Ok) {
        None => Step::ok(T, "STUN et relais TURN répondent ; le port udp/".to_owned() + &port.to_string() + " reste à éprouver depuis un téléphone en 4G (Ma station › Réglages › Visio)"),
        Some(bad) => Step::problem(T, Level::Warn, format!("{} : {}", bad.title, bad.found), bad.cause.clone(), format!("{} (détails : Ma station › Réglages › Visio)", bad.remedy)),
    }
}

/// Lance le parcours ; `Err` si une étape bloquante a échoué (code de sortie 1).
pub async fn run(a: SetupArgs) -> Result<(), Box<dyn std::error::Error>> {
    let home = a.home.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".zen/astroportd"))).ok_or("HOME introuvable : indiquez --home")?;
    let conf = crate::init::read_conf(&home.join("station.conf"));
    let get = |k: &str| conf.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let domain = a.domain.map(|d| d.trim().to_owned()).filter(|d| !d.is_empty()).unwrap_or_else(|| get("domain"));
    let captain = get("captain_email");
    let behind_proxy = get("proxy") == "true" || get("proxy") == "1";
    let mut steps: Vec<Step> = Vec::new();

    // 1. La station
    if conf.is_empty() {
        steps.push(Step::problem("Station", Level::Fail, format!("{} introuvable", home.join("station.conf").display()), "astroportd n'a pas encore été configuré sur ce compte.", "lancez `astroportd init`, puis `astroportd setup`."));
    } else {
        let local = crate::station_domain::local_listen();
        let local_url = format!("http://{local}/");
        steps.push(match station_running(&home, local, !domain.is_empty()).await {
            Ok(how) => Step::ok("Station", format!("configurée ({}), démon en marche ({how})", get("mode"))),
            Err(e) => Step::problem("Station", Level::Fail, format!("aucun démon ne répond (socket de contrôle, {local_url}) : {e}"), "la station n'est pas démarrée.", "systemctl --user start astroportd   (ou `astroportd init --systemd` pour un service qui démarre avec la machine)."),
        });
    }

    // 2. Domaine, 3. Ports
    if domain.is_empty() {
        steps.push(Step::problem("Domaine", Level::Warn, "aucun domaine : la station n'est joignable que depuis cette machine", "sans nom de domaine, pas de HTTPS ni d'invitation hors de chez vous.", "`astroportd init --domain votre.domaine` (un nom chez n'importe quel fournisseur, enregistrement A vers votre box)."));
    } else {
        let ips: Vec<IpAddr> = tokio::net::lookup_host((domain.as_str(), 443)).await.map(|it| it.map(|s| s.ip()).collect()).unwrap_or_default();
        steps.push(domain_step(&domain, &ips));
        if !ips.is_empty() {
            for port in [80u16, 443] {
                steps.push(port_step(&domain, port, reach(&domain, port).await, behind_proxy));
            }
        }
    }

    // 4. Topologie, position, visio
    if !conf.is_empty() {
        let public_ip = if_addrs::get_if_addrs().map(|ifs| ifs.iter().any(|i| classify_ip(i.ip()) == IpKind::Public)).unwrap_or(false);
        let topology = get("topology");
        steps.push(topology_step(&topology, infer_topology(!domain.is_empty(), public_ip)));
        let geo = std::fs::metadata(home.join("uplanet.db")).ok().and_then(|_| {
            astro_db::register_sqlite_vec();
            let c = rusqlite::Connection::open_with_flags(home.join("uplanet.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
            crate::station_geo::read(&c).ok().flatten()
        });
        let geo = geo.or_else(|| get("lat").parse().ok().zip(get("lon").parse().ok()).and_then(|(la, lo)| crate::station_geo::StationGeo::in_umap(la, lo, true, "station.conf", 0)));
        steps.push(position_step(&topology, geo.as_ref()));
        if !steps.iter().any(|s| s.title == "Station" && s.level == Level::Fail) {
            let port = if !domain.is_empty() && !behind_proxy { 443 } else { crate::station_domain::local_listen().port() };
            let ice: Vec<String> = get("ice_servers").split_whitespace().map(str::to_owned).collect();
            steps.push(visio_step(port, &get("visio"), &ice, &domain).await);
        }
    }

    // 5. doctor
    if !a.no_doctor && !conf.is_empty() {
        steps.push(doctor_step().await);
    }

    // Sortie
    let url = if domain.is_empty() { format!("http://{}/", crate::station_domain::local_listen()) } else { format!("https://{domain}/") };
    let blocked = is_blocking(&steps);
    if a.json {
        for (i, s) in steps.iter().enumerate() {
            println!("{}", json!({ "etape": i + 1, "titre": s.title, "etat": s.level.name(), "constat": s.found, "cause": s.cause, "remede": s.remedy }));
        }
        println!("{}", json!({ "pret": !blocked, "url": url }));
    } else {
        println!("\nMise en ligne de la station\n");
        for (i, s) in steps.iter().enumerate() {
            println!("  {} [{}/{}] {} : {}", s.level.mark(), i + 1, steps.len() + 1, s.title, s.found);
            if s.level != Level::Ok {
                println!("        Cause  : {}\n        Remède : {}", s.cause, s.remedy);
            }
        }
        println!();
        if blocked {
            println!("  ✘ Pas encore en ligne : corrigez les points marqués ✘ puis relancez `astroportd setup`.");
        } else {
            println!("  ✔ [{n}/{n}] Invitation : votre station est prête à recevoir des proches.\n", n = steps.len() + 1);
            if domain.is_empty() {
                println!("  Adresse (cette machine seulement) : {url}\n");
            } else {
                println!("  Adresse à donner : {url}");
                if let Some(qr) = terminal_qr(&url) {
                    println!("\n{qr}");
                }
                println!("  Texte à copier :\n");
                for line in invitation_text(&url, &captain).lines() {
                    println!("    {line}");
                }
                println!("\n  Inviter un futur Capitaine (sa propre station) : `astroportd parrainer`.");
            }
        }
    }
    if blocked { Err("la station n'est pas encore joignable : voir les points marqués ✘".into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(a, b, c, d))
    }

    #[test]
    fn classe_les_adresses() {
        assert_eq!(classify_ip(v4(86, 206, 116, 19)), IpKind::Public);
        assert_eq!(classify_ip(v4(192, 168, 1, 47)), IpKind::Private);
        assert_eq!(classify_ip(v4(10, 0, 0, 1)), IpKind::Private);
        assert_eq!(classify_ip(v4(172, 16, 0, 1)), IpKind::Private);
        assert_eq!(classify_ip(v4(127, 0, 0, 1)), IpKind::Private);
        assert_eq!(classify_ip(v4(100, 64, 0, 1)), IpKind::Cgnat);
        assert_eq!(classify_ip(v4(100, 127, 255, 254)), IpKind::Cgnat);
        // les bornes du /10 : 100.63 et 100.128 sont publiques
        assert_eq!(classify_ip(v4(100, 63, 0, 1)), IpKind::Public);
        assert_eq!(classify_ip(v4(100, 128, 0, 1)), IpKind::Public);
        assert_eq!(classify_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)), IpKind::Private);
        assert_eq!(classify_ip("fd12:3456::1".parse().unwrap_or(IpAddr::V6(Ipv6Addr::UNSPECIFIED))), IpKind::Private);
        assert_eq!(classify_ip("fe80::1".parse().unwrap_or(IpAddr::V6(Ipv6Addr::UNSPECIFIED))), IpKind::Private);
        assert_eq!(classify_ip("2a01:cb19:80df::1".parse().unwrap_or(IpAddr::V6(Ipv6Addr::UNSPECIFIED))), IpKind::Public);
    }

    #[test]
    fn domaine_sans_enregistrement_bloque_avec_un_remede() {
        let s = domain_step("ex.org", &[]);
        assert_eq!(s.level, Level::Fail);
        assert!(s.remedy.contains("enregistrement A"));
    }

    #[test]
    fn domaine_en_cgnat_ou_prive_bloque() {
        assert_eq!(domain_step("ex.org", &[v4(100, 70, 1, 1)]).level, Level::Fail);
        assert!(domain_step("ex.org", &[v4(100, 70, 1, 1)]).cause.contains("opérateur"));
        let p = domain_step("ex.org", &[v4(192, 168, 1, 2)]);
        assert_eq!(p.level, Level::Fail);
        assert!(p.remedy.contains("publique"));
    }

    #[test]
    fn domaine_public_passe_meme_avec_une_adresse_privee_en_plus() {
        assert_eq!(domain_step("ex.org", &[v4(86, 206, 116, 19)]).level, Level::Ok);
        assert_eq!(domain_step("ex.org", &[v4(86, 206, 116, 19), v4(192, 168, 1, 2)]).level, Level::Ok);
    }

    #[test]
    fn port_ferme_est_bloquant_sauf_derriere_un_proxy() {
        assert_eq!(port_step("ex.org", 443, Ok(()), false).level, Level::Ok);
        let f = port_step("ex.org", 443, Err("refusé".into()), false);
        assert_eq!(f.level, Level::Fail);
        assert!(f.remedy.contains("443"));
        assert_eq!(port_step("ex.org", 443, Err("refusé".into()), true).level, Level::Warn);
    }

    #[test]
    fn la_topologie_se_deduit_et_une_declaration_contraire_est_signalee() {
        assert_eq!((infer_topology(false, false), infer_topology(false, true), infer_topology(true, false), infer_topology(true, true)), ("maison", "maison", "gite", "hotel"));
        assert_eq!(topology_step("", "gite").level, Level::Ok);
        assert_eq!(topology_step("hotel", "hotel").level, Level::Ok);
        let s = topology_step("maison", "gite");
        assert!(s.level == Level::Warn && s.remedy.contains("--topology gite"), "{s:?}");
        assert_eq!(topology_step("airbnb", "maison").level, Level::Warn);
        assert!(!is_blocking(&[topology_step("maison", "hotel")]), "la topologie n'est jamais bloquante");
    }

    #[test]
    fn la_position_s_accorde_a_la_topologie() {
        let g = |present| crate::station_geo::StationGeo::in_umap(43.61, 1.44, present, "saisie", 1).unwrap();
        assert_eq!(position_step("gite", None).level, Level::Warn);
        assert_eq!(position_step("gite", Some(&g(true))).level, Level::Ok);
        assert_eq!(position_step("hotel", Some(&g(false))).level, Level::Ok);
        let louee = position_step("hotel", Some(&g(true)));
        assert!(louee.level == Level::Warn && louee.remedy.contains("décochez"), "{louee:?}");
        assert!(position_step("maison", Some(&g(false))).remedy.contains("cochez"));
    }

    #[tokio::test]
    async fn la_visio_manquante_avertit_sans_bloquer() {
        let s = visio_step(1, "aucune", &[], "").await;
        assert!(s.level == Level::Warn && s.found.contains("STUN"), "{s:?}");
        assert!(!is_blocking(&[s]));
    }

    #[test]
    fn un_avertissement_ne_bloque_pas() {
        let w = Step::problem("x", Level::Warn, "a", "b", "c");
        assert!(!is_blocking(&[Step::ok("y", "z"), w.clone()]));
        assert!(is_blocking(&[w, Step::problem("x", Level::Fail, "a", "b", "c")]));
    }

    #[test]
    fn invitation_sans_jargon() {
        let t = invitation_text("https://ex.org/", "capitaine@ex.org");
        assert!(t.contains("https://ex.org/") && t.contains("capitaine@ex.org"));
        for jargon in ["Nostr", "IPFS", "CID", "NIP", "MULTIPASS"] {
            assert!(!t.contains(jargon), "jargon dans le texte destiné aux proches : {jargon}");
        }
    }

    #[test]
    fn qr_du_terminal_se_dessine() {
        let qr = terminal_qr("https://ex.org/").unwrap_or_default();
        assert!(qr.lines().count() > 10);
    }
}
