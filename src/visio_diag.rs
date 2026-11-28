//! **Diagnostic de la visio** : la station répond-elle en STUN et en TURN, les serveurs supplémentaires (`--ice-server`) sont-ils
//! vivants, quelle adresse Internet voit-on, et que faire si quelque chose manque.
//!
//! Ce que la station peut vérifier **seule** : son propre service UDP (même numéro de port que l'interface web), chaque serveur
//! supplémentaire (requête STUN « Binding », ou « Allocate » sans identifiants qui doit répondre 401), et l'adresse que ces
//! serveurs lui voient (publique, réseau local ou CGNAT : un CGNAT interdit toute ouverture de port, donc exige un TURN).
//! Ce qu'elle **ne peut pas** vérifier seule : que le port UDP soit ouvert **depuis Internet**. Cela se teste depuis un autre
//! réseau (un téléphone en 4G) avec le bouton « Tester depuis ce navigateur » de l'écran, qui fait un vrai appel d'essai.
//!
//! Un serveur supplémentaire s'écrit `stun:hôte:port`, ou `turn:hôte:port|utilisateur|secret` quand il demande des
//! identifiants ; ceux-ci sont remis aux navigateurs des membres (inévitable : ce sont eux qui s'y connectent).

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::net::UdpSocket;

use crate::setup::{IpKind, Level, Step, classify_ip};

const MAGIC: u32 = 0x2112_A442;
/// Réponse attendue à une requête sans identifiants : « 401 Unauthorized ».
const UNAUTHORIZED: u16 = 401;
/// Serveur STUN public, interrogé **seulement à la demande** du Capitaine (il voit l'adresse IP de la station).
const PUBLIC_STUN: &str = "stun:stun.cloudflare.com:3478";
const TIMEOUT: Duration = Duration::from_secs(3);
/// Sur la machine même, une réponse tarde rarement plus d'une demi-seconde.
const LOCAL_TIMEOUT: Duration = Duration::from_millis(600);

/// Un serveur STUN ou TURN supplémentaire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceServer {
    /// `stun:hôte:port`, `turn:hôte:port`, `stuns:` ou `turns:`.
    pub url: String,
    /// Identifiant TURN.
    pub username: Option<String>,
    /// Secret TURN.
    pub credential: Option<String>,
}

impl IceServer {
    /// Lit `url` ou `url|utilisateur|secret`. Refuse ce qui n'a pas une forme de serveur de visio.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut parts = spec.split('|');
        let url = parts.next().unwrap_or_default().trim();
        let (username, credential) = (parts.next().map(str::trim).filter(|s| !s.is_empty()), parts.next().map(str::trim).filter(|s| !s.is_empty()));
        if parts.next().is_some() {
            return Err("trop de champs : url|utilisateur|secret".into());
        }
        if !["stun:", "stuns:", "turn:", "turns:"].iter().any(|p| url.starts_with(p)) || url.len() > 200 || url.chars().any(char::is_whitespace) {
            return Err(format!("{url} : stun:hôte:port ou turn:hôte:port attendu"));
        }
        if username.is_some() != credential.is_some() {
            return Err("identifiants incomplets : turn:hôte:port|utilisateur|secret".into());
        }
        if username.is_some() && !url.starts_with("turn") {
            return Err("des identifiants n'ont de sens que pour un serveur turn:".into());
        }
        Ok(Self { url: url.to_owned(), username: username.map(str::to_owned), credential: credential.map(str::to_owned) })
    }

    /// Pour l'API de visio : ce que le navigateur met dans `iceServers`.
    pub fn to_json(&self) -> Value {
        let mut v = json!({ "urls": self.url });
        if let (Some(u), Some(c)) = (&self.username, &self.credential) {
            v["username"] = json!(u);
            v["credential"] = json!(c);
        }
        v
    }

    fn is_turn(&self) -> bool {
        self.url.starts_with("turn")
    }

    /// Hôte et port UDP à sonder (`stuns:`/`turns:` passent par TLS : non sondés ici).
    fn target(&self) -> Option<(String, u16)> {
        let rest = self.url.strip_prefix("stun:").or_else(|| self.url.strip_prefix("turn:"))?;
        let rest = rest.split('?').next().unwrap_or(rest);
        match rest.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() => Some((h.trim_matches(['[', ']']).to_owned(), p.parse().ok()?)),
            _ => Some((rest.to_owned(), 3478)),
        }
    }
}

