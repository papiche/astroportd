//! Nœud libp2p : transport (TCP, QUIC hors réseau privé, résolution `/dns4/` `/dns6/` `/dnsaddr/`), comportements (relais,
//! DCUtR, identify, flux, découverte mDNS du réseau local) et boucle d'événements.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use libp2p::core::multiaddr::Protocol;
use libp2p::core::upgrade::Version;
use libp2p::identity::Keypair;
use libp2p::pnet::{PnetConfig, PreSharedKey};
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::dial_opts::DialOpts;
use libp2p::swarm::{ConnectionId, NetworkBehaviour, SwarmEvent};
use libp2p::{Multiaddr, PeerId, Swarm, SwarmBuilder, Transport, dcutr, identify, mdns, noise, ping, relay, tcp, yamux};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::P2pError;
use crate::identity::keypair_from_seed;

/// Protocole d'identification annoncé aux pairs.
const IDENTIFY_PROTOCOL: &str = "/astro/id/1.0.0";
/// Pairs dont identify garde les adresses d'écoute : ce qui permet de rouvrir un flux vers un PeerID après la fermeture d'une
/// connexion inactive.
const IDENTIFY_CACHE: usize = 512;

/// Circuits relayés en même temps au plus par une station relais.
pub const RELAY_MAX_CIRCUITS: usize = 256;
/// Réservations au plus chez une station relais (une par station derrière une box, avec de la marge).
pub const RELAY_MAX_RESERVATIONS: usize = 512;

/// Une station annonce par mDNS toutes ses adresses (une par interface). Une seule composition par pair, avec **toutes** ses
/// adresses, dans l'ordre reçu : libp2p les essaie l'une après l'autre. Ne composer que la première échouait sans recours
/// quand c'était une adresse que toutes les machines partagent (`docker0` en 172.17.0.1, réseau NAT d'une VM en 10.0.2.15) :
/// la station s'y appelait elle-même et ne trouvait jamais sa voisine.
fn mdns_dials(found: impl IntoIterator<Item = (PeerId, Multiaddr)>) -> Vec<(PeerId, Vec<Multiaddr>)> {
    let mut out: Vec<(PeerId, Vec<Multiaddr>)> = Vec::new();
    for (peer, addr) in found {
        match out.iter_mut().find(|(p, _)| *p == peer) {
            Some((_, addrs)) if !addrs.contains(&addr) => addrs.push(addr),
            Some(_) => {}
            None => out.push((peer, vec![addr])),
        }
    }
    out
}

/// Intervalle entre deux tentatives vers une station du réseau local vue par mDNS et non jointe.
const LAN_REDIAL: Duration = Duration::from_secs(60);

/// Stations du réseau local vues par mDNS, avec leurs adresses encore annoncées. mDNS ne signale une station qu'une fois, tant
/// que ses annonces restent valables : sans cette mémoire, une composition ratée (voisine encore en train de démarrer) ou une
/// connexion tombée (voisine redémarrée) n'était jamais refaite, et deux stations d'un même réseau local ne se voyaient plus.
#[derive(Default)]
struct LanPeers(HashMap<PeerId, Vec<Multiaddr>>);

impl LanPeers {
    fn discovered(&mut self, found: &[(PeerId, Vec<Multiaddr>)]) {
        for (peer, addrs) in found {
            let known = self.0.entry(*peer).or_default();
            for a in addrs {
                if !known.contains(a) {
                    known.push(a.clone());
                }
            }
        }
    }

    fn expired(&mut self, gone: impl IntoIterator<Item = (PeerId, Multiaddr)>) {
        for (peer, addr) in gone {
            if let Some(addrs) = self.0.get_mut(&peer) {
                addrs.retain(|a| *a != addr);
                if addrs.is_empty() {
                    self.0.remove(&peer);
                }
            }
        }
    }

    /// Stations à recomposer : connues, et pas jointes en ce moment.
    fn to_redial(&self, connected: impl Fn(&PeerId) -> bool) -> Vec<(PeerId, Vec<Multiaddr>)> {
        self.0.iter().filter(|(p, _)| !connected(p)).map(|(p, a)| (*p, a.clone())).collect()
    }
}

