//! **Niveaux ARMATEUR et CAPITAINE** d'une UPlanet (`docs/design/VENTILATION.md` §4) : à la place d'un « 1×PAF / 2×PAF »
//! figé, le Capitaine fixe ce que son plan prélève chaque semaine, **en montants fixes de ẑ** :
//!
//! - **ARMATEUR** : le coût de la machine ; il **reste dans le compte technique d'hébergement** ([`crate::coop_wallets`]) ;
//! - **CAPITAINE** : un programme de ventilation absolu, des jambes `(destinataire, ẑ)` dont le Capitaine est lui-même une
//!   (`captain`), réglées chaque semaine par [`crate::settlement`].
//!
//! Chaque UPlanet a sa base, donc ses propres niveaux (`kv('hosting_levels', 'levels')`) : deux plans, deux monnaies, jamais
//! mélangées. Tant que rien n'est fixé, c'est la PAF de la station qui commande : ARMATEUR = 1×PAF, CAPITAINE = 2×PAF vers le
//! MULTIPASS du Capitaine (le comportement d'avant).
//!
//! Un niveau fixé aujourd'hui ne s'applique qu'**à partir de la semaine suivante** ; l'état précédent est gardé pour les
//! semaines passées encore à régler, si bien que la clôture (`solar_cron`) et le règlement (`settlement`) lisent toujours les
//! mêmes montants pour une même semaine.
//!
//! Destinataires reconnus d'une jambe : le Capitaine, les portefeuilles de la coopérative, les comptes hébergés ici, et les
//! comptes **vérifiés à l'enregistrement** (cercle N¹ ∪ N² dont la primale est celle du maître : la primale d'un portefeuille
//! ne change jamais, la vérification reste donc valable, `kv('levels_verified')`).

use std::str::FromStr;
#[cfg(test)]
use std::sync::Arc;

use astro_db::Db;
use astro_duniter::Account;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use crate::coop_wallets::{Coop, Wallets};

/// Espace `kv` des niveaux.
pub const SCOPE: &str = "hosting_levels";
/// Espace `kv` des destinataires vérifiés à l'enregistrement d'un niveau (adresse ss58 → `1`).
pub const VERIFIED_SCOPE: &str = "levels_verified";
const KEY: &str = "levels";
/// Désigne, dans une jambe, le MULTIPASS du Capitaine.
pub const CAPTAIN: &str = "captain";
/// Jambes du niveau CAPITAINE, au plus.
pub const MAX_LEGS: usize = 8;
/// Plafond d'une charge hebdomadaire totale : celui de 3×PAF.
pub const MAX_TOTAL_CENTS: u64 = 3 * crate::paf::MAX_PAF_CENTS;
const WEEK: u64 = 7 * 86_400;

/// Une jambe du programme du Capitaine : où elle va (`captain` ou une adresse ss58) et combien, en centimes de ẑ par semaine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leg {
    /// `captain` ou adresse ss58.
    pub to: String,
    /// Montant hebdomadaire, centimes de ẑ.
    pub zen_cents: u64,
}

/// Niveaux d'une UPlanet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Levels {
    /// Part de la machine, centimes de ẑ par semaine : reste dans le compte technique d'hébergement.
    pub armateur: u64,
    /// Programme du Capitaine.
    pub captain: Vec<Leg>,
}

impl Levels {
    /// Niveaux d'avant : 1×PAF à l'Armateur, 2×PAF au Capitaine, pour une charge hebdomadaire `weekly_costs` (3×PAF).
    pub fn standard(weekly_costs: u64) -> Self {
        let paf = weekly_costs / 3;
        let rest = weekly_costs - paf;
        Self { armateur: paf, captain: if rest > 0 { vec![Leg { to: CAPTAIN.to_owned(), zen_cents: rest }] } else { Vec::new() } }
    }

    /// Charge hebdomadaire totale (ce que la clôture 3×1/3 déduit des recettes).
    pub fn total(&self) -> u64 {
        self.captain.iter().fold(self.armateur, |t, l| t.saturating_add(l.zen_cents))
    }

    /// Forme des niveaux, sans regarder qui sont les destinataires (voir [`check_destinations`]).
    pub fn validate(&self) -> Result<(), String> {
        if self.captain.len() > MAX_LEGS {
            return Err(format!("{MAX_LEGS} jambes au plus"));
        }
        let mut seen: Vec<&str> = Vec::new();
        for leg in &self.captain {
            if leg.zen_cents == 0 {
                return Err("une jambe doit verser plus de 0 ẑ".into());
            }
            if leg.to != CAPTAIN && Account::from_str(&leg.to).is_err() {
                return Err(format!("destinataire illisible : « {} »", leg.to));
            }
            if seen.contains(&leg.to.as_str()) {
                return Err(format!("« {} » apparaît deux fois : une seule jambe par destinataire", leg.to));
            }
            seen.push(&leg.to);
        }
        if self.total() > MAX_TOTAL_CENTS {
            return Err("charge hebdomadaire trop haute (faute de frappe ?)".into());
        }
        Ok(())
    }
}