fn txid() -> [u8; 12] {
    let mut t = [0u8; 12];
    let _ = getrandom::fill(&mut t);
    t
}

fn message(ty: u16, txid: &[u8; 12], attrs: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(20 + attrs.len());
    m.extend_from_slice(&ty.to_be_bytes());
    m.extend_from_slice(&u16::try_from(attrs.len()).unwrap_or(0).to_be_bytes());
    m.extend_from_slice(&MAGIC.to_be_bytes());
    m.extend_from_slice(txid);
    m.extend_from_slice(attrs);
    m
}

/// Requête « Binding » (RFC 5389).
pub fn binding_request(txid: &[u8; 12]) -> Vec<u8> {
    message(0x0001, txid, &[])
}

/// Requête « Allocate » UDP **sans identifiants** (RFC 8656) : un TURN vivant répond 401 avec son royaume et son nonce.
pub fn allocate_probe(txid: &[u8; 12]) -> Vec<u8> {
    // REQUESTED-TRANSPORT (0x0019) = UDP (17).
    message(0x0003, txid, &[0x00, 0x19, 0x00, 0x04, 17, 0, 0, 0])
}

/// Type du message et ses attributs (type, valeur).
type Parsed = (u16, Vec<(u16, Vec<u8>)>);

fn attrs(resp: &[u8], txid: &[u8; 12]) -> Option<Parsed> {
    if resp.len() < 20 || resp[4..8] != MAGIC.to_be_bytes() || resp[8..20] != txid[..] {
        return None;
    }
    let ty = u16::from_be_bytes([resp[0], resp[1]]);
    let len = usize::from(u16::from_be_bytes([resp[2], resp[3]]));
    let body = resp.get(20..20 + len)?;
    let (mut out, mut i) = (Vec::new(), 0);
    while i + 4 <= body.len() {
        let (t, l) = (u16::from_be_bytes([body[i], body[i + 1]]), usize::from(u16::from_be_bytes([body[i + 2], body[i + 3]])));
        out.push((t, body.get(i + 4..i + 4 + l)?.to_vec()));
        i += 4 + l.div_ceil(4) * 4;
    }
    Some((ty, out))
}

