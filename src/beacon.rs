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
use crate::keyops::{KeyOps, LocalNode, Purpose};
use astro_nostr_proto::{Event, Filter, UnsignedEvent, kind};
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

/// Étiquette de la balise d'ORIGIN : chaque UPlanet Ẑen servie par la station, **identifiée par son empreinte courte**
/// ([`crate::uplanet_mesh::short_fingerprint`], unique) avec le sigle et le nom de sa monnaie : `<empreinte> <sigle> <nom>|…`
/// (`<empreinte>` seule si la monnaie n'a pas encore de sigle). Deux UPlanet homonymes restent distinctes sur la carte ;
/// [`CURRENCIES_TAG`] et [`crate::uplanet_mesh::SERVES_TAG`] restent publiées pour les lecteurs plus anciens.
pub const PLANES_TAG: &str = "uplanet:planes";
/// UPlanet Ẑen annoncées au plus dans [`PLANES_TAG`].
const MAX_PLANES: usize = 8;

/// Valeur de [`PLANES_TAG`] : `(nom de l'UPlanet, sigle et nom de sa monnaie)` → `<empreinte> <sigle> <nom>|…`, triée par
/// empreinte, sans ORIGIN ni doublon, [`MAX_PLANES`] au plus ; `None` s'il n'y en a aucune.
pub fn planes_value<'a>(planes: impl IntoIterator<Item = (&'a str, Option<(&'a str, &'a str)>)>) -> Option<String> {
    let clean = |v: &str, n: usize| v.replace(['|', '\n', '\r'], " ").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(n).collect::<String>();
    let mut all: Vec<(String, String)> = planes
        .into_iter()
        .filter(|(name, _)| !crate::init::is_origin(name))
        .map(|(name, look)| {
            let fp = crate::uplanet_mesh::short_fingerprint(name);
            let money = look.map(|(sym, cur)| (clean(sym, 8).replace(' ', ""), clean(cur, 32))).filter(|(s, c)| !s.is_empty() && !c.is_empty());
            let entry = money.map_or_else(|| fp.clone(), |(s, c)| format!("{fp} {s} {c}"));
            (fp, entry)
        })
        .collect();
    // À empreinte égale, l'entrée qui porte la monnaie passe devant : c'est elle que le dédoublonnage garde.
    all.sort_by(|x, y| x.0.cmp(&y.0).then(y.1.len().cmp(&x.1.len())));
    all.dedup_by(|a, b| a.0 == b.0);
    all.truncate(MAX_PLANES);
    (!all.is_empty()).then(|| all.into_iter().map(|(_, e)| e).collect::<Vec<_>>().join("|"))
}

/// Lit [`PLANES_TAG`] : `[{ fingerprint, symbol, name }]` (sigle et nom `null` si absents), empreintes de 16 caractères
/// hexadécimaux seulement, [`MAX_PLANES`] au plus.
pub fn parse_planes(v: &str) -> Vec<Value> {
    v.split('|')
        .filter_map(|e| {
            let mut words = e.split_whitespace();
            let fp = words.next().filter(|f| f.len() == 16 && f.bytes().all(|b| b.is_ascii_hexdigit()))?.to_ascii_lowercase();
            let symbol = words.next().map(|s| s.chars().take(8).collect::<String>());
            let name = words.collect::<Vec<_>>().join(" ").chars().take(32).collect::<String>();
            let (symbol, name) = match symbol.filter(|_| !name.is_empty()) {
                Some(s) => (Value::from(s), Value::from(name)),
                None => (Value::Null, Value::Null),
            };
            Some(json!({ "fingerprint": fp, "symbol": symbol, "name": name }))
        })
        .take(MAX_PLANES)
        .collect()
}

