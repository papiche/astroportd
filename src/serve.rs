//! `astroportd serve` : le démon complet — relai Nostr, WebDAV uCloud, FaceCloud, reverse proxy, HTTPS automatique
//! (Let's Encrypt / ZeroSSL, sans Nginx) et maillage P2P (tunnels DRAGON, échange de blobs).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use astro_bro::bus::{CommandBus, Reply};
use astro_bro::{AnyEmbedder, MemoryStore, OllamaClient};
use astro_core::ActivityBus;
use astro_crypto::{FileKeySource, KeySource};
use astro_duniter::{PoolConfig, RpcPool, SubxtConnector};
use astro_dav::{AutoBlobStore, DavConfig, DavState, FsBlobStore, KuboBlobStore, ManifestPublisher};
use astro_db::{Db, SqliteReplayStore};
use astro_facecloud::{FaceCloud, FaceConfig, HttpFaceEngine, Outbox};
use astro_p2p::blob::{P2pBlobStore, ServeOpts, serve_blobs};
use astro_p2p::tunnel::{ExposeOpts, expose, forward};
use astro_p2p::routing::Hardware;
use astro_p2p::{Multiaddr, P2pConfig, P2pNode, PeerId, parse_swarm_key};
use astro_relay::{DbCircle, Relay, RelayConfig};
use astro_sync::{Projector, RelayOutbox, WsClient};
use astro_ui::acme::{LETS_ENCRYPT, LETS_ENCRYPT_STAGING};
use astro_ui::{AcmeConfig, AcmeManager, Frontend, Gate, KvCertStore, ProxyRoute, proxy_router};
use astro_nostr_proto::{Event, pubkey_of};
use clap::Args;

use crate::identity;
use astroportd::station::{self, StationDeps, StationInfo, StationServices};
use astroportd::tunnel_policy::{PolicyGate, TunnelPolicy};
use astroportd::ui_backend::StationUi;
use astroportd::upload_worker::{Notify, UploadWorker};

mod admin;
mod face;
mod p2p;
mod tasks;
mod ui;

type Failure = Box<dyn std::error::Error>;
/// WebDAV de la station : blobs locaux, maillage P2P en repli.
type Dav = DavState<P2pBlobStore<AutoBlobStore>>;
/// Mémoire sémantique de BRO (Ollama pour les embeddings et pour les résumés).
type Memory = MemoryStore<AnyEmbedder, OllamaClient>;
/// Sauvegarde privée chez un ami.
type Backup = astroportd::private_backup::PrivateBackup<astroportd::mesh_outbox::MeshOutbox, P2pBlobStore<AutoBlobStore>>;

/// Options de `astroportd serve`.
#[derive(Args)]
pub struct ServeArgs {
    /// Base `uplanet.db`.
    #[arg(long)]
    db: PathBuf,
    /// Dossier des blobs chiffrés (repli local d'IPFS).
    #[arg(long)]
    blobs: PathBuf,
    /// Bases `uplanet.db` des **autres** astroportd (plans ORIGIN / ZEN*) qui partagent ce même dossier `--blobs` : un blob
    /// qu'elles référencent n'est jamais supprimé d'ici. Répétable, ou séparées par `:`.
    #[arg(long = "pool-peer", value_delimiter = ':')]
    pool_peers: Vec<PathBuf>,
    /// Dossier des comptes (`<email>/.secret.nostr`) ; défaut : `<game-dir>/nostr`.
    #[arg(long)]
    secrets: Option<PathBuf>,
    /// Dossier `~/.zen/game` des identités locales (défaut : `$ASTRO_GAME_DIR`, sinon `$HOME/.zen/game`).
    #[arg(long)]
    game_dir: Option<PathBuf>,
    /// Domaine de la station, rempli depuis `station.conf` (`domain`) : active HTTPS automatique. Jamais une option.
    #[arg(skip)]
    domains: Vec<String>,
    /// Domaine servi par un reverse proxy (`domain` de station.conf avec `web = proxy`) : la station ne demande pas de
    /// certificat, mais se présente sous `https://<domaine>` (balise 30850, liens, NIP-98, relai annoncé), lit l'IP des
    /// visiteurs dans `X-Forwarded-For` et sert la visio (STUN) en UDP. Rempli depuis `station.conf`, jamais une option.
    #[arg(skip)]
    public_domain: Option<String>,
    /// Email du compte Let's Encrypt (`acme_email` de station.conf). Distinct du compte admin de la station (`captain_email`).
    #[arg(skip)]
    acme_email: Option<String>,
    /// Utiliser l'annuaire de test de Let's Encrypt (certificats non reconnus, quotas larges).
    #[arg(long)]
    acme_staging: bool,
    /// Écoute HTTP, dérivée de station.conf : `127.0.0.1:8090` en local, `0.0.0.0:8090` derrière un reverse proxy. Jamais une option.
    #[arg(skip)]
    http_listen: Option<SocketAddr>,
    /// Écoute HTTPS (quand station.conf donne un domaine sans reverse proxy).
    #[arg(long, default_value = "0.0.0.0:443")]
    https_listen: SocketAddr,
    /// Visio : écoute STUN (UDP) pour que deux navigateurs derrière leur box s'appellent en direct. Défaut : le même port que
    /// l'interface (`--https-listen` avec un domaine, sinon `--http-listen`) : une seule ouverture de port sur la box.
    #[arg(long)]
    stun_listen: Option<SocketAddr>,
    /// Visio : pas de serveur STUN sur cette station (ni de relais d'appel).
    #[arg(long, conflicts_with = "stun_listen")]
    no_stun: bool,
    /// Aucun relai public (relais ORIGIN, relai commun de la coopérative) : seulement le relai local et les `--relay`.
    /// Pour un laboratoire ou un essai qui ne doit rien publier sur le réseau réel.
    #[arg(long)]
    no_public_relays: bool,
    /// Visio : STUN seulement, sans relais d'appel (TURN). Sans relais, un appel entre deux réseaux très fermés échoue.
    #[arg(long)]
    no_turn: bool,
    /// Visio : serveur STUN ou TURN supplémentaire donné aux navigateurs (`stun:hôte:port`, ou `turn:hôte:port|utilisateur|secret`
    /// s'il demande des identifiants), répétable.
    #[arg(long = "ice-server")]
    ice_servers: Vec<String>,
    /// Reverse proxy : `/préfixe=http://hôte:port` (répétable). Authentification de la station exigée.
    #[arg(long = "proxy")]
    proxies: Vec<String>,
    /// Même chose sans authentification (service déjà public uniquement).
    #[arg(long = "proxy-open")]
    open_proxies: Vec<String>,
    /// API RPC d'IPFS Kubo ; sans elle les blobs restent sur disque.
    #[arg(long)]
    kubo: Option<String>,
    /// Passerelle de compatibilité `GET /ipfs/<cid>` pour les clients historiques (zelkova, coracle) : lecture seule des
    /// blobs chiffrés d'un lien de partage actif. Désactivée par défaut.
    #[arg(long)]
    ipfs_gateway: bool,
    /// URL du moteur d'inférence faciale (Brain GPU) : active FaceCloud.
    #[arg(long, conflicts_with = "face_models")]
    face_engine: Option<String>,
    /// Dossier des modèles ONNX d'InsightFace (`det_10g.onnx` et `w600k_r50.onnx`) : active FaceCloud avec une
    /// inférence **locale** (binaire compilé avec `--features onnx`, bibliothèque `libonnxruntime` via `ORT_DYLIB_PATH`).
    #[arg(long)]
    face_models: Option<PathBuf>,
    /// Cerveau partagé (service P2P `ai-index`) : `friends` l'ouvre par défaut aux Capitaines amis (profil « Cerveau de la
    /// constellation », confirmé à l'installation) ; `off` (défaut) le laisse fermé. Le réglage de l'interface l'emporte.
    #[arg(long, default_value = "off", value_parser = ["off", "friends"])]
    ai_index: String,
    /// Dossier des modèles de la recherche multimédia (`astroportd models add`) ; défaut : `models/` à côté de la base.
    #[arg(long)]
    index_models: Option<PathBuf>,
    /// Fils de calcul de la recherche multimédia (0 = au choix d'ONNX Runtime).
    #[arg(long, default_value_t = 0)]
    index_threads: usize,
    /// Coupe la recherche multimédia : ni lecture des documents (OCR), ni service `ai-index` pour les amis.
    #[arg(long)]
    no_index: bool,
    /// Fils de calcul par modèle pour l'inférence locale (0 = au choix d'ONNX Runtime).
    #[arg(long, default_value_t = 0)]
    face_threads: usize,
    /// Relais où publier les partages FaceCloud (répétable).
    #[arg(long = "relay")]
    relays: Vec<String>,
    /// Fichier `swarm.key` du réseau privé P2P.
    #[arg(long)]
    swarm_key: Option<PathBuf>,
    /// PSK de transport indépendante de la racine économique --swarm-key (format swarm.key).
    #[arg(long, requires = "swarm_key", conflicts_with = "no_p2p")]
    swarm_psk: Option<PathBuf>,
    /// Écoute P2P. Par défaut le maillage est **actif** sur `/ip4/0.0.0.0/tcp/4101` (ou le premier port libre après) ; la
    /// graine vient du NODE (`secret.NODE.dunikey`). Répétable.
    #[arg(long = "p2p-listen")]
    p2p_listen: Vec<Multiaddr>,
    /// Couper le maillage P2P (ni tunnels, ni partage entre stations, ni services des Capitaines amis).
    #[arg(long)]
    no_p2p: bool,
    /// Couche économique d'une UPlanet Ẑen servie par `astroportd planes` : ni port HTTP, ni STUN/TURN ; avec `--no-p2p`, son
    /// relai passe par le nœud d'ORIGIN du même processus ([`astroportd::uplanet_mesh`]).
    #[arg(long, hide = true)]
    no_http: bool,
    /// Ne pas lancer les UPlanet Ẑen de `~/.zen/astroportd/planes.json` à côté d'ORIGIN (par défaut, `serve` les sert dans ce
    /// processus, en couches économiques : plus besoin de remplacer `serve` par `planes`).
    #[arg(long)]
    no_planes: bool,
    /// Pairs à joindre au démarrage (`…/p2p/<PeerID>`).
    #[arg(long = "p2p-bootstrap")]
    p2p_bootstrap: Vec<Multiaddr>,
    /// Adresses publiques annoncées aux pairs.
    #[arg(long = "p2p-external")]
    p2p_external: Vec<Multiaddr>,
    /// Servir de relais (circuit relay v2) aux stations derrière une box. Automatique quand la configuration coopérative
    /// (`P2P_RELAYS`) liste cette station.
    #[arg(long)]
    p2p_relay_server: bool,
    /// Ne pas chercher les stations du réseau local (mDNS).
    #[arg(long)]
    no_mdns: bool,
    /// Réserver une place de relais chez ce pair (station derrière une box).
    #[arg(long = "p2p-use-relay")]
    p2p_use_relay: Vec<Multiaddr>,
    /// Exposer un service local dans le maillage : `nom=hôte:port` (ex. `ssh=127.0.0.1:22`). Répétable.
    #[arg(long = "p2p-expose")]
    p2p_expose: Vec<String>,
    /// Service SSH offert au maillage, derrière la politique de tunnels (fermé par défaut en ẐEN, ouvert aux Capitaines amis en
    /// ORIGIN, réglable dans l'écran du Capitaine) : `hôte:port`, ou `none` pour ne pas l'offrir.
    #[arg(long = "p2p-ssh", default_value = "127.0.0.1:22")]
    p2p_ssh: String,
    /// Service ComfyUI (images) offert aux Capitaines autorisés : `hôte:port`, ou `none`.
    #[arg(long = "p2p-comfyui", default_value = "127.0.0.1:8188")]
    p2p_comfyui: String,
    /// Service Ollama (IA) offert aux Capitaines autorisés : `hôte:port`, ou `none`.
    #[arg(long = "p2p-ollama", default_value = "127.0.0.1:11434")]
    p2p_ollama: String,
    /// Dossier SSH dont `authorized_keys` suit la politique de `ssh` (défaut : `~/.ssh`).
    #[arg(long = "ssh-dir")]
    ssh_dir: Option<PathBuf>,
    /// Joindre le service d'un pair depuis un port local : `bind=PeerID/nom` (ex. `127.0.0.1:2222=12D3Koo…/ssh`).
    #[arg(long = "p2p-forward")]
    p2p_forward: Vec<String>,
    /// Délai de regroupement des publications de manifeste uCloud, en secondes.
    #[arg(long, default_value_t = 2)]
    debounce_secs: u64,
    /// API d'Ollama (`http://127.0.0.1:11434`) : active la mémoire sémantique de BRO (1024D) et le cycle RÊVE.
    #[arg(long)]
    ollama: Option<String>,
    /// Dossier des embeddings **locaux** de BRO (`bge-m3-int8.onnx` et `bge-m3-tokenizer.json`) : les vecteurs de la mémoire
    /// sont calculés dans le processus, sans Ollama (binaire compilé avec `--features onnx`). Sans option, les emplacements
    /// habituels sont essayés ; Ollama reste utilisé pour les résumés RÊVE et en l'absence des fichiers.
    #[arg(long)]
    embed_models: Option<PathBuf>,
    /// Fils de calcul des embeddings locaux (0 = au choix d'ONNX Runtime, soit tous les cœurs : sur une petite machine,
    /// laissez de la place au relai avec `astroportd init --embed-threads N`).
    #[arg(long, default_value_t = 0)]
    embed_threads: usize,
    /// Modèle d'embedding de la mémoire de BRO quand Ollama les calcule (1024 dimensions).
    #[arg(long, default_value = "bge-m3")]
    embed_model: String,
    /// Modèle de résumé du cycle RÊVE.
    #[arg(long, default_value = "llama3.2")]
    chat_model: String,
    /// Nœud RPC Duniter v2s (`wss://…`) pour les soldes ; répétable (bascule automatique). Sans lui, les nœuds sont
    /// **découverts automatiquement** (amorces, pairs, fichier réseau officiel, annonces on-chain ; sondés puis triés par latence).
    #[arg(long = "duniter-rpc")]
    duniter_rpc: Vec<String>,
    /// Ne pas joindre la Ğ1 : ni soldes, ni écoute des virements, ni découverte de nœuds (station sans ẐEN).
    #[arg(long)]
    no_duniter: bool,
    /// Indexeur squid (GraphQL, `https://…/v1/graphql`) d'un nœud Duniter v2s : sert au contrôle primal des virements reçus
    /// (un virement n'est compté en Ẑen que s'il vient de cette UPlanet). Sans lui, il est découvert automatiquement.
    #[arg(long = "squid-url")]
    squid_url: Option<String>,
    /// Ne pas transformer les réactions Nostr `+N` en virements de Ẑen (par défaut, la réaction d'un MULTIPASS hébergé ici
    /// envoie N Ẑen au MULTIPASS de l'auteur, si son portefeuille vient de cette UPlanet).
    #[arg(long)]
    no_zen_reactions: bool,
    /// Ẑen au plus par réaction `+N`.
    #[arg(long, default_value_t = 100)]
    zen_per_reaction: u64,
    /// Ẑen au plus par donateur et par jour.
    #[arg(long, default_value_t = 500)]
    zen_per_day: u64,
    /// ISLAND-1 « Ğ1 en différé » : minutes sans réponse de Duniter avant que la station ouvre seule une île (ses MULTIPASS
    /// promettent alors des Ğ1, au plus leur dernier solde connu plus leurs DU, réglées en Ğ1 au retour de la chaîne).
    /// Absent : jamais d'île automatique.
    #[arg(long)]
    island_after: Option<u64>,
    /// Désactive la synchronisation continue N¹/N² : sans elle, la station ne réplique plus les profils et événements
    /// de ses amis et de leurs amis (relais des stations de la constellation, joints par le maillage P2P).
    #[arg(long)]
    no_crawl: bool,
    /// Période de la synchronisation N¹/N², en secondes.
    #[arg(long, default_value_t = 900)]
    crawl_every: u64,
    /// Loyer hebdomadaire d'un MULTIPASS en centimes de Ẑen (jauge d'autonomie du tableau de bord).
    #[arg(long, default_value_t = 100)]
    weekly_rent: u64,
    /// Dossier des `12345.json` des pairs (défaut : `$HOME/.zen/tmp/swarm`) : alimente la vue Constellation.
    #[arg(long)]
    swarm_dir: Option<PathBuf>,
    /// Latitude de la station (distances de la vue Constellation) ; sinon celle de son NODE en base.
    #[arg(long, allow_hyphen_values = true, requires = "lon")]
    lat: Option<f64>,
    /// Longitude de la station.
    #[arg(long, allow_hyphen_values = true, requires = "lat")]
    lon: Option<f64>,
    /// Ferme l'inscription web d'un MULTIPASS (`/register`), ouverte par défaut sur ORIGIN.
    #[arg(long)]
    no_register: bool,
    /// Ouvre l'inscription web sur une UPlanet Ẑen ou Â (fermée par défaut : on s'inscrit sur ORIGIN, les comptes d'une
    /// UPlanet s'ouvrent par le Capitaine, le compte payeur ou le portefeuille offert). Sans effet sur ORIGIN.
    #[arg(long)]
    open_register: bool,
    /// Nombre maximal de MULTIPASS hébergés par cette station (0 = illimité).
    #[arg(long, default_value_t = 500)]
    max_accounts: u64,
    /// Inscriptions acceptées par adresse IP et par heure (0 = illimité).
    #[arg(long, default_value_t = 5)]
    register_per_hour: usize,
    /// Désactive l'orchestrateur de nuit (20h12 solaire : snapshot, purges, RÊVE, clôture hebdomadaire, santé 30850).
    #[arg(long)]
    no_nightly: bool,
    /// Dossier des snapshots nocturnes de `uplanet.db` (défaut : `snapshots/` à côté de la base).
    #[arg(long)]
    snapshot_dir: Option<PathBuf>,
    /// Charges hebdomadaires de la station (PAF), en centimes de Ẑen, déduites des recettes à la clôture de semaine.
    #[arg(long, default_value_t = 0)]
    weekly_costs: u64,
    /// Coupe les transactions primales (1 Ğ1 du portefeuille maître `UPLANETNAME_G1`). Par défaut, la station les envoie : aux
    /// portefeuilles coopératifs vides, au compte technique d'hébergement et au NODE (équivalent de `UPLANET.init.sh` — c'est ce
    /// qui rend une UPlanet **officielle**), puis à chaque nouveau MULTIPASS après sa première connexion.
    #[arg(long)]
    no_primal_init: bool,
    /// Période de lecture des messages privés adressés à la station (bus de commandes de BRO), en secondes.
    #[arg(long, default_value_t = 5)]
    bus_poll_secs: u64,
}

