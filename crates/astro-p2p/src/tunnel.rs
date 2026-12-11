//! Tunnels TCP « DRAGON » à travers le maillage : `/x/<service>-<PeerID>`.
//!
//! Remplace `DRAGON_p2p_ssh.sh` : une station **expose** un service local (relai Nostr, SSH, Brain GPU…) sous un nom ;
//! une autre le **joint** depuis un port local, sans qu'aucun port ne soit ouvert sur la box de l'hôte.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::StreamExt;
use libp2p::{PeerId, StreamProtocol};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::compat::FuturesAsyncReadCompatExt;
use tokio_util::sync::CancellationToken;

use crate::{P2pError, P2pHandle};

/// Nom de protocole d'un service : `/x/<service>-<PeerID de l'hôte>`.
///
/// `service` : 1 à 32 caractères parmi `a-z 0-9 . _ -`.
pub fn protocol_name(service: &str, host: &PeerId) -> Result<StreamProtocol, P2pError> {
    let valid = !service.is_empty() && service.len() <= 32 && service.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        return Err(P2pError::Stream(format!("nom de service invalide : {service:?}")));
    }
    StreamProtocol::try_from_owned(format!("/x/{service}-{host}")).map_err(|e| P2pError::Stream(e.to_string()))
}

/// Réponse (asynchrone) d'une [`StreamGate`].
pub type GateFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

/// Décide, pour chaque flux entrant, s'il est ouvert. Sert aux services « lourds » (GPU, LLM) réservés à qui
/// y est autorisé : la décision dépend de l'instant présent, elle est donc prise **à chaque flux**, pas à l'exposition.
/// Un refus (ou une garde trop lente) referme le flux sans rien envoyer.
pub trait StreamGate: Send + Sync + 'static {
    /// Le pair `peer` peut-il ouvrir un flux vers `service` maintenant ?
    fn allow(&self, peer: PeerId, service: &str) -> GateFuture;

    /// Le flux déjà ouvert peut-il continuer ? Appelé périodiquement par le watchdog de session (par défaut : même
    /// décision qu'à l'ouverture). Une garde peut l'implémenter plus discrètement (pas de journal à chaque passage).
    fn still_allowed(&self, peer: PeerId, service: &str) -> GateFuture {
        self.allow(peer, service)
    }
}

/// Période par défaut du watchdog de session.
pub const DEFAULT_WATCH_EVERY: Duration = Duration::from_secs(60);

/// Temps accordé à une garde pour répondre ; au-delà, le flux est refusé (on ferme, on n'ouvre jamais par défaut).
const GATE_TIMEOUT: Duration = Duration::from_secs(5);

/// Carnet des pairs d'un service exposé : adresse locale de chaque connexion que le tunnel ouvre vers la cible → pair distant.
/// Le service (qui voit cette adresse comme celle de son client) sait ainsi **qui** l'appelle, sans pouvoir être trompé par un
/// en-tête déclaré. Une entrée vit le temps de la connexion.
pub type PeerBook = Arc<std::sync::Mutex<HashMap<std::net::SocketAddr, PeerId>>>;

/// Contrôle d'accès et limites d'un service exposé.
#[derive(Clone)]
pub struct ExposeOpts {
    /// Pairs autorisés ; `None` = tout membre du réseau privé.
    pub allow: Option<HashSet<PeerId>>,
    /// Tunnels simultanés au plus.
    pub max_streams: usize,
    /// Garde consultée pour chaque flux (politique de tunnels) ; `None` = pas de contrôle supplémentaire.
    pub gate: Option<Arc<dyn StreamGate>>,
    /// Période du watchdog : la garde est reconsultée pour chaque flux ouvert, et le flux est **coupé** dès qu'elle
    /// refuse (autorisation retirée en cours de session). 60 s par défaut ; ignoré sans garde.
    pub watch_every: Duration,
    /// Carnet des pairs à tenir pour ce service (`None` : le service ne sait pas qui l'appelle).
    pub peers: Option<PeerBook>,
    /// Délai d'inactivité : une liaison où le pair distant n'envoie **aucun octet** pendant ce délai est coupée (un pair muet
    /// ne garde pas une place indéfiniment ; ce que la cible lui envoie — un ping du relai, par exemple — ne compte pas : un
    /// client vivant y répond). `None` : pas de délai (session SSH qu'on laisse ouverte).
    pub idle_timeout: Option<Duration>,
    /// Réveil du watchdog : chaque notification fait reconsulter la garde **tout de suite** pour chaque flux ouvert
    /// (réglage changé, accès retiré) au lieu d'attendre `watch_every`.
    pub wake: Option<Arc<Notify>>,
}

