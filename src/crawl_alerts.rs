//! **Alertes de la synchronisation N²**, dites une fois et au bon moment.
//!
//! Un pair qui disparaît (portable en veille, box redémarrée, relais de circuit coupé) fait échouer chaque passage du crawl.
//! Dire chaque échec au Capitaine noie l'écran Alertes sous des centaines de lignes pour un fait banal. Règles :
//! - un relai n'est signalé qu'après [`ALERT_AFTER`] d'échecs **continus** (un passage réussi remet le compteur à zéro) ;
//! - puis au plus une fois par [`REPEAT_EVERY`] tant qu'il échoue encore ;
//! - le message nomme la **machine** (carte `12345.json` du maillage) et dit la cause en clair : station éteinte ou
//!   injoignable, ou relai qui n'arrive plus à lire sa base (avec sa version, à mettre à jour) ;
//! - quand un relai signalé répond à nouveau, une simple note (pas une alerte) le dit.
//!
//! Le suivi est en mémoire : un redémarrage le remet à zéro, ce qui retarde au pire une alerte de [`ALERT_AFTER`].

use std::collections::HashMap;

use astro_sync::Peer;
use astro_sync::peers::P2P_SCHEME;

/// Durée d'échecs continus avant la première alerte (secondes).
pub const ALERT_AFTER: u64 = 2 * 3_600;
/// Délai minimal entre deux alertes pour le même relai (secondes).
pub const REPEAT_EVERY: u64 = 24 * 3_600;

/// Ce qu'il faut dire au Capitaine après un passage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// Alerte à traiter.
    Alert(String),
    /// Note d'information (le relai répond de nouveau).
    Back(String),
}

#[derive(Debug, Clone)]
struct Streak {
    since: u64,
    alerted_at: Option<u64>,
}

/// Suivi des échecs, relai par relai.
#[derive(Debug, Default)]
pub struct CrawlAlerts {
    streaks: HashMap<String, Streak>,
}

/// Relai d'une erreur sans sa voie de repli (`p2p://<PeerID>|wss://…` → `p2p://<PeerID>`).
fn relay_key(relay: &str) -> &str {
    relay.split('|').next().unwrap_or(relay)
}

/// Nom lisible d'un relai : la machine de la carte du maillage, sinon l'hôte de l'adresse, sinon le début de l'identifiant.
fn describe<'a>(relay: &str, peers: &'a [Peer]) -> (String, Option<&'a str>) {
    if let Some(id) = relay.strip_prefix(P2P_SCHEME) {
        let card = peers.iter().find(|p| p.node_id == id);
        let name = card.and_then(|p| p.hostname.clone()).unwrap_or_else(|| format!("{}…", id.chars().take(16).collect::<String>()));
        return (name, card.and_then(|p| p.version.as_deref()));
    }
    let host = relay.split("://").nth(1).unwrap_or(relay).split(['/', ':']).next().unwrap_or(relay);
    (host.to_owned(), None)
}

/// Cause en clair d'un échec.
fn cause(reason: &str, version: Option<&str>) -> String {
    if reason.contains("storage failure") {
        let v = version.map(|v| format!(" (version {v})")).unwrap_or_default();
        return format!("son relai répond mais n'arrive plus à lire sa base{v} : son Capitaine doit mettre astroportd à jour ou vérifier son disque");
    }
    if reason.contains("connexion") || reason.contains("délai dépassé") || reason.contains("Handshake") || reason.contains("reset") || reason.contains("injoignable") {
        return "station éteinte, en veille ou injoignable (réseau ou relais coupé) : ses amis seront rattrapés à son retour".to_owned();
    }
    format!("dernière erreur : {reason}")
}

