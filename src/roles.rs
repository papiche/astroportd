//! **Rôles élus** entre les stations d'une UPlanet : qui, cette semaine, tient la main sur un portefeuille commun.
//!
//! Les clés des portefeuilles coopératifs (`TREASURY`, `RND`, `ASSETS`, `IMPOT`, `INTRUSION`…) se dérivent de `UPLANETNAME` :
//! toute station de l'UPlanet peut signer. Le risque n'est donc pas la clé mais **deux stations qui agissent en même temps**
//! sur le même portefeuille (deux renvois du même virement, deux balayages). Même idée que le bail géographique
//! ([`crate::geo_lease`]) : aucun vote, aucun verrou, un **calcul déterministe** que chaque station refait avec les mêmes
//! informations (l'annuaire des balises, [`crate::beacon::Stations`]).
//!
//! Règle (*rendezvous hashing*) : pour un rôle et une semaine ISO, chaque station reçoit le rang
//! `SHA-256(UPLANETNAME ‖ rôle ‖ semaine ‖ PeerID)` ; le plus petit rang est le **titulaire**, les suivants sont les
//! **suppléants**. Le titulaire change chaque semaine (la charge tourne) ; l'arrivée ou le départ d'une station ne déplace
//! qu'une petite part des rôles. Une station muette depuis plus de 12 h sort de l'annuaire : la suivante reprend.
//!
//! Une station seule est toujours titulaire : en dessous de trois stations, une suffit.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use astro_core::week::iso_week;
use sha2::{Digest, Sha256};

/// Les stations vivantes de l'UPlanet (PeerID), telles que l'annuaire les voit. Elle peut ne pas contenir cette station :
/// [`Roles`] l'ajoute toujours.
pub type Roster = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Vec<String>> + Send>> + Send + Sync>;

/// Rôle des portefeuilles coopératifs partagés (corrections d'intrusion sur `TREASURY`, `RND`…).
pub const ROLE_COOP: &str = "COOPERATIVE";
/// Rôle du portefeuille `INTRUSION` (balayage vers `UPLANETNAME_G1`).
pub const ROLE_INTRUSION: &str = "INTRUSION";

/// Rang d'une station pour un rôle et une semaine : plus petit = plus prioritaire.
pub fn rank(uplanet_name: &str, role: &str, week: &str, peer: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in [uplanet_name, role, week, peer] {
        h.update(part.as_bytes());
        h.update([0]); // séparateur : « ab|c » et « a|bc » ne se confondent pas
    }
    h.finalize().into()
}

/// Stations classées du titulaire au dernier suppléant (sans doublon ; à rang égal, le plus petit PeerID).
pub fn order<I, S>(uplanet_name: &str, role: &str, week: &str, peers: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut all: Vec<String> = peers.into_iter().map(Into::into).filter(|p| !p.is_empty()).collect();
    all.sort();
    all.dedup();
    all.sort_by_key(|p| (rank(uplanet_name, role, week, p), p.clone()));
    all
}

/// Jour de la semaine UTC : lundi = 0.
pub fn weekday(at: u64) -> usize {
    usize::try_from((at / 86_400 + 3) % 7).unwrap_or(0)
}

/// Les rôles de cette station dans son UPlanet.
pub struct Roles {
    uplanet_name: String,
    me: String,
    roster: Roster,
}

impl Roles {
    /// `me` : PeerID de cette station ; `roster` : les stations vivantes de l'UPlanet.
    pub fn new(uplanet_name: String, me: String, roster: Roster) -> Self {
        Self { uplanet_name, me, roster }
    }

    /// Station seule, sans annuaire : toujours titulaire (tests, station isolée).
    pub fn alone(uplanet_name: String, me: String) -> Self {
        Self::new(uplanet_name, me, Arc::new(|| Box::pin(async { Vec::new() })))
    }

    /// Les stations du rôle à l'instant `at`, du titulaire au dernier suppléant. Cette station y figure toujours.
    pub async fn order_at(&self, role: &str, at: u64) -> Vec<String> {
        let mut peers = (self.roster)().await;
        peers.push(self.me.clone());
        order(&self.uplanet_name, role, &iso_week(at), peers)
    }

    /// Place de cette station (0 = titulaire).
    pub async fn position(&self, role: &str, at: u64) -> usize {
        self.order_at(role, at).await.iter().position(|p| *p == self.me).unwrap_or(0)
    }

    /// Cette station est-elle la titulaire du rôle cette semaine ?
    pub async fn is_holder(&self, role: &str, at: u64) -> bool {
        self.position(role, at).await == 0
    }

    /// Tour de service avec suppléance : la titulaire agit le lundi, la suivante le mardi si le travail n'est pas fait, et
    /// ainsi de suite jusqu'à `ranks` stations. Un travail piloté par le solde (rien à faire une fois fait) ne peut donc
    /// jamais être fait deux fois en même temps : deux stations n'ont jamais leur tour le même jour.
    pub async fn my_turn(&self, role: &str, at: u64, ranks: usize) -> bool {
        let pos = self.position(role, at).await;
        pos < ranks && pos == weekday(at)
    }

    /// PeerID de cette station.
    pub fn me(&self) -> &str {
        &self.me
    }
}

