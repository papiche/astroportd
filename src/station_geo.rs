//! **Position de la station** : la UMAP où elle est inscrite, et si la machine y est **vraiment**.
//!
//! La position est déclarée par le Capitaine (écran *Ma station › Réseau*), ou à défaut reprise de `--lat`/`--lon` et de
//! `station.conf`. Elle est gardée en `kv` (`station/geo`), relue à chaque usage : un changement agit **à chaud**, sans
//! redémarrage (bail géographique, balise).
//!
//! - **Précision = la case UMAP** (0,01°, ~1 km) : la position gardée est toujours arrondie à son centre ; une ville
//!   choisie dans une liste ou une adresse IP devinée ne servent qu'à *pré-remplir*, la case reste ce qui est enregistré.
//! - **`present`** : la machine est physiquement dans cette case (une maison, un Airbnb) ou bien elle est louée ailleurs
//!   (un hôtel : la position est alors celle du Capitaine et de ses membres, pas celle du serveur). Le bail géographique
//!   privilégie la machine présente (voir [`crate::geo_lease`]).
//! - **`since`** : instant de la déclaration de cette case. Deux stations qui revendiquent la même UMAP : la plus
//!   ancienne la garde, au lieu d'une distance sans signification dans une case d'un kilomètre.
//! - **Aucune base geoip** : [`locate_ip`] fait un appel HTTPS **à la demande**, annoncé comme tel à l'écran.

use std::sync::Arc;

use astro_db::Db;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

/// Portée `kv` de la position.
const SCOPE: &str = "station";
/// Clé `kv` de la position.
const KEY: &str = "geo";
/// Service d'estimation de la position d'après l'adresse IP (même que `install.sh --locate`).
const IP_SERVICE: &str = "https://ipapi.co/json/";
/// Provenances acceptées.
const SOURCES: [&str; 6] = ["saisie", "navigateur", "ville", "ip", "station.conf", "ligne de commande"];

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Position déclarée de la station.
#[derive(Debug, Clone, PartialEq)]
pub struct StationGeo {
    /// Latitude, au centre de la case UMAP.
    pub lat: f64,
    /// Longitude, au centre de la case UMAP.
    pub lon: f64,
    /// La machine est réellement dans cette case.
    pub present: bool,
    /// D'où vient la position (`saisie`, `navigateur`, `ville`, `ip`, `station.conf`, `ligne de commande`).
    pub source: String,
    /// Instant de la déclaration de cette case (secondes Unix ; 0 = inconnu, la plus ancienne).
    pub since: i64,
}

impl StationGeo {
    /// Position arrondie à la case UMAP (son centre). `None` hors du globe ou non numérique.
    pub fn in_umap(lat: f64, lon: f64, present: bool, source: &str, since: i64) -> Option<Self> {
        if !(lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)) {
            return None;
        }
        let (lat, lon) = crate::geo_lease::center(&crate::geo_lease::cells_of(lat, lon)[0])?;
        let source = if SOURCES.contains(&source) { source } else { "saisie" };
        Some(Self { lat, lon, present, source: source.to_owned(), since })
    }

    /// Nom de la case UMAP (`_43.61_1.44`).
    pub fn umap(&self) -> String {
        crate::geo_lease::cells_of(self.lat, self.lon)[0].clone()
    }

    fn to_json(&self) -> Value {
        json!({ "lat": self.lat, "lon": self.lon, "present": self.present, "source": self.source, "since": self.since })
    }

    fn from_json(v: &Value) -> Option<Self> {
        // Une valeur sans `present` (station ancienne) compte comme présente : rien ne change pour elle.
        Self::in_umap(v["lat"].as_f64()?, v["lon"].as_f64()?, v["present"].as_bool().unwrap_or(true), v["source"].as_str().unwrap_or("saisie"), v["since"].as_i64().unwrap_or(0))
    }
}

/// Lit la position gardée (pour `Db::readers().read`).
pub fn read(c: &rusqlite::Connection) -> rusqlite::Result<Option<StationGeo>> {
    use rusqlite::OptionalExtension;
    let v: Option<String> = c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", [SCOPE, KEY], |r| r.get(0)).optional()?;
    Ok(v.and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| StationGeo::from_json(&v)))
}