impl std::fmt::Debug for ExposeOpts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExposeOpts").field("allow", &self.allow).field("max_streams", &self.max_streams).field("gate", &self.gate.is_some()).field("watch_every", &self.watch_every).field("idle_timeout", &self.idle_timeout).finish()
    }
}

impl Default for ExposeOpts {
    fn default() -> Self {
        Self { allow: None, max_streams: 64, gate: None, watch_every: DEFAULT_WATCH_EVERY, peers: None, idle_timeout: None, wake: None }
    }
}

/// Service exposé ; s'arrête à la destruction, **avec ses liaisons ouvertes** : retirer ou remplacer un service ne laisse
/// survivre aucune ancienne session.
pub struct Exposed {
    /// Protocole annoncé.
    pub protocol: String,
    task: JoinHandle<()>,
    stop: CancellationToken,
}

impl Drop for Exposed {
    fn drop(&mut self) {
        self.stop.cancel();
        self.task.abort();
    }
}

/// Horloge d'activité d'une liaison : millisecondes écoulées depuis `start` au dernier octet reçu du pair.
#[derive(Clone)]
struct Activity {
    start: tokio::time::Instant,
    last: Arc<AtomicU64>,
}

impl Activity {
    fn new() -> Self {
        Self { start: tokio::time::Instant::now(), last: Arc::default() }
    }

    fn touch(&self) {
        let ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last.store(ms, Ordering::Relaxed);
    }

    /// Instant du dernier octet.
    fn last(&self) -> tokio::time::Instant {
        self.start + Duration::from_millis(self.last.load(Ordering::Relaxed))
    }
}

/// Flux qui note l'heure de chaque octet lu (délai d'inactivité de [`ExposeOpts::idle_timeout`]).
struct Touched<S> {
    inner: S,
    seen: Activity,
}

impl<S: AsyncRead + Unpin> AsyncRead for Touched<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        if matches!(r, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            self.seen.touch();
        }
        r
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Touched<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Attend que la liaison soit restée muette `idle` d'affilée (jamais si `idle` est `None`).
async fn idle_out(seen: &Activity, idle: Option<Duration>) {
    let Some(idle) = idle else { return std::future::pending().await };
    loop {
        let deadline = seen.last() + idle;
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep_until(deadline).await;
    }
}

/// Attend une notification de `wake` (jamais sans réveil).
async fn woken(wake: Option<&Notify>) {
    match wake {
        Some(w) => w.notified().await,
        None => std::future::pending().await,
    }
}

/// Emplacement occupé par un pair : libéré à la destruction (partagé avec le serveur de blobs).
pub(crate) struct PeerSlot {
    map: Arc<Mutex<HashMap<PeerId, usize>>>,
    peer: PeerId,
}

impl PeerSlot {
    pub(crate) fn take(map: &Arc<Mutex<HashMap<PeerId, usize>>>, peer: PeerId, cap: usize) -> Option<Self> {
        let mut m = map.lock().unwrap_or_else(PoisonError::into_inner);
        let n = m.entry(peer).or_default();
        if *n >= cap {
            return None;
        }
        *n += 1;
        Some(Self { map: map.clone(), peer })
    }
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        let mut m = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = m.get_mut(&self.peer) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.peer);
            }
        }
    }
}