impl CrawlAlerts {
    /// Tient compte d'un passage : `errors` = `(relai, clé, raison)` du bilan, `peers` = cartes du maillage, `now` en secondes.
    pub fn observe(&mut self, now: u64, errors: &[(String, String, String)], peers: &[Peer]) -> Vec<Notice> {
        let mut failing: HashMap<&str, &str> = HashMap::new();
        for (relay, _, reason) in errors {
            failing.entry(relay_key(relay)).or_insert(reason.as_str());
        }
        let mut out = Vec::new();
        let recovered: Vec<String> = self.streaks.keys().filter(|r| !failing.contains_key(r.as_str())).cloned().collect();
        for relay in recovered {
            if let Some(Streak { alerted_at: Some(_), .. }) = self.streaks.remove(&relay) {
                let (name, _) = describe(&relay, peers);
                out.push(Notice::Back(format!("synchronisation N² : « {name} » répond de nouveau")));
            }
        }
        let mut relays: Vec<(&str, &str)> = failing.into_iter().collect();
        relays.sort_unstable();
        for (relay, reason) in relays {
            let streak = self.streaks.entry(relay.to_owned()).or_insert(Streak { since: now, alerted_at: None });
            let long_enough = now.saturating_sub(streak.since) >= ALERT_AFTER;
            let not_recent = streak.alerted_at.is_none_or(|t| now.saturating_sub(t) >= REPEAT_EVERY);
            if long_enough && not_recent {
                streak.alerted_at = Some(now);
                let (name, version) = describe(relay, peers);
                let hours = now.saturating_sub(streak.since) / 3_600;
                out.push(Notice::Alert(format!("synchronisation N² : « {name} » ne répond plus depuis {hours} h — {}", cause(reason, version))));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "12D3KooWBQjZBWdHtGDnEnE6q88GHXxiUe2c3yJRzRBH28PyKq76";

    fn nexus() -> Vec<Peer> {
        let json = serde_json::json!({ "hostname": "nexus", "version": "3.0.1" });
        vec![Peer::from_station_json(ID, &json)]
    }

    fn alert_text(out: &[Notice]) -> String {
        assert_eq!(out.len(), 1, "{out:?}");
        match &out[0] {
            Notice::Alert(t) => t.clone(),
            Notice::Back(t) => format!("(note au lieu d'une alerte) {t}"),
        }
    }

    fn err(reason: &str) -> Vec<(String, String, String)> {
        vec![(format!("p2p://{ID}"), "9029f13c".into(), reason.into())]
    }

    #[test]
    fn un_pair_intermittent_ne_declenche_rien_avant_deux_heures() {
        let mut a = CrawlAlerts::default();
        let peers = nexus();
        for t in [0, 1_800, 3_600, 5_400] {
            assert!(a.observe(t, &err("relai : connexion : IO error: Connection reset by peer"), &peers).is_empty());
        }
        // un passage réussi remet le compteur à zéro : pas d'alerte à 2 h
        assert!(a.observe(6_000, &[], &peers).is_empty());
        assert!(a.observe(7_300, &err("relai : connexion : Handshake not finished"), &peers).is_empty());
    }

    #[test]
    fn alerte_unique_nommee_puis_note_de_retour() {
        let mut a = CrawlAlerts::default();
        let peers = nexus();
        assert!(a.observe(0, &err("relai : connexion : WebSocket protocol error: Handshake not finished"), &peers).is_empty());
        let first = a.observe(ALERT_AFTER, &err("relai : connexion : IO error: Connection reset by peer"), &peers);
        let text = alert_text(&first);
        assert!(text.contains("« nexus »") && text.contains("depuis 2 h") && text.contains("éteinte"), "{text}");
        assert!(!text.contains("p2p://"), "le Capitaine lit un nom de machine : {text}");
        // pas de répétition avant 24 h
        assert!(a.observe(ALERT_AFTER + 3_600, &err("relai : connexion : délai dépassé"), &peers).is_empty());
        assert_eq!(a.observe(ALERT_AFTER + REPEAT_EVERY, &err("relai : connexion : délai dépassé"), &peers).len(), 1);
        assert_eq!(a.observe(ALERT_AFTER + REPEAT_EVERY + 60, &[], &peers), vec![Notice::Back("synchronisation N² : « nexus » répond de nouveau".into())]);
    }

    #[test]
    fn base_illisible_dit_la_version_a_mettre_a_jour() {
        let mut a = CrawlAlerts::default();
        let peers = nexus();
        a.observe(0, &err("relai : souscription fermée par le relai : error: storage failure"), &peers);
        let out = a.observe(ALERT_AFTER, &err("relai : souscription fermée par le relai : error: storage failure"), &peers);
        let text = alert_text(&out);
        assert!(text.contains("version 3.0.1") && text.contains("mettre astroportd à jour"), "{text}");
    }

    #[test]
    fn relai_sans_carte_ou_par_adresse() {
        assert_eq!(describe(&format!("p2p://{ID}"), &[]).0, "12D3KooWBQjZBWdH…");
        assert_eq!(describe("wss://relay.example.org/ws", &[]).0, "relay.example.org");
        assert_eq!(relay_key(&format!("p2p://{ID}|wss://x")), format!("p2p://{ID}"));
    }
}