/// Source de la position d'une station : le `kv` (Capitaine), à défaut la position de démarrage.
pub struct GeoSource {
    db: Arc<Db>,
    fallback: Option<(f64, f64)>,
}

impl GeoSource {
    /// `fallback` : `--lat`/`--lon` (ou `station.conf`), toujours considérée présente : c'est l'ancien comportement.
    pub fn new(db: Arc<Db>, fallback: Option<(f64, f64)>) -> Arc<Self> {
        Arc::new(Self { db, fallback })
    }

    /// Position actuelle : celle du Capitaine, sinon celle du démarrage.
    pub async fn get(&self) -> Option<StationGeo> {
        let kept = self.db.readers().read(|c| Ok(read(c)?)).await.ok().flatten();
        kept.or_else(|| self.fallback.and_then(|(la, lo)| StationGeo::in_umap(la, lo, true, "ligne de commande", 0)))
    }

    /// Vue de l'écran du Capitaine.
    pub async fn view(&self) -> Value {
        match self.get().await {
            Some(g) => json!({ "declared": true, "umap": g.umap(), "lat": g.lat, "lon": g.lon, "present": g.present, "source": g.source, "since": g.since }),
            None => json!({ "declared": false, "umap": null }),
        }
    }

    /// Actions du Capitaine : `{ lat, lon, present, source }` (déclare), `{ action: "clear" }` (efface), `{ action: "locate" }`
    /// (suggestion d'après l'IP, **rien n'est enregistré**), `{ action: "city", q }` (villes proposées, rien n'est enregistré). Garder la même case ne change pas son ancienneté.
    pub async fn act(&self, b: &Value) -> Result<Value, String> {
        match b["action"].as_str() {
            Some("locate") => return locate_ip().await,
            // Recherche dans la liste de villes embarquée (aucun appel réseau) : ne fait que proposer des positions.
            Some("city") => {
                let found = crate::cities::search(b["q"].as_str().unwrap_or_default());
                let cities: Vec<Value> = found.iter().filter_map(|c| StationGeo::in_umap(c.lat, c.lon, false, "ville", 0).map(|g| json!({ "name": c.name, "country": c.country, "lat": g.lat, "lon": g.lon, "umap": g.umap() }))).collect();
                return Ok(json!({ "cities": cities }));
            }
            Some("clear") => {
                self.db.writer().execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![SCOPE.to_owned().into(), KEY.to_owned().into()]).await.map_err(|e| e.to_string())?;
                return Ok(self.view().await);
            }
            Some(other) => return Err(format!("action inconnue : {other} (attendu : locate, city ou clear)")),
            None => {}
        }
        let (lat, lon) = (b["lat"].as_f64().ok_or("lat attendue (nombre)")?, b["lon"].as_f64().ok_or("lon attendue (nombre)")?);
        let present = b["present"].as_bool().ok_or("present attendu (vrai si la machine est dans cette case)")?;
        let before = self.get().await;
        let mut g = StationGeo::in_umap(lat, lon, present, b["source"].as_str().unwrap_or("saisie"), now()).ok_or("position hors du globe")?;
        // Même case qu'avant : l'ancienneté est conservée (sinon basculer « présente » ferait perdre le quartier).
        if let Some(prev) = before.filter(|p| p.umap() == g.umap() && p.since > 0) {
            g.since = prev.since;
        }
        self.db
            .writer()
            .execute(
                "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                vec![SCOPE.to_owned().into(), KEY.to_owned().into(), g.to_json().to_string().into(), now().into()],
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(self.view().await)
    }
}

/// Suggestion de position d'après l'adresse IP publique : **un appel HTTPS à la demande** à un service tiers, qui voit
/// l'adresse IP de la station. Résultat approximatif (au mieux la ville) ; le Capitaine le corrige avant d'enregistrer.
pub async fn locate_ip() -> Result<Value, String> {
    let limits = crate::fetch::FetchLimits::new(16 * 1024);
    let mut doc = crate::fetch::fetch(IP_SERVICE, &limits).await.map_err(|e| format!("service de localisation injoignable : {e}"))?;
    let mut buf = Vec::new();
    doc.body.as_mut().take(16 * 1024).read_to_end(&mut buf).await.map_err(|e| e.to_string())?;
    suggestion_from(&buf)
}

