//! **Une UPlanet Ẑen sur le maillage d'ORIGIN** : plus de nœud libp2p par UPlanet (4102, 4103…), un seul nœud, celui d'ORIGIN.
//!
//! Une UPlanet Ẑen servie par une station n'est plus qu'une couche économique (voir [`crate::plane`]) : elle garde sa base
//! et son relai Nostr, mais n'a ni port HTTP ni nœud libp2p. Ce module la raccorde au maillage d'ORIGIN :
//!
//! - **son relai** est offert sur le nœud d'ORIGIN sous un nom de service qui lui est propre, `/x/strfry-<empreinte>-<PeerID>`
//!   ([`relay_service`]) : seules les stations qui servent cette UPlanet l'exposent ;
//! - **ses stations sœurs** se trouvent dans les balises 30850 d'ORIGIN : chaque station y annonce l'empreinte des UPlanet
//!   qu'elle sert ([`SERVES_TAG`]) ; [`sister_relays`] en tire les cibles `p2p://<PeerID>` du crawl de l'UPlanet.
//!
//! **La garde ne change pas** : sans PSK sur le transport, c'est le pare-feu social du relai (NIP-42) qui décide. Le cercle d'une
//! UPlanet Ẑen contient la clé de sa coopérative (`coop_config::coop_keys`, dérivée du secret) : une station sœur prouve qu'elle
//! connaît le secret en signant le défi avec cette clé. Le relai d'une UPlanet ne reconnaît que l'adresse `p2p://<son PeerID>`
//! dans l'étiquette `relay` du défi : une signature obtenue par une station hostile ne se rejoue pas chez une autre.
//! Les kinds publics (profils, DID, balises) d'une UPlanet Ẑen deviennent lisibles par toute station du maillage, comme ceux
//! d'ORIGIN ; ce qui doit rester entre membres est chiffré par le secret (configuration coopérative) ou réservé au cercle.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use astro_db::Db;
use astro_p2p::P2pHandle;

/// Étiquette de la balise 30850 d'ORIGIN : empreintes courtes ([`short_fingerprint`]) des UPlanet Ẑen que la station sert,
/// séparées par `|`.
pub const SERVES_TAG: &str = "uplanet:serves";

/// Empreinte courte d'une UPlanet : les 16 premiers caractères de son empreinte publique (SHA-256 de son `UPLANETNAME`).
pub fn short_fingerprint(uplanet_name: &str) -> String {
    crate::coop_config::fingerprint(uplanet_name).chars().take(16).collect()
}

/// Nom du service par lequel le relai de l'UPlanet est offert sur le nœud d'ORIGIN.
pub fn relay_service(uplanet_name: &str) -> String {
    format!("{}-{}", astro_sync::peers::RELAY_SERVICE, short_fingerprint(uplanet_name))
}

struct Origin {
    mesh: OnceLock<Option<P2pHandle>>,
    ready: tokio::sync::Notify,
}

fn origin() -> &'static Origin {
    static O: OnceLock<Origin> = OnceLock::new();
    O.get_or_init(|| Origin { mesh: OnceLock::new(), ready: tokio::sync::Notify::new() })
}

/// ORIGIN annonce son nœud (`None` : maillage coupé) dès qu'il a démarré ; les couches économiques l'attendent.
pub fn set_origin_mesh(handle: Option<P2pHandle>) {
    let o = origin();
    let _ = o.mesh.set(handle);
    o.ready.notify_waiters();
}

/// Le nœud d'ORIGIN de ce processus, attendu au plus `wait` (ORIGIN démarre en même temps que les UPlanet Ẑen).
pub async fn origin_mesh(wait: Duration) -> Option<P2pHandle> {
    let o = origin();
    let notified = o.ready.notified();
    if let Some(h) = o.mesh.get() {
        return h.clone();
    }
    let _ = tokio::time::timeout(wait, notified).await;
    o.mesh.get().cloned().flatten()
}

/// Valeur de [`SERVES_TAG`] pour une station qui sert ces UPlanet Ẑen ; `None` s'il n'y en a aucune.
pub fn serves_value<'a>(uplanet_names: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut all: Vec<String> = uplanet_names.into_iter().filter(|n| !crate::init::is_origin(n)).map(short_fingerprint).collect();
    all.sort();
    all.dedup();
    (!all.is_empty()).then(|| all.join("|"))
}

