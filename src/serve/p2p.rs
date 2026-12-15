//! Maillage P2P de la station : démarrage du nœud, services partagés derrière la politique de tunnels, accès `--p2p-forward`
//! et offre du relai Nostr aux autres stations.

use super::*;

/// Gardiens des services P2P : les abandonner les arrête (tunnels, blobs, nœud).
pub(super) type Guards = Vec<Box<dyn std::any::Any + Send>>;

/// Rôle de la station dans le maillage.
#[derive(Default)]
pub(super) struct P2pRole {
    /// Elle sert de relais (`--p2p-relay-server`, ou listée dans `P2P_RELAYS`).
    pub relay_server: bool,
    /// Adresses publiques qu'elle annonce (`--p2p-external`, son entrée de `P2P_RELAYS`).
    pub announce: Vec<Multiaddr>,
}

/// Démarre le maillage si une option le demande ; rend ses gardiens et sa poignée. `exposed_names` reçoit les services offerts.
/// Le maillage est actif par défaut (`--no-p2p` le coupe) : sans `--p2p-listen`, écoute sur 4101 ou le premier port libre
/// après — chaque plan d'un `astroportd planes` reçoit le sien. Sans graine (NODE absent), le défaut s'efface avec un message ;
/// une option P2P explicite, elle, reste une erreur.
pub(super) async fn start(a: &ServeArgs, p2p_seed: Option<[u8; 32]>, coop_relays: &[(Multiaddr, PeerId)], local: &Arc<AutoBlobStore>, tunnel_policy: &Arc<TunnelPolicy>, exposed_names: &mut Vec<String>, ai_book: &astro_p2p::tunnel::PeerBook) -> Result<(Guards, Option<astro_p2p::P2pHandle>, P2pRole), Failure> {
    let mut p2p_guards: Vec<Box<dyn std::any::Any + Send>> = Vec::new();
    let mut p2p_handle = None;
    let mut role = P2pRole::default();
    let explicit = a.swarm_psk.is_some() || !a.p2p_listen.is_empty() || !a.p2p_bootstrap.is_empty() || a.p2p_relay_server || !a.p2p_use_relay.is_empty();
    if a.no_p2p {
        if explicit {
            return Err("--no-p2p coupe le maillage : retirez les options --p2p-listen/--p2p-bootstrap/--p2p-relay-server/--p2p-use-relay".into());
        }
        println!("P2P : maillage coupé (--no-p2p)");
    } else if !explicit && p2p_seed.is_none() {
        println!("P2P : maillage non démarré (NODE absent de --game-dir : pas de graine) ; lancez `astroportd init` pour l'activer");
    } else {
        let seed = p2p_seed.ok_or("graine P2P introuvable : NODE absent de --game-dir (secret.NODE.dunikey) et ASTRO_P2P_SEED non défini")?;
        let mut cfg = P2pConfig::local(seed);
        if a.p2p_listen.is_empty() {
            let port = astroportd::mesh_admin::free_port().ok_or("aucun port libp2p libre entre 4101 et 4200 : précisez --p2p-listen ou --no-p2p")?;
            cfg.listen = vec![format!("/ip4/0.0.0.0/tcp/{port}").parse()?];
            println!("P2P : écoute par défaut sur le port {port} (--p2p-listen pour un autre, --no-p2p pour couper)");
        } else {
            cfg.listen = a.p2p_listen.clone();
        }
        // Les stations gardées depuis l'écran du Capitaine sont jointes en tâche de fond (`mesh_admin::Mesh::keep_alive`) :
        // une station éteinte ne retarde jamais le démarrage.
        cfg.bootstrap = a.p2p_bootstrap.clone();
        cfg.external = a.p2p_external.clone();
        cfg.relay_server = a.p2p_relay_server;
        cfg.mdns = !a.no_mdns;
        // La coopérative désigne cette station comme relais : elle en rend le service et annonce l'adresse publiée.
        let me = astro_p2p::keypair_from_seed(&seed)?.public().to_peer_id();
        if let Some((addr, _)) = coop_relays.iter().find(|(_, p)| *p == me) {
            cfg.relay_server = true;
            let mut public = addr.clone();
            public.pop();
            cfg.external.push(public);
            role.announce.push(addr.clone());
            println!("P2P : station relais de la constellation (P2P_RELAYS de la configuration coopérative) : {addr}");
        }
        role.relay_server = cfg.relay_server;
        for x in &a.p2p_external {
            role.announce.push(x.clone());
        }
        if let Some(path) = a.swarm_psk.as_ref().or(a.swarm_key.as_ref()) {
            let text = zeroize::Zeroizing::new(std::fs::read_to_string(path)?);
            cfg.psk = Some(explicit_psk(&text)?);
        }
        let node = P2pNode::spawn(cfg).await?;
        let handle = node.handle.clone();
        println!("P2P : PeerID {} ({})", handle.peer_id(), if a.swarm_key.is_some() { "réseau privé" } else { "réseau ouvert" });
        // Les places chez les relais (`--p2p-use-relay`, `P2P_RELAYS`) sont prises et refaites par `mesh_admin::Mesh::keep_alive`.
        if !a.no_mdns {
            println!("P2P : stations du réseau local cherchées par mDNS (--no-mdns pour couper)");
        }
        p2p_guards.push(Box::new(serve_blobs(&handle, local.clone(), blob_serve_opts(a))?));
        let mut specs: Vec<String> = a.p2p_expose.clone();
        // Les trois services partagés entre Capitaines : SSH, ComfyUI, Ollama (chacun derrière la politique des tunnels).
        for (name, target) in [("ssh", &a.p2p_ssh), ("comfyui", &a.p2p_comfyui), ("ollama", &a.p2p_ollama)] {
            if target != "none" && !specs.iter().any(|s| s.split_once('=').is_some_and(|(n, _)| n == name)) {
                specs.push(format!("{name}={target}"));
                exposed_names.push(name.to_owned());
            }
        }
        for spec in &specs {
            let (name, target) = spec.split_once('=').ok_or("--p2p-expose attend nom=hôte:port")?;
            // Chaque flux passe par la politique du Capitaine (voir l'écran Réseau › Partages) : rien n'est ouvert sans elle.
            let peers = (name == astroportd::tunnel_policy::AI_INDEX).then(|| ai_book.clone());
            let opts = ExposeOpts { gate: Some(Arc::new(PolicyGate::new(tunnel_policy.clone()))), peers, wake: Some(tunnel_policy.wake()), ..ExposeOpts::default() };
            tunnel_policy.note_target(name, target);
            let mode = tunnel_policy.rule(name).mode;
            // Les guichets des UPlanet s'ouvrent après le nœud : on dit la règle, pas un état qui n'est pas encore connu.
            let astro = if name == astroportd::tunnel_policy::INSPECTION { "" } else { ", seulement si la station sert l'UPlanet Â" };
            println!("P2P : {name} exposé, accès « {mode:?} »{astro} (réglable dans l'interface du Capitaine)");
            p2p_guards.push(Box::new(expose(&handle, name, target.to_owned(), opts)?));
        }
        // Les services que le Capitaine partage à chaud depuis l'écran Options (gardés en base) rejoignent le maillage.
        let fixed: Vec<String> = specs.iter().filter_map(|s| s.split_once('=').map(|(n, _)| n.to_owned())).collect();
        tunnel_policy.attach(&handle, &fixed);
        for spec in &a.p2p_forward {
            let (bind, rest) = spec.split_once('=').ok_or("--p2p-forward attend bind=PeerID/nom")?;
            let (peer, name) = rest.split_once('/').ok_or("--p2p-forward attend bind=PeerID/nom")?;
            let fwd = forward(&handle, loopback_bind(bind)?, peer.parse::<PeerId>()?, name).await?;
            println!("P2P : {} → {name} de {peer}", fwd.local_addr);
            // Inscrite pour l'anti-cascade : un service de cette station qui viserait cette écoute n'est pas republié.
            p2p_guards.push(Box::new(tunnel_policy.hold_forward(fwd.local_addr)));
            p2p_guards.push(Box::new(fwd));
        }
        p2p_guards.push(Box::new(node));
        p2p_handle = Some(handle);
    }
    Ok((p2p_guards, p2p_handle, role))
}