/// Adresse que le serveur a vue (XOR-MAPPED-ADDRESS ou, à défaut, MAPPED-ADDRESS) dans une réponse « Binding ».
pub fn mapped_address(resp: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    let (ty, list) = attrs(resp, txid)?;
    if ty != 0x0101 {
        return None;
    }
    let find = |t: u16| list.iter().find(|a| a.0 == t).map(|a| a.1.as_slice());
    let (xored, v) = match (find(0x0020), find(0x0001)) {
        (Some(v), _) => (true, v),
        (None, Some(v)) => (false, v),
        _ => return None,
    };
    let port = u16::from_be_bytes([*v.get(2)?, *v.get(3)?]) ^ if xored { (MAGIC >> 16) as u16 } else { 0 };
    let ip = match *v.get(1)? {
        1 if v.len() >= 8 => {
            let raw = u32::from_be_bytes([v[4], v[5], v[6], v[7]]) ^ if xored { MAGIC } else { 0 };
            IpAddr::from(raw.to_be_bytes())
        }
        2 if v.len() >= 20 => {
            let mut key = MAGIC.to_be_bytes().to_vec();
            key.extend_from_slice(txid);
            let mut o = [0u8; 16];
            for (i, b) in o.iter_mut().enumerate() {
                *b = v[4 + i] ^ if xored { key[i] } else { 0 };
            }
            IpAddr::from(o)
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

/// Code d'erreur d'une réponse d'erreur « Allocate » (0x0113), ou `0` pour un succès (0x0103).
pub fn allocate_answer(resp: &[u8], txid: &[u8; 12]) -> Option<u16> {
    let (ty, list) = attrs(resp, txid)?;
    match ty {
        0x0103 => Some(0),
        0x0113 => {
            let v = &list.iter().find(|a| a.0 == 0x0009)?.1;
            Some(u16::from(*v.get(2)?) * 100 + u16::from(*v.get(3)?))
        }
        _ => None,
    }
}

async fn exchange(server: SocketAddr, packet: &[u8], wait: Duration) -> Result<Vec<u8>, String> {
    let sock = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await.map_err(|e| e.to_string())?;
    sock.send_to(packet, server).await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 1500];
    let (n, _) = tokio::time::timeout(wait, sock.recv_from(&mut buf)).await.map_err(|_| format!("pas de réponse en {} s", wait.as_secs_f32().ceil()))?.map_err(|e| e.to_string())?;
    buf.truncate(n);
    Ok(buf)
}

/// Demande à `server` l'adresse sous laquelle il nous voit.
pub async fn stun_binding(server: SocketAddr, wait: Duration) -> Result<SocketAddr, String> {
    let id = txid();
    mapped_address(&exchange(server, &binding_request(&id), wait).await?, &id).ok_or_else(|| "réponse qui n'est pas du STUN".to_owned())
}

/// Le serveur parle-t-il TURN ? Une requête sans identifiants doit être refusée en 401.
pub async fn turn_alive(server: SocketAddr, wait: Duration) -> Result<(), String> {
    let id = txid();
    match allocate_answer(&exchange(server, &allocate_probe(&id), wait).await?, &id) {
        Some(0 | UNAUTHORIZED) => Ok(()),
        Some(code) => Err(format!("répond, mais par l'erreur {code}")),
        None => Err("réponse qui n'est pas du TURN".to_owned()),
    }
}

async fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    tokio::net::lookup_host((host, port)).await.map_err(|e| format!("nom introuvable : {e}"))?.next().ok_or_else(|| "nom introuvable".to_owned())
}

/// Ce que `serve` sait de la visio de cette station.
#[derive(Debug, Clone, Default)]
pub struct VisioDiag {
    /// Port UDP du service intégré (`None` : `--no-stun`).
    pub stun_port: Option<u16>,
    /// Relais TURN intégré actif (pas `--no-turn`) ?
    pub turn: bool,
    /// Serveurs supplémentaires (`--ice-server`).
    pub servers: Vec<IceServer>,
    /// Nom de domaine public de la station, s'il y en a un.
    pub domain: Option<String>,
}

fn pill(l: Level) -> &'static str {
    match l {
        Level::Ok => "ok",
        Level::Warn => "warn",
        Level::Fail => "fail",
    }
}

impl VisioDiag {
    /// Adresses où joindre le service intégré depuis la machine même : la boucle locale, puis chaque adresse de la machine
    /// (le service peut n'écouter que sur l'une d'elles, `--stun-listen`).
    fn local_targets(port: u16) -> Vec<SocketAddr> {
        let mut v = vec![SocketAddr::from(([127, 0, 0, 1], port))];
        if let Ok(ifs) = if_addrs::get_if_addrs() {
            let more: Vec<SocketAddr> = ifs.into_iter().map(|i| i.ip()).filter(IpAddr::is_ipv4).map(|ip| SocketAddr::new(ip, port)).collect();
            for a in more {
                if !v.contains(&a) {
                    v.push(a);
                }
            }
        }
        v
    }

    /// Première adresse locale où le service intégré répond (STUN, ou TURN si `turn`) : toutes sont sondées en parallèle.
    async fn local_answer(port: u16, turn: bool) -> Option<SocketAddr> {
        let mut set = tokio::task::JoinSet::new();
        for t in Self::local_targets(port) {
            set.spawn(async move { (if turn { turn_alive(t, LOCAL_TIMEOUT).await } else { stun_binding(t, LOCAL_TIMEOUT).await.map(|_| ()) }).ok().map(|()| t) });
        }
        while let Some(done) = set.join_next().await {
            if let Ok(Some(t)) = done {
                return Some(t);
            }
        }
        None
    }