/// Moteur d'embedding de la mémoire de BRO : `bge-m3` local (ONNX Runtime) si ses fichiers sont là, sinon Ollama.
///
/// `--embed-models` **impose** le local : un dossier incomplet, une bibliothèque introuvable ou un binaire sans `onnx` est une
/// erreur. Sans l'option, des fichiers trouvés aux emplacements habituels mais inutilisables ne font pas tomber la station :
/// le problème est dit sur la sortie d'erreur et Ollama calcule les vecteurs (jamais un repli muet).
fn local_embedder(a: &ServeArgs, ollama: &Arc<OllamaClient>) -> Result<AnyEmbedder, Box<dyn std::error::Error>> {
    #[cfg(feature = "onnx")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let data = a.db.parent().map(PathBuf::from);
        let forced = a.embed_models.is_some();
        let dir = match &a.embed_models {
            Some(d) => Some(d.clone()),
            None => astro_bro::onnx::find_models(data.as_deref(), home.as_deref()),
        };
        if let Some(dir) = dir {
            let lib = astro_facecloud::onnx::check_library(std::env::var("ORT_DYLIB_PATH").ok().as_deref(), home.as_deref());
            let loaded = match (&lib.path, &lib.problem) {
                (Some(l), None) => astro_bro::onnx::OrtEmbedder::load(&dir, Some(l), a.embed_threads).map_err(|e| e.to_string()),
                (_, Some(why)) => Err(why.clone()),
                (None, None) => Err("libonnxruntime introuvable".to_owned()),
            };
            match loaded {
                Ok(engine) => {
                    println!("embeddings de BRO : bge-m3 local, ONNX Runtime ({})", dir.display());
                    return Ok(AnyEmbedder::Local(engine));
                }
                Err(e) if forced => return Err(format!("embeddings locaux ({}) : {e}", dir.display()).into()),
                Err(e) => eprintln!("embeddings locaux inutilisables ({}) : {e} — Ollama calcule les vecteurs (`astroportd embed-check` dit quoi corriger)", dir.display()),
            }
        }
    }
    #[cfg(not(feature = "onnx"))]
    if a.embed_models.is_some() {
        return Err("--embed-models demande la fonction `onnx` : cargo build --release --features onnx".into());
    }
    Ok(AnyEmbedder::Ollama(ollama.clone()))
}

/// Moteurs de la recherche multimédia dont les modèles sont installés (OCR…). Sans la fonction `onnx` : aucun (les documents
/// des membres qui l'acceptent sont lus par un Capitaine ami).
fn search_engine(a: &ServeArgs) -> astro_index::LocalIndexer {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let dir = a.index_models.clone().or_else(|| astro_index::catalog::models_dir(a.db.parent(), home.as_deref())).unwrap_or_default();
    #[cfg(feature = "onnx")]
    {
        let lib = astro_facecloud::onnx::check_library(std::env::var("ORT_DYLIB_PATH").ok().as_deref(), home.as_deref());
        let (ix, problems) = astro_index::LocalIndexer::load(&dir, lib.path.as_deref().filter(|_| lib.problem.is_none()), a.index_threads);
        for p in problems {
            eprintln!("recherche multimédia : {p} — `astroportd models list` et `doctor` disent quoi corriger");
        }
        ix
    }
    #[cfg(not(feature = "onnx"))]
    astro_index::LocalIndexer::new(&dir)
}

/// Accès aux services `ai-index` des stations amies : un `forward` local par ami, ouvert à la première demande et gardé.
fn ai_index_opener(handle: astro_p2p::P2pHandle) -> astroportd::search_index::Opener {
    let open: Arc<tokio::sync::Mutex<std::collections::HashMap<String, astro_p2p::tunnel::Forward>>> = Arc::default();
    Arc::new(move |peer: String| {
        let (handle, open) = (handle.clone(), open.clone());
        Box::pin(async move {
            let mut known = open.lock().await;
            if let Some(f) = known.get(&peer) {
                return Ok(f.local_addr);
            }
            let id: PeerId = peer.parse().map_err(|e| format!("PeerID {peer} : {e}"))?;
            let f = forward(&handle, std::net::SocketAddr::from(([127, 0, 0, 1], 0)), id, astroportd::tunnel_policy::AI_INDEX).await.map_err(|e| e.to_string())?;
            let addr = f.local_addr;
            known.insert(peer, f);
            Ok(addr)
        })
    })
}

/// Nom du plan servi par cette base et plans voisins de la station (`planes.json`, ORIGIN seul à défaut).
fn station_planes(own_db: &std::path::Path) -> (String, Vec<astroportd::person_keys::Sibling>) {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return ("origin".into(), Vec::new()) };
    let Ok((file, _)) = astroportd::plane::load(&astroportd::plane::default_path(&home), &home) else { return ("origin".into(), Vec::new()) };
    let Ok(planes) = astroportd::plane::plan(&file, &home) else { return ("origin".into(), Vec::new()) };
    let same = |a: &std::path::Path, b: &std::path::Path| a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y);
    let name = planes.iter().find(|p| same(&p.db, own_db)).map_or_else(|| "origin".to_owned(), |p| p.name.clone());
    let siblings = planes.iter().filter(|p| !same(&p.db, own_db)).map(|p| astroportd::person_keys::Sibling { name: p.name.clone(), db: p.db.clone(), game: Some(p.game.clone()), origin: p.origin }).collect();
    (name, siblings)
}

/// Domaine sous lequel la station se présente : celui de son HTTPS, sinon celui que sert son reverse proxy (`domain` de station.conf).
pub(crate) fn public_domain(a: &ServeArgs) -> Option<&String> {
    a.domains.first().or(a.public_domain.as_ref())
}

fn default_swarm_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".zen/tmp/swarm"))
}

/// Publication des événements signés de la station : relai local puis relais de la constellation ; réussi dès qu'un relai accepte.
pub(crate) struct EventPublisher {
    relay: Arc<Relay>,
    client: WsClient,
    relays: Vec<String>,
    /// Base et nom de l'UPlanet : les événements publics destinés à la carte (carnets de route des billets) sont aussi
    /// diffusés sur **chaque** relai ORIGIN configuré, pas seulement sur le premier.
    origins: Option<(Arc<Db>, String)>,
}

impl astro_bro::publisher::Publisher for EventPublisher {
    async fn publish(&self, event: Event) -> Result<(), String> {
        let (mut accepted, mut notes) = (false, Vec::new());
        let (ok, msg) = self.relay.publish_local(&event).await;
        accepted |= ok;
        if !ok {
            notes.push(format!("local : {msg}"));
        }
        for url in &self.relays {
            match self.client.publish(url, &event).await {
                Ok((true, _)) => accepted = true,
                Ok((false, why)) => notes.push(format!("{url} : {why}")),
                Err(e) => notes.push(format!("{url} : {e}")),
            }
        }
        // Carnet de route d'un billet : lu anonymement par la carte sur les relais ORIGIN. Un seul relai informé serait un point
        // de défaillance : on le diffuse sur tous (échec d'un relai toléré, signalé), en plus des relais `--relay` déjà servis.
        if event.kind == astro_nostr_proto::kind::BILLET_STEP
            && let Some((db, uplanet)) = &self.origins
        {
            for url in astroportd::coop_config::origin_relays(db, uplanet).await.iter().filter(|u| !self.relays.contains(u)) {
                match self.client.publish(url, &event).await {
                    Ok((true, _)) => accepted = true,
                    Ok((false, why)) => notes.push(format!("{url} : {why}")),
                    Err(e) => notes.push(format!("{url} : {e}")),
                }
            }
        }
        if accepted { Ok(()) } else { Err(notes.join(" ; ")) }
    }
}

/// Publication d'un événement signé par la station, sous la forme que les services attendent (`PublishFn`).
fn publish_fn(publisher: &Arc<EventPublisher>) -> astroportd::register::PublishFn {
    let publisher = publisher.clone();
    Arc::new(move |e| {
        let p = publisher.clone();
        Box::pin(async move { astro_bro::publisher::Publisher::publish(&*p, e).await })
    })
}

/// Rapatriement d'un blob depuis la station d'un ami (maillage P2P), pour le partage de fichiers et la sauvegarde privée.
fn blob_prefetch(handle: &astro_p2p::P2pHandle, local: &Arc<AutoBlobStore>) -> astroportd::share_inbox::Prefetch {
    blob_prefetch_max(handle, local, astro_p2p::blob::MAX_BLOB_BYTES, Duration::from_secs(60))
}

/// Comme [`blob_prefetch`], avec un plafond et un silence toléré (`idle`) : le pair qui annonce plus gros est refusé avant le moindre octet reçu.
fn blob_prefetch_max(handle: &astro_p2p::P2pHandle, local: &Arc<AutoBlobStore>, max_bytes: u64, timeout: Duration) -> astroportd::share_inbox::Prefetch {
    let (handle, local) = (handle.clone(), local.clone());
    Arc::new(move |cid: String, peer: String| {
        let (handle, local) = (handle.clone(), local.clone());
        Box::pin(async move {
            let peer: astro_p2p::PeerId = peer.parse().map_err(|e| format!("PeerID illisible : {e}"))?;
            astro_p2p::blob::fetch_blob(&handle, &[peer], &cid, local.as_ref(), max_bytes, timeout).await.map(|_| ()).map_err(|e| e.to_string())
        })
    })
}

/// Réponses du bus de commandes : stockées sur le relai local (le client du titulaire les y lit) et publiées sur les
/// relais `--relay`. Réussi dès que l'un des deux accepte.
struct BroReply {
    relay: Arc<Relay>,
    outbox: Option<RelayOutbox>,
}

impl Reply for BroReply {
    async fn send(&self, recipient_hex: &str, wrap: Event) -> Result<(), String> {
        let (accepted, message) = self.relay.publish_local(&wrap).await;
        let remote = match &self.outbox {
            Some(o) => Some(o.send(recipient_hex, wrap).await.map_err(|e| e.0)),
            None => None,
        };
        match (accepted, remote) {
            (true, _) | (_, Some(Ok(()))) => Ok(()),
            (false, None) => Err(message),
            (false, Some(Err(e))) => Err(format!("{message} ; {e}")),
        }
    }
}

/// Publie sur le bus d'activité les événements acceptés par le relai, regroupés par nature toutes les 2 s
/// (un lot de 500 événements ne doit pas inonder l'interface).
async fn watch_relay(mut live: tokio::sync::broadcast::Receiver<Arc<Event>>, activity: ActivityBus, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut counts: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            ev = live.recv() => match ev {
                Ok(e) => *counts.entry(e.kind).or_default() += 1,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    activity.publish("relay", "relay", format!("{n} événement(s) non comptés (relai très sollicité)"), None);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            },
            _ = tick.tick() => {
                if counts.is_empty() {
                    continue;
                }
                let transfers = counts.get(&30_852).copied().unwrap_or(0);
                let total: u64 = counts.values().sum();
                let detail = counts.iter().map(|(k, n)| format!("kind {k} ×{n}")).collect::<Vec<_>>().join(", ");
                counts.clear();
                activity.publish("relay", "relay", format!("{total} événement(s) reçu(s) : {detail}"), None);
                if transfers > 0 {
                    activity.publish("economy", "relay", format!("{transfers} virement(s) Ẑen constaté(s) dans le registre Ğ1-N²"), None);
                }
            }
            _ = stop.changed() => return,
        }
    }
}

/// Enveloppe pour relire les options de `serve` d'une UPlanet Ẑen de `planes.json`.
#[derive(clap::Parser)]
struct PlaneArgs {
    #[command(flatten)]
    serve: ServeArgs,
}

/// Nom d'ORIGIN, UPlanet Ẑen à servir à côté de lui (nom, options), stations d'amorçage qu'elles confient au nœud d'ORIGIN.
type EconomyPlanes = (String, Vec<(String, ServeArgs)>, Vec<Multiaddr>);

/// UPlanet Ẑen de `planes.json` à servir à côté de cet ORIGIN : `(nom, options)`. Rien si ce `serve` n'est pas ORIGIN, s'il est
/// déjà une couche économique, avec `--no-planes`, ou sans `planes.json`. Le troisième élément : les stations d'amorçage des
/// UPlanet (rejointes par parrainage), que le nœud d'ORIGIN joint à leur place.
fn economy_planes(a: &ServeArgs) -> Result<EconomyPlanes, Failure> {
    let origin = astroportd::init::uplanet_name_of(a.swarm_key.as_deref()).is_ok_and(|n| astroportd::init::is_origin(&n));
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Ok((String::new(), Vec::new(), Vec::new())) };
    let path = astroportd::plane::default_path(&home);
    if !origin || a.no_http || a.no_planes || !path.is_file() {
        return Ok((String::new(), Vec::new(), Vec::new()));
    }
    let (file, _) = astroportd::plane::load(&path, &home)?;
    let node_game = file.game_dir.as_deref().map_or_else(|| home.join(".zen/game"), |g| g.strip_prefix("~/").map_or_else(|| PathBuf::from(g), |r| home.join(r)));
    let (mut out, mut origin_name, mut boots) = (Vec::new(), "origin".to_owned(), Vec::new());
    for p in astroportd::plane::plan(&file, &home)? {
        if p.origin {
            // `serve` garde ses propres options pour ORIGIN : seules les stations d'amorçage confiées par les UPlanet s'y ajoutent.
            for w in p.args.windows(2).filter(|w| w[0] == "--p2p-bootstrap") {
                let addr: Multiaddr = w[1].parse().map_err(|e| format!("planes.json : adresse d'amorçage invalide « {} » : {e}", w[1]))?;
                if !a.p2p_bootstrap.contains(&addr) {
                    boots.push(addr);
                }
            }
            origin_name = p.name;
            continue;
        }
        astroportd::plane::prepare(&p, &node_game)?;
        let parsed = <PlaneArgs as clap::Parser>::try_parse_from(std::iter::once("astroportd serve".to_owned()).chain(p.args.iter().cloned())).map_err(|e| format!("plan « {} » : {e}", p.name))?;
        println!("UPlanet {} : couche économique servie par ce processus (base {})", p.name, p.db.display());
        out.push((p.name, parsed.serve));
    }
    Ok((origin_name, out, boots))
}