/// Liaisons simultanées au plus vers le relai offert au maillage (toutes les stations sœurs le lisent par là) : plus large que
/// le défaut d'un tunnel, un pair n'en tient toujours que le quart.
const RELAY_MAX_STREAMS: usize = 256;
/// Délai d'inactivité d'une liaison vers le relai : une connexion muette (ni requête ni événement) est coupée.
const RELAY_IDLE: std::time::Duration = std::time::Duration::from_secs(600);

/// Réglages d'exposition du relai Nostr sur le maillage (pas de garde : le pare-feu NIP-42 du relai décide). Le carnet des
/// pairs (`book`) dit au relai quelle station a ouvert chaque connexion : sa limitation de débit se fait par PeerID.
fn relay_expose_opts(book: &astro_p2p::tunnel::PeerBook) -> ExposeOpts {
    ExposeOpts { max_streams: RELAY_MAX_STREAMS, idle_timeout: Some(RELAY_IDLE), peers: Some(book.clone()), ..ExposeOpts::default() }
}

/// Sert `relay` sur `listener` (écoute locale qui ne reçoit que le maillage) en lisant dans `book` la station de chaque
/// connexion.
fn spawn_mesh_relay(listener: tokio::net::TcpListener, relay: &Arc<Relay>, book: &astro_p2p::tunnel::PeerBook) {
    let book = book.clone();
    let peer_of: astro_relay::PeerOf = Arc::new(move |addr| book.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&addr).map(ToString::to_string));
    tokio::spawn(astro_relay::serve_mesh(listener, relay.clone(), peer_of));
}