/// Ce qui est gardé : les niveaux en vigueur à partir de `since`, et ceux d'avant (semaines antérieures).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stored {
    since: u64,
    current: Levels,
    previous: Option<Levels>,
}

async fn load(db: &Db) -> Option<Stored> {
    let raw: Option<String> = db.readers().read(|c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![SCOPE, KEY], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten();
    raw.and_then(|r| serde_json::from_str(&r).ok())
}

/// Niveaux en vigueur à l'instant `at` (secondes Unix ; un début de semaine pour une semaine à régler). `fallback_costs` :
/// charge 3×PAF de la station, qui commande tant que le Capitaine n'a rien fixé.
pub async fn for_week(db: &Db, at: u64, fallback_costs: u64) -> Levels {
    match load(db).await {
        Some(s) if at >= s.since => s.current,
        Some(s) => s.previous.unwrap_or_else(|| Levels::standard(fallback_costs)),
        None => Levels::standard(fallback_costs),
    }
}

/// Niveaux fixés mais pas encore en vigueur à `at` : `(début de la semaine où ils s'appliquent, niveaux)`.
pub async fn pending(db: &Db, at: u64) -> Option<(u64, Levels)> {
    load(db).await.filter(|s| at < s.since).map(|s| (s.since, s.current))
}

/// Charge hebdomadaire totale en vigueur à `at` : ce que lisent la clôture 3×1/3 et la santé économique.
pub async fn costs_at(db: &Db, at: u64, fallback_costs: u64) -> u64 {
    for_week(db, at, fallback_costs).await.total()
}

/// Un compte est-il un destinataire reconnu d'une jambe : le Capitaine, la coopérative, un compte hébergé ici, ou un compte
/// vérifié à l'enregistrement d'un niveau ?
pub async fn is_known_destination(db: &Db, coop: &Coop, to: &Account) -> bool {
    if [coop.captain, coop.impot, coop.treasury, coop.rnd, coop.assets].contains(to) {
        return true;
    }
    let ss58 = to.ss58();
    db.readers()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM identities WHERE hosted = 1 AND (g1pub = ?1 OR g1pub_nostr = ?1)) OR EXISTS (SELECT 1 FROM kv WHERE scope = ?2 AND key = ?1)",
                rusqlite::params![ss58, VERIFIED_SCOPE],
                |r| r.get::<_, bool>(0),
            )?)
        })
        .await
        .unwrap_or(false)
}

/// Chaque jambe va à un destinataire reconnu, ou à l'un des comptes `verified` que l'appelant a vérifiés (primale du maître).
pub async fn check_destinations(db: &Db, coop: &Coop, levels: &Levels, verified: &[Account]) -> Result<(), String> {
    for leg in levels.captain.iter().filter(|l| l.to != CAPTAIN) {
        let account = Account::from_str(&leg.to).map_err(|e| e.to_string())?;
        if !verified.contains(&account) && !is_known_destination(db, coop, &account).await {
            return Err(format!("destinataire non reconnu : « {} » (le Capitaine, la coopérative, un compte hébergé ici, ou un proche de l'UPlanet)", leg.to));
        }
    }
    Ok(())
}

/// Fixe les niveaux : ils s'appliquent à partir de la semaine suivante (renvoyée, secondes Unix). Les niveaux en vigueur
/// aujourd'hui restent ceux des semaines d'avant.
pub async fn save(db: &Db, wallets: &Wallets, levels: Levels, now: u64, fallback_costs: u64) -> Result<u64, String> {
    save_with(db, wallets, levels, now, fallback_costs, &[]).await
}

/// Comme [`save`], avec des destinataires que l'appelant a **vérifiés** (cercle N¹ ∪ N² de l'UPlanet) : ils sont gardés, pour que
/// le règlement les reconnaisse encore.
pub async fn save_with(db: &Db, wallets: &Wallets, levels: Levels, now: u64, fallback_costs: u64, verified: &[Account]) -> Result<u64, String> {
    levels.validate()?;
    check_destinations(db, &*wallets.coop().await?, &levels, verified).await?;
    for a in verified.iter().filter(|a| levels.captain.iter().any(|l| l.to == a.ss58())) {
        db.writer()
            .execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, '1', ?3)", vec![VERIFIED_SCOPE.to_owned().into(), a.ss58().into(), i64::try_from(now).unwrap_or(0).into()])
            .await
            .map_err(|e| format!("destinataire non enregistré : {e}"))?;
    }
    let previous = for_week(db, now, fallback_costs).await;
    let since = astro_core::week::week_start(now) + WEEK;
    let stored = Stored { since, current: levels, previous: Some(previous) };
    let json = serde_json::to_string(&stored).map_err(|e| e.to_string())?;
    db.writer()
        .execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![SCOPE.to_owned().into(), KEY.to_owned().into(), json.into(), i64::try_from(now).unwrap_or(0).into()])
        .await
        .map_err(|e| format!("niveaux non enregistrés : {e}"))?;
    Ok(since)
}

#[cfg(test)]
mod tests {
    use astro_duniter::Ed25519Signer;

    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn leg(to: &str, zen_cents: u64) -> Leg {
        Leg { to: to.to_owned(), zen_cents }
    }