/// Réglages du nœud.
#[derive(Clone)]
pub struct P2pConfig {
    /// Graine ed25519 (clé IPFS de la station).
    pub seed: [u8; 32],
    /// Clé de réseau privé. Avec elle, seul TCP est utilisé (le chiffrement PSK ne s'applique pas à QUIC) ;
    /// sans elle, TCP et QUIC (hole punching UDP) sont actifs.
    pub psk: Option<PreSharedKey>,
    /// Adresses d'écoute (`/ip4/0.0.0.0/tcp/4101`…).
    pub listen: Vec<Multiaddr>,
    /// Pairs à joindre au démarrage (avec `/p2p/<PeerID>`).
    pub bootstrap: Vec<Multiaddr>,
    /// Adresses publiques connues, annoncées aux pairs (nécessaires à un serveur de relais).
    pub external: Vec<Multiaddr>,
    /// Rendre service de relais (circuit relay v2) aux stations derrière une box.
    pub relay_server: bool,
    /// Découvrir les stations du même réseau local (mDNS) et les joindre. Avec une `swarm.key`, seules celles de la même
    /// constellation acceptent la connexion.
    pub mdns: bool,
}

impl P2pConfig {
    /// Configuration minimale : écoute TCP sur un port libre de la boucle locale.
    pub fn local(seed: [u8; 32]) -> Self {
        Self { seed, psk: None, listen: vec![Multiaddr::from(std::net::Ipv4Addr::LOCALHOST).with(Protocol::Tcp(0))], bootstrap: Vec::new(), external: Vec::new(), relay_server: false, mdns: false }
    }
}

#[derive(NetworkBehaviour)]
struct Behaviour {
    relay_client: relay::client::Behaviour,
    relay_server: Toggle<relay::Behaviour>,
    dcutr: dcutr::Behaviour,
    identify: identify::Behaviour,
    ping: ping::Behaviour,
    stream: libp2p_stream::Behaviour,
    mdns: Toggle<mdns::tokio::Behaviour>,
}

fn behaviour(key: &Keypair, relay_client: relay::client::Behaviour, relay_server: bool, lan: bool) -> Result<Behaviour, std::io::Error> {
    let peer = key.public().to_peer_id();
    // Relais de la constellation : toutes les stations derrière une box passent par lui. Le défaut de libp2p (16 circuits) se
    // remplit avec quelques stations ; on l'élargit explicitement, chaque pair restant borné (défaut : 4 circuits par pair).
    let relay_config = relay::Config { max_circuit_duration: Duration::from_secs(3600), max_circuit_bytes: 0, max_circuits: RELAY_MAX_CIRCUITS, max_reservations: RELAY_MAX_RESERVATIONS, ..relay::Config::default() };
    let mdns = if lan { Some(mdns::tokio::Behaviour::new(mdns::Config::default(), peer)?) } else { None };
    Ok(Behaviour {
        relay_client,
        relay_server: relay_server.then(|| relay::Behaviour::new(peer, relay_config)).into(),
        dcutr: dcutr::Behaviour::new(peer),
        identify: identify::Behaviour::new(identify::Config::new(IDENTIFY_PROTOCOL.to_owned(), key.public()).with_cache_size(IDENTIFY_CACHE)),
        ping: ping::Behaviour::default(),
        stream: libp2p_stream::Behaviour::new(),
        mdns: mdns.into(),
    })
}

fn build_swarm(cfg: &P2pConfig, keypair: Keypair) -> Result<Swarm<Behaviour>, P2pError> {
    let (relay_server, lan) = (cfg.relay_server, cfg.mdns);
    let build_err = |e: &dyn std::fmt::Display| P2pError::Build(e.to_string());
    macro_rules! finish {
        ($builder:expr) => {
            $builder
                .with_relay_client(noise::Config::new, yamux::Config::default)
                .map_err(|e| build_err(&e))?
                .with_behaviour(|key, relay_client| behaviour(key, relay_client, relay_server, lan).map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) }))
                .map_err(|e| build_err(&e))?
                .with_swarm_config(|c| c.with_idle_connection_timeout(Duration::from_secs(120)))
                .build()
        };
    }
    Ok(match cfg.psk {
        Some(psk) => finish!(
            SwarmBuilder::with_existing_identity(keypair)
                .with_tokio()
                .with_other_transport(move |key| {
                    let noise_config = noise::Config::new(key)?;
                    let base = tcp::tokio::Transport::new(tcp::Config::default().nodelay(true));
                    let private = base.and_then(move |socket, _| async move { PnetConfig::new(psk).handshake(socket).await });
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(private.upgrade(Version::V1Lazy).authenticate(noise_config).multiplex(yamux::Config::default()))
                })
                .map_err(|e| build_err(&e))?
                .with_dns()
                .map_err(|e| build_err(&e))?
        ),
        None => finish!(
            SwarmBuilder::with_existing_identity(keypair)
                .with_tokio()
                .with_tcp(tcp::Config::default().nodelay(true), noise::Config::new, yamux::Config::default)
                .map_err(|e| build_err(&e))?
                .with_quic()
                .with_dns()
                .map_err(|e| build_err(&e))?
        ),
    })
}