/// Adresse d'écoute d'un `--p2p-forward` : **boucle locale seulement**. Un accès vers le service d'un ami n'est pas offert au
/// réseau local, ni à Internet (`0.0.0.0` ferait de la station un relais ouvert vers la machine de l'ami).
pub(super) fn loopback_bind(bind: &str) -> Result<std::net::SocketAddr, String> {
    let addr: std::net::SocketAddr = bind.parse().map_err(|_| format!("--p2p-forward : adresse d'écoute « {bind} » illisible (attendu 127.0.0.1:port)"))?;
    if !addr.ip().is_loopback() {
        return Err(format!("--p2p-forward : « {bind} » n'est pas la boucle locale ; seuls 127.0.0.1 ou [::1] sont permis"));
    }
    Ok(addr)
}

/// Clé `swarm.key` passée à `serve --swarm-key` : une clé à zéros (celle du kubo des stations ORIGIN) n'isole rien, elle est
/// publique ; la donner explicitement au nœud est une erreur, pas un réseau privé.
pub(super) fn explicit_psk(text: &str) -> Result<astro_p2p::PreSharedKey, String> {
    let secret = text.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or_default();
    if !secret.is_empty() && secret.bytes().all(|b| b == b'0') {
        return Err("--swarm-key : clé à zéros (réseau ORIGIN public) ; elle ne crée pas de réseau privé, retirez l'option".into());
    }
    parse_swarm_key(text).map_err(|e| e.to_string())
}

/// Réglages du serveur de blobs. Seul dans son dossier, un plan sert tout ce qu'il contient ; dans un **bassin partagé**
/// (`--pool-peer`), il ne sert que ce que sa propre base référence : le nœud ORIGIN (réseau ouvert) ne laisse jamais
/// sortir le chiffré d'une UPlanet privée voisine, même à qui connaîtrait son CID. Base illisible : rien ne sort.
pub(super) fn blob_serve_opts(a: &ServeArgs) -> ServeOpts {
    if a.pool_peers.is_empty() {
        return ServeOpts::default();
    }
    let db = Arc::new(a.db.clone());
    // Réponses gardées 30 s : un pair qui redemande le même blob ne refait pas les requêtes ; une base illisible n'est pas retenue.
    let cache = Arc::new(astro_dav::pool::VerdictCache::new(4096, std::time::Duration::from_secs(30)));
    let cache_many = cache.clone();
    let gate = astro_p2p::blob::CidGate(Arc::new(move |cid: String| {
        let (db, cache) = (db.clone(), cache.clone());
        Box::pin(async move {
            if let Some(known) = cache.get(&cid) {
                return known;
            }
            let found = tokio::task::spawn_blocking(move || astro_dav::pool::referenced_in(&db, &cid).map(|yes| (cid.clone(), yes)).map_err(|e| (cid, e))).await;
            match found {
                Ok(Ok((cid, yes))) => {
                    cache.put(&cid, yes);
                    yes
                }
                Ok(Err((cid, why))) => {
                    eprintln!("bassin de blobs : base illisible, blob {cid} non servi ({why})");
                    false
                }
                Err(_) => false,
            }
        })
    }));
    // La même écluse par lot pour les sondes `HASN` (jusqu'à 4 096 CID) : une seule connexion en lecture, une seule tâche.
    let (db, cache) = (Arc::new(a.db.clone()), cache_many);
    let gate_many = astro_p2p::blob::CidGateMany(Arc::new(move |cids: Vec<String>| {
        let (db, cache) = (db.clone(), cache.clone());
        Box::pin(async move {
            let n = cids.len();
            let found = tokio::task::spawn_blocking(move || referenced_many(&db, &cache, &cids)).await;
            match found {
                Ok(Ok(v)) => v,
                Ok(Err(why)) => {
                    eprintln!("bassin de blobs : base illisible, sonde groupée de {n} blob(s) sans réponse ({why})");
                    vec![false; n]
                }
                Err(_) => vec![false; n],
            }
        })
    }));
    ServeOpts { gate: Some(gate), gate_many: Some(gate_many), ..ServeOpts::default() }
}

