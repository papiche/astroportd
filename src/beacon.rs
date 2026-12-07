//! **Balise de station** et **annuaire des stations** d'une UPlanet (kind 30850, `d = economic-health`).
//!
//! La balise publie, signé par le NODE, l'état public de la station : santé économique de la dernière semaine close,
//! places libres (`capacity:multipass_used` / `capacity:multipass_total`, `register:open`), position arrondie à la
//! case UMAP (0,01°, seulement si `--lat` / `--lon` sont réglés), matériel, prix du MULTIPASS, adresse publique et
//! relai de la coopérative. Les noms de tags sont ceux d'`ECONOMY.broadcast.sh` (legacy) : les tableaux de bord
//! existants (`heartbox.js`, vue LIVE d'astroport.one) les lisent sans changement.
//!
//! Fraîcheur : publication au démarrage, dès que le nombre de comptes ou l'ouverture des inscriptions change (au plus
//! une fois toutes les [`MIN_GAP_SECS`]), toutes les [`EVERY_SECS`] et après la clôture de la nuit (20h12).
//!
//! Où : relai local, relais `--relay`, et **`wss://relay.<zone>`**, la zone DNS de la configuration OVH de la
//! coopérative (`OVH_ZONE`) : c'est le relai commun de l'UPlanet, celui que lisent la vue LIVE et l'annuaire.
//!
//! Avec le plugin système `energy` (dépôt `astroportd-plugins`), la balise porte aussi la consommation et la production
//! d'énergie de la station (tags `hw:energy_*`, `hw:solar_*` et contenu `hardware.energy` / `hardware.solar`, voir
//! [`crate::energy`]).
//!
//! Maillage : le tag `p2p:addrs` donne les adresses par lesquelles **les autres stations de l'UPlanet** peuvent joindre
//! celle-ci (adresse publique annoncée, place réservée chez une station relais), jamais ses adresses de réseau local.
//! Chaque station relit l'annuaire et joint les stations sœurs qu'elle ne connaît pas encore ([`Stations::p2p_addrs`]) :
//! c'est ainsi qu'une station derrière une box trouve les autres sans qu'aucun Capitaine ait à copier d'adresse.
//!
//! L'annuaire relit ces mêmes relais toutes les [`REFRESH_SECS`] et rend les stations de **la même UPlanet**
//! (`swarm_id`), vues depuis moins de [`MAX_AGE_SECS`] : c'est ce que sert `GET /api/v1/stations` (page `/stations`),
//! pour qu'un futur membre trouve la station la plus proche qui a encore de la place.

use std::sync::Arc;
use std::time::Duration;

use astro_bro::publisher::Publisher;
use astro_core::{ActivityBus, Amount};
use astro_db::Db;
use astro_nostr_proto::{Filter, UnsignedEvent, kind};
use astro_p2p::routing::Hardware;
use astro_sync::{Ingested, RelayClient, WsClient, ingest_event};
use serde_json::{Value, json};
use tokio::sync::{Notify, OnceCell, watch};

use crate::register::Registrar;

/// Publication complète au moins toutes les 6 heures.
pub const EVERY_SECS: u64 = 6 * 3_600;
/// Écart minimal entre deux publications dues à un changement de places.
pub const MIN_GAP_SECS: u64 = 120;
/// Relecture de l'annuaire sur les relais.
pub const REFRESH_SECS: u64 = 15 * 60;
/// Une station muette depuis plus de 12 heures sort de l'annuaire : deux balises manquées (une toutes les 6 h).
/// Le legacy, qui ne publie qu'une fois par semaine, n'y figure donc plus.
pub const MAX_AGE_SECS: u64 = 12 * 3_600;
/// Étiquette des monnaies des autres UPlanet servies par la station : `« <sigle> <nom>|<sigle> <nom> »`.
pub const CURRENCIES_TAG: &str = "uplanet:currencies";
/// Étiquette du compte technique d'hébergement de la station (ss58) : l'adresse où la payer, jamais celle du NODE.
pub const HOSTING_TAG: &str = "hosting:g1pub";

/// `« Â Âstro|☕ Café »` → `[{ symbol, name }]` (8 au plus, chaque partie bornée).
pub fn parse_currencies(v: &str) -> Vec<Value> {
    v.split('|')
        .filter_map(|c| c.trim().split_once(' '))
        .filter(|(s, n)| !s.is_empty() && !n.trim().is_empty())
        .take(8)
        .map(|(s, n)| json!({ "symbol": s.chars().take(8).collect::<String>(), "name": n.trim().chars().take(32).collect::<String>() }))
        .collect()
}

/// Délai avant la première publication : le relai local et le maillage démarrent.
const FIRST_DELAY_SECS: u64 = 20;
/// Pas de la boucle : relevé du nombre de comptes.
const TICK_SECS: u64 = 60;
/// Propriétaire des réclamations d'ingestion de l'annuaire.
const CLAIM_OWNER: &str = "stations";

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Coordonnée arrondie à la case UMAP (0,01°, comme `NOSTR.UMAP.refresh.sh`).
pub fn umap_coord(v: f64) -> String {
    let s = format!("{v:.2}");
    if s == "-0.00" { "0.00".to_owned() } else { s }
}