/// Étiquette de la balise d'ORIGIN : `<empreinte> <clé de la coopérative>|…` des UPlanet Ẑen servies dont la charte est
/// **publique** (réglage `CHARTER_MEMBERS_ONLY` absent ou `0`). La station l'atteste de sa signature : la carte y lit qui doit avoir
/// signé la charte ([`CHARTER_D`]) qu'elle trouve sur le relai de la station.
pub const COOPS_TAG: &str = "uplanet:coops";
/// `d` de l'événement 30800 qui porte la charte publique d'une UPlanet Ẑen, signé par sa coopérative : `UPLANET_NAME`,
/// `CHARTER_VERSION`, `CHARTER_TEXT` (mêmes champs que `cooperative-config`, sans aucun autre réglage) ; `{"private": true}`
/// quand la coopérative la rend privée (l'ancienne version publiée est ainsi remplacée).
pub const CHARTER_D: &str = "uplanet-charter";

/// Valeur de [`COOPS_TAG`] : `(nom de l'UPlanet, clé de sa coopérative)` → `<empreinte> <clé>|…`, triée, sans ORIGIN ni clé
/// invalide, [`MAX_PLANES`] au plus.
pub fn coops_value<'a>(coops: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let mut all: Vec<String> = coops
        .into_iter()
        .filter(|(name, hex)| !crate::init::is_origin(name) && astro_nostr_proto::is_hex64(hex))
        .map(|(name, hex)| format!("{} {hex}", crate::uplanet_mesh::short_fingerprint(name)))
        .collect();
    all.sort();
    all.dedup();
    all.truncate(MAX_PLANES);
    (!all.is_empty()).then(|| all.join("|"))
}

/// Ajoute à chaque UPlanet de `planes` (lue par [`parse_planes`]) la clé de sa coopérative annoncée par [`COOPS_TAG`] (`coop`,
/// `null` si sa charte n'est pas publique).
fn with_coops(mut planes: Vec<Value>, coops: &str) -> Vec<Value> {
    let keys: std::collections::HashMap<&str, &str> = coops.split('|').filter_map(|e| e.trim().split_once(' ')).filter(|(_, k)| astro_nostr_proto::is_hex64(k)).collect();
    for p in &mut planes {
        let coop = p["fingerprint"].as_str().and_then(|f| keys.get(f)).map_or(Value::Null, |k| Value::from(*k));
        p["coop"] = coop;
    }
    planes
}

/// Événement de charte d'une UPlanet Ẑen ([`CHARTER_D`]), signé par sa coopérative ; `marker` (étiquette `sha256` : empreinte
/// du texte, ou `private`) dit s'il faut le republier.
fn charter_event(coop_secret: &[u8; 32], at: u64, charter: Option<&crate::coop_config::Charter>) -> Result<Event, String> {
    let (content, marker) = match charter {
        Some(c) => (json!({ "UPLANET_NAME": c.name, "CHARTER_VERSION": c.version, "CHARTER_TEXT": c.text }), c.sha256.clone()),
        None => (json!({ "private": true }), "private".to_owned()),
    };
    let tags = vec![vec!["d".into(), CHARTER_D.into()], vec!["t".into(), CHARTER_D.into()], vec!["sha256".into(), marker]];
    UnsignedEvent { created_at: at, kind: kind::DID, tags, content: content.to_string() }.sign(coop_secret).map_err(|e| e.to_string())
}

/// Faut-il (re)publier la charte ? `have` : marqueur `sha256` de la version rangée. Rien à faire si elle est déjà la bonne, ni
/// pour une charte privée qui n'a jamais été publiée (rien à retirer).
fn charter_due(have: Option<&str>, private: bool, sha256: &str) -> bool {
    let want = if private { "private" } else { sha256 };
    have != Some(want) && !(private && have.is_none())
}