/// Lesquels de `cids` la base `db` référence-t-elle ? Une connexion en lecture seule pour tout le lot ; les réponses connues
/// du cache ne refont pas de requête.
fn referenced_many(db: &std::path::Path, cache: &astro_dav::pool::VerdictCache, cids: &[String]) -> Result<Vec<bool>, String> {
    if !db.exists() {
        return Ok(vec![false; cids.len()]);
    }
    let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| format!("{} : {e}", db.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(cids.len());
    for cid in cids {
        // Le lot ne remplit pas le cache : 4 096 réponses chasseraient celles des lectures en cours (et chaque ajout à un cache
        // plein le parcourt).
        out.push(match cache.get(cid) {
            Some(known) => known,
            None => astro_dav::pool::referenced_by(&conn, cid)?,
        });
    }
    Ok(out)
}

/// Le relai est aussi offert au maillage par une écoute locale (`/x/strfry-<PeerID>`, le nom de DRAGON) : c'est le transport
/// que les autres stations, même derrière une box, utilisent pour le lire, sans port public ni domaine. Ce n'est pas un
/// tunnel réglable : la politique de lecture (pare-feu social NIP-42) reste celle du relai.
pub(super) async fn offer_relay(a: &ServeArgs, handle: &astro_p2p::P2pHandle, relay: &Arc<Relay>, p2p_guards: &mut Guards) -> Result<(), Failure> {
    if a.p2p_expose.iter().any(|s| s.split_once('=').is_some_and(|(n, _)| n == astro_sync::peers::RELAY_SERVICE)) {
        println!("P2P : le service « {} » est déjà exposé par --p2p-expose", astro_sync::peers::RELAY_SERVICE);
    } else {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let local = listener.local_addr()?;
        let book = astro_p2p::tunnel::PeerBook::default();
        spawn_mesh_relay(listener, relay, &book);
        p2p_guards.push(Box::new(expose(handle, astro_sync::peers::RELAY_SERVICE, local.to_string(), relay_expose_opts(&book))?));
        println!("P2P : relai Nostr offert au maillage (/x/{}-{})", astro_sync::peers::RELAY_SERVICE, handle.peer_id());
    }
    Ok(())
}

/// Relai d'une UPlanet Ẑen (couche économique) offert sur le nœud d'ORIGIN, sous son propre nom de service
/// ([`astroportd::uplanet_mesh::relay_service`]) : ses stations sœurs le lisent par là. La garde reste le pare-feu du relai.
pub(super) async fn offer_uplanet_relay(handle: &astro_p2p::P2pHandle, relay: &Arc<Relay>, uplanet_name: &str, p2p_guards: &mut Guards) -> Result<(), Failure> {
    let service = astroportd::uplanet_mesh::relay_service(uplanet_name);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let local = listener.local_addr()?;
    let book = astro_p2p::tunnel::PeerBook::default();
    spawn_mesh_relay(listener, relay, &book);
    p2p_guards.push(Box::new(expose(handle, &service, local.to_string(), relay_expose_opts(&book))?));
    println!("P2P : relai de l'UPlanet offert au maillage d'ORIGIN (/x/{service}-{})", handle.peer_id());
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_p2p_forward_listens_on_loopback_only() {
        assert_eq!(loopback_bind("127.0.0.1:2222").map(|a| a.port()), Ok(2222));
        assert!(loopback_bind("[::1]:2222").is_ok());
        for bad in ["0.0.0.0:2222", "[::]:2222", "192.168.1.10:2222", "8.8.8.8:22", "localhost:22", "n'importe quoi"] {
            assert!(loopback_bind(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_explicit_zero_swarm_key_is_refused_a_real_one_accepted() {
        let zero = format!("/key/swarm/psk/1.0.0/\n/base16/\n{}\n", "0".repeat(64));
        assert!(explicit_psk(&zero).unwrap_err().contains("zéros"));
        let real = astro_p2p::generate_swarm_key().unwrap();
        assert!(explicit_psk(&real).is_ok());
        assert!(explicit_psk("illisible").is_err());
    }
}