/// Cellules géographiques d'un point, comme `Umap_geonostr.sh` : UMAP (0,01°), SECTOR (0,1°, dernier chiffre retiré), REGION (1°, partie entière).
/// Ce sont elles qui rattachent une station à ses flux locaux (les « bonnes nouvelles » de 20h12).
pub fn cells(lat: f64, lon: f64) -> [(&'static str, String); 3] {
    let (la, lo) = (umap_coord(lat), umap_coord(lon));
    let cut = |v: &str| v[..v.len() - 1].to_owned();
    let int = |v: &str| v.split('.').next().unwrap_or(v).to_owned();
    [("UMAP", format!("{la}, {lo}")), ("SECTOR", format!("{}, {}", cut(&la), cut(&lo))), ("REGION", format!("{}, {}", int(&la), int(&lo)))]
}

/// Espace `kv` de la candidature (clé `candidate`) : `{ note, at }`.
pub const CANDIDATE_SCOPE: &str = "station";
/// Longueur maximale du mot de la candidature.
pub const CANDIDATE_NOTE_MAX: usize = 280;

/// Candidature de la station pour rejoindre une UPlanet Ẑen, posée par son Capitaine : `(mot, depuis)`. Elle part dans la
/// balise (`candidate:zen`, `candidate:note`, `candidate:contact` = clé du Capitaine pour lui écrire), que lisent l'annuaire,
/// la carte et l'essaim : un Capitaine d'UPlanet Ẑen la voit et peut lui envoyer un jeton de parrainage par message.
pub async fn candidate(db: &Db) -> Option<(String, i64)> {
    let raw: Option<(String, i64)> = db.readers().read(|c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT value, updated_at FROM kv WHERE scope = ?1 AND key = 'candidate'", [CANDIDATE_SCOPE], |r| Ok((r.get(0)?, r.get(1)?))))?)).await.ok().flatten();
    raw.map(|(v, at)| (serde_json::from_str::<Value>(&v).ok().and_then(|j| j["note"].as_str().map(str::to_owned)).unwrap_or_default(), at))
}

/// Relai commun de l'UPlanet : `wss://relay.<zone OVH de la coopérative>`.
pub async fn coop_relay(db: &Db, uplanet_name: &str) -> Option<String> {
    crate::coop_config::domain(db, uplanet_name).await.map(|zone| format!("wss://relay.{zone}"))
}

/// Identité publique d'une UPlanet et de la station qui la regarde (commune à la balise et à l'annuaire).
pub struct Stations {
    db: Arc<Db>,
    uplanet_name: String,
    peer_id: Option<String>,
    swarm: OnceCell<String>,
    keys: OnceCell<PublicKeys>,
}

/// Identités publiques de l'UPlanet, calculées une fois (dérivations lentes) : ce que `GET /12345` et `/UPLANET/*` publient.
#[derive(Debug, Clone)]
pub struct PublicKeys {
    /// `UPLANETG1PUB` : portefeuille `<UPLANETNAME>` (identité de l'essaim).
    pub g1pub: String,
    /// `UPLANETNAME_G1` : portefeuille coopératif `<UPLANETNAME>.G1`.
    pub name_g1: String,
    /// Clé Nostr de `<UPLANETNAME>` (`/UPLANET/HEX`).
    pub hex: String,
    /// Clé Nostr de `<UPLANETNAME>.G1` (`/UPLANET/G1HEX`).
    pub g1hex: String,
}

impl Stations {
    /// Annuaire de l'UPlanet `uplanet_name`, vu par la station `peer_id`.
    pub fn new(db: Arc<Db>, uplanet_name: String, peer_id: Option<String>) -> Self {
        Self { db, uplanet_name, peer_id, swarm: OnceCell::new(), keys: OnceCell::new() }
    }

    /// `swarm_id` de l'UPlanet : adresse ss58 du portefeuille `<UPLANETNAME>` (calculée une fois).
    pub async fn swarm_id(&self) -> Result<String, String> {
        self.swarm
            .get_or_try_init(|| async {
                let name = self.uplanet_name.clone();
                tokio::task::spawn_blocking(move || crate::coop_wallets::uplanet_g1pub(&name)).await.map_err(|e| e.to_string())?
            })
            .await
            .cloned()
    }

    /// Nom de l'UPlanet (`UPLANETNAME`).
    pub fn uplanet_name(&self) -> &str {
        &self.uplanet_name
    }

    /// Identités publiques de l'UPlanet (calculées une fois, hors du fil asynchrone).
    pub async fn public_keys(&self) -> Result<&PublicKeys, String> {
        self.keys
            .get_or_try_init(|| async {
                let name = self.uplanet_name.clone();
                let g1pub = self.swarm_id().await?;
                tokio::task::spawn_blocking(move || {
                    Ok::<_, String>(PublicKeys { g1pub, name_g1: crate::coop_wallets::uplanet_name_g1(&name)?, hex: crate::coop_wallets::uplanet_nostr_hex(&name)?, g1hex: crate::coop_config::coop_keys(&name)?.1 })
                })
                .await
                .map_err(|e| e.to_string())?
            })
            .await
    }

    /// Stations de la même UPlanet vues depuis moins de [`MAX_AGE_SECS`], la plus récente d'abord (une ligne par
    /// station : un même PeerID publié par deux clés, NODE et Capitaine dans le legacy, ne compte qu'une fois).
    pub async fn list(&self, at: u64) -> Result<Value, String> {
        let swarm = self.swarm_id().await?;
        let since = i64::try_from(at.saturating_sub(MAX_AGE_SECS)).unwrap_or(0);
        let rows: Vec<(String, i64)> = self
            .db
            .readers()
            .read(move |c| {
                let mut s = c.prepare("SELECT value, updated_at FROM kv WHERE scope = 'economic_health' AND updated_at >= ?1 ORDER BY updated_at DESC")?;
                Ok(s.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?)
            })
            .await
            .map_err(|e| e.to_string())?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for (value, updated) in rows {
            let Ok(v) = serde_json::from_str::<Value>(&value) else { continue };
            let Some(row) = station_row(&v, &swarm, self.peer_id.as_deref(), updated) else { continue };
            if seen.insert(row["station"].as_str().unwrap_or_default().to_owned()) {
                out.push(row);
            }
        }
        Ok(json!({ "swarm_id": swarm, "self": self.peer_id, "max_age_secs": MAX_AGE_SECS, "stations": out }))
    }
}

/// Tag des adresses de maillage (séparées par des espaces).
pub const P2P_TAG: &str = "p2p:addrs";
/// Adresses de maillage publiées par une station, au plus.
pub const MAX_P2P_ADDRS: usize = 8;

/// Adresses de maillage lisibles d'une balise : chacune finit par le PeerID de la station qui publie.
fn p2p_addrs_of(value: Option<&str>, station: &str) -> Vec<String> {
    value
        .unwrap_or_default()
        .split_whitespace()
        .filter(|a| crate::mesh_admin::parse_station(a).is_ok_and(|(_, p)| p.to_string() == station))
        .take(MAX_P2P_ADDRS)
        .map(str::to_owned)
        .collect()
}

impl Stations {
    /// Adresses de maillage des **autres** stations de l'UPlanet, d'après leurs balises récentes.
    pub async fn p2p_addrs(&self, at: u64) -> Vec<(astro_p2p::Multiaddr, astro_p2p::PeerId)> {
        let Ok(list) = self.list(at).await else { return Vec::new() };
        list["stations"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter(|r| r["self"] != Value::Bool(true))
                    .flat_map(|r| r["p2p"].as_array().cloned().unwrap_or_default())
                    .filter_map(|a| a.as_str().and_then(|a| crate::mesh_admin::parse_station(a).ok()))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Une station de l'annuaire, depuis le résumé projeté d'un 30850 (`{ tags: { nom: valeur } }`) ; `None` si elle
/// n'est pas de l'UPlanet `swarm` ou n'a pas de PeerID.
pub fn station_row(summary: &Value, swarm: &str, me: Option<&str>, updated: i64) -> Option<Value> {
    let tags = summary.get("tags")?;
    let tag = |k: &str| tags.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
    if tag("swarm_id")? != swarm {
        return None;
    }
    let station = tag("station")?;
    let num = |k: &str| tag(k).and_then(|v| v.parse::<f64>().ok()).filter(|n| n.is_finite());
    let count = |k: &str| tag(k).and_then(|v| v.parse::<u64>().ok());
    let (lat, lon) = match (num("geo:lat"), num("geo:lon")) {
        // 0,0 : position inconnue (le legacy publie `${STATION_LAT:-0}`).
        (Some(la), Some(lo)) if (la != 0.0 || lo != 0.0) && la.abs() <= 90.0 && lo.abs() <= 180.0 => (Some(la), Some(lo)),
        _ => (None, None),
    };
    let used = count("capacity:multipass_used").unwrap_or(0);
    let total = count("capacity:multipass_total").unwrap_or(0);
    // `register:open` n'existe que chez astroportd ; le legacy n'annonce que ses places (0 = sans limite).
    let astroportd = tag("register:open").is_some();
    let open = match tag("register:open") {
        Some(v) => v == "true",
        None => total == 0 || used < total,
    };
    let url = tag("url").or_else(|| tag("station:url")).filter(|u| u.starts_with("https://") || u.starts_with("http://")).map(|u| u.trim_end_matches('/').to_owned());
    let join = url.as_ref().map(|u| format!("{u}/register"));
    Some(json!({
        "station": station,
        "name": tag("station:name").map_or_else(|| format!("…{}", &station[station.len().saturating_sub(8)..]), str::to_owned),
        "self": me == Some(station),
        "url": url,
        "join": join,
        "relay": tag("relay"),
        "p2p": p2p_addrs_of(tag(P2P_TAG), station),
        "lat": lat,
        "lon": lon,
        // La machine est-elle vraiment dans la case annoncée ? Faux : station inscrite à cet endroit mais hébergée ailleurs
        // (hôtel). Absent chez le legacy : présente.
        "present": tag("geo:present") != Some("false"),
        "used": used,
        "total": total,
        "open": open,
        "astroportd": astroportd,
        "tier": tag("hw:tier").unwrap_or("light").to_ascii_lowercase(),
        "power": num("hw:power_score").unwrap_or(0.0),
        "gpu_gb": num("hw:gpu_vram_gb").unwrap_or(0.0),
        "cpu_cores": count("hw:cpu_cores"),
        "ram_gb": num("hw:ram_gb"),
        // Stockage annoncé (astroportd ≥ 2.0 ; absent chez le legacy) : place libre et taille du disque des blobs, en Go.
        "storage_free_gb": count("storage:free_gb"),
        "storage_total_gb": count("storage:total_gb"),
        "software": tag("software"),
        "price": tag("price:multipass"),
        "paf_cents": count("paf:machine"),
        "health": tag("health:status").unwrap_or("unknown"),
        "week": tag("week"),
        // UPlanet et charte : de quoi les présenter et filtrer sur une carte.
        "uplanet": tag("uplanet:name"),
        "charter_version": tag("charter:version"),
        "coop": tag("coop"),
        // Où payer la station : son compte technique d'hébergement (adresse vérifiée, sinon rien).
        "hosting": tag(HOSTING_TAG).filter(|a| a.parse::<astro_duniter::Account>().is_ok()),
        // Monnaies des autres UPlanet servies par la station : [{ symbol, name }].
        "currencies": tag(CURRENCIES_TAG).map(parse_currencies).unwrap_or_default(),
        // Candidate pour rejoindre une UPlanet Ẑen : son mot, et la clé de son Capitaine pour lui écrire.
        "candidate": tag("candidate:zen") == Some("true"),
        "candidate_note": tag("candidate:note"),
        "contact": tag("candidate:contact").filter(|h| astro_nostr_proto::is_hex64(h)),
        "at": summary.get("created_at").and_then(Value::as_i64).unwrap_or(updated),
    }))
}

/// État des places, pour décider d'une publication anticipée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seats {
    used: u64,
    open: bool,
}

/// Les moyens de la balise.
pub struct Beacon<P: Publisher> {
    /// Base `uplanet.db`.
    pub db: Arc<Db>,
    /// Clé du NODE : signe la balise.
    pub node_secret: [u8; 32],
    /// Relai local + relais `--relay`.
    pub publisher: Arc<P>,
    /// Client WebSocket (publication et lecture sur le relai de la coopérative).
    pub client: WsClient,
    /// Relais `--relay` (relus par l'annuaire).
    pub relays: Vec<String>,
    /// Inscriptions : places et ouverture.
    pub registrar: Arc<Registrar>,
    /// Annuaire (UPlanet, PeerID).
    pub stations: Arc<Stations>,
    /// Nom affiché (`station:name`).
    pub name: String,
    /// Adresse publique (`https://…`).
    pub public_url: Option<String>,
    /// Position (`--lat`, `--lon`), publiée arrondie à la case UMAP.
    pub geo: std::sync::Arc<crate::station_geo::GeoSource>,
    /// Matériel mesuré au démarrage.
    pub hardware: Hardware,
    /// Loyer hebdomadaire du MULTIPASS.
    pub weekly_rent: Amount,
    /// Charges hebdomadaires (PAF).
    pub weekly_costs: Amount,
    /// Dossier de la station (celui de `uplanet.db`) : les plugins système y déposent leurs données (`plugins/<nom>/`).
    pub station_home: Option<std::path::PathBuf>,
    /// Réveil (fin de la nuit, changement de réglage).
    pub nudge: Arc<Notify>,
    /// Journal d'activité.
    pub activity: Option<ActivityBus>,
    /// Maillage de la station : ses places réservées chez les relais sont annoncées.
    pub p2p: Option<astro_p2p::P2pHandle>,
    /// Adresses publiques de maillage annoncées telles quelles (`--p2p-external`, entrée de la station dans `P2P_RELAYS`).
    pub p2p_announce: Vec<astro_p2p::Multiaddr>,
    /// Dossier des blobs : sa place libre et sa taille sont annoncées (`storage:free_gb`, `storage:total_gb`), pour que
    /// l'essaim sache combien il peut encore garder.
    pub blobs_dir: Option<std::path::PathBuf>,
    /// Couche économique d'une UPlanet Ẑen lancée par `planes` : elle signe avec le **même NODE** qu'ORIGIN, et un 30850 est
    /// remplaçable (une seule balise par clé et par `d`). Publiée sur le relai ORIGIN, sa balise effacerait celle d'ORIGIN
    /// (la station disparaît de la carte et des annuaires). Elle n'y est donc jamais annoncée : ses stations sœurs la
    /// trouvent par l'étiquette `uplanet:serves` de la balise d'ORIGIN.
    pub shares_origin_node: bool,
}

/// Les relais où la balise de cette UPlanet ne doit pas aller : ceux d'ORIGIN, si la couche partage le NODE d'ORIGIN.
fn keeps_off_origin(shares_origin_node: bool, relay: &str) -> bool {
    shares_origin_node && crate::coop_config::is_default_origin_relay(relay)
}

/// Place libre et taille du disque qui porte `dir`, en Go entiers (`None` : illisible).
pub fn storage_gb(dir: &std::path::Path) -> Option<(u64, u64)> {
    let st = rustix::fs::statvfs(dir).ok()?;
    const GB: u64 = 1_000_000_000;
    Some((st.f_bavail.saturating_mul(st.f_frsize) / GB, st.f_blocks.saturating_mul(st.f_frsize) / GB))
}

impl<P: Publisher> Beacon<P> {
    /// Adresses de maillage annoncées : publiques, puis places chez les relais ; toutes finissent par le PeerID.
    pub fn p2p_addrs(&self) -> Vec<String> {
        let Some(h) = &self.p2p else { return Vec::new() };
        let me = h.peer_id();
        let with_me = |a: &astro_p2p::Multiaddr| {
            let t = a.to_string();
            if t.ends_with(&format!("/p2p/{me}")) { t } else { format!("{t}/p2p/{me}") }
        };
        let circuits = h.listen_addrs().into_iter().filter(|a| a.to_string().contains("/p2p-circuit"));
        let mut out: Vec<String> = Vec::new();
        for a in self.p2p_announce.iter().cloned().chain(circuits) {
            let t = with_me(&a);
            if !out.contains(&t) {
                out.push(t);
            }
        }
        out.truncate(MAX_P2P_ADDRS);
        out
    }

    async fn seats(&self) -> Result<Seats, String> {
        let limits = self.registrar.limits();
        let used = self.registrar.hosted_accounts().await.map_err(|e| e.to_string())?;
        let open = limits.open && !self.registrar.awaiting_captain().await && (limits.max_accounts == 0 || used < limits.max_accounts);
        Ok(Seats { used, open })
    }

    /// Tags complets de la balise à l'instant `at`.
    pub async fn tags(&self, at: u64) -> Result<Vec<Vec<String>>, String> {
        let levels = crate::levels::for_week(&self.db, at, self.weekly_costs.0).await;
        let (_, _, mut tags) = crate::solar_cron::health_tags(&self.db, at, Amount(levels.total())).await?;
        let seats = self.seats().await?;
        let swarm = self.stations.swarm_id().await?;
        let mut add = |k: &str, v: String| tags.push(vec![k.to_owned(), v]);
        add("t", "uplanet".into());
        add("t", "economic-health".into());
        if let Some(p) = &self.stations.peer_id {
            add("station", p.clone());
        }
        add("station:name", self.name.clone());
        // Où payer cette station (services, abonnements) : son compte technique d'hébergement, jamais le NODE (qui ne reçoit
        // pas de Ẑen). Adresse publique figée à la première dérivation ; absente tant que la station ne l'a pas dérivée.
        if let Some(a) = crate::coop_wallets::pinned_hosting_address(&self.db).await {
            add(HOSTING_TAG, a);
        }
        add("swarm_id", swarm.clone());
        add("constellation", swarm);
        // Identité de l'UPlanet : nom, charte (version, empreinte) et clé de la coopérative, dont la configuration publiée
        // (kind 30800 `d=cooperative-config`) porte le texte de la charte.
        if let Ok((_, coop)) = crate::coop_config::coop_keys(&self.stations.uplanet_name) {
            let charter = crate::coop_config::charter_of(crate::coop_config::load(&self.db, &coop).await.as_ref());
            if let Some(n) = charter.name {
                add("uplanet:name", n);
            }
            add("charter:version", charter.version);
            add("charter:sha256", charter.sha256);
            add("coop", coop);
        }
        // Monnaies des autres UPlanet que cette station sert dans le même processus (Âstro, caisses) : la carte les montre sur
        // la station, sans lister ces UPlanet à part. Une seule étiquette, « <sigle> <nom>|… ».
        let mut currencies = Vec::new();
        for (_, g) in crate::hosting_payer::others(&self.db).into_iter().filter(|(_, g)| g.registrar().uplanet_name() != crate::init::ORIGIN_UPLANETNAME) {
            let look = g.look().await;
            let clean = |k: &str| look[k].as_str().map(|v| v.replace(['|', '\n'], " ").trim().chars().take(32).collect::<String>()).filter(|v| !v.is_empty());
            if let (Some(sym), Some(name)) = (clean("symbol"), clean("currency")) {
                currencies.push(format!("{sym} {name}"));
            }
        }
        if !currencies.is_empty() {
            add(CURRENCIES_TAG, currencies.join("|"));
        }
        // Les UPlanet Ẑen que cette station sert, par leur empreinte courte : leurs stations sœurs y trouvent le relai de chacune
        // sur le nœud d'ORIGIN ([`crate::uplanet_mesh`]). Seule ORIGIN l'annonce : c'est sa balise que tout le maillage lit.
        if crate::init::is_origin(&self.stations.uplanet_name) {
            let served: Vec<String> = crate::hosting_payer::others(&self.db).into_iter().map(|(_, g)| g.registrar().uplanet_name().to_owned()).collect();
            if let Some(v) = crate::uplanet_mesh::serves_value(served.iter().map(String::as_str)) {
                add(crate::uplanet_mesh::SERVES_TAG, v);
            }
        }
        if let Some(u) = self.public_url.as_ref().filter(|u| u.starts_with("https://") || u.starts_with("http://")) {
            let u = u.trim_end_matches('/').to_owned();
            add("url", u.clone());
            add("station:url", u);
        }
        if let Some(r) = coop_relay(&self.db, &self.stations.uplanet_name).await {
            add("relay", r);
        }
        if let Some(g) = self.geo.get().await {
            add("geo:lat", umap_coord(g.lat));
            add("geo:lon", umap_coord(g.lon));
            // La machine est-elle vraiment dans cette case ? Une station sans ce tag (ancienne) compte comme présente.
            add("geo:present", g.present.to_string());
        }
        add("capacity:multipass_used", seats.used.to_string());
        add("capacity:multipass_total", self.registrar.limits().max_accounts.to_string());
        add("register:open", seats.open.to_string());
        add("price:multipass", self.weekly_rent.to_string());
        if let Some((note, _)) = candidate(&self.db).await {
            add("candidate:zen", "true".into());
            if !note.is_empty() {
                add("candidate:note", note.chars().take(CANDIDATE_NOTE_MAX).collect());
            }
            if let Some(cap) = self.registrar.current_captain().await {
                add("candidate:contact", cap);
            }
        }
        add("cost:paf", Amount(levels.total()).to_string());
        // PAF de la machine : le niveau ARMATEUR (un tiers de la charge 3×PAF tant que le Capitaine n'a rien fixé), en centimes de Ẑ.
        add("paf:machine", levels.armateur.to_string());
        let hw = self.hardware;
        add("hw:tier", hw.tier().label().to_ascii_lowercase());
        add("hw:power_score", format!("{:.0}", hw.score()));
        add("hw:cpu_cores", hw.cpu_cores.to_string());
        add("hw:ram_gb", format!("{:.1}", hw.ram_gb));
        add("hw:gpu_vram_gb", format!("{:.0}", hw.vram_gb));
        if let Some((free, total)) = self.blobs_dir.as_deref().and_then(storage_gb) {
            add("storage:free_gb", free.to_string());
            add("storage:total_gb", total.to_string());
        }
        add("software", format!("astroportd/{}", env!("CARGO_PKG_VERSION")));
        let p2p = self.p2p_addrs();
        if !p2p.is_empty() {
            add(P2P_TAG, p2p.join(" "));
        }
        Ok(tags)
    }

    /// Signe et publie la balise : relai local, relais `--relay`, puis relai de la coopérative. Réussie dès qu'un
    /// relai l'accepte ; rend le compte rendu.
    pub async fn publish(&self, at: u64) -> Result<String, String> {
        let mut tags = self.tags(at).await?;
        // Énergie (plugin `energy`) : seulement des mesures à jour, sous les noms du rapport d'Astroport.ONE.
        let mut content = String::new();
        if let Some(crate::energy::Energy::Fresh(r)) = self.station_home.as_deref().map(|h| crate::energy::read(h, at)) {
            tags.extend(crate::energy::beacon_tags(&r));
            content = crate::energy::beacon_content(&r).map(|v| v.to_string()).unwrap_or_default();
        }
        let event = UnsignedEvent { created_at: at, kind: kind::ECONOMIC_HEALTH, tags, content }.sign(&self.node_secret).map_err(|e| e.to_string())?;
        let id = event.id[..12].to_owned();
        let local = self.publisher.publish(event.clone()).await;
        let mut notes = Vec::new();
        let mut accepted = local.is_ok();
        if let Err(e) = &local {
            notes.push(e.clone());
        }
        let coop = coop_relay(&self.db, &self.stations.uplanet_name).await;
        if let Some(coop) = coop.clone().filter(|r| !self.relays.contains(r) && !keeps_off_origin(self.shares_origin_node, r)) {
            match self.client.publish(&coop, &event).await {
                Ok((true, _)) => accepted = true,
                Ok((false, why)) => notes.push(format!("{coop} : {why}")),
                Err(e) => notes.push(format!("{coop} : {e}")),
            }
        }
        // Station raccordée à ORIGIN : la balise est aussi annoncée sur le relai ORIGIN, qui réunit toutes les UPlanet (carte
        // des stations). Une station ẐEN seule n'a pas de relai ORIGIN : sa balise reste dans sa constellation.
        let origins = crate::coop_config::origin_relays(&self.db, &self.stations.uplanet_name).await;
        for origin in origins.iter().filter(|r| !self.relays.contains(r) && coop.as_ref() != Some(r) && !self.shares_origin_node) {
            if let Err(e) | Ok((false, e)) = self.client.publish(origin, &event).await.map_err(|e| e.to_string()) {
                notes.push(format!("{origin} : {e}"));
            }
        }
        match (accepted, notes.is_empty()) {
            (true, true) => Ok(format!("balise 30850 publiée ({id})")),
            (true, false) => Ok(format!("balise 30850 publiée ({id}) ; refusée par : {}", notes.join(" ; "))),
            (false, _) => Err(format!("balise 30850 non publiée : {}", notes.join(" ; "))),
        }
    }

    /// Relit les 30850 récents sur les relais `--relay` et celui de la coopérative ; rend le nombre de nouveaux.
    pub async fn refresh(&self, at: u64) -> Result<usize, String> {
        let mut relays = self.relays.clone();
        if let Some(coop) = coop_relay(&self.db, &self.stations.uplanet_name).await.filter(|r| !relays.contains(r)) {
            relays.push(coop);
        }
        // ORIGIN : toutes les stations ORIGIN s'annoncent sur le relai de la carte ; l'annuaire le relit pour les connaître.
        if self.stations.uplanet_name == crate::init::ORIGIN_UPLANETNAME {
            for r in crate::coop_config::origin_relays(&self.db, &self.stations.uplanet_name).await {
                if !relays.contains(&r) {
                    relays.push(r);
                }
            }
        }
        let filter = Filter {
            kinds: Some(vec![kind::ECONOMIC_HEALTH]),
            since: Some(at.saturating_sub(MAX_AGE_SECS)),
            limit: Some(500),
            tags: [('d', vec!["economic-health".to_owned()])].into_iter().collect(),
            ..Filter::default()
        };
        let (mut fresh, mut errors) = (0, Vec::new());
        for relay in &relays {
            match self.client.fetch(relay, &filter).await {
                Ok(events) => {
                    for e in events.into_iter().filter(|e| e.kind == kind::ECONOMIC_HEALTH) {
                        if matches!(ingest_event(self.db.writer(), e, CLAIM_OWNER).await, Ok(Ingested::Inserted)) {
                            fresh += 1;
                        }
                    }
                }
                Err(e) => errors.push(format!("{relay} : {e}")),
            }
        }
        if !relays.is_empty() && errors.len() == relays.len() {
            return Err(errors.join(" ; "));
        }
        Ok(fresh)
    }

    fn tell(&self, kind: &str, msg: String) {
        match &self.activity {
            Some(bus) => {
                bus.publish(kind, "beacon", msg, None);
            }
            None => println!("{msg}"),
        }
    }

    /// Boucle : publication au démarrage, sur changement de places, toutes les [`EVERY_SECS`] et sur réveil ;
    /// relecture de l'annuaire toutes les [`REFRESH_SECS`].
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        tokio::select! { () = tokio::time::sleep(Duration::from_secs(FIRST_DELAY_SECS)) => {}, _ = stop.changed() => return }
        let (mut last_pub, mut last_refresh, mut last_seats, mut last_error) = (0u64, 0u64, None::<Seats>, None::<String>);
        let mut nudged = true;
        loop {
            let at = now();
            let seats = self.seats().await.ok();
            let changed = seats.is_some() && seats != last_seats && at.saturating_sub(last_pub) >= MIN_GAP_SECS;
            if nudged || changed || at.saturating_sub(last_pub) >= EVERY_SECS {
                match self.publish(at).await {
                    Ok(msg) => {
                        last_seats = seats;
                        if last_error.take().is_some() || last_pub == 0 {
                            self.tell("system", msg);
                        }
                    }
                    // Une même erreur n'est dite qu'une fois ; la suivante réessaie au prochain pas.
                    Err(e) => {
                        if last_error.as_ref() != Some(&e) {
                            self.tell("alert", e.clone());
                            last_error = Some(e);
                        }
                    }
                }
                last_pub = at;
            }
            if at.saturating_sub(last_refresh) >= REFRESH_SECS {
                if let Err(e) = self.refresh(at).await {
                    eprintln!("annuaire des stations : {e}");
                }
                last_refresh = at;
            }
            nudged = false;
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(TICK_SECS)) => {},
                () = self.nudge.notified() => nudged = true,
                _ = stop.changed() => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn la_couche_ẑen_du_meme_node_n_ecrase_pas_la_balise_d_origin() {
        let origin = crate::coop_config::DEFAULT_ORIGIN_RELAY;
        assert!(keeps_off_origin(true, origin), "couche Ẑen sur le NODE d'ORIGIN : jamais sur le relai ORIGIN");
        assert!(!keeps_off_origin(true, "wss://relay.autre.org"), "son propre relai reste permis");
        assert!(!keeps_off_origin(false, origin), "ORIGIN annonce toujours sur son relai");
        for gite in crate::coop_config::ORIGIN_GITE_RELAYS {
            assert!(keeps_off_origin(true, gite), "les gîtes d'ORIGIN sont ORIGIN aussi : {gite}");
        }
    }

    use super::*;

    fn summary(tags: &[(&str, &str)], at: i64) -> Value {
        json!({ "created_at": at, "tags": tags.iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect::<serde_json::Map<_, _>>() })
    }

    #[test]
    fn cells_follow_the_legacy_truncation() {
        let c = cells(43.61456, 1.44419);
        assert_eq!((c[0].1.as_str(), c[1].1.as_str(), c[2].1.as_str()), ("43.61, 1.44", "43.6, 1.4", "43, 1"));
    }

    #[test]
    fn coordinates_are_rounded_to_the_umap_cell() {
        assert_eq!((umap_coord(43.60456), umap_coord(1.44419), umap_coord(-0.001)), ("43.60".to_owned(), "1.44".to_owned(), "0.00".to_owned()));
    }

    #[test]
    fn a_legacy_station_of_the_same_uplanet_is_listed_with_its_seats_and_its_g1_page() {
        let s = summary(&[("station", "12D3KooWlibra"), ("station:name", "libra"), ("swarm_id", "g1X"), ("geo:lat", "46.16"), ("geo:lon", "-1.14"), ("capacity:multipass_used", "5"), ("capacity:multipass_total", "0"), ("station:url", "https://u.exemple.org/"), ("hw:tier", "standard")], 100);
        let row = station_row(&s, "g1X", Some("12D3KooWme"), 90).unwrap();
        assert_eq!((row["name"].as_str(), row["open"].as_bool(), row["self"].as_bool()), (Some("libra"), Some(true), Some(false)), "0 place annoncée = sans limite");
        assert_eq!((row["join"].as_str(), row["lat"].as_f64(), row["astroportd"].as_bool()), (Some("https://u.exemple.org/register"), Some(46.16), Some(false)));
        assert!(station_row(&s, "g1Autre", None, 90).is_none(), "une autre UPlanet n'apparaît pas");
    }

    #[test]
    fn a_station_lists_the_currencies_of_its_other_uplanets() {
        assert_eq!(parse_currencies("Â Âstro|☕ Café du coin| |sanssigle"), vec![json!({ "symbol": "Â", "name": "Âstro" }), json!({ "symbol": "☕", "name": "Café du coin" })], "une partie sans sigle ou sans nom est ignorée");
        assert_eq!(parse_currencies(&"Ẑ Zen|".repeat(20)).len(), 8, "8 monnaies au plus");
        let s = summary(&[("station", "12D3KooWlibra"), ("swarm_id", "g1X"), (CURRENCIES_TAG, "Â Âstro")], 100);
        assert_eq!(station_row(&s, "g1X", None, 90).unwrap()["currencies"], json!([{ "symbol": "Â", "name": "Âstro" }]));
        let none = summary(&[("station", "12D3KooWlibra"), ("swarm_id", "g1X")], 100);
        assert_eq!(station_row(&none, "g1X", None, 90).unwrap()["currencies"], json!([]), "sans l'étiquette : liste vide");
    }

    #[test]
    fn a_station_says_where_to_pay_it() {
        let wallet = astro_duniter::Account([7; 32]).ss58();
        let s = summary(&[("station", "12D3KooWme"), ("swarm_id", "g1X"), (HOSTING_TAG, wallet.as_str())], 100);
        assert_eq!(station_row(&s, "g1X", None, 90).unwrap()["hosting"], json!(wallet));
        let bad = summary(&[("station", "12D3KooWme"), ("swarm_id", "g1X"), (HOSTING_TAG, "pas-une-adresse")], 100);
        assert!(station_row(&bad, "g1X", None, 90).unwrap()["hosting"].is_null(), "une adresse invalide n'est pas relayée");
        let none = summary(&[("station", "12D3KooWme"), ("swarm_id", "g1X")], 100);
        assert!(station_row(&none, "g1X", None, 90).unwrap()["hosting"].is_null());
    }

    #[test]
    fn an_astroportd_station_says_itself_whether_it_accepts_members() {
        let full = summary(&[("station", "12D3KooWme"), ("swarm_id", "g1X"), ("register:open", "false"), ("capacity:multipass_used", "3"), ("capacity:multipass_total", "500"), ("url", "https://st.exemple.org"), ("geo:lat", "0"), ("geo:lon", "0")], 100);
        let row = station_row(&full, "g1X", Some("12D3KooWme"), 90).unwrap();
        assert_eq!((row["open"].as_bool(), row["self"].as_bool(), row["join"].as_str()), (Some(false), Some(true), Some("https://st.exemple.org/register")), "fermée par son Capitaine malgré les places");
        assert!(row["lat"].is_null(), "0,0 = position inconnue");
        assert_eq!(row["present"], json!(true), "sans `geo:present`, la machine est supposée présente");
        let hosted = summary(&[("station", "12D3KooWh"), ("swarm_id", "g1X"), ("geo:present", "false")], 100);
        assert_eq!(station_row(&hosted, "g1X", None, 90).unwrap()["present"], json!(false), "inscrite ici, hébergée ailleurs");
        assert!(station_row(&summary(&[("swarm_id", "g1X")], 1), "g1X", None, 1).is_none(), "sans PeerID, pas de station");
    }
    #[test]
    fn only_mesh_addresses_of_the_publishing_station_are_kept() {
        let me = "12D3KooWRxhgiLtvqhypB6uyQNbDD1D6wMV7Zt6vYYZF68czb9aG";
        let relay = "12D3KooWKnDdG3iXw9eTFijk3EWSunZcFi54Zka4wmtqtt6rPxc8";
        let via = format!("/dns4/relais.exemple.org/tcp/4101/p2p/{relay}/p2p-circuit/p2p/{me}");
        let public = format!("/ip4/203.0.113.7/tcp/4101/p2p/{me}");
        let other = format!("/ip4/198.51.100.1/tcp/4101/p2p/{relay}");
        let s = summary(&[("station", me), ("swarm_id", "g1X"), (P2P_TAG, &format!("{via} {public} {other} n-importe-quoi"))], 100);
        let row = station_row(&s, "g1X", None, 90).unwrap();
        assert_eq!(row["p2p"], json!([via, public]), "une adresse qui désigne une autre station, ou illisible, est écartée");
        assert_eq!(station_row(&summary(&[("station", me), ("swarm_id", "g1X")], 100), "g1X", None, 90).unwrap()["p2p"], json!([]));
    }

    /// Candidate pour rejoindre une UPlanet Ẑen : l'annuaire rend son mot et la clé de son Capitaine (une clé mal formée est
    /// écartée) ; une station sans candidature ne l'est pas.
    #[test]
    fn a_candidate_station_is_read_from_its_beacon() {
        let cap = "ca".repeat(32);
        let s = summary(&[("station", "12D3KooWcand"), ("swarm_id", "g1X"), ("candidate:zen", "true"), ("candidate:note", "2 To libres"), ("candidate:contact", cap.as_str())], 100);
        let row = station_row(&s, "g1X", None, 100).unwrap();
        assert_eq!((row["candidate"].as_bool(), row["candidate_note"].as_str(), row["contact"].as_str()), (Some(true), Some("2 To libres"), Some(cap.as_str())));
        let bad = summary(&[("station", "12D3KooWcand"), ("swarm_id", "g1X"), ("candidate:zen", "true"), ("candidate:contact", "pas-une-cle")], 100);
        assert!(station_row(&bad, "g1X", None, 100).unwrap()["contact"].is_null());
        let none = summary(&[("station", "12D3KooWx"), ("swarm_id", "g1X")], 100);
        assert_eq!(station_row(&none, "g1X", None, 100).unwrap()["candidate"].as_bool(), Some(false));
    }
}