#[derive(Default)]
struct Shared {
    /// Adresses d'écoute ouvertes, par écouteur : retirées quand l'adresse expire ou que l'écouteur ferme (réservation
    /// de relais perdue, par exemple).
    listen_addrs: Vec<(libp2p::core::transport::ListenerId, Multiaddr)>,
    connected: HashMap<PeerId, usize>,
}

enum Command {
    Listen(Multiaddr, oneshot::Sender<Result<Multiaddr, P2pError>>),
    Dial(Multiaddr, oneshot::Sender<Result<PeerId, P2pError>>),
    AddExternal(Multiaddr),
    Shutdown,
}

/// Nœud démarré : tâche de fond du `Swarm`.
pub struct P2pNode {
    /// Poignée d'utilisation.
    pub handle: P2pHandle,
    task: JoinHandle<()>,
}

/// Poignée clonable vers le nœud.
#[derive(Clone)]
pub struct P2pHandle {
    peer_id: PeerId,
    cmd: mpsc::Sender<Command>,
    shared: Arc<Mutex<Shared>>,
    control: libp2p_stream::Control,
}

impl P2pNode {
    /// Démarre le nœud : écoute, joint les pairs d'amorçage.
    pub async fn spawn(cfg: P2pConfig) -> Result<Self, P2pError> {
        let keypair = keypair_from_seed(&cfg.seed)?;
        let peer_id = keypair.public().to_peer_id();
        let mut swarm = build_swarm(&cfg, keypair)?;
        let control = swarm.behaviour().stream.new_control();
        for addr in &cfg.external {
            swarm.add_external_address(addr.clone());
        }
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (cmd, rx) = mpsc::channel(64);
        let handle = P2pHandle { peer_id, cmd, shared: shared.clone(), control };
        let task = tokio::spawn(run(swarm, rx, shared));
        for addr in &cfg.listen {
            handle.listen(addr.clone()).await?;
        }
        for addr in &cfg.bootstrap {
            // Un pair d'amorçage injoignable n'empêche pas le démarrage : le maillage se reforme plus tard.
            let _ = handle.dial(addr.clone()).await;
        }
        Ok(Self { handle, task })
    }

    /// Arrête le nœud.
    pub async fn shutdown(self) {
        let _ = self.handle.cmd.send(Command::Shutdown).await;
        let _ = self.task.await;
    }
}

impl P2pHandle {
    /// `PeerID` du nœud (celui de la clé IPFS de la station).
    pub fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    /// Contrôle des flux applicatifs (`accept` / `open_stream`).
    pub fn control(&self) -> libp2p_stream::Control {
        self.control.clone()
    }

    /// Écoute sur `addr` ; rend l'adresse effectivement ouverte (port 0 résolu).
    pub async fn listen(&self, addr: Multiaddr) -> Result<Multiaddr, P2pError> {
        let (tx, rx) = oneshot::channel();
        self.cmd.send(Command::Listen(addr, tx)).await.map_err(|_| P2pError::Closed)?;
        tokio::time::timeout(Duration::from_secs(10), rx).await.map_err(|_| P2pError::Timeout)?.map_err(|_| P2pError::Closed)?
    }

    /// Joint un pair (`/ip4/…/tcp/…/p2p/<PeerID>`, ou une adresse de circuit relais) et attend la connexion.
    pub async fn dial(&self, addr: Multiaddr) -> Result<PeerId, P2pError> {
        let (tx, rx) = oneshot::channel();
        self.cmd.send(Command::Dial(addr, tx)).await.map_err(|_| P2pError::Closed)?;
        tokio::time::timeout(Duration::from_secs(15), rx).await.map_err(|_| P2pError::Timeout)?.map_err(|_| P2pError::Closed)?
    }

    /// Réserve une place de relais chez `relay` (`/ip4/…/tcp/…/p2p/<relais>`) : la station devient joignable
    /// derrière sa box à l'adresse de circuit retournée (`…/p2p/<relais>/p2p-circuit`).
    pub async fn listen_via_relay(&self, relay: Multiaddr) -> Result<Multiaddr, P2pError> {
        self.dial(relay.clone()).await?;
        self.listen(relay.with(Protocol::P2pCircuit)).await
    }