/// Une UPlanet Ẑen servie par cette station dans le même processus, telle que la balise d'ORIGIN l'annonce.
struct Served {
    /// `UPLANETNAME` du plan.
    name: String,
    /// Sigle et nom de sa monnaie.
    money: Option<(String, String)>,
    /// Clé de sa coopérative (secret, publique).
    coop: Option<([u8; 32], String)>,
    /// Sa charte.
    charter: crate::coop_config::Charter,
    /// Charte réservée aux membres (`CHARTER_MEMBERS_ONLY = 1`).
    private: bool,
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
    if !crate::coop_config::public_relays() {
        return None;
    }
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
        // UPlanet Ẑen servies, chacune par son empreinte (unique) : [{ fingerprint, symbol, name }].
        // Avec la clé de leur coopérative quand leur charte est publique ([`COOPS_TAG`]) : la carte y lit la charte.
        "planes": with_coops(tag(PLANES_TAG).map(parse_planes).unwrap_or_default(), tag(COOPS_TAG).unwrap_or("")),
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
    /// remplaçable (une seule balise par clé et par `d`). Elle ne quitte donc **jamais** la station : toute adresse `wss://`
    /// d'une station (son domaine, celui de sa coopérative, sa marraine) aboutit au relai d'ORIGIN de cette station, puisqu'une
    /// couche Ẑen n'a pas de port web. Le 2026-12-14, la balise Âstro de libra, envoyée à `wss://relay.astroport.one` (sa
    /// coopérative, servie par le relai ORIGIN de libra), y effaçait la balise ORIGIN et la station disparaissait de la carte.
    /// Ses stations sœurs la lisent par le maillage (relai de la couche sous `/x/strfry-…`), trouvé par l'étiquette
    /// `uplanet:serves` de la balise d'ORIGIN. Son `publisher` n'écrit qu'en local (voir `serve.rs`).
    pub shares_origin_node: bool,
}

/// Balise relue à garder : un 30850. Pour une couche qui partage le NODE d'ORIGIN (`own_swarm` donné), seulement celles de son
/// UPlanet : la balise ORIGIN d'une station (même clé, même kind, même `d`) y remplacerait sa balise de couche.
fn kept_on_refresh(own_swarm: Option<&str>, e: &Event) -> bool {
    e.kind == kind::ECONOMIC_HEALTH && own_swarm.is_none_or(|s| e.tag_value("swarm_id") == Some(s))
}