/// Expose `target` (`127.0.0.1:22`, `127.0.0.1:7777`…) sous le nom `service`.
pub fn expose(handle: &P2pHandle, service: &str, target: String, opts: ExposeOpts) -> Result<Exposed, P2pError> {
    let protocol = protocol_name(service, &handle.peer_id())?;
    let mut incoming = handle.control().accept(protocol.clone()).map_err(|e| P2pError::Stream(e.to_string()))?;
    let limit = Arc::new(Semaphore::new(opts.max_streams.max(1)));
    let per_peer: Arc<Mutex<HashMap<PeerId, usize>>> = Arc::default();
    let per_peer_cap = (opts.max_streams / 4).max(4).min(opts.max_streams.max(1));
    let (gate, service, watch_every, book) = (opts.gate.clone(), service.to_owned(), opts.watch_every.max(Duration::from_millis(10)), opts.peers.clone());
    let (idle, wake) = (opts.idle_timeout.map(|d| d.max(Duration::from_millis(10))), opts.wake.clone());
    let stop = CancellationToken::new();
    let stop_all = stop.clone();
    let task = tokio::spawn(async move {
        while let Some((peer, stream)) = incoming.next().await {
            if opts.allow.as_ref().is_some_and(|a| !a.contains(&peer)) {
                continue; // pair non autorisé : le flux est refermé
            }
            // Un même pair ne peut pas occuper tous les emplacements (même refusé par la garde, il en tient un
            // jusqu'à 5 s) : au plus le quart du total (4 au minimum), pour que les autres pairs passent toujours.
            let Some(_slot) = PeerSlot::take(&per_peer, peer, per_peer_cap) else { continue };
            let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
            let (target, gate, service, book, wake, stop) = (target.clone(), gate.clone(), service.clone(), book.clone(), wake.clone(), stop_all.child_token());
            tokio::spawn(async move {
                let (_permit, _slot) = (permit, _slot);
                if let Some(gate) = &gate {
                    // Garde injoignable ou trop lente = refus.
                    if !tokio::time::timeout(GATE_TIMEOUT, gate.allow(peer, &service)).await.unwrap_or(false) {
                        return;
                    }
                }
                // Une cible qui ne répond pas ne retient pas la place indéfiniment.
                if let Ok(Ok(tcp)) = tokio::time::timeout(GATE_TIMEOUT, TcpStream::connect(&target)).await {
                    let me = tcp.local_addr().ok();
                    if let (Some(b), Some(a)) = (&book, me) {
                        b.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(a, peer);
                    }
                    let seen = Activity::new();
                    let mut tunnel = Touched { inner: stream.compat(), seen: seen.clone() };
                    let mut tcp = tcp;
                    let relay = copy_bidirectional(&mut tunnel, &mut tcp);
                    tokio::pin!(relay);
                    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + watch_every, watch_every);
                    loop {
                        tokio::select! {
                            _ = &mut relay => break,
                            () = stop.cancelled() => break,
                            () = idle_out(&seen, idle) => break,
                            () = woken(wake.as_deref()) => {
                                if let Some(g) = &gate {
                                    if !tokio::time::timeout(GATE_TIMEOUT, g.still_allowed(peer, &service)).await.unwrap_or(false) {
                                        break;
                                    }
                                }
                            }
                            _ = tick.tick() => {
                                // Watchdog : l'autorisation peut être retirée en cours de session. Refus, erreur ou lenteur de la
                                // garde coupent la liaison (les deux côtés sont refermés en quittant la boucle).
                                if let Some(g) = &gate {
                                    if !tokio::time::timeout(GATE_TIMEOUT, g.still_allowed(peer, &service)).await.unwrap_or(false) {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if let (Some(b), Some(a)) = (&book, me) {
                        b.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&a);
                    }
                }
            });
        }
    });
    Ok(Exposed { protocol: protocol.to_string(), task, stop })
}

/// Connexions simultanées au plus par accès local ([`forward`]) : au-delà, une nouvelle connexion est refermée aussitôt.
pub const FORWARD_MAX_CONNS: usize = 64;
/// Temps accordé à l'ouverture du flux vers la station amie ; au-delà, la connexion locale est refermée.
pub const FORWARD_OPEN_TIMEOUT: Duration = Duration::from_secs(20);

/// Tunnel entrant : un port local relié à un service d'un autre pair. Le détruire ferme l'écoute **et** coupe les connexions
/// déjà ouvertes : fermer un accès (ou son échéance) ne laisse rien passer après.
pub struct Forward {
    /// Adresse locale d'écoute.
    pub local_addr: SocketAddr,
    task: JoinHandle<()>,
    stop: CancellationToken,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.stop.cancel();
        self.task.abort();
    }
}

/// Écoute sur `bind` et relie chaque connexion au service `service` de `peer` ([`FORWARD_MAX_CONNS`] connexions au plus,
/// ouverture du flux bornée par [`FORWARD_OPEN_TIMEOUT`]).
pub async fn forward(handle: &P2pHandle, bind: SocketAddr, peer: PeerId, service: &str) -> Result<Forward, P2pError> {
    let protocol = protocol_name(service, &peer)?;
    let listener = TcpListener::bind(bind).await?;
    let local_addr = listener.local_addr()?;
    let control = handle.control();
    let stop = CancellationToken::new();
    let stop_all = stop.clone();
    let limit = Arc::new(Semaphore::new(FORWARD_MAX_CONNS));
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = listener.accept().await else { return };
            let Ok(permit) = limit.clone().try_acquire_owned() else { continue }; // trop de connexions : refermée
            let (mut control, protocol, stop) = (control.clone(), protocol.clone(), stop_all.child_token());
            tokio::spawn(async move {
                let _permit = permit;
                let open = tokio::select! {
                    r = tokio::time::timeout(FORWARD_OPEN_TIMEOUT, control.open_stream(peer, protocol)) => r,
                    () = stop.cancelled() => return,
                };
                if let Ok(Ok(stream)) = open {
                    let mut tunnel = stream.compat();
                    tokio::select! {
                        _ = copy_bidirectional(&mut tcp, &mut tunnel) => {}
                        () = stop.cancelled() => {}
                    }
                }
            });
        }
    });
    Ok(Forward { local_addr, task, stop })
}