    /// Annonce une adresse publique.
    pub async fn add_external_address(&self, addr: Multiaddr) {
        let _ = self.cmd.send(Command::AddExternal(addr)).await;
    }

    /// Adresses d'écoute actuelles.
    pub fn listen_addrs(&self) -> Vec<Multiaddr> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner()).listen_addrs.iter().map(|(_, a)| a.clone()).collect()
    }

    /// Relais chez qui la station tient une réservation active (adresse d'écoute `…/p2p/<relais>/p2p-circuit`).
    pub fn reserved_relays(&self) -> Vec<PeerId> {
        let mut v: Vec<PeerId> = self.listen_addrs().iter().filter_map(relay_of_circuit).collect();
        v.sort();
        v.dedup();
        v
    }

    /// Pairs actuellement connectés.
    pub fn connected_peers(&self) -> Vec<PeerId> {
        let mut v: Vec<PeerId> = self.shared.lock().unwrap_or_else(|e| e.into_inner()).connected.keys().copied().collect();
        v.sort();
        v
    }
}

/// Relais d'une adresse de circuit : le `/p2p/<relais>` qui précède `/p2p-circuit`.
pub(crate) fn relay_of_circuit(addr: &Multiaddr) -> Option<PeerId> {
    let mut last = None;
    for p in addr {
        match p {
            Protocol::P2p(id) => last = Some(id),
            Protocol::P2pCircuit => return last,
            _ => {}
        }
    }
    None
}