/// Relais distants où publier la balise, dans l'ordre : celui de la coopérative, puis les relais ORIGIN, sans doublon ni relai
/// `--relay` (déjà servi par le `publisher`). Aucun pour une couche qui partage le NODE d'ORIGIN (voir
/// [`Beacon::shares_origin_node`]).
fn remote_targets(shares_origin_node: bool, relays: &[String], coop: Option<&str>, origins: &[String]) -> Vec<String> {
    if shares_origin_node {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for r in coop.into_iter().map(str::to_owned).chain(origins.iter().cloned()) {
        if !relays.contains(&r) && !out.contains(&r) {
            out.push(r);
        }
    }
    out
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
            let served = self.served().await;
            if let Some(v) = crate::uplanet_mesh::serves_value(served.iter().map(|p| p.name.as_str())) {
                add(crate::uplanet_mesh::SERVES_TAG, v);
            }
            if let Some(v) = planes_value(served.iter().map(|p| (p.name.as_str(), p.money.as_ref().map(|(s, c)| (s.as_str(), c.as_str()))))) {
                add(PLANES_TAG, v);
            }
            if let Some(v) = coops_value(served.iter().filter(|p| !p.private).filter_map(|p| p.coop.as_ref().map(|(_, hex)| (p.name.as_str(), hex.as_str())))) {
                add(COOPS_TAG, v);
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

    /// UPlanet Ẑen servies par cette station dans le même processus (`planes`) : monnaie, coopérative, charte.
    async fn served(&self) -> Vec<Served> {
        let mut out = Vec::new();
        for (_, g) in crate::hosting_payer::others(&self.db) {
            let name = g.registrar().uplanet_name().to_owned();
            if crate::init::is_origin(&name) {
                continue;
            }
            let look = g.look().await;
            let money = look["symbol"].as_str().zip(look["currency"].as_str()).map(|(s, c)| (s.to_owned(), c.to_owned()));
            let coop = crate::coop_config::coop_keys(&name).ok();
            let stored = match &coop {
                Some((_, hex)) => crate::coop_config::load(g.db(), hex).await,
                None => None,
            };
            let (charter, private) = (crate::coop_config::charter_of(stored.as_ref()), crate::coop_config::charter_private(stored.as_ref()));
            out.push(Served { name, money, coop, charter, private });
        }
        out
    }

    /// ORIGIN : range dans sa base (servie par son relai, lu par la carte des UPlanet) la charte publique de chaque UPlanet Ẑen
    /// qu'elle sert, signée par sa coopérative ; une charte devenue privée y est remplacée par `{"private": true}`. Rien n'est
    /// écrit si la version rangée est déjà la bonne. L'auteur n'est pas du cercle social : la station a signé elle-même,
    /// l'événement entre donc sans passer par le pare-feu du relai. Rend le nombre d'événements écrits.
    pub async fn publish_charters(&self, at: u64) -> Result<usize, String> {
        if !crate::init::is_origin(&self.stations.uplanet_name) {
            return Ok(0);
        }
        let mut written = 0;
        for p in self.served().await {
            let Some((secret, hex)) = &p.coop else { continue };
            let h = hex.clone();
            let have: Option<String> = self
                .db
                .readers()
                .read(move |c| {
                    Ok(rusqlite::OptionalExtension::optional(c.query_row(
                        "SELECT e.tags FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq AND t.name = 'd' AND t.value = ?2 WHERE e.kind = 30800 AND e.pubkey = ?1 ORDER BY e.created_at DESC LIMIT 1",
                        rusqlite::params![h, CHARTER_D],
                        |r| r.get::<_, String>(0),
                    ))?)
                })
                .await
                .map_err(|e| e.to_string())?
                .and_then(|t| serde_json::from_str::<Vec<Vec<String>>>(&t).ok())
                .and_then(|tags| tags.into_iter().find(|t| t.first().map(String::as_str) == Some("sha256")).and_then(|t| t.get(1).cloned()));
            if !charter_due(have.as_deref(), p.private, &p.charter.sha256) {
                continue;
            }
            let event = charter_event(secret, at, (!p.private).then_some(&p.charter))?;
            match ingest_event(self.db.writer(), event, CLAIM_OWNER).await.map_err(|e| e.to_string())? {
                Ingested::Rejected(why) => return Err(format!("charte de l'UPlanet {} non rangée : {why}", crate::uplanet_mesh::short_fingerprint(&p.name))),
                _ => written += 1,
            }
        }
        Ok(written)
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
        let event = LocalNode::new(&self.node_secret, Purpose::Beacon).publish(UnsignedEvent { created_at: at, kind: kind::ECONOMIC_HEALTH, tags, content })?;
        let id = event.id[..12].to_owned();
        let local = self.publisher.publish(event.clone()).await;
        let mut notes = Vec::new();
        let mut accepted = local.is_ok();
        if let Err(e) = &local {
            notes.push(e.clone());
        }
        // Relai de la coopérative (une réussite compte), puis relais ORIGIN, qui réunissent toutes les UPlanet (carte des
        // stations) ; une station ẐEN seule n'a pas de relai ORIGIN : sa balise reste dans sa constellation.
        let coop = coop_relay(&self.db, &self.stations.uplanet_name).await;
        let origins = if self.shares_origin_node { Vec::new() } else { crate::coop_config::origin_relays(&self.db, &self.stations.uplanet_name).await };
        for target in remote_targets(self.shares_origin_node, &self.relays, coop.as_deref(), &origins) {
            match self.client.publish(&target, &event).await {
                Ok((true, _)) if coop.as_deref() == Some(target.as_str()) => accepted = true,
                Ok((true, _)) => {}
                Ok((false, why)) => notes.push(format!("{target} : {why}")),
                Err(e) => notes.push(format!("{target} : {e}")),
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
        let own_swarm = if self.shares_origin_node { Some(self.stations.swarm_id().await?) } else { None };
        for relay in &relays {
            match self.client.fetch(relay, &filter).await {
                Ok(events) => {
                    // Couche qui partage le NODE d'ORIGIN : la balise ORIGIN d'une station (même clé, même kind, même `d`)
                    // remplacerait dans sa base la balise de couche de cette station ; seules celles de son UPlanet sont reprises.
                    for e in events.into_iter().filter(|e| kept_on_refresh(own_swarm.as_deref(), e)) {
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
                // Chartes publiques des UPlanet Ẑen servies ici (ORIGIN seulement), avant la balise qui les annonce.
                if let Err(e) = self.publish_charters(at).await {
                    self.tell("alert", e);
                }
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
        let origins: Vec<String> = std::iter::once(crate::coop_config::DEFAULT_ORIGIN_RELAY).chain(crate::coop_config::ORIGIN_GITE_RELAYS).map(str::to_owned).collect();
        // libra, 2026-12-14 : la coopérative Âstro a pour relai `wss://relay.astroport.one`, servi par le relai ORIGIN de la
        // même machine. Aucun nom de relai n'est sûr : la couche qui partage le NODE ne publie nulle part ailleurs que chez elle.
        assert!(remote_targets(true, &[], Some("wss://relay.astroport.one"), &origins).is_empty(), "couche Ẑen sur le NODE d'ORIGIN : jamais hors de la station");
        assert!(remote_targets(true, &[], Some("wss://relay.autre.org"), &[]).is_empty());
        // ORIGIN ou station Ẑen seule : coopérative d'abord, puis relais ORIGIN, sans doublon ni relai `--relay` déjà servi.
        let all = remote_targets(false, &["wss://astroport.guenoel.fr".to_owned()], Some("wss://relay.qo-op.com"), &origins);
        assert_eq!(all, ["wss://relay.qo-op.com", "wss://sagittarius.astroport.one"]);
        assert_eq!(remote_targets(false, &[], None, &[]), Vec::<String>::new());
        // Relecture : la couche ne reprend que les balises de son UPlanet ; ORIGIN reprend tout.
        let beacon = |swarm: &str| UnsignedEvent { created_at: 1, kind: kind::ECONOMIC_HEALTH, tags: vec![vec!["d".into(), "economic-health".into()], vec!["swarm_id".into(), swarm.into()]], content: String::new() }.sign(&[7; 32]).unwrap();
        let (astro, origin) = (beacon("g1LPab5A"), beacon("g1LBF94v"));
        assert!(kept_on_refresh(Some("g1LPab5A"), &astro) && !kept_on_refresh(Some("g1LPab5A"), &origin), "la balise ORIGIN de la même clé n'écrase pas celle de la couche");
        assert!(kept_on_refresh(None, &astro) && kept_on_refresh(None, &origin));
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
    fn a_public_charter_is_published_signed_by_its_cooperative_and_withdrawn_when_made_private() {
        let name = "secret-de-la-cafe";
        let (secret, coop) = crate::coop_config::coop_keys(name).unwrap();
        let fp = crate::uplanet_mesh::short_fingerprint(name);
        // La balise n'annonce que des clés valides, jamais ORIGIN.
        assert_eq!(coops_value([(name, coop.as_str()), (crate::init::ORIGIN_UPLANETNAME, coop.as_str()), ("autre", "pas-une-cle")]), Some(format!("{fp} {coop}")));
        assert_eq!(coops_value([]), None);
        // Charte publique : signée par la coopérative, nom, version et texte seulement.
        let stored = crate::coop_config::Stored { event_id: String::new(), created_at: 0, values: [("UPLANET_NAME", "Café"), ("CHARTER_VERSION", "2.1"), ("CHARTER_TEXT", "# Café\n\nOn partage."), ("OCAPIKEY", "secret")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect() };
        assert!(!crate::coop_config::charter_private(Some(&stored)), "publique par défaut");
        let charter = crate::coop_config::charter_of(Some(&stored));
        let e = charter_event(&secret, 1_000, Some(&charter)).unwrap();
        assert!(e.verify().is_ok() && e.pubkey == coop && e.kind == 30_800 && e.tag_value("d") == Some(CHARTER_D));
        let body: Value = serde_json::from_str(&e.content).unwrap();
        assert_eq!((body["UPLANET_NAME"].as_str(), body["CHARTER_VERSION"].as_str(), body["CHARTER_TEXT"].as_str()), (Some("Café"), Some("2.1"), Some("# Café\n\nOn partage.")));
        assert!(!e.content.contains("secret"), "aucun autre réglage ne sort");
        assert_eq!(e.tag_value("sha256"), Some(charter.sha256.as_str()));
        // Rendue privée : remplacée par une version vide.
        let mut private = stored.clone();
        private.values.insert("CHARTER_MEMBERS_ONLY".into(), "1".into());
        assert!(crate::coop_config::charter_private(Some(&private)));
        let gone = charter_event(&secret, 1_001, None).unwrap();
        assert_eq!((gone.content.as_str(), gone.tag_value("sha256")), (r#"{"private":true}"#, Some("private")));
        // Republier seulement ce qui change.
        let sha = charter.sha256.as_str();
        assert!(charter_due(None, false, sha), "jamais publiée");
        assert!(!charter_due(Some(sha), false, sha), "déjà à jour");
        assert!(charter_due(Some("ancienne"), false, sha), "texte changé");
        assert!(charter_due(Some(sha), true, sha), "devenue privée : on la retire");
        assert!(!charter_due(Some("private"), true, sha) && !charter_due(None, true, sha), "privée : rien à faire");
        // Le réglage n'admet que 0 ou 1.
        assert!(crate::coop_config::validate("CHARTER_MEMBERS_ONLY", "oui").is_err() && crate::coop_config::validate("CHARTER_MEMBERS_ONLY", "1").is_ok());
        assert!(!crate::coop_config::is_secret("CHARTER_MEMBERS_ONLY"), "un réglage lisible : publié en clair, jamais chiffré");
    }

    #[test]
    fn each_served_uplanet_is_named_by_its_fingerprint_even_with_the_same_currency_name() {
        let (a, b) = ("secret-de-la-premiere", "secret-de-la-seconde");
        let (fa, fb) = (crate::uplanet_mesh::short_fingerprint(a), crate::uplanet_mesh::short_fingerprint(b));
        // Deux UPlanet homonymes (« Ẑ Ẑen ») et une sans sigle encore ; ORIGIN et les doublons ne comptent pas.
        let v = planes_value([(a, Some(("Ẑ", "Ẑen"))), (b, Some(("Ẑ", "Ẑen|pirate\nligne"))), (a, None), (crate::init::ORIGIN_UPLANETNAME, Some(("Ẑ", "ORIGIN"))), ("sans-sigle", Some(("", "Rien")))]).unwrap();
        let read = parse_planes(&v);
        assert_eq!(read.len(), 3, "{v}");
        let by = |fp: &str| read.iter().find(|p| p["fingerprint"] == fp).cloned().unwrap();
        assert_eq!(by(&fa), json!({ "fingerprint": fa, "symbol": "Ẑ", "name": "Ẑen" }));
        assert_eq!(by(&fb), json!({ "fingerprint": fb, "symbol": "Ẑ", "name": "Ẑen pirate ligne" }), "ni `|` ni retour à la ligne ne cassent l'étiquette");
        let fs = crate::uplanet_mesh::short_fingerprint("sans-sigle");
        assert_eq!(by(&fs), json!({ "fingerprint": fs, "symbol": null, "name": null }), "sans sigle : l'empreinte seule");
        assert_eq!(planes_value([(crate::init::ORIGIN_UPLANETNAME, None)]), None);
        // Lecture d'une étiquette hostile : empreintes invalides écartées, 8 au plus.
        assert!(parse_planes("pasunempreinte Ẑ Zen|0123|zzzzzzzzzzzzzzzz Ẑ Z").is_empty());
        assert_eq!(parse_planes(&format!("{fa} Ẑ Zen|").repeat(20)).len(), 8);
        // L'annuaire (`/api/v1/stations`) la rend telle quelle.
        let coop = "ab".repeat(32);
        let s = summary(&[("station", "12D3KooWlibra"), ("swarm_id", "g1X"), (PLANES_TAG, &v), (COOPS_TAG, &format!("{fa} {coop}|{fb} pas-une-cle"))], 100);
        let row = station_row(&s, "g1X", None, 90).unwrap();
        assert_eq!(row["planes"].as_array().map(Vec::len), Some(3));
        let coop_of = |fp: &str| row["planes"].as_array().unwrap().iter().find(|p| p["fingerprint"] == fp).unwrap()["coop"].clone();
        assert_eq!((coop_of(&fa), coop_of(&fb)), (json!(coop), Value::Null), "clé de coopérative seulement pour une charte publique, clé valide");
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