    #[test]
    fn the_standard_levels_are_the_old_one_and_two_paf() {
        let l = Levels::standard(4_200);
        assert_eq!((l.armateur, l.captain.clone(), l.total()), (1_400, vec![leg(CAPTAIN, 2_800)], 4_200));
        assert_eq!(Levels::standard(0).total(), 0, "sans PAF, l'économie reste coupée");
        assert!(Levels::standard(0).captain.is_empty());
    }

    #[test]
    fn a_levels_shape_is_checked() {
        let ok = Levels { armateur: 300, captain: vec![leg(CAPTAIN, 600), leg(&Account([9; 32]).ss58(), 100)] };
        assert!(ok.validate().is_ok());
        assert!(Levels { armateur: 300, captain: vec![leg(CAPTAIN, 0)] }.validate().is_err(), "une jambe à 0");
        assert!(Levels { armateur: 300, captain: vec![leg("pas-une-adresse", 100)] }.validate().is_err());
        assert!(Levels { armateur: 300, captain: vec![leg(CAPTAIN, 100), leg(CAPTAIN, 200)] }.validate().is_err(), "doublon");
        assert!(Levels { armateur: 0, captain: (0..9u8).map(|i| leg(&Account([i; 32]).ss58(), 100)).collect() }.validate().is_err(), "9 jambes");
        assert!(Levels { armateur: MAX_TOTAL_CENTS, captain: vec![leg(CAPTAIN, 1)] }.validate().is_err(), "au-dessus du plafond");
    }

    async fn rig(tag: &str) -> (std::path::PathBuf, Arc<Db>, Wallets, Coop) {
        let dir = std::env::temp_dir().join(format!("astroportd-levels-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let coop = Coop { node: Account([1; 32]), captain: Account([2; 32]), impot: Account([3; 32]), treasury: Account([4; 32]), rnd: Account([5; 32]), assets: Account([6; 32]) };
        let wallets = Wallets::fixed(db.clone(), Ed25519Signer::from_seed([0x44; 32]), coop.clone());
        (dir, db, wallets, coop)
    }

    #[tokio::test]
    async fn new_levels_apply_from_next_week_and_the_old_ones_stay_for_past_weeks() {
        let (dir, db, wallets, _) = rig("apply").await;
        let this_week = astro_core::week::week_start(NOW);
        assert_eq!(for_week(&db, NOW, 4_200).await, Levels::standard(4_200), "rien de fixé : la PAF de la station commande");
        let mine = Levels { armateur: 500, captain: vec![leg(CAPTAIN, 700)] };
        let since = save(&db, &wallets, mine.clone(), NOW, 4_200).await.unwrap();
        assert_eq!(since, this_week + 7 * 86_400);
        assert_eq!(for_week(&db, this_week, 4_200).await, Levels::standard(4_200), "cette semaine : les niveaux d'avant");
        assert_eq!(for_week(&db, since, 4_200).await, mine, "la semaine suivante : les nouveaux");
        assert_eq!(costs_at(&db, since + 3_600, 4_200).await, 1_200);
        // Un second changement avant l'entrée en vigueur du premier ne perd pas ce qui est en vigueur.
        let other = Levels { armateur: 900, captain: vec![] };
        save(&db, &wallets, other.clone(), NOW + 3_600, 4_200).await.unwrap();
        assert_eq!(for_week(&db, this_week, 4_200).await, Levels::standard(4_200));
        assert_eq!(for_week(&db, since, 4_200).await, other);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_leg_only_goes_to_the_captain_the_cooperative_or_a_hosted_account() {
        let (dir, db, wallets, coop) = rig("dest").await;
        let stranger = Account([0x77; 32]);
        let refused = save(&db, &wallets, Levels { armateur: 100, captain: vec![leg(&stranger.ss58(), 100)] }, NOW, 4_200).await.unwrap_err();
        assert!(refused.contains("non reconnu"), "{refused}");
        assert_eq!(load(&db).await.map(|s| s.since), None, "rien n'est enregistré");
        db.writer().execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted) VALUES ('aa', 'multipass', 'a@example.org', ?1, 1)", vec![stranger.ss58().into()]).await.unwrap();
        let both = Levels { armateur: 100, captain: vec![leg(&stranger.ss58(), 100), leg(&coop.treasury.ss58(), 50)] };
        assert!(save(&db, &wallets, both, NOW, 4_200).await.is_ok(), "un compte hébergé ici et un portefeuille de la coopérative");
        // Un proche de l'UPlanet (cercle N¹ ∪ N²) vérifié par l'appelant : accepté, et reconnu ensuite par le règlement.
        let friend = Account([0x88; 32]);
        let with_friend = Levels { armateur: 100, captain: vec![leg(&friend.ss58(), 100)] };
        assert!(save(&db, &wallets, with_friend.clone(), NOW, 4_200).await.is_err(), "non vérifié : refusé");
        assert!(save_with(&db, &wallets, with_friend, NOW, 4_200, &[friend]).await.is_ok());
        assert!(is_known_destination(&db, &coop, &friend).await, "reconnu au règlement");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