async fn run(mut swarm: Swarm<Behaviour>, mut rx: mpsc::Receiver<Command>, shared: Arc<Mutex<Shared>>) {
    let mut pending_listen: HashMap<libp2p::core::transport::ListenerId, oneshot::Sender<Result<Multiaddr, P2pError>>> = HashMap::new();
    let mut pending_dial: HashMap<ConnectionId, oneshot::Sender<Result<PeerId, P2pError>>> = HashMap::new();
    let mut circuit_listeners: HashSet<libp2p::core::transport::ListenerId> = HashSet::new();
    let mut lan = LanPeers::default();
    let mut redial = tokio::time::interval_at(tokio::time::Instant::now() + LAN_REDIAL, LAN_REDIAL);
    redial.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = redial.tick() => {
                for (peer, addrs) in lan.to_redial(|p| swarm.is_connected(p)) {
                    let _ = swarm.dial(DialOpts::peer_id(peer).addresses(addrs).build());
                }
            }
            cmd = rx.recv() => match cmd {
                None | Some(Command::Shutdown) => return,
                Some(Command::Listen(addr, reply)) => {
                    let is_circuit = addr.iter().any(|p| matches!(p, Protocol::P2pCircuit));
                    match swarm.listen_on(addr) {
                        Ok(id) => {
                            if is_circuit {
                                circuit_listeners.insert(id);
                            }
                            pending_listen.insert(id, reply);
                        }
                        Err(e) => { let _ = reply.send(Err(P2pError::Listen(e.to_string()))); }
                    }
                }
                Some(Command::Dial(addr, reply)) => {
                    let opts = DialOpts::unknown_peer_id().address(addr).build();
                    let id = opts.connection_id();
                    match swarm.dial(opts) {
                        Ok(()) => { pending_dial.insert(id, reply); }
                        Err(e) => { let _ = reply.send(Err(P2pError::Dial(e.to_string()))); }
                    }
                }
                Some(Command::AddExternal(addr)) => { swarm.add_external_address(addr); }
            },
            event = swarm.select_next_some() => match event {
                SwarmEvent::NewListenAddr { listener_id, address } => {
                    shared.lock().unwrap_or_else(|e| e.into_inner()).listen_addrs.push((listener_id, address.clone()));
                    if let Some(reply) = pending_listen.remove(&listener_id) {
                        let _ = reply.send(Ok(address));
                    }
                }
                SwarmEvent::ExpiredListenAddr { listener_id, address } => {
                    shared.lock().unwrap_or_else(|e| e.into_inner()).listen_addrs.retain(|(l, a)| !(*l == listener_id && *a == address));
                }
                SwarmEvent::ListenerClosed { listener_id, reason, .. } => {
                    shared.lock().unwrap_or_else(|e| e.into_inner()).listen_addrs.retain(|(l, _)| *l != listener_id);
                    if let Some(reply) = pending_listen.remove(&listener_id) {
                        let _ = reply.send(Err(P2pError::Listen(format!("{reason:?}"))));
                    }
                    circuit_listeners.remove(&listener_id);
                }
                SwarmEvent::ConnectionEstablished { peer_id, connection_id, .. } => {
                    *shared.lock().unwrap_or_else(|e| e.into_inner()).connected.entry(peer_id).or_default() += 1;
                    if let Some(reply) = pending_dial.remove(&connection_id) {
                        let _ = reply.send(Ok(peer_id));
                    }
                }
                SwarmEvent::ConnectionClosed { peer_id, num_established, .. } => {
                    if num_established == 0 {
                        shared.lock().unwrap_or_else(|e| e.into_inner()).connected.remove(&peer_id);
                    }
                }
                // Station du réseau local : jointe dès qu'elle est vue (une autre constellation refuse la poignée de main).
                SwarmEvent::Behaviour(BehaviourEvent::Mdns(mdns::Event::Discovered(found))) => {
                    let found = mdns_dials(found);
                    lan.discovered(&found);
                    for (peer, addrs) in found {
                        if !swarm.is_connected(&peer) {
                            let _ = swarm.dial(DialOpts::peer_id(peer).addresses(addrs).build());
                        }
                    }
                }
                SwarmEvent::Behaviour(BehaviourEvent::Mdns(mdns::Event::Expired(gone))) => lan.expired(gone),
                SwarmEvent::OutgoingConnectionError { connection_id, error, .. } => {
                    if let Some(reply) = pending_dial.remove(&connection_id) {
                        let _ = reply.send(Err(P2pError::Dial(error.to_string())));
                    }
                }
                _ => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_station_found_by_mdns_is_dialed_once_with_every_address_it_announced() {
        let (a, b) = (PeerId::random(), PeerId::random());
        let addr = |s: &str| s.parse::<Multiaddr>().unwrap();
        // Comme dans le laboratoire : l'adresse NAT commune à toutes les VM vient en premier, celle du LAN ensuite.
        let found = vec![
            (a, addr("/ip4/10.0.2.15/tcp/4101")),
            (a, addr("/ip4/10.77.0.15/tcp/4101")),
            (b, addr("/ip4/172.17.0.1/tcp/4101")),
            (a, addr("/ip4/10.77.0.15/tcp/4101")),
            (b, addr("/ip4/192.168.1.20/tcp/4101")),
        ];
        let plan = mdns_dials(found);
        assert_eq!(plan.len(), 2, "une composition par pair");
        assert_eq!(plan[0], (a, vec![addr("/ip4/10.0.2.15/tcp/4101"), addr("/ip4/10.77.0.15/tcp/4101")]), "toutes ses adresses, sans doublon");
        assert_eq!(plan[1].1.len(), 2, "l'adresse de docker0 ne masque plus celle du réseau local");
    }

    #[test]
    fn a_lan_station_that_was_missed_or_dropped_is_dialed_again_until_its_announces_expire() {
        let (a, b) = (PeerId::random(), PeerId::random());
        let addr = |s: &str| s.parse::<Multiaddr>().unwrap();
        let mut lan = LanPeers::default();
        lan.discovered(&[(a, vec![addr("/ip4/10.77.0.15/tcp/4101")]), (b, vec![addr("/ip4/10.77.0.16/tcp/4101")])]);
        lan.discovered(&[(a, vec![addr("/ip4/10.77.0.15/tcp/4101"), addr("/ip4/10.0.2.15/tcp/4101")])]);
        // b est jointe ; a ne l'est pas (composition ratée au démarrage, ou a redémarré) : seule a est recomposée.
        let again = lan.to_redial(|p| *p == b);
        assert_eq!(again, vec![(a, vec![addr("/ip4/10.77.0.15/tcp/4101"), addr("/ip4/10.0.2.15/tcp/4101")])]);
        // Ses annonces expirent l'une après l'autre : elle est oubliée avec la dernière.
        lan.expired([(a, addr("/ip4/10.0.2.15/tcp/4101"))]);
        assert_eq!(lan.to_redial(|_| false).len(), 2);
        lan.expired([(a, addr("/ip4/10.77.0.15/tcp/4101"))]);
        assert_eq!(lan.to_redial(|_| false), vec![(b, vec![addr("/ip4/10.77.0.16/tcp/4101")])]);
    }
}