    /// Les étapes du diagnostic. `public` : interroge aussi un STUN public pour apprendre l'adresse vue d'Internet.
    pub async fn steps(&self, public: bool) -> Vec<Step> {
        let mut out = Vec::new();
        let mut seen: Option<IpAddr> = None;

        // 1. STUN intégré.
        match self.stun_port {
            None => out.push(Step::problem("Serveur STUN de la station", Level::Warn, "désactivé (--no-stun)", "sans lui, deux personnes derrière leur box ne peuvent pas s'appeler en direct", "relancez sans --no-stun, ou donnez un serveur avec --ice-server stun:hôte:3478")),
            Some(port) => match Self::local_answer(port, false).await {
                Some(t) => out.push(Step::ok("Serveur STUN de la station", format!("répond sur udp/{port} (essayé sur {})", t.ip()))),
                None => out.push(Step::problem("Serveur STUN de la station", Level::Fail, format!("ne répond pas sur udp/{port}"), "le service n'est pas démarré, le port UDP est pris par un autre programme, ou un pare-feu local le bloque", format!("cherchez « relais d'appel » dans le journal (journalctl -u astroportd) ; libérez udp/{port} ; ufw allow {port}/udp"))),
            },
        }
        // 2. TURN intégré, ou à défaut un TURN supplémentaire.
        let external_turn = self.servers.iter().any(IceServer::is_turn);
        match (self.turn, self.stun_port) {
            (true, Some(port)) => out.push(if Self::local_answer(port, true).await.is_some() {
                Step::ok("Relais TURN de la station", "répond (identifiants exigés, comme attendu) : les appels entre réseaux fermés passent par la station")
            } else {
                Step::problem("Relais TURN de la station", Level::Fail, "ne répond pas à une demande d'allocation", "le service tourne en STUN seul ou est arrêté", "relancez la station sans --no-turn")
            }),
            _ if external_turn => out.push(Step::ok("Relais TURN", "relais intégré absent, un TURN supplémentaire le remplace")),
            _ => out.push(Step::problem("Relais TURN", Level::Warn, "aucun : relais intégré absent (--no-turn ou --no-stun), pas de TURN supplémentaire", "deux réseaux très fermés (4G, entreprise) ne pourront pas s'appeler", "relancez sans --no-turn, ou ajoutez --ice-server 'turn:hôte:3478|utilisateur|secret'")),
        }

        // 3. Serveurs supplémentaires.
        for s in &self.servers {
            let Some((host, port)) = s.target() else {
                out.push(Step::problem("Serveur supplémentaire", Level::Warn, format!("{} : TLS, non sondé depuis la station", s.url), "stuns:/turns: passent par TLS, hors du sondage UDP", "testez-le avec « Tester depuis ce navigateur »"));
                continue;
            };
            let addr = match resolve(&host, port).await {
                Ok(a) => a,
                Err(e) => {
                    out.push(Step::problem("Serveur supplémentaire", Level::Fail, format!("{} : {e}", s.url), "le nom n'est pas résolu par cette machine", "corrigez le nom dans --ice-server (ou le DNS de la machine)"));
                    continue;
                }
            };
            if s.is_turn() {
                out.push(match turn_alive(addr, TIMEOUT).await {
                    Ok(()) if s.username.is_none() => Step::problem("Serveur supplémentaire", Level::Warn, format!("{} : TURN vivant, mais sans identifiants", s.url), "un TURN public refuse les clients sans identifiants : les navigateurs n'y entreront pas", "écrivez --ice-server 'turn:hôte:3478|utilisateur|secret'"),
                    Ok(()) => Step::ok("Serveur supplémentaire", format!("{} : TURN vivant (identifiants fournis, à valider par « Tester depuis ce navigateur »)", s.url)),
                    Err(e) => Step::problem("Serveur supplémentaire", Level::Fail, format!("{} : {e}", s.url), "TURN arrêté, mauvais port, ou UDP bloqué entre cette machine et lui", "vérifiez que coturn écoute (turnserver -v) et que udp/3478 est ouvert chez lui"),
                });
            } else {
                match stun_binding(addr, TIMEOUT).await {
                    Ok(me) => {
                        seen.get_or_insert(me.ip());
                        out.push(Step::ok("Serveur supplémentaire", format!("{} : STUN vivant, il voit cette station en {}", s.url, me.ip())));
                    }
                    Err(e) => out.push(Step::problem("Serveur supplémentaire", Level::Fail, format!("{} : {e}", s.url), "STUN arrêté, mauvais port, ou UDP bloqué", "essayez un autre serveur (stun:stun.cloudflare.com:3478) ou vérifiez le pare-feu")),
                }
            }
        }

        // 4. Adresse vue d'Internet (à la demande : un tiers voit l'adresse IP).
        if public && seen.is_none() {
            if let Some((h, p)) = IceServer::parse(PUBLIC_STUN).ok().and_then(|s| s.target()) {
                if let Ok(me) = async { stun_binding(resolve(&h, p).await?, TIMEOUT).await }.await {
                    seen = Some(me.ip());
                }
            }
        }
        match seen {
            Some(ip) => {
                out.push(match classify_ip(ip) {
                    IpKind::Public => {
                        let dns = match &self.domain {
                            Some(d) => tokio::net::lookup_host((d.as_str(), 443)).await.map(|it| it.map(|a| a.ip()).collect::<Vec<_>>()).unwrap_or_default(),
                            None => Vec::new(),
                        };
                        match (&self.domain, dns.contains(&ip)) {
                            (Some(d), false) => Step::problem("Adresse vue d'Internet", Level::Warn, format!("{ip}, mais {d} mène ailleurs ({})", dns.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")), "le nom ne pointe pas sur l'adresse de cette box (IP changée, ou un serveur de rebond devant)", "mettez à jour l'enregistrement DNS, ou ignorez si un proxy est voulu"),
                            _ => Step::ok("Adresse vue d'Internet", format!("{ip} : publique{}", if self.domain.is_some() { ", le DNS y mène" } else { "" })),
                        }
                    }
                    IpKind::Cgnat => Step::problem("Adresse vue d'Internet", Level::Fail, format!("{ip} : espace CGNAT de l'opérateur"), "aucun port ne peut s'ouvrir derrière un CGNAT : les appels directs et le relais intégré resteront injoignables depuis Internet", "utilisez un TURN hébergé ailleurs : --ice-server 'turn:hôte:3478|utilisateur|secret'"),
                    IpKind::Private => Step::problem("Adresse vue d'Internet", Level::Warn, format!("{ip} : réseau local"), "le serveur sondé est sur le même réseau local : l'adresse publique n'est pas apprise", "relancez avec « Interroger un STUN public » pour la connaître"),
                });
            }
            None if self.servers.iter().all(IceServer::is_turn) => out.push(Step::problem("Adresse vue d'Internet", Level::Warn, "non apprise", "aucun STUN extérieur n'a été interrogé", "cochez « Interroger un STUN public » (un tiers y voit l'adresse IP de la station), ou donnez --ice-server stun:…")),
            None => {}
        }

        // 5. Ce que la station ne peut pas voir seule.
        out.push(Step::problem("Ouverture du port depuis Internet", Level::Warn, "non vérifiable depuis la station", "un port s'éprouve de l'extérieur : la box doit rediriger udp/<port> vers cette machine", "depuis un téléphone en 4G (Wi-Fi coupé), ouvrez cet écran et lancez « Tester depuis ce navigateur » : un candidat « relay » prouve le relais, « srflx » prouve le STUN"));
        out
    }

    /// Réponse de l'API : `{ steps: [{ title, level, found, cause, remedy }], … }`. Corps : `{ "public": bool }`.
    pub async fn run(&self, body: Option<&Value>) -> Result<Value, String> {
        let public = body.is_some_and(|b| b["public"].as_bool().unwrap_or(false));
        let steps = self.steps(public).await;
        let worst = steps.iter().map(|s| s.level).max_by_key(|l| match l {
            Level::Ok => 0,
            Level::Warn => 1,
            Level::Fail => 2,
        });
        Ok(json!({
            "udp_port": self.stun_port, "turn": self.turn, "servers": self.servers.iter().map(|s| s.url.clone()).collect::<Vec<_>>(), "domain": self.domain,
            "worst": worst.map_or("ok", pill),
            "steps": steps.iter().map(|s| json!({ "title": s.title, "level": pill(s.level), "found": s.found, "cause": s.cause, "remedy": s.remedy })).collect::<Vec<_>>(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_url_or_url_with_credentials() {
        assert_eq!(IceServer::parse("stun:stun.exemple.org:3478").unwrap().username, None);
        let t = IceServer::parse("turn:t.exemple.org:3478?transport=udp|alice|s3cret").unwrap();
        assert_eq!((t.username.as_deref(), t.credential.as_deref()), (Some("alice"), Some("s3cret")));
        assert_eq!(t.to_json()["credential"], "s3cret");
        assert_eq!(t.target(), Some(("t.exemple.org".to_owned(), 3478)));
        assert_eq!(IceServer::parse("stun:h").unwrap().target(), Some(("h".to_owned(), 3478)), "port par défaut");
        for bad in ["http://x", "stun:a b", "turn:h|seul", "stun:h|u|p", "turn:h|u|p|extra", ""] {
            assert!(IceServer::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(IceServer::parse("turns:h:5349").unwrap().target(), None, "TLS : non sondé");
    }

    #[test]
    fn the_stations_own_stun_answers_a_binding_with_our_address() {
        let from: SocketAddr = "203.0.113.9:40000".parse().unwrap();
        let id = txid();
        let reply = crate::stun::respond(&binding_request(&id), from).unwrap();
        assert_eq!(mapped_address(&reply, &id), Some(from));
        assert_eq!(mapped_address(&reply, &txid()), None, "une autre transaction n'est pas la nôtre");
        let v6: SocketAddr = "[2001:db8::7]:5000".parse().unwrap();
        assert_eq!(mapped_address(&crate::stun::respond(&binding_request(&id), v6).unwrap(), &id), Some(v6));
    }

    #[test]
    fn the_stations_own_turn_refuses_an_anonymous_allocation_with_401() {
        let mut relay = crate::turn::Relay::new([7; 32]);
        let from: SocketAddr = "198.51.100.4:50000".parse().unwrap();
        let id = txid();
        let sends = relay.handle(&allocate_probe(&id), from, std::time::Instant::now());
        assert_eq!(allocate_answer(&sends[0].1, &id), Some(401));
        let mut stun_only = crate::turn::Relay::new([7; 32]).stun_only();
        assert!(stun_only.handle(&allocate_probe(&id), from, std::time::Instant::now()).is_empty(), "STUN seul : pas de TURN");
    }

    #[tokio::test]
    async fn the_probes_work_end_to_end_over_udp_and_a_dead_port_is_reported() {
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = sock.local_addr().unwrap();
        let (tx, rx) = tokio::sync::watch::channel(false);
        tokio::spawn(crate::turn::serve(vec![sock], crate::turn::Relay::new([1; 32]), rx));
        assert_eq!(stun_binding(addr, TIMEOUT).await.unwrap().ip(), addr.ip());
        turn_alive(addr, TIMEOUT).await.unwrap();
        let diag = VisioDiag { stun_port: Some(addr.port()), turn: true, servers: vec![], domain: None };
        let steps = diag.steps(false).await;
        assert!(steps.iter().take(2).all(|s| s.level == Level::Ok), "{steps:?}");
        let _ = tx.send(true);
        let closed = UdpSocket::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let dead = VisioDiag { stun_port: Some(closed.port()), turn: true, ..Default::default() }.steps(false).await;
        assert_eq!(dead[0].level, Level::Fail);
    }

    #[tokio::test]
    async fn without_stun_or_turn_the_captain_is_told_what_to_add() {
        let steps = VisioDiag { stun_port: None, turn: false, servers: vec![], domain: None }.steps(false).await;
        assert!(steps.iter().any(|s| s.title == "Serveur STUN de la station" && s.level == Level::Warn));
        assert!(steps.iter().any(|s| s.title == "Relais TURN" && s.remedy.contains("--ice-server")));
        let with_turn = VisioDiag { stun_port: None, turn: false, servers: vec![IceServer::parse("turn:127.0.0.1:1|u|p").unwrap()], domain: None }.steps(false).await;
        assert!(with_turn.iter().any(|s| s.title == "Serveur supplémentaire" && s.level == Level::Fail), "un TURN mort est dit");
    }
}