/// L'annuaire des balises de l'UPlanet comme liste de stations vivantes.
pub fn roster_of(stations: Arc<crate::beacon::Stations>) -> Roster {
    Arc::new(move || {
        let stations = stations.clone();
        Box::pin(async move {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let Ok(list) = stations.list(now).await else { return Vec::new() };
            list["stations"].as_array().map(|rows| rows.iter().filter_map(|r| r["station"].as_str().map(str::to_owned)).collect()).unwrap_or_default()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEERS: [&str; 5] = ["12D3KooWa", "12D3KooWb", "12D3KooWc", "12D3KooWd", "12D3KooWe"];
    // Lundi 2026-12-07 00:00 UTC.
    const MONDAY: u64 = 1_796_601_600;

    #[test]
    fn every_station_computes_the_same_order_whatever_the_order_it_hears_them_in() {
        let a = order("secret", ROLE_INTRUSION, "2026-W50", PEERS);
        let mut shuffled = PEERS;
        shuffled.reverse();
        assert_eq!(a, order("secret", ROLE_INTRUSION, "2026-W50", shuffled));
        assert_eq!(a, order("secret", ROLE_INTRUSION, "2026-W50", PEERS.iter().chain(PEERS.iter()).copied()), "sans doublon");
        assert_eq!(a.len(), 5);
    }

    #[test]
    fn the_holder_rotates_over_the_weeks_and_differs_between_roles_and_uplanets() {
        let holders: std::collections::BTreeSet<String> = (1..=30).map(|w| order("secret", ROLE_INTRUSION, &format!("2026-W{w:02}"), PEERS)[0].clone()).collect();
        assert!(holders.len() >= 4, "sur 30 semaines presque toutes les stations ont tenu le rôle : {holders:?}");
        let orders: std::collections::BTreeSet<Vec<String>> = [("secret", ROLE_INTRUSION), ("secret", ROLE_COOP), ("autre", ROLE_INTRUSION)].iter().map(|(u, r)| order(u, r, "2026-W50", PEERS)).collect();
        assert!(orders.len() >= 2, "les rôles et les UPlanet ne se calquent pas les uns sur les autres");
    }

    #[test]
    fn a_new_station_moves_only_a_small_share_of_the_roles() {
        let before: Vec<String> = (1..=52).map(|w| order("secret", ROLE_INTRUSION, &format!("2026-W{w:02}"), PEERS)[0].clone()).collect();
        let mut more = PEERS.to_vec();
        more.push("12D3KooWf");
        let after: Vec<String> = (1..=52).map(|w| order("secret", ROLE_INTRUSION, &format!("2026-W{w:02}"), more.clone())[0].clone()).collect();
        let moved = before.iter().zip(&after).filter(|(b, a)| b != a).count();
        assert!(moved <= 20, "une sixième station prend environ une semaine sur six, pas tout : {moved}/52");
        assert!(after.iter().zip(&before).all(|(a, b)| a == b || a == "12D3KooWf"), "seule la nouvelle station peut prendre un rôle");
    }

    #[test]
    fn weekdays_start_on_monday() {
        assert_eq!(weekday(MONDAY), 0);
        assert_eq!(weekday(MONDAY + 86_399), 0);
        assert_eq!(weekday(MONDAY + 86_400), 1);
        assert_eq!(weekday(MONDAY + 6 * 86_400), 6);
        assert_eq!(weekday(MONDAY + 7 * 86_400), 0);
    }

    fn roles_of(me: &str, others: &[&str]) -> Roles {
        let others: Vec<String> = others.iter().map(|s| (*s).to_owned()).collect();
        Roles::new("secret".into(), me.into(), Arc::new(move || {
            let others = others.clone();
            Box::pin(async move { others })
        }))
    }

    #[tokio::test]
    async fn a_lone_station_always_holds_the_role_and_has_its_turn_on_monday() {
        let r = Roles::alone("secret".into(), "12D3KooWsolo".into());
        assert!(r.is_holder(ROLE_COOP, MONDAY).await);
        assert!(r.my_turn(ROLE_INTRUSION, MONDAY, 3).await);
        assert!(!r.my_turn(ROLE_INTRUSION, MONDAY + 86_400, 3).await, "le mardi n'est pas son jour : le lundi suffit");
    }

    #[tokio::test]
    async fn exactly_one_station_has_its_turn_each_day_and_the_holder_goes_first() {
        let all: Vec<Roles> = PEERS.iter().map(|me| roles_of(me, &PEERS)).collect();
        let week = order("secret", ROLE_INTRUSION, &iso_week(MONDAY), PEERS);
        for day in 0..7u64 {
            let mut turns = Vec::new();
            for r in &all {
                if r.my_turn(ROLE_INTRUSION, MONDAY + day * 86_400 + 3_600, 3).await {
                    turns.push(r.me().to_owned());
                }
            }
            if day < 3 {
                assert_eq!(turns, vec![week[day as usize].clone()], "jour {day} : la station de rang {day}, seule");
            } else {
                assert!(turns.is_empty(), "après le troisième jour plus personne n'a son tour : {turns:?}");
            }
        }
        assert_eq!(all[PEERS.iter().position(|p| *p == week[0]).unwrap()].position(ROLE_INTRUSION, MONDAY).await, 0);
    }

    #[tokio::test]
    async fn a_silent_station_drops_out_and_the_next_one_takes_the_turn() {
        let week = order("secret", ROLE_INTRUSION, &iso_week(MONDAY), PEERS);
        let second = roles_of(&week[1], &[week[0].as_str(), week[1].as_str()]);
        assert!(!second.my_turn(ROLE_INTRUSION, MONDAY, 3).await, "le lundi, c'est la titulaire");
        let alone_with_second = roles_of(&week[1], &[week[1].as_str()]);
        assert!(alone_with_second.my_turn(ROLE_INTRUSION, MONDAY, 3).await, "la titulaire a disparu de l'annuaire : la suivante prend le lundi");
    }
}