/// Cibles `p2p://<PeerID>` des stations qui annoncent servir l'UPlanet `uplanet_name` dans leur balise 30850, lues dans la
/// base d'ORIGIN (la plus récente de chaque station, des 30 derniers jours), sans `own` (cette station).
pub async fn sister_relays(origin_db: &Db, uplanet_name: &str, own: Option<&str>, now: u64) -> Vec<String> {
    let want = short_fingerprint(uplanet_name);
    let since = i64::try_from(now.saturating_sub(30 * 86_400)).unwrap_or(0);
    let rows: Vec<String> = origin_db
        .readers()
        .read(move |c| {
            let mut stmt = c.prepare("SELECT tags FROM nostr_events WHERE kind = 30850 AND created_at >= ?1 ORDER BY created_at DESC LIMIT 2000")?;
            let rows = stmt.query_map([since], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for tags in rows {
        let Ok(tags) = serde_json::from_str::<Vec<Vec<String>>>(&tags) else { continue };
        let value = |k: &str| tags.iter().find(|t| t.first().map(String::as_str) == Some(k)).and_then(|t| t.get(1)).cloned();
        let Some(peer) = value("station").filter(|p| p.starts_with("12D3KooW") && p.len() <= 64 && p.bytes().all(|b| b.is_ascii_alphanumeric())) else { continue };
        if Some(peer.as_str()) == own || !value(SERVES_TAG).is_some_and(|v| v.split('|').any(|f| f == want)) {
            continue;
        }
        let target = format!("{}{peer}", astro_sync::peers::P2P_SCHEME);
        if !out.contains(&target) {
            out.push(target);
        }
    }
    out
}

/// Stations sœurs au plus, par UPlanet, pour les échanges de station à station (salon).
pub const MAX_SISTER_HOSTS: usize = 32;

/// Adresses publiques (`https://hôte`, sans chemin) des stations qui annoncent servir l'UPlanet d'empreinte courte `fp` dans
/// leur balise 30850 des [`ASTRO_BEACON_FRESH_SECS`] dernières secondes, sans `own` (l'adresse de cette station). La balise
/// est publique : n'importe qui peut s'y dire station de l'UPlanet. Ces adresses ne sont donc que des **candidates** ; c'est
/// la clé de la coopérative ([`crate::coop_config::coop_keys`]) qui prouve, à chaque échange, qu'une station sert l'UPlanet.
pub async fn sister_hosts(origin_db: &Db, fp: &str, own: Option<&str>, now: u64) -> Vec<String> {
    if fp.len() != 16 || !fp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Vec::new();
    }
    let since = i64::try_from(now.saturating_sub(ASTRO_BEACON_FRESH_SECS)).unwrap_or(0);
    let want = fp.to_ascii_lowercase();
    let rows: Vec<String> = origin_db
        .readers()
        .read(move |c| {
            let mut stmt = c.prepare(
                "SELECT json_extract(u.value, '$[1]') FROM nostr_events e, json_each(e.tags) v, json_each(e.tags) u \
                 WHERE e.kind = 30850 AND e.created_at >= ?1 AND json_valid(e.tags) \
                   AND json_extract(v.value, '$[0]') = ?2 \
                   AND instr('|' || json_extract(v.value, '$[1]') || '|', '|' || ?3 || '|') > 0 \
                   AND json_extract(u.value, '$[0]') IN ('url', 'station:url') \
                 ORDER BY e.created_at DESC LIMIT 500",
            )?;
            let rows = stmt.query_map(rusqlite::params![since, SERVES_TAG, want], |r| r.get::<_, Option<String>>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
        })
        .await
        .unwrap_or_default();
    let own = own.map(|o| o.trim_end_matches('/').to_ascii_lowercase());
    let mut out: Vec<String> = Vec::new();
    for u in rows {
        let u = u.trim().trim_end_matches('/').to_owned();
        let Some(host) = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")) else { continue };
        if host.is_empty() || host.len() > 253 || host.contains(['/', '?', '#', '@', ' ']) || own.as_deref() == Some(u.to_ascii_lowercase().as_str()) || out.contains(&u) {
            continue;
        }
        out.push(u);
        if out.len() >= MAX_SISTER_HOSTS {
            break;
        }
    }
    out
}

/// Fraîcheur d'une balise qui fait d'une station un membre connu du maillage de l'UPlanet Â ([`astro_stations`]) : une station
/// publie sa balise plusieurs fois par jour, une semaine de silence la fait sortir du cercle.
pub const ASTRO_BEACON_FRESH_SECS: u64 = 7 * 86_400;

/// Stations connues du maillage qui servent l'UPlanet **Â** : PeerID annoncés (`station`) par les balises 30850 des
/// [`ASTRO_BEACON_FRESH_SECS`] dernières secondes dont l'étiquette [`SERVES_TAG`] porte l'empreinte courte de
/// [`crate::coop_config::ASTRO_FINGERPRINT`], **signées par une clé du cercle social de la station** (N1/N2, `social_graph`).
/// L'empreinte courte est publique (elle est dans toutes les balises) : sans ce lien à un auteur connu, n'importe qui pourrait
/// publier une balise qui annonce son propre PeerID comme station Â et entrer. Décision prise **en SQL** dans la base
/// d'ORIGIN (`origin_db`) ; base illisible : ensemble vide (on ferme, on n'ouvre jamais par défaut).
pub async fn astro_stations(origin_db: &Db, now: u64) -> std::collections::BTreeSet<String> {
    let want: String = crate::coop_config::ASTRO_FINGERPRINT.chars().take(16).collect();
    let since = i64::try_from(now.saturating_sub(ASTRO_BEACON_FRESH_SECS)).unwrap_or(0);
    let rows: Vec<String> = origin_db
        .readers()
        .read(move |c| {
            let mut stmt = c.prepare(
                "SELECT DISTINCT json_extract(s.value, '$[1]') FROM nostr_events e, json_each(e.tags) s, json_each(e.tags) v \
                 WHERE e.kind = 30850 AND e.created_at >= ?1 AND json_valid(e.tags) \
                   AND EXISTS (SELECT 1 FROM social_graph g WHERE g.pubkey = e.pubkey AND g.level IN (1, 2)) \
                   AND json_extract(s.value, '$[0]') = 'station' \
                   AND json_extract(v.value, '$[0]') = ?2 \
                   AND instr('|' || json_extract(v.value, '$[1]') || '|', '|' || ?3 || '|') > 0 \
                 LIMIT 5000",
            )?;
            let rows = stmt.query_map(rusqlite::params![since, SERVES_TAG, want], |r| r.get::<_, Option<String>>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
        })
        .await
        .unwrap_or_default();
    rows.into_iter().filter(|p| p.starts_with("12D3KooW") && p.len() <= 64 && p.bytes().all(|b| b.is_ascii_alphanumeric())).collect()
}

/// Liste des stations sœurs, tenue à jour en tâche de fond (le crawl la lit sans attendre) : relue toutes les 5 minutes
/// dans la base d'ORIGIN, dès que celle-ci tourne dans le processus.
pub fn spawn_sisters(own_db: Arc<Db>, uplanet_name: String, own: Option<String>, mut stop: tokio::sync::watch::Receiver<bool>) -> (Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let list: Arc<Mutex<Vec<String>>> = Arc::default();
    let out = list.clone();
    let task = tokio::spawn(async move {
        loop {
            if let Some(origin) = crate::hosting_payer::origin_db(&own_db) {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let found = sister_relays(&origin, &uplanet_name, own.as_deref(), now).await;
                *out.lock().unwrap_or_else(PoisonError::into_inner) = found;
            }
            tokio::select! {
                _ = stop.changed() => break,
                () = tokio::time::sleep(Duration::from_secs(300)) => {}
            }
        }
    });
    (list, task)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_uplanet_has_its_own_relay_service_and_origin_none() {
        let (a, b) = ("ab".repeat(32), "cd".repeat(32));
        assert_ne!(relay_service(&a), relay_service(&b));
        assert!(relay_service(&a).starts_with("strfry-") && relay_service(&a).len() == "strfry-".len() + 16);
        assert_eq!(serves_value([crate::init::ORIGIN_UPLANETNAME]), None, "ORIGIN n'est pas annoncée : c'est le maillage lui-même");
        let v = serves_value([b.as_str(), a.as_str(), a.as_str()]).unwrap_or_default();
        assert_eq!(v.split('|').count(), 2, "{v}");
    }

    #[tokio::test]
    async fn sisters_are_the_stations_whose_beacon_serves_the_uplanet() {
        let dir = std::env::temp_dir().join(format!("astroportd-uplanet-mesh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        let Ok(db) = Db::open(&dir.join("o.db"), 2) else { return };
        let zen = "ab".repeat(32);
        let serves = serves_value([zen.as_str()]).unwrap_or_default();
        let beacon = |secret: u8, peer: &str, serves: Option<&str>| {
            let mut tags = vec![vec!["d".to_owned(), "economic-health".to_owned()], vec!["swarm_id".to_owned(), "g1origin".to_owned()], vec!["station".to_owned(), peer.to_owned()]];
            if let Some(s) = serves {
                tags.push(vec![SERVES_TAG.to_owned(), s.to_owned()]);
            }
            astro_nostr_proto::UnsignedEvent { created_at: 1_000_000, kind: 30850, tags, content: String::new() }.sign(&[secret; 32])
        };
        for e in [beacon(1, "12D3KooWSoeur", Some(serves.as_str())), beacon(2, "12D3KooWAutre", Some("0000000000000000")), beacon(3, "12D3KooWSansRien", None), beacon(4, "12D3KooWMoi", Some(serves.as_str()))].into_iter().flatten() {
            let _ = db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await;
        }
        let got = sister_relays(&db, &zen, Some("12D3KooWMoi"), 1_000_100).await;
        assert_eq!(got, ["p2p://12D3KooWSoeur"], "seule la station qui annonce cette UPlanet, sans soi-même");
        assert!(sister_relays(&db, &zen, None, 1_000_000 + 40 * 86_400).await.is_empty(), "une balise de plus de 30 jours ne compte plus");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
