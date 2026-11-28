//! **Villes** pour pré-remplir la position de la station : liste GeoNames `cities5000` (villes et villages de plus de 5 000
//! habitants, licence CC BY 4.0, <https://www.geonames.org>) embarquée, donc sans appel réseau ni envoi de la saisie à un tiers.
//!
//! Une ville ne fait que **pré-remplir** : elle donne le centre-ville, et la position enregistrée reste la case UMAP (0,01°),
//! que le GPS ou la saisie précisent ensuite. Fichier `data/geonames_cities5000.tsv.gz` : `nom ⇥ nom ASCII (vide si identique) ⇥ pays ⇥ lat
//! ⇥ lon ⇥ population`, classé par population décroissante (le classement des réponses en dépend).

use std::io::Read;
use std::sync::OnceLock;

static DATA: &[u8] = include_bytes!("data/geonames_cities5000.tsv.gz");
/// Réponses au plus.
pub const MAX_RESULTS: usize = 8;

/// Une ville trouvée.
#[derive(Debug, Clone, PartialEq)]
pub struct City {
    /// Nom d'usage.
    pub name: String,
    /// Code pays ISO.
    pub country: String,
    /// Latitude du centre.
    pub lat: f64,
    /// Longitude du centre.
    pub lon: f64,
}

fn text() -> &'static str {
    static T: OnceLock<String> = OnceLock::new();
    T.get_or_init(|| {
        let mut s = String::new();
        let _ = flate2::read::GzDecoder::new(DATA).read_to_string(&mut s);
        s
    })
}

/// Minuscules sans accent ; apostrophes et traits d'union deviennent des espaces.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => out.push('a'),
            'ç' | 'ć' | 'č' => out.push('c'),
            'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => out.push('e'),
            'î' | 'ï' | 'í' | 'ì' | 'ī' | 'ı' => out.push('i'),
            'ñ' | 'ń' | 'ň' => out.push('n'),
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' | 'ø' | 'ō' => out.push('o'),
            'ù' | 'û' | 'ü' | 'ú' | 'ū' | 'ů' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'š' | 'ś' | 'ş' => out.push('s'),
            'ž' | 'ź' | 'ż' => out.push('z'),
            'ł' => out.push('l'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            'ß' => out.push_str("ss"),
            '-' | '\'' | '’' | '_' => out.push(' '),
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Villes dont le nom commence par `query`, puis celles qui le contiennent ; plus peuplées d'abord. `query` d'au moins 2 lettres.
pub fn search(query: &str) -> Vec<City> {
    let q = fold(query);
    if q.chars().count() < 2 {
        return Vec::new();
    }
    let (mut starts, mut inside) = (Vec::new(), Vec::new());
    for line in text().lines() {
        let mut f = line.split('\t');
        let (Some(name), Some(ascii), Some(cc), Some(lat), Some(lon)) = (f.next(), f.next(), f.next(), f.next(), f.next()) else { continue };
        let key = fold(if ascii.is_empty() { name } else { ascii });
        let bucket = if key.starts_with(&q) { &mut starts } else if key.contains(&q) { &mut inside } else { continue };
        if let (Ok(lat), Ok(lon)) = (lat.parse(), lon.parse()) {
            bucket.push(City { name: name.to_owned(), country: cc.to_owned(), lat, lon });
        }
        if starts.len() >= MAX_RESULTS {
            break;
        }
    }
    starts.extend(inside);
    starts.truncate(MAX_RESULTS);
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_list_is_found_without_accents_and_ranked_by_population() {
        let r = search("toulouse");
        assert_eq!((r[0].name.as_str(), r[0].country.as_str()), ("Toulouse", "FR"));
        assert!((r[0].lat - 43.6).abs() < 0.1 && (r[0].lon - 1.44).abs() < 0.1);
        assert!(search("Besançon").iter().any(|c| c.name == "Besançon") && search("besancon").iter().any(|c| c.name == "Besançon"));
        assert!(search("saint-denis").len() > 1, "un trait d'union vaut une espace");
        assert!(search("x").is_empty() && search("zzzzqqqq").is_empty());
        assert!(search("par").len() <= MAX_RESULTS);
        assert_eq!(search("par")[0].name, "Paris", "les plus peuplées d'abord");
    }

    #[test]
    fn folding_removes_accents_and_punctuation() {
        assert_eq!(fold("L'Haÿ-les-Roses"), "l hay les roses");
        assert_eq!(fold("Œuvres  Straße"), "oeuvres strasse");
    }
}