fn suggestion_from(body: &[u8]) -> Result<Value, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "réponse du service illisible".to_owned())?;
    let (lat, lon) = (v["latitude"].as_f64(), v["longitude"].as_f64());
    let g = lat.zip(lon).and_then(|(la, lo)| StationGeo::in_umap(la, lo, false, "ip", 0)).ok_or("le service n'a pas su situer cette adresse")?;
    Ok(json!({ "suggestion": { "lat": g.lat, "lon": g.lon, "umap": g.umap(), "source": "ip", "city": v["city"].as_str().unwrap_or(""), "approximate": true } }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (Arc<Db>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("astroportd-geo-{}-{}", std::process::id(), now()));
        std::fs::create_dir_all(&dir).unwrap();
        (Arc::new(Db::open(&dir.join("u.db"), 2).unwrap()), dir)
    }

    #[test]
    fn the_position_is_always_the_umap_centre() {
        let g = StationGeo::in_umap(43.60789, 1.44321, true, "ville", 7).unwrap();
        assert_eq!((g.lat, g.lon, g.umap().as_str()), (43.61, 1.44, "_43.61_1.44"));
        assert!(StationGeo::in_umap(91.0, 0.0, true, "saisie", 0).is_none() && StationGeo::in_umap(f64::NAN, 0.0, true, "saisie", 0).is_none());
        assert_eq!(StationGeo::in_umap(1.0, 1.0, true, "n'importe quoi", 0).unwrap().source, "saisie");
    }

    #[test]
    fn an_old_value_without_present_counts_as_present() {
        let g = StationGeo::from_json(&json!({ "lat": 43.61, "lon": 1.44 })).unwrap();
        assert!(g.present && g.since == 0);
    }

    #[tokio::test]
    async fn the_captain_declares_and_the_start_position_is_the_fallback() {
        let (db, dir) = db();
        let src = GeoSource::new(db, Some((46.16, -1.14)));
        let at_start = src.get().await.unwrap();
        assert!(at_start.present && at_start.umap() == "_46.16_-1.14");
        let v = src.act(&json!({ "lat": 43.6079, "lon": 1.4432, "present": false, "source": "ville" })).await.unwrap();
        assert_eq!((v["umap"].as_str(), v["present"].as_bool(), v["source"].as_str()), (Some("_43.61_1.44"), Some(false), Some("ville")));
        let first = src.get().await.unwrap().since;
        assert!(first > 0);
        // Même case, « présente » basculée : l'ancienneté reste.
        let mut stale = src.get().await.unwrap();
        stale.since = first - 1000;
        src.db
            .writer()
            .execute("UPDATE kv SET value = ?1 WHERE scope = 'station' AND key = 'geo'", vec![stale.to_json().to_string().into()])
            .await
            .unwrap();
        src.act(&json!({ "lat": 43.611, "lon": 1.439, "present": true })).await.unwrap();
        assert_eq!(src.get().await.unwrap().since, first - 1000);
        // Autre case : nouvelle ancienneté.
        src.act(&json!({ "lat": 44.0, "lon": 1.0, "present": true })).await.unwrap();
        assert!(src.get().await.unwrap().since >= first);
        assert!(src.act(&json!({ "lat": 43.6 })).await.is_err() && src.act(&json!({ "lat": 200, "lon": 0, "present": true })).await.is_err());
        src.act(&json!({ "action": "clear" })).await.unwrap();
        assert_eq!(src.get().await.unwrap().umap(), "_46.16_-1.14", "effacée : on revient à la position de démarrage");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_ip_suggestion_is_only_a_suggestion_rounded_to_the_umap() {
        let s = suggestion_from(br#"{"city":"Toulouse","latitude":43.6045,"longitude":1.4442}"#).unwrap();
        assert_eq!((s["suggestion"]["umap"].as_str(), s["suggestion"]["approximate"].as_bool()), (Some("_43.60_1.44"), Some(true)));
        assert!(suggestion_from(br#"{"error":true}"#).is_err() && suggestion_from(b"x").is_err());
    }
}