/// Lance le démon complet : ORIGIN, et les UPlanet Ẑen de `planes.json` dans le même processus.
pub async fn run(mut a: ServeArgs) -> Result<(), Failure> {
    astroportd::secrets_audit::protect_daemon();
    astroportd::station_domain::arm();
    let (origin_name, planes, boots) = economy_planes(&a)?;
    a.p2p_bootstrap.extend(boots);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = astroportd::station_domain::RESTART.notified() => {}
        }
        let _ = stop_tx.send(true);
    });
    let until = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stop| *stop).await;
    };
    if planes.is_empty() {
        run_until(a, until(stop_rx)).await?;
    } else {
        astroportd::plane::set_running(std::iter::once(origin_name.clone()).chain(planes.iter().map(|(n, _)| n.clone())).collect());
        let mut runs = vec![Box::pin(async { (origin_name, run_until(a, until(stop_rx.clone())).await) }) as std::pin::Pin<Box<dyn std::future::Future<Output = (String, Result<(), Failure>)>>>];
        for (name, pa) in planes {
            let rx = stop_rx.clone();
            runs.push(Box::pin(async move {
                let r = run_until(pa, until(rx)).await;
                // Dit tout de suite (journal, écran des UPlanet) : ORIGIN continue de tourner, l'erreur ne doit pas attendre son arrêt.
                if let Err(e) = &r {
                    eprintln!("plan {name} : arrêté sur erreur : {e}");
                    astroportd::plane::set_failed(&name, &e.to_string());
                }
                (name, r)
            }));
        }
        let mut failed = Vec::new();
        for (name, r) in futures_util::future::join_all(runs).await {
            if let Err(e) = r {
                if astroportd::plane::failure(&name).is_none() {
                    eprintln!("plan {name} : arrêté sur erreur : {e}");
                }
                failed.push(name);
            }
        }
        if !failed.is_empty() {
            return Err(format!("arrêté(s) sur erreur : {}", failed.join(", ")).into());
        }
    }
    if astroportd::station_domain::restart_requested() {
        // Code d'échec voulu : systemd (Restart=on-failure) relance la station avec sa nouvelle configuration.
        return Err("redémarrage demandé depuis le cockpit : systemd relance la station".into());
    }
    Ok(())
}

/// Comme [`run`], mais s'arrête quand `shutdown` se termine : plusieurs plans d'un même processus partagent un seul signal d'arrêt.
pub async fn run_until(mut a: ServeArgs, shutdown: impl std::future::Future<Output = ()>) -> Result<(), Failure> {
    // Position : sans `--lat`/`--lon` (la commande `planes` n'en a pas), celle de station.conf, du plan puis de la station.
    if a.lat.is_none() || a.lon.is_none() {
        let dir = a.db.parent().map(PathBuf::from);
        let confs = dir.iter().flat_map(|d| [d.join("station.conf"), d.parent().map(|p| p.join("station.conf")).unwrap_or_default()]).collect::<Vec<_>>();
        let find = |k: &str| confs.iter().find_map(|c| astroportd::init::read_conf(c).into_iter().find(|(key, v)| key == k && v.parse::<f64>().is_ok()).and_then(|(_, v)| v.parse::<f64>().ok()));
        if let (Some(la), Some(lo)) = (find("lat"), find("lon")) {
            (a.lat, a.lon) = (Some(la), Some(lo));
        }
    }
    // PAF de cette machine (`paf` de station.conf, en Ẑ par semaine) : la charge réglée chaque semaine est 3×PAF, sauf `--weekly-costs`.
    a.weekly_costs = astroportd::paf::weekly_costs(a.weekly_costs, &a.db.parent().map_or_else(|| PathBuf::from("station.conf"), |d| d.join("station.conf")));
    // Domaine réglé depuis le cockpit ou `init` : repris de station.conf quand la commande n'en donne pas.
    if a.domains.is_empty() {
        use astroportd::station_domain as sd;
        let conf = a.db.parent().map_or_else(|| PathBuf::from("station.conf"), |d| d.join("station.conf"));
        if let Some((domain, email)) = sd::domain_from_conf(&conf).filter(|_| a.public_domain.is_none()) {
            let ports = [80, a.https_listen.port()];
            let state = |p: u16| sd::port_state(p);
            if sd::proxy_from_conf(&conf) {
                // Le Capitaine a dit qu'un reverse proxy sert ce domaine (`web = proxy` dans station.conf).
                println!("domaine public repris de {} : {domain} (servi par un reverse proxy)", conf.display());
                a.public_domain = Some(domain);
            } else if ports.iter().all(|p| state(*p) == "busy") {
                // 80 et 443 tenus par un autre programme de cette machine : très probablement un reverse proxy (NPM…).
                println!("domaine {domain} : les ports 80 et 443 de cette machine sont tenus par un autre programme (reverse proxy ?) : la station se présente sous https://{domain}");
                a.public_domain = Some(domain);
            } else if ports.iter().all(|p| state(*p) == "free") {
                // Ports libres ici, mais le domaine peut arriver sur un reverse proxy d'une autre machine : la station le
                // demande à son propre nom avant de réclamer un certificat qu'elle n'obtiendrait jamais.
                let d = domain.clone();
                match tokio::task::spawn_blocking(move || sd::who_answers(&d)).await.unwrap_or(sd::Answer::Unknown) {
                    sd::Answer::Other(server) => {
                        println!("domaine {domain} : http://{domain}/ arrive sur un autre serveur web ({server}), pas sur cette machine : un reverse proxy d'une autre machine sert ce domaine ; la station se présente sous https://{domain}");
                        a.public_domain = Some(domain);
                    }
                    _ => {
                        println!("domaine repris de {} : {domain}", conf.display());
                        a.domains = vec![domain];
                        a.acme_email = a.acme_email.take().or(email);
                    }
                }
            } else {
                // Filet : une station qui ne peut pas ouvrir 80/443 resterait en échec au démarrage, donc injoignable. Elle
                // garde son accès local et le cockpit dit pourquoi le domaine attend.
                // Deux causes distinctes, dites chacune pour elle-même : un autre programme tient le port, ou la station n'a pas le droit de l'ouvrir.
                let busy: Vec<String> = ports.iter().filter(|p| state(**p) == "busy").map(ToString::to_string).collect();
                let forbidden: Vec<String> = ports.iter().filter(|p| state(**p) == "privileged").map(ToString::to_string).collect();
                let mut why = format!("domaine {domain} enregistré mais pas appliqué.");
                if !busy.is_empty() {
                    why += &format!(" Port(s) {} occupé(s) par un autre programme (reverse proxy ?) : indiquez dans le cockpit qu'un reverse proxy sert ce domaine.", busy.join(" et "));
                }
                if !forbidden.is_empty() {
                    why += &format!(" Port(s) {} interdit(s) à la station : sudo setcap 'cap_net_bind_service=+ep' sur le binaire, puis redémarrez.", forbidden.join(" et "));
                }
                why += " La station reste en accès local.";
                eprintln!("{why}");
                sd::set_refused(why);
            }
        }
    }
    // Sans HTTPS par la station, l'interface écoute sur le port 8090 : en local pour un essai, sur toutes les interfaces
    // derrière un reverse proxy (NPM dans Docker ou sur une autre machine doit pouvoir la joindre).
    // L'écoute ne se choisit plus sur la ligne de commande : derrière un proxy (`web = proxy`), toutes les interfaces ; sinon la boucle locale.
    if a.domains.is_empty() && a.http_listen.is_none() {
        let behind_proxy = a.db.parent().is_some_and(|d| astroportd::station_domain::proxy_from_conf(&d.join("station.conf")));
        a.http_listen = Some(if a.public_domain.is_some() || behind_proxy { astroportd::station_domain::proxy_listen() } else { astroportd::station_domain::local_listen() });
    }
    if let Some(d) = a.public_domain.take() {
        let d = astroportd::station_domain::normalize_domain(&d).map_err(|e| format!("domaine de station.conf : {e}"))?;
        a.public_domain = Some(d);
    }
    // Constellation = secret partagé de la swarm.key (ẐEN) ou 64 zéros (ORIGIN). ORIGIN se juge au secret, pas au fichier :
    // une station ORIGIN d'Astroport.ONE peut être lancée avec la swarm.key à zéros de son kubo.
    if a.no_public_relays {
        astroportd::coop_config::set_public_relays(false);
        println!("relais publics coupés (--no-public-relays) : seulement le relai local et les --relay");
    }
    let uplanet_name = astroportd::init::uplanet_name_of(a.swarm_key.as_deref())?;
    let origin = astroportd::init::is_origin(&uplanet_name);
    if origin && a.swarm_psk.is_some() {
        return Err("--swarm-psk exige une UPlanet privée".into());
    }
    // Une UPlanet Ẑen lancée par `planes` : une couche économique, sans port ni nœud à elle, sur le maillage d'ORIGIN.
    let economy = !origin && a.no_http;
    // Étanchéité des constellations : les CID d'une UPlanet privée ne sortent jamais de son essaim (même règle que `planes`).
    if !origin && a.kubo.is_some() {
        return Err("--kubo n'appartient qu'à ORIGIN : une UPlanet privée (--swarm-key) n'a jamais de Kubo (ses CID ne doivent pas sortir de son essaim)".into());
    }
    let station = identity::resolve(a.game_dir.as_deref(), true)?;
    let station_secret = station.secret.clone();
    let signer = station.signer.clone();
    let secrets_dir = a.secrets.clone().or(station.nostr_dir.clone()).ok_or("dossier des comptes introuvable : indiquer --secrets")?;
    let replay = Arc::new(SqliteReplayStore::open(&a.db)?);
    let db = Arc::new(Db::open(&a.db, 4)?);
    // Position de la station (UMAP) : déclarée par le Capitaine, à défaut `--lat`/`--lon` ; relue à chaud.
    let geo_source = astroportd::station_geo::GeoSource::new(db.clone(), a.lat.zip(a.lon));
    if let Some(found) = &station.discovered {
        db.writer().batch(astro_lifecycle::store::identity_statements(found)).await?;
    }
    let activity = ActivityBus::new();
    activity.publish("system", "astroportd", format!("station démarrée (v{})", env!("CARGO_PKG_VERSION")), None);
    // Politique des tunnels : qui ouvre quel service (SSH fermé par défaut, sauf en ORIGIN), réglée par le Capitaine.
    // Seul ORIGIN tient `authorized_keys` : une couche économique n'ouvre aucun tunnel.
    let ssh_managed = a.p2p_ssh != "none" && !economy;
    let ssh_dir = ssh_managed.then(|| a.ssh_dir.clone().or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ssh")))).flatten();
    let tunnel_policy = TunnelPolicy::load(db.clone(), origin, ssh_dir, activity.clone()).await;
    tunnel_policy.set_ai_index_default(a.ai_index == "friends");
    // Recherche multimédia : moteurs installés ici. S'il y en a, la station peut les prêter à ses amis par le service `ai-index`,
    // qui n'écoute que sur 127.0.0.1 : on n'y entre que par le tunnel, derrière la politique du Capitaine (fermé par défaut).
    let index_local = Arc::new(search_engine(&a));
    // Carnet des pairs du service ai-index : le tunnel y note quelle station se cache derrière chaque connexion, et la file
    // équitable du service s'en sert pour servir les stations amies à tour de rôle.
    let ai_book: astro_p2p::tunnel::PeerBook = Arc::default();
    if !a.no_index && !economy && !astro_index::Indexer::tasks(index_local.as_ref()).is_empty() {
        let book = ai_book.clone();
        let peer_of: astro_index::server::PeerOf = Arc::new(move |addr| book.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&addr).map(ToString::to_string));
        let (addr, _) = astro_index::server::spawn_loopback(index_local.clone(), 1, Duration::from_secs(600), Some(peer_of)).await?;
        let names: Vec<&str> = astro_index::Indexer::tasks(index_local.as_ref()).iter().map(|t| t.name()).collect();
        println!("recherche multimédia : {} en local ; service ai-index sur {addr} (accès « {:?} »)", names.join(", "), tunnel_policy.rule(astroportd::tunnel_policy::AI_INDEX).mode);
        if !a.p2p_expose.iter().any(|s| s.starts_with("ai-index=")) {
            a.p2p_expose.push(format!("{}={addr}", astroportd::tunnel_policy::AI_INDEX));
        }
    }
    let mut exposed_names: Vec<String> = a.p2p_expose.iter().filter_map(|s| s.split_once('=').map(|(n, _)| n.to_owned())).collect();
    let local = Arc::new(AutoBlobStore::new(a.kubo.as_deref().map(KuboBlobStore::new), FsBlobStore::open(&a.blobs)?).with_pool_peers(a.pool_peers.clone()));
    if !a.pool_peers.is_empty() {
        println!("bassin de blobs partagé : {} (pairs : {})", a.blobs.display(), a.pool_peers.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    }

    let node_hex = match (&station.discovered, &station.node_secret) {
        (Some(d), _) => d.node.nostr_hex.clone(),
        (None, Some(secret)) => pubkey_of(secret)?,
        (None, None) => String::new(),
    };

    // La base note sa constellation (empreinte, jamais la clé) : le pont entre plans (`bridge-copy`) y lit le sens du passage.
    astroportd::bridge::record_plane(&db, &uplanet_name).await?;
    // Stations relais publiées par la coopérative : la station s'y trouve-t-elle ? Alors elle sert de relais.
    let coop_relays = astroportd::coop_config::p2p_relays(&db, &uplanet_name).await;
    // Écoutes locales qui mènent chez un ami (`--p2p-forward`, accès à chaud) : la politique ne republie jamais un service
    // dont la cible en est une (anti-cascade).
    let local_binds = Arc::new(astroportd::forwards::LocalBinds::default());
    tunnel_policy.watch_binds(local_binds.clone());
    let (mut p2p_guards, p2p_handle, p2p_role) = p2p::start(&a, station.p2p_seed, &coop_relays, &local, &tunnel_policy, &mut exposed_names, &ai_book).await?;
    // Le nœud unique de la station : celui d'ORIGIN, que les couches économiques des UPlanet Ẑen empruntent.
    if origin {
        astroportd::uplanet_mesh::set_origin_mesh(p2p_handle.clone());
    }
    let mesh = if economy { astroportd::uplanet_mesh::origin_mesh(Duration::from_secs(90)).await } else { p2p_handle.clone() };
    if economy {
        match &mesh {
            Some(h) => println!("UPlanet Ẑen : couche économique sur le maillage d'ORIGIN ({}), relai offert sous « {} »", h.peer_id(), astroportd::uplanet_mesh::relay_service(&uplanet_name)),
            None => println!("UPlanet Ẑen : couche économique sans maillage (ORIGIN n'a pas de nœud P2P) : ses stations sœurs ne seront pas jointes"),
        }
    }
    let blobs = Arc::new(match &p2p_handle {
        Some(h) => P2pBlobStore::new(local.clone(), h.clone(), vec![]),
        None => P2pBlobStore::local_only(local.clone()),
    });

    // Services.
    let keys: Arc<dyn KeySource> = Arc::new(FileKeySource::new(&secrets_dir));
    let ui_keys = keys.clone();
    let vent_keys = keys.clone();
    let publisher = ManifestPublisher::spawn(db.clone(), blobs.clone(), keys.clone(), Duration::from_secs(a.debounce_secs));
    // Tiroir système `/_` : le coffre, le carnet et l'agenda encore à la racine y sont déplacés une fois, puis le
    // manifeste de chaque compte touché est republié (la vérité suit ; un `replay` retrouve les nouvelles places).
    match astro_dav::vfs::migrate_system_dirs(&db).await {
        Ok(owners) => {
            for owner in &owners {
                publisher.notify(owner);
            }
            if !owners.is_empty() {
                activity.publish("system", "uCloud", format!("coffre, contacts et agenda rangés dans le tiroir système « _ » ({} compte(s))", owners.len()), None);
            }
        }
        Err(e) => {
            activity.publish("system", "uCloud", format!("tiroir système « _ » : migration impossible ({e})"), None);
        }
    }
    // Copies de médiathèque d'amis déjà reçues : de `/Vidéos` et `/Musique` (fichiers personnels) vers `/Media`.
    match astro_dav::adopt::migrate_media_copies(&db).await {
        Ok(owners) => {
            for owner in &owners {
                publisher.notify(owner);
            }
            if !owners.is_empty() {
                activity.publish("system", "uCloud", format!("copies de médias d'amis rangées sous /Media ({} compte(s))", owners.len()), None);
            }
        }
        Err(e) => {
            activity.publish("system", "uCloud", format!("copies de médias : migration impossible ({e})"), None);
        }
    }
    // Photos d'articles déjà copiées dans `/Public/Blog` : reconnues pour ne compter qu'une fois dans le quota.
    if let Err(e) = astro_dav::public::backfill_twins(&db).await {
        activity.publish("system", "uCloud", format!("photos en double : reprise impossible ({e})"), None);
    }
    let circle = Arc::new(DbCircle::new());
    circle.refresh(&db).await?;
    // La clé de la coopérative est signée par cette station : ses témoins (Ğ1Billets…) doivent passer le pare-feu social.
    if let Ok((_, coop_hex)) = astroportd::coop_config::coop_keys(&uplanet_name) {
        circle.add_station_key(coop_hex);
    }
    // Le NODE signe les intentions de virement que la station publie pour ses stations sœurs (kind 30859, `g1_intents`).
    if let Some(hex) = station.node_secret.as_ref().and_then(|s| pubkey_of(s).ok()) {
        circle.add_station_key(hex);
    }
    let _refresher = circle.spawn_refresher(db.clone(), Duration::from_secs(15));
    let conf_path = a.db.parent().map_or_else(|| PathBuf::from("station.conf"), |d| d.join("station.conf"));
    let policy = astroportd::station_admin::initial_policy(&conf_path);
    // Le relai d'une couche économique est offert à tout le maillage d'ORIGIN : il ne montre plus rien hors de son cercle (profils,
    // DID, balises compris). Ses stations sœurs le lisent en s'authentifiant avec la clé de la coopérative (voir le crawl).
    let policy = if economy { policy.members_only() } else { policy };
    // Le relai d'une couche économique n'est joint que par le maillage : le défi NIP-42 doit nommer `p2p://<PeerID>` de CETTE
    // station, sans quoi une signature obtenue ailleurs se rejouerait ici.
    let relay_url = if economy { mesh.as_ref().map(|h| format!("{}{}", astro_sync::peers::P2P_SCHEME, h.peer_id())) } else { None };
    let relay = Relay::new(db.clone(), circle.clone(), RelayConfig { projection: Some(Arc::new(Projector::plan_lossy)), policy, relay_url, ..RelayConfig::default() });
    if let Some(handle) = &p2p_handle {
        p2p::offer_relay(&a, handle, &relay, &mut p2p_guards).await?;
    }
    if let (true, Some(handle)) = (economy, &mesh) {
        p2p::offer_uplanet_relay(handle, &relay, &uplanet_name, &mut p2p_guards).await?;
    }
    let mut dav_config = DavConfig::new(station_secret);
    // Seule ORIGIN héberge des fichiers : une UPlanet Ẑen (Â comprise) est une couche économique.
    if !astroportd::coop_config::hosts_files(&uplanet_name) {
        use astroportd::coop_config::{CASHBOX_MAX_FILE, CASHBOX_QUOTA};
        (dav_config.max_file_multipass, dav_config.max_file_zencard, dav_config.quota_multipass, dav_config.quota_zencard) = (CASHBOX_MAX_FILE, CASHBOX_MAX_FILE, CASHBOX_QUOTA, CASHBOX_QUOTA);
        println!("uCloud : UPlanet Ẑen : pas d'hébergement de fichiers ({} Mio par fichier, {} Mio par compte) ; les fichiers des membres vivent sur ORIGIN", CASHBOX_MAX_FILE >> 20, CASHBOX_QUOTA >> 20);
    }
    // Un fichier qui ne se déchiffre plus pendant son envoi (blob altéré ou illisible) est dit au Capitaine, jamais tu.
    let read_bus = activity.clone();
    dav_config.on_read_failure = Some(Arc::new(move |f: &astro_dav::ReadFailure| {
        let what = if f.integrity { "fichier altéré (ne se déchiffre plus)" } else { "fichier illisible sur le disque" };
        read_bus.publish_to(astro_core::Audience::Captain, "alert", "ucloud", format!("{what} : {} ({}) — {}", f.path, f.cid.chars().take(16).collect::<String>(), f.reason), None);
    }));
    // Première connexion authentifiée d'un MULTIPASS créé ici = preuve qu'il a reçu ses clés (crate::member_primo).
    let proofs = astroportd::member_primo::Proofs::new(db.clone());
    dav_config.on_login = Some(Arc::new(move |hex: &str| proofs.note(hex)));
    dav_config.ipfs_gateway = a.ipfs_gateway;
    // ORIGIN avec Kubo : `/ipfs/<cid>/<chemin>` (dossiers IPFS, sites publiés, CID `Qm…`) passe à sa passerelle, en origine opaque.
    if let Some(kubo) = local.kubo() {
        let at = kubo.gateway_address().await.unwrap_or_else(|| "http://127.0.0.1:8080".into());
        println!("ipfs : /ipfs/<cid>/<chemin> relayé à la passerelle de Kubo ({at})");
        dav_config.kubo_gateway = Some(Arc::new(astro_dav::kubo_gateway::KuboGateway::new(&at)));
    }
    // `GET /ipfs/<cid>` d'une image publique inconnue ici : rapatriée chez les pairs (8 Mo au plus, 10 s), puis inscrite si c'est une image.
    let public_fetch: Option<astro_dav::PublicFetch> = p2p_handle.clone().map(|h| {
        let (db, local) = (db.clone(), local.clone());
        Arc::new(move |cid: String| -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> {
            let (db, local, h) = (db.clone(), local.clone(), h.clone());
            Box::pin(async move {
                astro_dav::public::pull(&db, local.as_ref(), &cid, || async { astro_p2p::blob::fetch_blob(&h, &[], &cid, local.as_ref(), astro_dav::public::MAX_PUBLIC_BYTES, Duration::from_secs(10)).await.is_ok() }).await
            })
        }) as astro_dav::PublicFetch
    });
    dav_config.public_fetch = public_fetch.clone();
    if let Some(domain) = public_domain(&a) {
        dav_config.public_base_url = Some(format!("https://{domain}")); // liaison NIP-98 derrière notre propre TLS
    }
    let (stop, stop_rx) = tokio::sync::watch::channel(false);
    let stop_watch = stop_rx.clone();
    let worker;
    let on_upload;
    let share_fn: Option<astroportd::identity_links::ShareFn>;
    let contacts_cell: astroportd::identity_links::HookCell = Arc::default();
    let together_cell: astroportd::together::SharingCell = Arc::default();
    let thumbs_fn: Option<astroportd::ui_backend::ThumbFn>;
    let pending_fn: Option<astroportd::ui_backend::PendingShareFn>;
    // Client de relais commun (lecture, publication) : le maillage P2P d'abord, l'adresse publique en repli. Les enveloppes
    // d'envoi à un ami partent vers la station d'accueil de l'ami (MeshOutbox), puis vers les relais de `--relay`.
    let relay_client = {
        let mut ws = WsClient::new(Duration::from_secs(30));
        // Une couche économique lit ses stations sœurs avec la clé de la coopérative : elle seule (dérivée du secret) est dans
        // leur cercle ; la clé du NODE n'y est pas.
        let coop = if economy { astroportd::coop_config::coop_keys(&uplanet_name).ok().map(|(secret, _)| astro_sync::Signer::new(secret)) } else { None };
        if let Some(s) = coop.or_else(|| signer.clone()) {
            ws = ws.with_signer(s);
        }
        let client = astroportd::p2p_relay::P2pRelayClient::new(ws, mesh.clone());
        Arc::new(if economy { client.with_service(astroportd::uplanet_mesh::relay_service(&uplanet_name)) } else { client })
    };
    let mesh_outbox = Arc::new(astroportd::mesh_outbox::MeshOutbox::new(db.clone(), relay_client.clone(), a.relays.clone(), a.swarm_dir.clone().or_else(default_swarm_dir)));
    let sharing_keys = keys.clone();
    let media_keys = keys.clone();
    let media_share_keys = keys.clone();
    let chat_keys = keys.clone();
    let people_keys = keys.clone();
    let account_keys = keys.clone();
    let agent_keys = keys.clone();
    let agent_keys2 = keys.clone();
    let cosurf_keys = keys.clone();
    let pull_keys = keys.clone();
    let invites_keys = keys.clone();
    let wallet_keys = keys.clone();
    let room_keys = keys.clone();
    let inbox_keys = keys.clone();
    let backup_keys = keys.clone();
    let assist_keys = keys.clone();
    let captains_keys = keys.clone();
    // Sans option : si les deux modèles sont aux emplacements habituels (et le binaire compilé avec `onnx`), l'inférence locale
    // s'active toute seule ; `astroportd face-check` dit ce qui manque.
    // Moteur FaceID : une option de ligne de commande l'impose (réglage figé dans l'interface) ; sinon le choix du Capitaine
    // (enregistré) l'emporte ; sinon, si les deux modèles sont aux emplacements habituels (binaire compilé avec `onnx`),
    // l'inférence locale s'active toute seule ; `astroportd face-check` dit ce qui manque. Le Capitaine peut ensuite
    // basculer à chaud (ONNX local, Brain distant, arrêt) sans redémarrer.
    use astroportd::station_admin::FaceControl;
    let (initial_mode, locked, initial_engine) = face::initial(&a, &db).await?;
    let face_label = initial_engine.as_ref().map(|(_, l)| l.clone());
    let face_switch = Arc::new(astro_facecloud::SwitchableEngine::new(initial_engine));
    let face_control = Arc::new(FaceControl::new(db.clone(), face_switch.clone(), a.face_threads, a.db.parent().map(PathBuf::from).unwrap_or_default(), locked, initial_mode));
    {
        let face = Arc::new(FaceCloud::new(
            db.clone(),
            blobs.clone(),
            face_switch,
            mesh_outbox.clone(),
            keys,
            Some(publisher.clone()),
            FaceConfig::default(),
        ));
        // Dépôt : la fiche du carnet relue, la photo analysée, et ce qui tombe dans un dossier « Ensemble » part chez le proche.
        on_upload = Some(astroportd::together::upload_hook(db.clone(), together_cell.clone(), activity.clone(), Some(astroportd::identity_links::upload_hook(contacts_cell.clone(), Some(face.upload_hook())))));
        let for_share = face.clone();
        share_fn = Some(Arc::new(move |owner: String, friend: String| {
            let face = for_share.clone();
            Box::pin(async move {
                match face.share_backlog(&owner, &friend).await {
                    Ok((shared, skipped)) => println!("annuaire : {shared} photo(s) partagée(s) avec la personne reliée ({skipped} écartée(s) : amitié non réciproque, déjà partagé…)"),
                    Err(e) => eprintln!("annuaire : partage impossible : {e}"),
                }
            })
        }));
        let for_thumbs = face.clone();
        thumbs_fn = Some(Arc::new(move |owner: String, ids: Vec<i64>, size: u32| {
            let face = for_thumbs.clone();
            Box::pin(async move { face.face_thumbs(&owner, &ids, size).await.map(|b| (b.thumbs, b.failed)).map_err(|e| e.to_string()) })
        }));
        let for_pending = face.clone();
        pending_fn = Some(Arc::new(move |owner: String, friend: String, accept: bool| {
            let face = for_pending.clone();
            Box::pin(async move { face.resolve_pending(&owner, &friend, accept).await.map_err(|e| e.to_string()) })
        }));
        // Une couche économique n'a pas de fichiers : pas de visages à reconnaître.
        worker = (!economy).then(|| tokio::spawn(face.run_worker(Duration::from_secs(5), stop_rx)));
        if economy {
            println!("UPlanet Ẑen : ni FaceCloud, ni recherche, ni sauvegardes, ni envois, ni discussion (tout cela vit sur ORIGIN)");
        } else {
            println!("FaceCloud actif ({})", face_label.as_deref().unwrap_or("moteur arrêté : réglable par le Capitaine"));
        }
    }
    let inbox_blobs = blobs.clone();
    let backup_blobs = blobs.clone();
    let images_blobs = blobs.clone();
    let dav = Arc::new(DavState { db: db.clone(), blobs, replay, publisher: Some(publisher.clone()), config: dav_config, on_upload });
    // Lecture des documents (OCR) en tâche de fond : ici si la station a le moteur, sinon chez l'ami que chaque membre a accepté.
    if !a.no_index && !economy {
        let opener = p2p_handle.clone().map(ai_index_opener);
        astroportd::search_index::Worker::new(dav.clone(), index_local.clone(), opener, activity.clone(), Duration::from_secs(1)).spawn();
    }
    // Images publiques (avatar, bandeau) : leurs octets entament le quota du compte, comme ses fichiers.
    let public_images = {
        let quota_dav = dav.clone();
        let quota: astroportd::profile_image::QuotaFn = Arc::new(move |hex: String| {
            let dav = quota_dav.clone();
            Box::pin(async move { astro_dav::auth::lookup_by_hex(&dav.db, &hex).await.map_or(0, |a| dav.config.limits_for(&a).quota_total) })
        });
        Arc::new(astroportd::profile_image::PublicImages::new(db.clone(), images_blobs, public_fetch, Some(quota)))
    };
    // Base reconstruite (`replay --from`, restauration) : les images de profil des membres, sur le disque, sont de nouveau servies.
    {
        let (db, activity, dir) = (db.clone(), activity.clone(), a.blobs.clone());
        tokio::spawn(async move {
            let done = match FsBlobStore::open(&dir) {
                Ok(disk) => astroportd::profile_image::reclaim(&db, &disk).await,
                Err(e) => Err(e.to_string()),
            };
            match done {
                Ok(0) => {}
                Ok(n) => {
                    activity.publish("system", "astroportd", format!("{n} image(s) de profil de nouveau servie(s) en clair (base reconstruite)"), None);
                }
                Err(e) => {
                    activity.publish("system", "astroportd", format!("images de profil : réinscription impossible ({e})"), None);
                }
            }
        });
    }
    // Reprise d'un dossier d'un autre serveur WebDAV (Nextcloud…), lancée depuis l'interface (onglet « Sources » du uCloud).
    let pull = astroportd::webdav_pull::PullService::new(dav.clone(), pull_keys, Some(activity.clone()));
    // Rangement du uCloud par type (Documents, Images, Musique, Vidéos, Archives), lancé depuis l'onglet « Ranger ».
    let organize = astroportd::organize::OrganizeService::new(dav.clone(), Some(activity.clone()));
    // Annuaire : fiches vCard de /_/Contacts ↔ visages ↔ MULTIPASS (CardDAV est servi par le routeur WebDAV).
    // Recherche d'une adresse chez les stations sœurs : remplie par le crawl, lue par l'inscription et par « Relier » du carnet.
    let email_lookup: astroportd::register::EmailLookupSlot = Arc::default();
    let links = Arc::new(astroportd::identity_links::IdentityLinks::new(db.clone(), dav.clone(), share_fn, Some(activity.clone())).with_email_lookup(email_lookup.clone()));
    let _ = contacts_cell.set(links.clone());


    // BRO LifeOS : mémoire sémantique (Ollama), services de la station, bus de commandes par messages privés.
    let ollama = a.ollama.as_deref().map(|url| Arc::new(OllamaClient::new(url, &a.embed_model, &a.chat_model, Duration::from_secs(60))));
    let embedder = ollama.as_ref().map(|o| local_embedder(&a, o)).transpose()?;
    let memory = ollama.as_ref().zip(embedder).map(|(o, e)| Arc::new(MemoryStore::new(db.clone(), Arc::new(e), o.clone(), Some(activity.clone()))));
    let hardware = tokio::task::spawn_blocking(Hardware::detect).await?;
    // Nœuds Duniter : ceux donnés, sinon découverts (cache d'une heure dans la base ; échec = amorces, dit au démarrage).
    let discovered = if a.no_duniter || (!a.duniter_rpc.is_empty() && a.squid_url.is_some()) {
        None
    } else {
        let found = tokio::time::timeout(Duration::from_secs(40), astroportd::duniter_nodes::nodes(&db, Arc::new(astroportd::duniter_nodes::RealHttp::default()))).await.ok();
        match &found {
            Some(n) if n.degraded => eprintln!("Ğ1 : découverte des nœuds sans réponse : amorces utilisées sans sonde ({} RPC, {} squid)", n.rpc.len(), n.squid.len()),
            Some(n) => println!("Ğ1 : {} nœud(s) RPC et {} indexeur(s) découverts (le plus rapide : {} en {} ms)", n.rpc.len(), n.squid.len(), n.rpc.first().map_or("—", |r| r.url.as_str()), n.rpc.first().map_or(0, |r| r.latency_ms)),
            None => eprintln!("Ğ1 : découverte des nœuds trop lente (40 s) : amorces utilisées sans sonde"),
        }
        found.or_else(|| Some(astroportd::duniter_nodes::Nodes { rpc: astroportd::duniter_nodes::BOOTSTRAP_RPC.iter().map(|u| astroportd::duniter_nodes::Scored { url: (*u).to_owned(), latency_ms: 9999, height: 0 }).collect(), squid: astroportd::duniter_nodes::BOOTSTRAP_SQUID.iter().map(|u| astroportd::duniter_nodes::Scored { url: (*u).to_owned(), latency_ms: 9999, height: 0 }).collect(), degraded: true }))
    };
    let rpc_urls: Vec<String> = if !a.duniter_rpc.is_empty() { a.duniter_rpc.clone() } else { discovered.as_ref().map(astroportd::duniter_nodes::Nodes::rpc_urls).unwrap_or_default() };
    let squid_urls: Vec<String> = match &a.squid_url {
        Some(u) => vec![u.clone()],
        None => discovered.as_ref().map(astroportd::duniter_nodes::Nodes::squid_urls).unwrap_or_default(),
    };
    let chain = (!a.no_duniter && !rpc_urls.is_empty()).then(|| Arc::new(RpcPool::new(SubxtConnector, PoolConfig { urls: rpc_urls, cooldown: Duration::from_secs(60), reconnect_delay: Duration::from_secs(2) })));
    // Rapprochement comptable : tout virement signé par cette station est noté avant la signature (RAPPROCHEMENT.md).
    if let Some(c) = &chain {
        c.set_intent_log(astroportd::g1_intents::DbIntents::new(db.clone()).await);
    }
    let funds_chain = chain.clone();
    let ui_chain = chain.clone();
    let billet_chain = chain.clone();
    let zen_credit_chain = chain.clone();
    let island_chain = chain.clone();
    let vent_chain = chain.clone();
    let vent_island: astroportd::ventilation::IslandSlot = Arc::default();
    let expenses_slot: astroportd::expenses::ExpensesSlot = Arc::default();
    let peer_id = p2p_handle.as_ref().map(|h| h.peer_id().to_string()).or_else(|| station.discovered.as_ref().map(|d| d.node.peer_id.clone()));
    let services_peer = peer_id.clone();
    let info = StationInfo { node_hex: node_hex.clone(), peer_id, domain: public_domain(&a).cloned(), started: std::time::Instant::now() };
    let services = Arc::new(StationServices::new(StationDeps { db: db.clone(), info, nostr_dir: station.nostr_dir.clone(), chain, hardware, p2p: p2p_handle.clone(), weekly_rent_cents: a.weekly_rent, activity: activity.clone(), swarm_dir: a.swarm_dir.clone().or_else(default_swarm_dir), origin: a.lat.zip(a.lon), exposed: exposed_names.clone(), weekly_costs_cents: a.weekly_costs, uplanet_name: uplanet_name.to_string() }));
    println!("matériel : {}", station::hardware_text(&hardware, None));
    let mut background: Vec<tokio::task::JoinHandle<()>> = vec![tokio::spawn(watch_relay(relay.subscribe(), activity.clone(), stop_watch.clone()))];
    background.push(tokio::spawn(mesh_outbox.clone().run(stop_watch.clone())));
    {
        let (links, mut stop) = (links.clone(), stop_watch.clone());
        background.push(tokio::spawn(async move {
            loop {
                let n = links.sync_all().await;
                if n > 0 {
                    println!("annuaire : {n} carnet(s) relu(s)");
                }
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(900)) => {}
                    _ = stop.changed() => return,
                }
            }
        }));
    }
    let mut notify: Option<Notify> = None;
    if let Some(secret) = &station.node_secret {
        let mut client = WsClient::new(Duration::from_secs(30));
        if let Some(s) = signer.clone() {
            client = client.with_signer(s);
        }
        let outbox = (!a.relays.is_empty()).then(|| RelayOutbox::new(client, a.relays.clone()));
        let reply = Arc::new(BroReply { relay: relay.clone(), outbox });
        let bus = Arc::new(CommandBus::new(db.clone(), **secret, services.clone(), reply, Some(activity.clone()))?);
        println!("BRO : bus de commandes à l'écoute des messages privés de la station ({}…)", &bus.station_hex()[..8]);
        let for_notify = bus.clone();
        notify = Some(Arc::new(move |owner: String, text: String| {
            let bus = for_notify.clone();
            Box::pin(async move {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                if let Err(e) = bus.notify(&owner, &text, now).await {
                    eprintln!("BRO : message à {}… non envoyé : {e}", &owner[..8.min(owner.len())]);
                }
            })
        }));
        // Même clé de NODE qu'ORIGIN : seul ORIGIN répond aux commandes, sinon chaque message aurait plusieurs réponses.
        if !economy {
            background.push(tokio::spawn(bus.run(Duration::from_secs(a.bus_poll_secs.max(1)), stop_watch.clone())));
        }
    }
    // Les alertes du Capitaine survivent à son absence et aux redémarrages : enregistrées, puis message privé.
    background.push(tokio::spawn(Arc::new(astroportd::captain_alerts::CaptainAlerts::new(db.clone(), notify.clone())).run(activity.clone(), stop_watch.clone())));
    // Publication des événements signés (santé économique, vidéos) : relai local puis relais.
    let event_publisher = {
        let mut client = WsClient::new(Duration::from_secs(30));
        if let Some(s) = signer.clone() {
            client = client.with_signer(s);
        }
        Arc::new(EventPublisher { relay: relay.clone(), client, relays: a.relays.clone(), origins: Some((db.clone(), uplanet_name.clone())) })
    };
    let node_publisher = station.node_secret.as_ref().map(|_| event_publisher.clone());
    // ORIGIN : un secret resté dans sa configuration publique (lisible par tous) est rapatrié sur la station puis retiré.
    if astroportd::init::is_origin(&uplanet_name) {
        let (db, publisher, activity, name) = (db.clone(), event_publisher.clone(), activity.clone(), uplanet_name.clone());
        tokio::spawn(async move {
            match astroportd::coop_config::secure_origin(&db, &publisher, &name).await {
                Ok(keys) if !keys.is_empty() => {
                    activity.publish("system", "coopérative", format!("secret(s) retiré(s) de la configuration publique d'ORIGIN et gardés sur la station : {} — ils ont été lisibles par tous : révoquez-les chez leur fournisseur", keys.join(", ")), None);
                }
                Ok(_) => {}
                Err(e) => {
                    activity.publish("system", "coopérative", format!("secrets d'ORIGIN encore publiés, retrait impossible : {e}"), None);
                }
            }
        });
    }
    // Envoi de fichiers aux proches et réception de ceux qu'ils envoient depuis d'autres stations (blob rapatrié par le maillage).
    let sharing = Arc::new(astroportd::sharing::Sharing::new(db.clone(), sharing_keys, mesh_outbox.clone(), Some(publisher.clone()), services_peer.clone()));
    {
        let s = sharing.clone();
        let _ = together_cell.set(Arc::new(move |owner: String, paths: Vec<String>, to: Vec<String>| {
            let s = s.clone();
            Box::pin(async move { s.send(&owner, &paths, &to).await })
        }));
    }
    {
        let mut inbox = astroportd::share_inbox::ShareInbox::new(db.clone(), inbox_blobs, inbox_keys, Some(publisher.clone()), activity.clone(), notify.clone());
        if let Some(handle) = &p2p_handle {
            inbox = inbox.with_prefetch(blob_prefetch(handle, &local));
        }
        if !economy {
            background.push(tokio::spawn(Arc::new(inbox).run(Duration::from_secs(20), stop_watch.clone())));
        }
        println!("partage : fichiers des proches reçus par le maillage (un passage toutes les 20 s)");
    }
    // Médiathèque des amis : leurs films et morceaux, lus chez eux au nom du membre (NIP-42), copiés à la demande au clic « Lire ».
    let friends_media = {
        let outbox = mesh_outbox.clone();
        let fetch: astroportd::friends_media::FetchAs = Arc::new(move |author: String, filter, signer, local: Vec<(u64, String)>| {
            let o = outbox.clone();
            Box::pin(async move { o.sync_as(&author, &filter, &local, signer).await })
        });
        Arc::new(astroportd::friends_media::FriendsMedia::new(db.clone(), media_keys, mesh_outbox.clone(), sharing.clone(), Some(fetch)))
    };
    if !economy {
        background.push(tokio::spawn(friends_media.clone().run(Duration::from_secs(30), stop_watch.clone())));
    }
    // Réveil du crawl : un module qui demande une clé (secours d'un compte) n'attend pas le passage suivant.
    let crawl_nudge = Arc::new(tokio::sync::Notify::new());
    // Réplication à la demande : le site public y dépose les membres d'autres stations dont on lit le blog ici ; le crawler les rapatrie.
    let (site_want_tx, site_want_rx) = tokio::sync::mpsc::unbounded_channel::<(String, Option<String>)>();
    let beacon_nudge = Arc::new(tokio::sync::Notify::new());
    // Sauvegarde privée chez un ami : le proche doit accepter ; le blob part chiffré, sans sa clé.
    let backup = {
        // Station d'accueil annoncée dans le DID d'un compte rétabli ici : `<PeerID>:<NODE_HEX>` (rien si l'un des deux manque).
        let home = services_peer.as_ref().filter(|_| astro_nostr_proto::is_hex64(&node_hex)).map(|peer| format!("{peer}:{node_hex}"));
        let mut b = astroportd::private_backup::PrivateBackup::new(db.clone(), backup_keys, mesh_outbox.clone(), backup_blobs, sharing.clone(), activity.clone())
            .with_station(Some(publisher.clone()), services_peer.clone())
            .with_home(home, Some(publish_fn(&event_publisher)))
            .with_accounts_dir(station.nostr_dir.clone())
            .with_uplanet(Some(uplanet_name.clone()))
            .with_notify(notify.clone())
            // Secours par les gardiens : la clé NODE demande et reçoit ; le gardien voit le domaine (sinon le nom de machine).
            .with_rescue(station.node_secret.as_ref().map(|s| **s), Some(public_domain(&a).cloned().unwrap_or_else(astroportd::init::hostname)), Some(crawl_nudge.clone()));
        if let Some(handle) = &p2p_handle {
            b = b.with_prefetch(blob_prefetch(handle, &local));
            // Copies de pièces jointes d'un ami : jamais plus que la taille d'une pièce jointe, annoncée avant tout octet reçu.
            b = b.with_attachment_prefetch(blob_prefetch_max(handle, &local, astro_dav::share::ATTACHMENT_MAX as u64, Duration::from_secs(60)));
            // Restauration k-sur-n : une sonde `HASN` par station gardienne avant de tirer ses fragments.
            let probe_handle = handle.clone();
            b = b.with_probe(Arc::new(move |cids: Vec<String>, peer: String| {
                let handle = probe_handle.clone();
                Box::pin(async move {
                    let peer: astro_p2p::PeerId = peer.parse().map_err(|e| format!("PeerID illisible : {e}"))?;
                    astro_p2p::blob::has_many(&handle, peer, &cids, Duration::from_secs(8)).await
                })
            }));
            // Réparation nocturne : contrôle de possession par lecture de 4 Kio d'un fragment chez son gardien.
            let sample_handle = handle.clone();
            b = b.with_sample(Arc::new(move |cid: String, peer: String, off: u64, len: u64, total: u64| {
                let handle = sample_handle.clone();
                Box::pin(async move {
                    let peer: astro_p2p::PeerId = peer.parse().map_err(|e| format!("PeerID illisible : {e}"))?;
                    astro_p2p::blob::fetch_range(&handle, peer, &cid, off, len, total, Duration::from_secs(20)).await
                })
            }));
        }
        Arc::new(b)
    };
    // Assistance entre Capitaines amis : demande, réponse ; l'accès n'est ouvert que lorsqu'un ami accepte.
    let assist = Arc::new(astroportd::assist::Assist::new(db.clone(), assist_keys, mesh_outbox.clone(), tunnel_policy.clone(), exposed_names.clone(), services_peer.clone(), activity.clone()).with_notify(notify.clone()));
    if !economy {
        background.push(tokio::spawn(assist.clone().run(Duration::from_secs(30), stop_watch.clone())));
    }
    // Stations sœurs dont le crawl rapatrie les intentions de virement (tenue à jour par la constellation).
    let sister_nodes: astroportd::g1_intents::SisterNodes = Arc::default();
    let parts = tasks::Parts {
        a: &a,
        db: db.clone(),
        activity: activity.clone(),
        stop_watch: stop_watch.clone(),
        dav: dav.clone(),
        local: local.clone(),
        relay: relay.clone(),
        p2p_handle: p2p_handle.clone(),
        services_peer: services_peer.clone(),
        uplanet_name: uplanet_name.clone(),
        secrets_dir: secrets_dir.clone(),
        nostr_dir: station.nostr_dir.clone(),
        notify: notify.clone(),
        node_hex: node_hex.clone(),
        node_secret: station.node_secret.as_ref().map(|s| **s),
        node_g1_seed: station.p2p_seed,
        node_publisher: node_publisher.clone(),
        crawl_nudge: crawl_nudge.clone(),
        witness_pull: Arc::default(),
        email_lookup: email_lookup.clone(),
        beacon_nudge: beacon_nudge.clone(),
        vent_island: vent_island.clone(),
        expenses: expenses_slot.clone(),
        site_wants: std::sync::Mutex::new(Some(site_want_rx)),
        sister_nodes: sister_nodes.clone(),
        sisters: economy.then(|| {
            let (list, task) = astroportd::uplanet_mesh::spawn_sisters(db.clone(), uplanet_name.clone(), mesh.as_ref().map(|h| h.peer_id().to_string()), stop_watch.clone());
            background.push(task);
            list
        }),
    };
    tasks::ssh_sync(&parts, &tunnel_policy, &mut background);
    // Adresses de la coopérative : la station et chaque MULTIPASS hébergé pointent vers leur espace IPNS (DNSLink OVH).
    let dnslink = Arc::new(astroportd::dnslink::Dnslink::new(db.clone(), uplanet_name.clone(), services_peer.clone(), astroportd::init::hostname(), activity.clone()));
    tasks::dnslink_sync(&parts, &dnslink, &mut background);
    // Une couche économique ne tient ni fichiers, ni sauvegardes, ni envois : ces travailleurs restent à ORIGIN.
    if !economy {
        background.push(tokio::spawn(backup.clone().run(Duration::from_secs(60), stop_watch.clone())));
    }
    // Le disque d'abord, Kubo en miroir (ORIGIN seulement : `--kubo` est refusé avec une swarm.key).
    if let Some(kubo) = local.kubo().cloned() {
        let mirror = Arc::new(astroportd::kubo_mirror::Mirror::new(db.clone(), local.fs().clone(), kubo));
        background.push(tokio::spawn(mirror.run_forever(Duration::from_secs(30), Duration::from_secs(60), activity.clone(), stop_watch.clone())));
        println!("kubo : miroir de publication sur le réseau IPFS d'ORIGIN (les fichiers vivent sur le disque ; Kubo arrêté ne rend rien illisible)");
    }
    if !economy {
        tasks::exif_backfill(&parts, &mut background);
        tasks::life_packs(&parts, &mut background);
    }
    // Documents demandés par `#upload` : rapatriés, chiffrés et déposés dans /Imports/BRO (le demandeur est prévenu).
    tasks::crawl(&parts, &relay_client, &mut background);
    tasks::funds(&parts, funds_chain, &squid_urls, &mut background);
    if !economy {
        background.push(tokio::spawn(Arc::new(UploadWorker::new(dav.clone(), activity.clone(), notify)).run(Duration::from_secs(10), stop_watch.clone())));
    }
    println!("BRO : traitement des #upload actif (dépôt dans /Imports/BRO)");
    if !economy {
        tasks::bro_sweep(&parts, &memory, &mut background);
    }
    let ui_wallets = Arc::new(astroportd::coop_wallets::Wallets::new(uplanet_name.to_string(), db.clone()).with_secrets_dir(secrets_dir.clone()));
    // Ğ1Billets : vérifier la valeur d'un billet papier et la transférer vers un compte de l'UPlanet (page publique /scan).
    let billets = billet_chain.map(|chain| {
        let primal = (!squid_urls.is_empty()).then(|| Arc::new(astroportd::funds::SquidPrimal::new(squid_urls.clone())));
        let svc = astroportd::billet::Billets::new(db.clone(), chain, ui_wallets.clone(), primal, uplanet_name.to_string(), activity.clone()).with_public_images(public_images.clone()).with_plane_name(station_planes(&a.db).0).with_witness_pull(parts.witness_pull.clone()).with_settle(std::time::Duration::from_secs(astroportd::billet::Billets::<astro_duniter::RpcPool<astro_duniter::SubxtConnector>, astroportd::funds::SquidPrimal>::settle_secs(a.crawl_every)));
        // Créer des billets exige les comptes (le portefeuille de l'émetteur finance), la clé du NODE (elle chiffre les parts gardées
        // pour le retour automatique) et de quoi publier le témoin.
        Arc::new(match (&station.nostr_dir, &station.node_secret) {
            (Some(dir), Some(secret)) => svc.with_issuing(astroportd::billet::Issuing { accounts_dir: dir.clone(), node_secret: zeroize::Zeroizing::new(**secret), public_base: public_domain(&a).map(|d| format!("https://{d}")), publish: publish_fn(&event_publisher) }),
            _ => svc,
        })
    });
    if let Some(b) = &billets {
        background.push(tokio::spawn(b.clone().run(stop_watch.clone())));
        println!("Ğ1Billets : vérification et encaissement actifs → /scan{}", if squid_urls.is_empty() { " (sans indexeur Ğ1 --squid-url : l'origine du billet et le destinataire ne peuvent pas être vérifiés, l'encaissement est refusé)" } else { "" });
    }
    tasks::nightly(&parts, &memory, &backup, &billets, &mut background).await?;
    // ISLAND-1 « Ğ1 en différé » : instantané des soldes tant que la chaîne répond, île pendant une coupure, règlement en Ğ1 au retour.
    let island = match (island_chain, &station.node_secret) {
        (Some(chain), Some(secret)) => {
            let keys: Arc<dyn KeySource> = Arc::new(FileKeySource::new(&secrets_dir));
            let svc = Arc::new(astroportd::island::Island::new(db.clone(), chain, secrets_dir.clone(), keys, node_hex.clone(), **secret, publish_fn(&event_publisher), activity.clone(), a.island_after.map(|m| m.saturating_mul(60))));
            background.push(tokio::spawn(svc.clone().run(stop_watch.clone())));
            match a.island_after {
                Some(m) => println!("Île (Ğ1 en différé) : ouverte seule après {m} min sans Duniter ; règlement en Ğ1 au retour de la chaîne"),
                None => println!("Île (Ğ1 en différé) : instantanés des soldes et règlement actifs ; ouverture à la main (Ma station) ou seule avec --island-after <minutes>"),
            }
            Some(svc)
        }
        _ => None,
    };
    // Équipage (crate::crew) : réveillé à chaque inscription pour relier le nouveau membre et le Capitaine.
    let crew_wake = Arc::new(tokio::sync::Notify::new());
    // Inscription d'un MULTIPASS : `uplanet_name` (voir plus haut) désigne la constellation.
    let registrar = {
        let secret = station.secret.clone();
        let publish = publish_fn(&event_publisher);
        let captain = station.discovered.as_ref().and_then(|d| d.captain()).map(|m| m.hex.clone());
        let open = astroportd::register::public_register_open(uplanet_name == astroportd::init::ORIGIN_UPLANETNAME, a.no_register, a.open_register);
        let limits = astroportd::register::Limits { open, max_accounts: a.max_accounts, per_ip_per_hour: a.register_per_hour };
        Arc::new(
            astroportd::register::Registrar::new(db.clone(), secrets_dir.clone(), uplanet_name.clone(), Arc::new(move |hex| astro_dav::auth::derive_dav_token(&secret, hex)), limits)
                .with_captain(captain)
                .require_captain()
                .with_player_file(station.nostr_dir.as_ref().and_then(|d| d.parent()).map(|g| g.join("players/.current/.player")))
                .with_conf_file(Some(conf_path.clone()))
                .with_station_domain(public_domain(&a).cloned())
                .with_relays(public_domain(&a).map(|d| format!("wss://{d}")).into_iter().collect())
                .with_publisher(publish, Some(activity.clone()))
                .with_email_lookup(email_lookup.clone())
                .with_on_hosted({
                    let (circle, crew_wake) = (circle.clone(), crew_wake.clone());
                    Arc::new(move |hex: &str| {
                        circle.add_hosted(hex);
                        crew_wake.notify_one();
                    })
                }),
        )
    };
    // Guichet de ce plan : un plan voisin du même processus peut y faire créer un compte payeur, par ce registre-ci.
    // Une seule fonction d'appel des billets, partagée par l'interface de ce plan et par son guichet (émission depuis ORIGIN,
    // encaissement par la page /scan d'un plan voisin).
    let billet_fn: Option<astroportd::ui_backend::BilletFn> = billets.clone().map(|b| -> astroportd::ui_backend::BilletFn {
        Arc::new(move |ip, op, body| {
            let b = b.clone();
            Box::pin(async move { b.handle(ip, op, &body).await })
        })
    });
    astroportd::hosting_payer::open_guichet(&station_planes(&a.db).0, Arc::new(astroportd::hosting_payer::Guichet::new(registrar.clone(), db.clone()).with_billets(billet_fn.clone())));
    // UPlanet Ẑen sans Capitaine : celui d'ORIGIN prend la barre tout seul (même email, même PASS), dès qu'ORIGIN tourne.
    if uplanet_name != astroportd::init::ORIGIN_UPLANETNAME {
        let (reg, own, bus, mut stop) = (registrar.clone(), db.clone(), activity.clone(), stop_watch.clone());
        let label = station_planes(&a.db).0;
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(15)) => {} // ORIGIN ouvre son guichet
                _ = stop.changed() => return,
            }
            loop {
                match astroportd::hosting_payer::inherit_captain(&own, &reg).await {
                    Ok(astroportd::hosting_payer::Inherit::Settled) => return,
                    Ok(astroportd::hosting_payer::Inherit::Taken { email, same_pass }) => {
                        let pass = if same_pass { "même PASS qu'ORIGIN : le changer sur ORIGIN le change ici" } else { "PASS d'ORIGIN non partagé : ouvrez cette UPlanet depuis l'interface d'ORIGIN" };
                        let line = format!("{email} tient aussi la barre de l'UPlanet « {label} » ({pass})");
                        println!("⚓ {line}");
                        bus.publish_to(astro_core::Audience::Captain, "system", "planes", line, None);
                        return;
                    }
                    Ok(astroportd::hosting_payer::Inherit::Wait) => {}
                    Err(e) => {
                        // Une erreur de création se répéterait à chaque tour : on le dit une fois, « Prendre la barre » reste.
                        let line = format!("le Capitaine d'ORIGIN n'a pas pu prendre la barre de « {label} » : {e} (Constellations › Prendre la barre)");
                        eprintln!("⚠ {line}");
                        bus.publish_to(astro_core::Audience::Captain, "system", "planes", line, None);
                        return;
                    }
                }
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(60)) => {}
                    _ = stop.changed() => return,
                }
            }
        });
    }
    // Station sans Capitaine : un code d'installation, écrit dans le journal seulement, ouvre la page /welcome.
    let setup_code = if registrar.awaiting_captain().await {
        let url = public_domain(&a).map_or_else(|| format!("http://{}", a.http_listen.unwrap_or_else(astroportd::station_domain::local_listen)), |d| format!("https://{d}"));
        // UPlanet Ẑen ou Â : le Capitaine d'ORIGIN en prend la barre tout seul quand ORIGIN tourne dans ce processus
        // (`inherit_captain`) ; le code ne sert qu'à des plans servis par des processus séparés.
        let origin = uplanet_name == astroportd::init::ORIGIN_UPLANETNAME;
        let code = astroportd::first_run::SetupCode::new(Box::new(move |code| {
            if origin {
                println!("\n⚓ Station sans Capitaine : ouvrez {url}/welcome et saisissez le code d'installation {code}\n   (ou, sur cette machine : astroportd multipass create <votre@email> --captain)\n");
            } else {
                println!("\n⚓ UPlanet sans Capitaine : le Capitaine d'ORIGIN en prendra la barre tout seul (même adresse, même PASS) si ORIGIN tourne\n   dans ce processus (astroportd planes). Sinon : ouvrez {url}/welcome et saisissez le code d'installation {code}\n");
            }
        }))?;
        Some(Arc::new(code))
    } else {
        None
    };
    println!("inscription web des MULTIPASS : {} (constellation {}, max {} comptes, {} par heure et par adresse) → /register", if registrar.limits().open { "ouverte" } else { "fermée" }, registrar.constellation(), a.max_accounts, a.register_per_hour);
    // Annuaire des stations de l'UPlanet et balise 30850 (places libres, position, matériel) : relai local, `--relay`
    // et relai de la coopérative `wss://relay.<zone OVH>`. Sans clé du NODE, pas de balise, l'annuaire reste lisible.
    let stations = Arc::new(astroportd::beacon::Stations::new(db.clone(), uplanet_name.to_string(), services_peer.clone()));
    // Une machine qui rejoint la constellation prévient le Capitaine (une alerte par station, jamais au tout premier passage).
    background.push(tokio::spawn(Arc::new(astroportd::new_stations::NewStations::new(db.clone(), stations.clone(), activity.clone())).run(stop_watch.clone())));
    // Le relai accepte les balises des stations sœurs (même `swarm_id`) : il sert d'annuaire s'il est le relai commun. En
    // ORIGIN, il accepte aussi celles des stations ouvertes des autres UPlanet (carte de toutes les constellations).
    circle.set_federate(uplanet_name == astroportd::init::ORIGIN_UPLANETNAME);
    {
        let (circle, stations) = (circle.clone(), stations.clone());
        background.push(tokio::spawn(async move {
            match stations.swarm_id().await {
                Ok(id) => {
                    // L'interface des clés sait quelle UPlanet sert ce processus (registre NODE lié à ce plan, journal).
                    astro_core::keyops::set_plane(&id);
                    circle.set_swarm_id(id);
                }
                Err(e) => eprintln!("annuaire des stations : UPlanet non identifiée ({e}) : les balises des autres stations sont refusées"),
            }
        }));
    }
    if let Some(secret) = station.node_secret.as_ref().map(|s| **s) {
        let mut client = WsClient::new(Duration::from_secs(20));
        if let Some(s) = signer.clone() {
            client = client.with_signer(s);
        }
        let beacon = Arc::new(astroportd::beacon::Beacon {
            db: db.clone(),
            node_secret: secret,
            // Couche Ẑen sur le NODE d'ORIGIN : sa balise reste dans son relai local, jamais sur un `--relay` (voir
            // `Beacon::shares_origin_node`).
            publisher: if economy { Arc::new(EventPublisher { relay: relay.clone(), client: WsClient::new(Duration::from_secs(30)), relays: Vec::new(), origins: None }) } else { event_publisher.clone() },
            client,
            relays: if economy { Vec::new() } else { a.relays.clone() },
            registrar: registrar.clone(),
            stations: stations.clone(),
            name: public_domain(&a).cloned().unwrap_or_else(astroportd::init::hostname),
            public_url: public_domain(&a).map(|d| format!("https://{d}")),
            geo: geo_source.clone(),
            hardware,
            weekly_rent: astro_core::Amount(a.weekly_rent),
            weekly_costs: astro_core::Amount(a.weekly_costs),
            station_home: a.db.parent().map(std::path::Path::to_path_buf),
            nudge: beacon_nudge.clone(),
            activity: Some(activity.clone()),
            p2p: p2p_handle.clone(),
            p2p_announce: p2p_role.announce.clone(),
            blobs_dir: Some(a.blobs.clone()),
            shares_origin_node: economy,
        });
        background.push(tokio::spawn(beacon.run(stop_watch.clone())));
        println!("balise de station (30850) : publiée au démarrage, à chaque changement de places et toutes les 6 h{}", if a.lat.is_some() { ", position arrondie à la case UMAP" } else { ", sans position (--lat/--lon absents)" });
    }
    // Invitations : le lien `/i/<jeton>` crée le MULTIPASS du destinataire, l'abonne à l'expéditeur et range les photos.
    let invites = {
        let publish = publish_fn(&event_publisher);
        Arc::new(astroportd::invites::Invites::new(db.clone(), dav.blobs.clone(), invites_keys, registrar.clone(), publish).with_links(links.clone()).with_publisher(publisher.clone()).with_activity(activity.clone()).with_remote(sharing.clone()))
    };
    let welcome = Arc::new(astroportd::welcome::Welcome::new(db.clone(), invites.clone(), Some(activity.clone())));
    let account_publish = publish_fn(&event_publisher);
    // Agents du membre (kind 31903 `d = agents`) et serveur MCP : un agent demande, le membre accorde ou refuse.
    let forwards = Arc::new(astroportd::forwards::Forwards::new(p2p_handle.clone()).with_binds(local_binds.clone()));
    // Mode navigateur : Chromium sur la station, profils jetables dans `<données>/agent-browsers` (vidés au démarrage), et un
    // écran pour que le membre s'y connecte (sous systemd : `Environment=DISPLAY=:0` et `XAUTHORITY`).
    let agents = {
        let mut base = astroportd::agents::Agents::new(db.clone(), agent_keys, publish_fn(&event_publisher)).with_activity(activity.clone());
        // Agents des autres stations de la constellation : appels relayés et navigateur prêté par le maillage.
        if let Some(h) = &p2p_handle {
            base = base.with_p2p(h.clone(), forwards.clone());
        }
        let data = a.db.parent().map_or_else(|| PathBuf::from("."), PathBuf::from);
        let dir = astroportd::agents::browser_profiles_dir(&data);
        match astroportd::agent_browser::Chromium::find() {
            Some(c) => {
                let screen = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty()));
                println!("agents : navigateur prêtable {} ({})", c.bin().display(), if screen { "fenêtre aussi sur l'écran de la station" } else { "sans fenêtre : le membre le voit dans l'application" });
                Arc::new(base.with_browser(Arc::new(c), dir, screen))
            }
            None => Arc::new(base),
        }
    };
    // Échéances des demandes (sans réponse, accord échu) : inscrites au journal d'audit et dites au membre.
    if !economy {
        background.push(tokio::spawn(agents.clone().run_lapses(Duration::from_secs(60), stop_watch.clone())));
    }
    // Naviguer ensemble : un membre se fait aider par un ami sur un site (même navigateur jetable que les agents).
    let cosurf = {
        let data = a.db.parent().map_or_else(|| PathBuf::from("."), PathBuf::from);
        let mut c = astroportd::cosurf::CoSurf::new(db.clone(), cosurf_keys).with_activity(activity.clone());
        if let Some(chromium) = astroportd::agent_browser::Chromium::find() {
            let screen = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty()));
            c = c.with_browser(Arc::new(chromium), astroportd::cosurf::CoSurf::profiles_dir(&data), screen);
        }
        if let Some(h) = &p2p_handle {
            c = c.with_p2p(h.clone());
        }
        Arc::new(c)
    };
    drop(cosurf.serve_remote());
    // Relais MCP des agents des autres stations : une écoute du maillage sans fin propre ; détachée (et non dans `background`,
    // que l'arrêt attend), elle s'arrête avec le processus.
    drop(agents.serve_remote());
    // IA des membres : offres uCloud = l'Ollama de la station et les accès locaux ouverts vers le modèle d'un ami.
    let member_ai = Arc::new(astroportd::member_ai::MemberAi::new(db.clone(), agent_keys2, publish_fn(&event_publisher)).with_offers(a.ollama.clone(), Some(forwards.clone())).with_rights(Arc::new(astroportd::ai_rights::AiRights::new(db.clone()))));
    let assist_admin = admin::assist_admin(&assist);
    // Maillage (stations, bootstrap gardé) et Capitaines (suivre, services des amis, accès à chaud) pour l'écran du Capitaine.
    let mut mesh = astroportd::mesh_admin::Mesh::new(db.clone(), p2p_handle.clone(), a.p2p_bootstrap.clone(), station_planes(&a.db).0, activity.clone())
        .with_relays(a.p2p_use_relay.clone(), Some(uplanet_name.to_string()), p2p_role.relay_server)
        .with_directory(stations.clone(), beacon_nudge.clone());
    // Bail géographique : une seule station de l'UPlanet tient chaque quartier (UMAP, SECTOR, REGION), la plus proche.
    if let Some(handle) = &p2p_handle {
        let geo = astroportd::geo_lease::GeoLease::new(db.clone(), handle.peer_id().to_string(), geo_source.clone(), activity.clone());
        tokio::spawn(geo.clone().run(handle.clone(), stop_watch.clone()));
        mesh = mesh.with_geo(geo);
    }
    let mesh = Arc::new(mesh);
    background.push(tokio::spawn(mesh.clone().keep_alive(Duration::from_secs(300), stop_watch.clone())));
    // Cartes de station : chacune décrit la sienne par le maillage ; le dossier des `12345.json` des pairs se remplit des
    // stations connectées (synchronisation N¹/N², envoi des partages, réplication, routage), même sans Astroport.ONE.
    if let Some(h) = &p2p_handle {
        let card = Arc::new(astroportd::swarm_cards::Card {
            db: db.clone(),
            handle: h.clone(),
            hostname: astroportd::init::hostname(),
            node_hex: node_hex.clone(),
            my_relay: public_domain(&a).map(|d| format!("wss://{d}")),
            origin: a.lat.zip(a.lon),
        });
        match card.serve() {
            Ok(answers) => p2p_guards.push(Box::new(answers)),
            Err(e) => eprintln!("essaim : carte de station non servie : {e}"),
        }
        match a.swarm_dir.clone().or_else(default_swarm_dir) {
            Some(dir) => background.push(tokio::spawn(astroportd::swarm_cards::keep(h.clone(), dir, stop_watch.clone()))),
            None => eprintln!("essaim : HOME introuvable et --swarm-dir absent : les cartes des stations ne sont pas gardées"),
        }
    }
    let captains = Arc::new(astroportd::captains::Captains::new(db.clone(), captains_keys, Some(publish_fn(&event_publisher)), p2p_handle.clone(), forwards.clone(), activity.clone()).with_swarm(a.swarm_dir.clone().or_else(default_swarm_dir)));
    // Le Capitaine d'ici s'annonce aux autres stations (DID `t = captain` + station d'attache) ; la carte du maillage dit l'inverse.
    if let Some(home) = services_peer.as_ref().filter(|_| astro_nostr_proto::is_hex64(&node_hex)).map(|peer| format!("{peer}:{node_hex}")) {
        background.push(tokio::spawn(captains.clone().keep_announced(home, stop_watch.clone())));
    }
    let (mesh_admin, captains_admin) = admin::mesh_admins(&mesh, &captains);
    let account_origin = public_domain(&a).map(|d| format!("https://{d}"));
    let account_svc = Arc::new(astroportd::account::AccountService::new(db.clone(), secrets_dir.clone(), account_keys, station.secret.clone(), account_publish, account_origin).with_activity(activity.clone()).with_public_images(public_images.clone()));
    let address_book = Arc::new(astroportd::address_book::AddressBook::new(db.clone(), dav.clone(), links.clone(), Some(account_svc.clone())));
    // Équipage : Capitaine et membres amis réciproques, chacun avec la fiche de l'autre (les carnets seulement là où vivent les fichiers).
    {
        let book = astroportd::coop_config::hosts_files(&uplanet_name).then(|| address_book.clone());
        let crew = Arc::new(astroportd::crew::Crew::new(db.clone(), invites.clone(), book, Some(activity.clone())));
        background.push(tokio::spawn(crew.run(crew_wake.clone(), stop_watch.clone())));
    }
    // Une personne, plusieurs UPlanet : les plans voisins de cette station (planes.json), lus en lecture seule.
    let people = {
        let (plane_name, siblings) = station_planes(&a.db);
        Arc::new(astroportd::person_keys::PersonKeys::new(db.clone(), plane_name, siblings, people_keys, publish_fn(&event_publisher)))
    };
    // Chat privé 1 à 1 : un ami hébergé ici reçoit sur le relai local, les autres par le maillage ; la copie de l'expéditeur reste ici.
    // Visio : STUN et relais d'appel (TURN) en UDP sur le port de l'interface. Le relais ne sert qu'aux membres de la station et à
    // leurs amis N¹ (identifiants signés par `turn_secret`). Un échec n'arrête pas la station : les appels restent possibles sur
    // un même réseau ou en IPv6, et la raison est dite.
    let mut turn_secret = [0u8; 32];
    getrandom::fill(&mut turn_secret).map_err(|e| format!("aléa indisponible : {e}"))?;
    let stun_default = || {
        if !a.domains.is_empty() {
            return a.https_listen;
        }
        let local = a.http_listen.unwrap_or_else(astroportd::station_domain::local_listen);
        // Derrière un proxy, la visio doit rester joignable de dehors (même port, en UDP), même si l'interface écoute en local.
        if a.public_domain.is_some() && local.ip().is_loopback() { SocketAddr::new(std::net::Ipv4Addr::UNSPECIFIED.into(), local.port()) } else { local }
    };
    let stun_port = match (!a.no_stun && !a.no_http).then(|| a.stun_listen.unwrap_or_else(stun_default)) {
        Some(addr) => match astroportd::turn::bind(addr).await {
            Ok(socks) => {
                let bound: Vec<String> = socks.iter().filter_map(|s| s.local_addr().ok()).map(|a| a.to_string()).collect();
                let port = socks.first().and_then(|s| s.local_addr().ok()).map_or(addr.port(), |a| a.port());
                let call_relay = astroportd::turn::Relay::new(turn_secret);
                if a.no_turn {
                    println!("visio : STUN sur udp/{} (relais d'appel coupé : --no-turn)", bound.join(", "));
                    background.push(tokio::spawn(astroportd::turn::serve_rebinding(socks, call_relay.stun_only(), stop_watch.clone(), astroportd::turn::Rebind::local(addr))));
                } else {
                    println!("visio : STUN et relais d'appel sur udp/{}, réservés aux membres et à leurs amis N¹ (ouvrez le port UDP {port} sur la box)", bound.join(", "));
                    background.push(tokio::spawn(astroportd::turn::serve_rebinding(socks, call_relay, stop_watch.clone(), astroportd::turn::Rebind::local(addr))));
                }
                Some(port)
            }
            Err(e) => {
                let msg = format!("visio : STUN impossible sur udp/{addr} ({e}) : appels limités au réseau local et à l'IPv6 (--stun-listen pour un autre port)");
                eprintln!("{msg}");
                activity.publish_to(astro_core::Audience::Captain, "alert", "visio", msg, None);
                None
            }
        },
        None => None,
    };
    let turn = stun_port.filter(|_| !a.no_turn).map(|p| (turn_secret, p));
    // Accueil en direct des visiteurs : la visio passe par le même STUN/TURN, avec des identifiants bornés à chaque salle.
    let hello_servers = a.ice_servers.iter().filter_map(|s| astroportd::visio_diag::IceServer::parse(s).ok()).map(|s| s.to_json()).collect();
    let hello = Arc::new(astroportd::hello::Hello::new(db.clone(), activity.clone()).with_ice(stun_port, turn.map(|t| t.0), hello_servers));
    drop(hello.spawn_reaper());
    // Lot 5 : BRO premier répondant (IA du Capitaine, s'il l'active), « Garder le contact » avec un membre d'une station sœur,
    // débordement vers les stations sœurs de confiance (service P2P `hello`) et outils MCP `accueil_*` des agents.
    hello.set_auto(astroportd::hello::bro_first(db.clone(), member_ai.clone()));
    {
        let invites = invites.clone();
        hello.set_befriend(Arc::new(move |a: String, b: String| {
            let invites = invites.clone();
            Box::pin(async move { invites.befriend(&a, &b).await }) as astroportd::hello::Fut<Vec<String>>
        }));
    }
    agents.set_hello(hello.clone());
    if let Some(h) = &p2p_handle {
        match stations.swarm_id().await {
            Ok(swarm) => {
                let sisters = Arc::new(astroportd::hello_p2p::Sisters::new(db.clone(), swarm, h.peer_id().to_string()));
                hello.set_link(Arc::new(astroportd::hello_p2p::P2pLink::new(h.clone(), sisters.clone())));
                drop(astroportd::hello_p2p::serve(h, &hello, sisters));
            }
            Err(e) => eprintln!("accueil : pas de débordement vers les stations sœurs ({e})"),
        }
    }
    let web_push = Arc::new(astroportd::web_push::WebPush::new(db.clone()));
    let chat = {
        let (local_pub, mesh, hosted_db) = (publish_fn(&event_publisher), mesh_outbox.clone(), db.clone());
        let publish_local: astroportd::chat::DeliverFn = {
            let p = local_pub.clone();
            Arc::new(move |_to, ev| p(ev))
        };
        let deliver: astroportd::chat::DeliverFn = Arc::new(move |to: String, ev: astro_nostr_proto::Event| {
            let (local_pub, mesh, db) = (local_pub.clone(), mesh.clone(), hosted_db.clone());
            Box::pin(async move {
                let peer = to.clone();
                let hosted = db.readers().read(move |c| Ok(c.query_row("SELECT 1 FROM identities WHERE hex = ?1 AND hosted = 1", [peer], |r| r.get::<_, i64>(0)).is_ok())).await.unwrap_or(false);
                if hosted {
                    local_pub(ev).await
                } else {
                    astro_facecloud::Outbox::send_now(&*mesh, &to, ev).await.map_err(|e| e.to_string())
                }
            })
        });
        // Présence visio (sur option, amis mutuels) : même remise aux stations des amis que le chat.
        let presence = Arc::new(astroportd::presence::Presence::new(db.clone(), chat_keys.clone(), activity.clone(), deliver.clone(), publish_local.clone()));
        // Discussion et présence vivent sur ORIGIN : une couche économique n'a que son salon (servi par ORIGIN).
        if !economy {
            background.push(tokio::spawn(presence.clone().run(relay.subscribe(), stop_watch.clone())));
        }
        // Un seul réveilleur (Web Push) pour la discussion et les salons : la pause entre deux réveils vaut pour les deux.
        let floor_keys = Arc::new(astroportd::floor_keys::FloorKeys::new(db.clone(), chat_keys.clone(), deliver.clone()));
        let chat = Arc::new(astroportd::chat::Chat::new(db.clone(), chat_keys, deliver, publish_local, activity.clone()).with_floor_keys(floor_keys.clone()).with_people(people.clone()).with_turn_opt(turn).with_push(web_push.clone()));
        if !economy {
            background.push(tokio::spawn(chat.clone().run(Duration::from_secs(3), relay.subscribe(), stop_watch.clone())));
        }
        println!("chat : conversations privées 1 à 1 (NIP-17), réception dès l'arrivée (contrôle toutes les 3 s) ; présence visio sur option");
        (chat, presence, floor_keys)
    };
    let (chat, presence, floor_keys) = chat;
    let charter_accept = Arc::new(astroportd::charter_accept::CharterAccept::new(db.clone(), ui_keys, publish_fn(&event_publisher), uplanet_name.to_string()));
    let reconcile_bus = activity.clone();
    let constellation = astroportd::constellation::Constellation::new(db.clone(), ui_chain, ui_wallets.clone(), uplanet_name.to_string(), squid_urls.clone())
        .with_acceptances(charter_accept.clone())
        .with_alerts(Arc::new(move |line: String| {
            reconcile_bus.publish_to(astro_core::Audience::Captain, "alert", "compta", line, None);
        }));
    // UPlanet Ẑen : les intentions de virement sur les portefeuilles partagés sont publiées (signées par le NODE) et celles des
    // stations sœurs rapatriées par le crawl ; sur ORIGIN, `with_sharing` ne fait rien (clé publique).
    let constellation = match station.node_secret.as_ref().map(|s| **s) {
        Some(node_secret) => constellation.with_sharing(astroportd::constellation::Sharing { node_secret, stations: stations.clone(), publish: publish_fn(&event_publisher), sister_nodes: sister_nodes.clone() }),
        None => constellation,
    };
    let constellation = Arc::new(match &billets {
        Some(b) => constellation.with_billets(b.clone()),
        None => constellation,
    });
    background.push(tokio::spawn(constellation.clone().run(stop_watch.clone())));
    let ice_extra = a.ice_servers.iter().map(|u| astroportd::visio_diag::IceServer::parse(u).map_err(|e| format!("--ice-server « {u} » : {e}"))).collect::<Result<Vec<_>, _>>()?;
    let visio = Arc::new(astroportd::visio_diag::VisioDiag { stun_port, turn: turn.is_some(), servers: ice_extra, domain: public_domain(&a).cloned() });
    // « Lecture de vos documents » : décisions du Capitaine (station, MULTIPASS, prêt aux amis) et accord de chaque membre.
    let reading = Arc::new(astroportd::delegation::Delegation::new(db.clone(), if a.no_index { Vec::new() } else { astro_index::Indexer::tasks(index_local.as_ref()) }, p2p_handle.is_some().then(|| (tunnel_policy.clone(), exposed_names.clone()))));
    // Services ouverts par la constellation : la même porte pour l'écran Réseau et pour `astroportd tunnel …` (control.sock).
    let swarm_route = Arc::new(astroportd::swarm_route::SwarmRoute::new(stations.clone(), p2p_handle.clone(), forwards.clone(), a.lat.zip(a.lon)).with_policy(tunnel_policy.clone()));
    let route_fn = swarm_route.clone().admin();
    let admin_fn = Arc::new(astroportd::station_admin::Admin { face: face_control, tunnels: Some((tunnel_policy.clone(), exposed_names.clone())), targets: service_targets(&a), dnslink: Some(dnslink.clone()), assist: Some(assist_admin), tasks: Some(db.clone()), geo: Some(geo_source.clone()), visio: Some(visio.clone()), mesh: Some(mesh_admin), captains: Some(captains_admin), index: Some(reading.clone()), route: p2p_handle.is_some().then(|| route_fn.clone()) }).handler();
    // Prise de contrôle locale (`astroportd tunnel …`) : la politique des tunnels et le routage vers les services des autres stations.
    if p2p_handle.is_some() {
        reading.set_route(swarm_route.clone());
    }
    let mut control_sections: std::collections::BTreeMap<&'static str, astroportd::ui_backend::AdminFn> = std::collections::BTreeMap::new();
    control_sections.insert("tunnels", admin_fn.clone());
    // Maillage (`astroportd swarm …`, `astroportd bootstrap …`) : joindre, garder ou oublier une station, jamais plus.
    control_sections.insert("mesh", admin_fn.clone());
    control_sections.insert("tunnel", route_fn);
    // Contrôle des blobs à la demande (`astroportd repo verify`) : un lot, comme le passage de 20h12 (même curseur).
    {
        let integrity = Arc::new(astroportd::integrity::Integrity::new(db.clone(), local.clone(), Some(activity.clone())));
        control_sections.insert("repo", Arc::new(move |_section, body| {
            let integrity = integrity.clone();
            Box::pin(async move {
                if body.as_ref().is_none_or(|b| b["verify"] != true) {
                    return Err("action attendue : verify".to_owned());
                }
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let result = integrity.run(now).await;
                Ok(serde_json::json!({ "ok": result.is_ok(), "summary": result.unwrap_or_else(|e| e), "report": integrity.last_report().await }))
            })
        }));
    }
    let control_path = astroportd::control::socket_path(&a.db);
    match astroportd::control::serve(control_path.clone(), control_sections) {
        Ok(task) => {
            println!("contrôle local : {} (astroportd tunnel …)", control_path.display());
            p2p_guards.push(Box::new(task));
        }
        Err(e) => eprintln!("contrôle local indisponible : {e}"),
    }
    // Portefeuilles offerts par les UPlanet Ẑen de la station, et portefeuilles des membres ouverts sur d'autres stations.
    let wallet_offers = Arc::new(astroportd::wallet_offer::WalletOffers::new(db.clone(), station_planes(&a.db).1, wallet_keys, dav.config.public_base_url.clone()).with_publisher(publish_fn(&event_publisher)).with_history({
        let history = constellation.clone();
        Arc::new(move |wallet, after| {
            let c = history.clone();
            Box::pin(async move { c.member_history(&wallet, after.as_deref()).await })
        })
    }));
    // Salons des UPlanet Ẑen : ceux que la station sert (hôte) et ceux des portefeuilles de ses membres (client).
    // Seulement dans ORIGIN : c'est là que vivent les MULTIPASS et les portefeuilles offerts ; un salon n'a qu'un hôte.
    let rooms = (uplanet_name == astroportd::init::ORIGIN_UPLANETNAME).then(|| Arc::new(astroportd::plane_room::Rooms::new(db.clone(), room_keys, wallet_offers.clone(), dav.config.public_base_url.clone()).with_alerts(activity.clone(), Some(web_push.clone()))));
    if let Some(r) = &rooms {
        background.push(tokio::spawn(r.clone().run(stop_watch.clone())));
    }
    let vent_invites = invites.clone();
    let mut ui = StationUi::new(services.clone(), dav.clone(), memory, ollama, true).with_setup(setup_code).with_conf_path(conf_path.clone()).with_blobs_dir(a.blobs.clone()).with_ice(stun_port, turn.map(|t| t.0), a.ice_servers.clone()).with_presence(presence).with_chat(chat).with_floor_keys(floor_keys).with_people(people.clone()).with_agents(agents).with_cosurf(cosurf).with_hello(hello).with_ai(member_ai).with_reading(reading.clone()).with_seer(index_local.clone()).with_pull(pull).with_organize(organize).with_registrar(registrar.clone()).with_stations(stations.clone()).with_invites(invites).with_wallet_offers(wallet_offers).with_beacon_nudge(beacon_nudge.clone()).with_welcome(welcome).with_contacts(links.clone()).with_account(account_svc).with_book(address_book)
        .with_admin(admin_fn.clone());
    ui = ui.with_feedback(Arc::new(astroportd::feedback::Feedback::new(db.clone(), uplanet_name.to_string(), activity.clone()))).with_oc(Arc::new(astroportd::oc_member::OcMember::new(db.clone(), uplanet_name.to_string())));
    if let Some(f) = thumbs_fn {
        ui = ui.with_face_thumbs(f);
    }
    if let Some(f) = pending_fn {
        ui = ui.with_pending_shares(f);
    }
    let island_deferred: Option<Arc<dyn astroportd::island::Deferred>> = island.clone().map(|i| i as Arc<dyn astroportd::island::Deferred>);
    if let Some(isl) = island {
        let f: astroportd::ui_backend::IslandFn = Arc::new(move |op, hex, body| {
            let isl = isl.clone();
            Box::pin(async move { isl.handle(op, &hex, &body).await })
        });
        // Le guichet de ce plan la prête au plan voisin du même processus (ORIGIN pilote l'île d'une UPlanet Ẑen qu'il tient).
        if let Some(g) = astroportd::hosting_payer::own(&db) {
            g.attach_island(f.clone());
        }
        ui = ui.with_island(f);
    }
    // Ventilation : l'île (forcée par le Capitaine quand un virement ne passe pas) rend la jambe d'un MULTIPASS promesse ; ses
    // moteurs lisent cet emplacement. Interface : règles du membre et du Capitaine, niveaux, geste manuel.
    if let Some(d) = island_deferred.clone() {
        let _ = vent_island.set(d);
    }
    if let (Some(chain), Ok(master)) = (vent_chain, astroportd::funds::master_wallet(&uplanet_name)) {
        let engine = Arc::new(astroportd::ventilation::Ventilation::new(db.clone(), chain.clone(), vent_keys.clone(), ui_wallets.clone(), master, a.weekly_costs, activity.clone()).with_island_slot(vent_island.clone()));
        let names: astroportd::ventilation_api::NameFn = Arc::new(move |hex| {
            let invites = vent_invites.clone();
            Box::pin(async move { invites.display_name(&hex).await })
        });
        let mut vent_api = astroportd::ventilation_api::VentilationApi::new(db.clone(), chain, vent_keys.clone(), ui_wallets.clone(), engine, secrets_dir.clone(), names, a.weekly_costs, vent_island.clone()).with_publisher(publish_fn(&event_publisher)).with_plane(station_planes(&a.db).0);
        if !squid_urls.is_empty() {
            let sp = Arc::new(astroportd::funds::SquidPrimal::new(squid_urls.clone()));
            vent_api = vent_api.with_primal(Arc::new(move |a: String| {
                let sp = sp.clone();
                Box::pin(async move { astroportd::funds::PrimalSource::primal_of(&*sp, &a).await })
            }));
        }
        let vent_api = Arc::new(vent_api);
        let vent_fn: astroportd::ui_backend::VentFn = {
            let api = vent_api.clone();
            Arc::new(move |op, hex, body| {
                let api = api.clone();
                Box::pin(async move { api.handle(op, &hex, &body).await })
            })
        };
        // Le guichet de ce plan la prête au plan voisin du même processus (ORIGIN règle les niveaux d'une UPlanet Ẑen qu'il tient).
        if let Some(g) = astroportd::hosting_payer::own(&db) {
            g.attach_ventilation(vent_fn.clone());
        }
        ui = ui.with_ventilation(vent_fn);
        // Les parts en attente (seuil, dépôt d'existence, chaîne coupée) repartent seules dès que c'est possible.
        background.push(tokio::spawn(vent_api.run(stop_watch.clone())));
    }
    if let Some(r) = rooms {
        ui = ui.with_rooms(r);
    }
    if let Some(f) = billet_fn {
        ui = ui.with_billet(f);
    }
    // Versement de Ẑen par le Capitaine (circuit du `UPLANET.official.sh -l`) : il lui faut la chaîne et les comptes hébergés.
    if let (Some(chain), Some(dir)) = (zen_credit_chain, &station.nostr_dir) {
        let mut zc = astroportd::zen_credit::ZenCredit::new(db.clone(), chain, ui_wallets.clone(), dir.clone(), activity.clone());
        if let Some(d) = island_deferred.clone() {
            zc = zc.with_deferred(d);
        }
        // Contrôle primal (indexeur squid) : un membre peut alors payer un MULTIPASS hébergé ailleurs dans la constellation.
        if !squid_urls.is_empty() {
            let sp = Arc::new(astroportd::funds::SquidPrimal::new(squid_urls.clone()));
            zc = zc.with_primal(Arc::new(move |a: String| {
                let sp = sp.clone();
                Box::pin(async move { astroportd::funds::PrimalSource::primal_of(&*sp, &a).await })
            }));
        }
        let thank_outbox = mesh_outbox.clone();
        zc = zc.with_cascade_hooks(
            media_share_keys.clone(),
            publish_fn(&event_publisher),
            Arc::new(move |to: String, wrap: astro_nostr_proto::Event| {
                let o = thank_outbox.clone();
                Box::pin(async move {
                    let _ = astro_facecloud::Outbox::send(&*o, &to, wrap).await;
                })
            }),
        );
        let svc = Arc::new(zc);
        // Dons OpenCollective → Ẑen (l'`oc2uplanet.sh` du legacy) : la station liste, le Capitaine confirme.
        let oc = Arc::new(astroportd::oc_emission::OcEmission::new(db.clone(), uplanet_name.to_string(), svc.clone(), activity.clone()));
        background.push(tokio::spawn(oc.clone().run(stop_watch.clone())));
        // Le guichet de ce plan prête ses versements du Capitaine (pas ceux des membres) au plan voisin du même processus.
        if let Some(g) = astroportd::hosting_payer::own(&db) {
            let svc = svc.clone();
            let member_svc = svc.clone();
            g.attach_credit(Arc::new(move |_ip, op, body| {
                let svc = svc.clone();
                Box::pin(async move { svc.handle(op, &body).await })
            }));
            // Les opérations d'un membre sur son propre portefeuille de ce plan (le plan voisin les lui ouvre, sous son identité ici).
            g.attach_member_credit(Arc::new(move |_ip, op, body| {
                let svc = member_svc.clone();
                Box::pin(async move { svc.handle_member(op, &body).await })
            }));
        }
        ui = ui.with_zen_credit(Arc::new(move |_ip, op, body| {
            let (svc, oc) = (svc.clone(), oc.clone());
            Box::pin(async move {
                match (op.strip_prefix("member_"), op.strip_prefix("oc_")) {
                    (Some(op), _) => svc.handle_member(op, &body).await,
                    (_, Some(op)) => oc.handle(op, &body).await,
                    _ => svc.handle(op, &body).await,
                }
            })
        }));
    }
    let site = Arc::new(astroportd::public_site::Site::new(dav.clone(), uplanet_name.to_string()).with_replicator(site_want_tx));
    ui = ui.with_site(site.clone());
    let (fm_list, fm_request) = (friends_media.clone(), friends_media.clone());
    let media_share = Arc::new(astroportd::media_share::MediaShare::new(dav.clone(), media_share_keys, publish_fn(&event_publisher)));
    let (ms_set, ms_trace, ms_chain, ms_reg, ms_remix, ms_attest) = (media_share.clone(), media_share.clone(), media_share.clone(), media_share.clone(), media_share.clone(), media_share);
    ui = ui.with_media_friends(astroportd::ui_backend::MediaFriendsFns {
        list: Arc::new(move |owner: String, force: bool| {
            let f = fm_list.clone();
            Box::pin(async move { f.list(&owner, force).await })
        }),
        request: Arc::new(move |owner: String, event_id: String| {
            let f = fm_request.clone();
            Box::pin(async move { f.request(&owner, &event_id).await })
        }),
        share: Arc::new(move |owner: String, paths: Vec<String>, on: bool, list: Option<(String, String)>| {
            let m = ms_set.clone();
            Box::pin(async move { m.set(&owner, &paths, on, list.map(|(kind, title)| astroportd::media_share::SharedList { kind, title })).await })
        }),
        trace: Arc::new(move |owner: String, path: String| {
            let m = ms_trace.clone();
            Box::pin(async move { m.trace(&owner, &path).await })
        }),
        chain_info: Arc::new(move |owner: String, path: String| {
            let m = ms_chain.clone();
            Box::pin(async move { m.chain_info(&owner, &path).await })
        }),
        register_official: Arc::new(move |owner: String, path: String, register: bool| {
            let m = ms_reg.clone();
            Box::pin(async move { m.register_official(&owner, &path, register).await })
        }),
        publish_remix: Arc::new(move |owner: String, body: serde_json::Value| {
            let m = ms_remix.clone();
            Box::pin(async move {
                let req: astroportd::cascade_share::PublishRemixRequest = serde_json::from_value(body).map_err(|e| format!("requête invalide : {e}"))?;
                m.publish_remix(&owner, req).await
            })
        }),
        attest_credit: Arc::new(move |owner: String, path: String| {
            let m = ms_attest.clone();
            Box::pin(async move { m.attest_credit(&owner, &path).await })
        }),
    });
    let ui = ui::wire(ui, &db, &event_publisher, &uplanet_name, &sharing, &backup, &constellation, &expenses_slot);
    let ui = ui.with_expenses(expenses_slot.clone());

    // Reverse proxy : les routes gardées exigent un compte de la station (Basic ou NIP-98).
    let gate: Gate = {
        let dav = dav.clone();
        Arc::new(move |headers, method, uri| {
            let dav = dav.clone();
            Box::pin(async move { dav.is_authorized(&headers, method.as_str(), &uri).await })
        })
    };
    let mut routes = Vec::new();
    for spec in &a.proxies {
        routes.push(ProxyRoute::parse(spec, Some(gate.clone()))?);
    }
    for spec in &a.open_proxies {
        routes.push(ProxyRoute::parse(spec, None)?);
    }
    let public_origin = public_domain(&a).map(|d| format!("https://{d}"));
    let mut app = astro_dav::router(dav.clone())
        .merge(relay.clone().router())
        .merge(astro_ui::web::static_router())
        .merge(site.clone().router())
        .merge(astroportd::media::router(dav.clone()))
        .merge(ui.into_router(activity.clone(), public_origin));
    if !routes.is_empty() {
        app = app.merge(proxy_router(routes, Duration::from_secs(120)));
    }
    // `/` : application web pour un navigateur, NIP-11 et WebSocket pour les clients Nostr.
    let app = app.layer(axum::middleware::from_fn(astro_ui::web::negotiate));
    // Qui demande (P0.5) : le canal de chaque requête, puis son compte authentifié, accompagnent toute opération sur une clé.
    let app = app.layer(axum::middleware::from_fn(astro_ui::web::tag_caller));
    // Un nom d'hôte `<nom>.<zone>` reçoit le site public de ce compte (couche la plus externe : elle passe avant tout le reste).
    let app = app.layer(axum::middleware::from_fn_with_state(site, astroportd::public_site::host_layer));
    // Derrière un reverse proxy : l'adresse du visiteur (limites par IP de l'inscription, du relai…) est celle que le proxy
    // a vue, pas la sienne.
    let app = if a.domains.is_empty() && a.public_domain.is_some() { app.layer(axum::middleware::from_fn(astroportd::station_domain::client_ip_from_proxy)) } else { app };

    // Écoute : HTTPS automatique avec un domaine, sinon HTTP en clair ; aucune pour une couche économique (ORIGIN sert).
    let frontend = if a.no_http {
        drop(app);
        println!("UPlanet Ẑen : pas d'écoute HTTP propre, tout passe par l'interface d'ORIGIN");
        None
    } else if a.domains.is_empty() {
        let addr = a.http_listen.unwrap_or_else(astroportd::station_domain::local_listen);
        let listener = tokio::net::TcpListener::bind(addr).await?;
        match &a.public_domain {
            Some(d) => println!("astroportd à l'écoute sur http://{} derrière un reverse proxy : se présente sous https://{d} (le proxy tient le TLS et renvoie ce domaine ici, WebSockets activés)", listener.local_addr()?),
            None => println!("astroportd à l'écoute sur http://{} (sans domaine : pas de TLS)", listener.local_addr()?),
        }
        tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await;
        });
        None
    } else {
        let mut acme = AcmeConfig::new(a.domains.clone(), a.acme_email.clone());
        acme.directory_url = (if a.acme_staging { LETS_ENCRYPT_STAGING } else { LETS_ENCRYPT }).to_owned();
        let manager = AcmeManager::new(acme, KvCertStore::new(db.clone()));
        services.set_tls(a.domains.clone(), manager.status.clone());
        let http = a.http_listen.unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 80)));
        let front = Frontend::start(manager, app, http, a.https_listen).await?;
        println!("astroportd : HTTP {} (défi ACME + redirection) et HTTPS {} pour {}", front.http_addr, front.https_addr, a.domains.join(", "));
        Some(front)
    };

    shutdown.await;
    let _ = stop.send(true);
    // Arrêt des tâches de fond : on leur laisse le temps de voir le drapeau, puis on abandonne celles qui l'ignorent.
    // Une panique est signalée (le journal systemd la reçoit) au lieu d'être avalée par `let _ = t.await`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    for (i, t) in background.into_iter().enumerate() {
        let abort = t.abort_handle();
        match tokio::time::timeout_at(deadline, t).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) if e.is_panic() => eprintln!("tâche de fond n°{i} interrompue par une panique : {e}"),
            Ok(Err(_)) => {} // annulée (abandonnée au shutdown)
            Err(_) => {
                eprintln!("tâche de fond n°{i} toujours en cours 10 s après l'arrêt : abandonnée");
                abort.abort();
            }
        }
    }
    if let Some(f) = frontend {
        f.shutdown();
    }
    if let Some(w) = worker {
        let _ = w.await;
    }
    for (owner, reason) in publisher.flush().await {
        eprintln!("manifeste non publié pour {owner} : {reason}");
    }
    drop(p2p_guards);
    db.writer().shutdown().await?;
    Ok(())
}

/// Où écoute chaque service offert au maillage : SSH, ComfyUI et Ollama (sauf `none`), puis ceux de `--p2p-expose`.
fn service_targets(a: &ServeArgs) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = a.p2p_expose.iter().filter_map(|s| s.split_once('=')).map(|(n, t)| (n.to_owned(), t.to_owned())).collect();
    for (name, target) in [("ssh", &a.p2p_ssh), ("comfyui", &a.p2p_comfyui), ("ollama", &a.p2p_ollama)] {
        if target != "none" && !all.iter().any(|(n, _)| n == name) {
            all.push((name.to_owned(), target.clone()));
        }
    }
    all
}
