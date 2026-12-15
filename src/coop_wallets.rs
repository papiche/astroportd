//! Portefeuilles Ğ1 de l'économie coopérative d'une station, dérivés de `UPLANETNAME` (formule `CoopPrefix` :
//! sel = poivre = `<UPLANETNAME>.<suffixe>`).
//!
//! - **compte technique d'hébergement** (`HOSTING`) : reçoit les prix d'hébergement des MULTIPASS hébergés, puis le
//!   règlement hebdomadaire en redistribue le contenu ; la part Armateur y reste (`docs/design/VENTILATION.md`). Sa clé
//!   est **dérivée du secret du MULTIPASS du Capitaine** (HKDF-SHA256, domaine `HOSTING`, nom de l'UPlanet) : elle ne
//!   dépend ni du NODE (la machine peut changer) ni de l'email, et **seul le Capitaine** peut la recalculer (une clé
//!   dérivée de `UPLANETNAME` et d'un identifiant public pourrait l'être par toute station de la constellation). L'adresse,
//!   publique, est figée dans `kv` à la première dérivation et annoncée dans la balise 30850 ;
//! - destinations du règlement : NODE (`PAF`), MULTIPASS du Capitaine (`2×PAF` et prime), puis `IMPOT`, `TREASURY`,
//!   `RND`, `ASSETS` (les mêmes sels que les scripts d'Astroport.ONE : mêmes portefeuilles).
//!
//! La dérivation (scrypt) est lente : elle se fait une fois, hors du fil asynchrone, et le résultat est gardé.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use astro_core::formula::{FormulaInput, KeyFormula};
use astro_db::Db;
use astro_duniter::{Account, Ed25519Signer};
use astro_lifecycle::dunikey::Dunikey;
use hkdf::Hkdf;
use rusqlite::OptionalExtension;
use sha2::Sha256;
use tokio::sync::OnceCell;

/// Espace `kv` de l'adresse du compte technique d'hébergement, figée à la première dérivation.
pub const HOSTING_SCOPE: &str = "hosting_wallet";
/// Clé de l'adresse (ss58) dans [`HOSTING_SCOPE`].
pub const HOSTING_ADDRESS_KEY: &str = "address";

/// Graine du compte technique d'hébergement : HKDF-SHA256 du secret du MULTIPASS du Capitaine (`captain_seed`), avec le
/// domaine `HOSTING` et le nom de l'UPlanet. Rapide (pas de scrypt) : le secret du Capitaine suffit à la sécurité.
pub fn hosting_seed(captain_seed: &[u8; 32], uplanet_name: &str) -> Result<[u8; 32], String> {
    let mut info = b"HOSTING\0".to_vec();
    info.extend_from_slice(uplanet_name.as_bytes());
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(Some(b"astroportd/hosting/v1"), captain_seed).expand(&info, &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Adresse du compte technique d'hébergement telle qu'elle a été figée (`None` : pas encore dérivée). Aucun secret :
/// c'est ce que lisent la balise 30850 et la page Constellation.
pub async fn pinned_hosting_address(db: &Db) -> Option<String> {
    db.readers().read(|c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![HOSTING_SCOPE, HOSTING_ADDRESS_KEY], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten()
}

/// Destinations du règlement hebdomadaire.
#[derive(Debug, Clone)]
pub struct Coop {
    /// Portefeuille du NODE : l'identité de la machine (clé Y-level), qui ne reçoit plus de Ẑen. Gardé pour le balayage
    /// ([`crate::node_sweep`]).
    pub node: Account,
    /// MULTIPASS du Capitaine : reçoit 2×PAF et la prime de gestion.
    pub captain: Account,
    /// Provision d'impôt sur les sociétés.
    pub impot: Account,
    /// Trésorerie (`CASH`).
    pub treasury: Account,
    /// Recherche et développement.
    pub rnd: Account,
    /// Actifs durables.
    pub assets: Account,
}

/// Portefeuilles de la station, calculés à la demande puis gardés.
pub struct Wallets {
    uplanet_name: String,
    db: Arc<Db>,
    /// Dossier des comptes (`~/.zen/game/nostr`) : le secret du MULTIPASS du Capitaine y est lu pour dériver le compte technique.
    secrets_dir: Option<PathBuf>,
    tech: OnceCell<Arc<Ed25519Signer>>,
    coop: OnceCell<Arc<Coop>>,
    master: OnceCell<Arc<Ed25519Signer>>,
    intrusion: OnceCell<Arc<Ed25519Signer>>,
    targets: OnceCell<Arc<Vec<(String, Account)>>>,
}

/// Portefeuilles coopératifs d'une UPlanet à marquer par transaction primale : nom et sel (`<UPLANETNAME>.<sel>`) ; le
/// premier n'a pas de suffixe. Les mêmes que `tools/my.sh` d'Astroport.ONE (le portefeuille maître `G1` les finance).
const PRIMAL_SUFFIXES: [(&str, Option<&str>); 9] = [
    ("UPLANETNAME", None),
    ("SOCIETY", Some("SOCIETY")),
    ("TREASURY", Some("TREASURY")),
    ("RND", Some("RND")),
    ("ASSETS", Some("ASSETS")),
    ("IMPOT", Some("IMPOT")),
    ("INTRUSION", Some("INTRUSION")),
    ("CAPITAL", Some("CAPITAL")),
    ("AMORTISSEMENT", Some("AMORTISSEMENT")),
];

/// Le portefeuille nommé `label` est-il un portefeuille coopératif **partagé** : sa clé dérive de `UPLANETNAME`, donc toute
/// station de l'UPlanet peut signer (contrairement à `HOSTING`, que seul le Capitaine signe, et à un MULTIPASS hébergé).
/// `INTRUSION` n'en fait pas partie : il est vidé par son propre rôle ([`crate::roles::ROLE_INTRUSION`]).
pub fn is_shared(label: &str) -> bool {
    PRIMAL_SUFFIXES.iter().any(|(l, _)| *l == label && *l != "INTRUSION")
}

/// Compte `<UPLANETNAME>.<suffixe>` : (signataire, adresse).
fn derive(uplanet_name: &str, suffix: &str) -> Result<(Ed25519Signer, Account), String> {
    let input = FormulaInput { salt: "", pepper: "", uplanet_name, coop_suffix: Some(suffix) };
    let seed = KeyFormula::CoopPrefix.credentials(&input).map_err(|e| e.to_string())?.seed().map_err(|e| e.to_string())?;
    let signer = Ed25519Signer::from_seed(*seed.ed25519_secret_seed());
    let account = signer.account();
    Ok((signer, account))
}

/// Adresse ss58 du portefeuille `<UPLANETNAME>` (le `UPLANETG1PUB` du legacy) : elle identifie l'UPlanet dans les
/// événements publics (tag `swarm_id` du kind 30850). Dérivation lente : à appeler depuis `spawn_blocking`.
pub fn uplanet_g1pub(uplanet_name: &str) -> Result<String, String> {
    derive_bare(uplanet_name, None).map(|a| a.ss58())
}

/// Adresse ss58 du portefeuille coopératif `<UPLANETNAME>.G1` (le `UPLANETNAME_G1` du legacy), distincte de [`uplanet_g1pub`].
/// Dérivation lente : à appeler depuis `spawn_blocking`.
pub fn uplanet_name_g1(uplanet_name: &str) -> Result<String, String> {
    derive_bare(uplanet_name, Some("G1")).map(|a| a.ss58())
}

/// Clé publique Nostr (64 hex) de `<UPLANETNAME>` seul (le `/UPLANET/HEX` du legacy : profil de la station). La clé
/// `<UPLANETNAME>.G1` (`/UPLANET/G1HEX`, configuration coopérative) est [`crate::coop_config::coop_keys`]. Dérivation lente.
pub fn uplanet_nostr_hex(uplanet_name: &str) -> Result<String, String> {
    let input = FormulaInput { salt: "", pepper: "", uplanet_name, coop_suffix: None };
    let credentials = KeyFormula::CoopPrefix.credentials(&input).map_err(|e| e.to_string())?;
    Ok(credentials.seed().map_err(|e| e.to_string())?.nostr_keys().map_err(|e| e.to_string())?.pubkey_hex())
}

/// Adresse du portefeuille `<UPLANETNAME>[.<suffixe>]`.
fn derive_bare(uplanet_name: &str, suffix: Option<&str>) -> Result<Account, String> {
    let input = FormulaInput { salt: "", pepper: "", uplanet_name, coop_suffix: suffix };
    let seed = KeyFormula::CoopPrefix.credentials(&input).map_err(|e| e.to_string())?.seed().map_err(|e| e.to_string())?;
    Account::from_str(&seed.g1_ss58().map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

impl Wallets {
    /// Portefeuilles de la constellation `uplanet_name` ; l'email du Capitaine et les adresses du NODE et du Capitaine
    /// sont lus dans `db`.
    pub fn new(uplanet_name: String, db: Arc<Db>) -> Self {
        Self { uplanet_name, db, secrets_dir: None, tech: OnceCell::new(), coop: OnceCell::new(), master: OnceCell::new(), intrusion: OnceCell::new(), targets: OnceCell::new() }
    }

    /// Dossier des comptes où se trouve le `.secret.dunikey` du MULTIPASS du Capitaine : sans lui, le compte technique
    /// d'hébergement ne peut pas être dérivé (les autres portefeuilles, si).
    #[must_use]
    pub fn with_secrets_dir(mut self, dir: PathBuf) -> Self {
        self.secrets_dir = Some(dir);
        self
    }

    /// Portefeuilles déjà connus (tests) : aucune dérivation.
    pub fn fixed(db: Arc<Db>, tech: Ed25519Signer, coop: Coop) -> Self {
        let (t, c, g) = (OnceCell::new(), OnceCell::new(), OnceCell::new());
        let targets = vec![("HOSTING".to_owned(), tech.account()), ("IMPOT".to_owned(), coop.impot), ("TREASURY".to_owned(), coop.treasury), ("RND".to_owned(), coop.rnd), ("ASSETS".to_owned(), coop.assets)];
        let _ = (t.set(Arc::new(tech)), c.set(Arc::new(coop)), g.set(Arc::new(targets)));
        Self { uplanet_name: String::new(), db, secrets_dir: None, tech: t, coop: c, master: OnceCell::new(), intrusion: OnceCell::new(), targets: g }
    }

    /// Ajoute un portefeuille coopératif nommé (tests : `INTRUSION`, `SOCIETY`…).
    pub fn with_target(mut self, name: &str, account: Account) -> Self {
        let mut list = self.targets.get().map(|t| t.as_ref().clone()).unwrap_or_default();
        list.push((name.to_owned(), account));
        self.targets = OnceCell::new();
        let _ = self.targets.set(Arc::new(list));
        self
    }

    /// Portefeuille maître déjà connu (tests).
    pub fn with_master(self, master: Ed25519Signer) -> Self {
        let _ = self.master.set(Arc::new(master));
        self
    }

    /// Signataire d'un portefeuille coopératif par son nom (`SOCIETY`, `ASSETS`, `UPLANETNAME`…, ou `HOSTING`) : sert à
    /// corriger une intrusion reçue par ce portefeuille. Jamais `INTRUSION` ni le maître `G1`.
    pub async fn signer_of(&self, label: &str) -> Result<Arc<Ed25519Signer>, String> {
        if label == "HOSTING" {
            return self.tech().await;
        }
        let (_, suffix) = PRIMAL_SUFFIXES.iter().find(|(l, _)| *l == label && *l != "INTRUSION").ok_or_else(|| format!("portefeuille coopératif inconnu : {label}"))?;
        let (name, suffix) = (self.uplanet_name.clone(), suffix.map(str::to_owned));
        let signer = tokio::task::spawn_blocking(move || -> Result<Ed25519Signer, String> {
            let input = FormulaInput { salt: "", pepper: "", uplanet_name: &name, coop_suffix: suffix.as_deref() };
            let seed = KeyFormula::CoopPrefix.credentials(&input).map_err(|e| e.to_string())?.seed().map_err(|e| e.to_string())?;
            Ok(Ed25519Signer::from_seed(*seed.ed25519_secret_seed()))
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok(Arc::new(signer))
    }

    /// Portefeuille `INTRUSION` déjà connu (tests).
    pub fn with_intrusion_signer(self, signer: Ed25519Signer) -> Self {
        let _ = self.intrusion.set(Arc::new(signer));
        self
    }

    /// Signataire du portefeuille `INTRUSION`, **réservé au balayage vers `UPLANETNAME_G1`** ([`crate::intrusion_sweep`]) :
    /// [`Self::signer_of`] le refuse exprès, pour que la correction des intrusions ne puisse jamais signer depuis le puits.
    /// La clé doit être celle de l'adresse connue de `INTRUSION` ([`Self::targets`]).
    pub async fn intrusion_signer(&self) -> Result<Arc<Ed25519Signer>, String> {
        let signer = self
            .intrusion
            .get_or_try_init(|| async {
                let name = self.uplanet_name.clone();
                let (signer, _) = tokio::task::spawn_blocking(move || derive(&name, "INTRUSION")).await.map_err(|e| e.to_string())??;
                Ok::<_, String>(Arc::new(signer))
            })
            .await?
            .clone();
        let known = self.targets().await?.iter().find(|(n, _)| n == "INTRUSION").map(|(_, a)| *a);
        match known {
            Some(a) if a == signer.account() => Ok(signer),
            Some(_) => Err("la clé dérivée n'est pas celle du portefeuille INTRUSION connu : rien n'est signé".to_owned()),
            None => Err("portefeuille INTRUSION inconnu".to_owned()),
        }
    }

    /// Portefeuille maître `UPLANETNAME_G1` : il finance les transactions primales.
    pub async fn master(&self) -> Result<Arc<Ed25519Signer>, String> {
        self.master
            .get_or_try_init(|| async {
                let name = self.uplanet_name.clone();
                let (signer, _) = tokio::task::spawn_blocking(move || derive(&name, "G1")).await.map_err(|e| e.to_string())??;
                Ok(Arc::new(signer))
            })
            .await
            .cloned()
    }

    /// Tous les portefeuilles à marquer par transaction primale : les coopératifs et le compte technique d'hébergement. Le NODE
    /// n'en fait pas partie : c'est l'identité de la machine (maillage P2P), commune à toutes les UPlanet, qui ne reçoit pas de Ẑen
    /// (tout ce qu'elle reçoit est renvoyé à `INTRUSION` d'ORIGIN par [`crate::node_sweep`]).
    pub async fn targets(&self) -> Result<Arc<Vec<(String, Account)>>, String> {
        let tech = self.tech().await?.account();
        self.targets
            .get_or_try_init(|| async {
                let name = self.uplanet_name.clone();
                let mut out = tokio::task::spawn_blocking(move || -> Result<Vec<(String, Account)>, String> {
                    PRIMAL_SUFFIXES.iter().map(|(label, suffix)| derive_bare(&name, *suffix).map(|a| ((*label).to_owned(), a))).collect()
                })
                .await
                .map_err(|e| e.to_string())??;
                out.push(("HOSTING".to_owned(), tech));
                Ok(Arc::new(out))
            })
            .await
            .cloned()
    }

    /// Compte technique d'hébergement (signataire) : dérivé du secret du MULTIPASS du Capitaine ([`hosting_seed`]), refusé
    /// si ce secret n'est pas celui du portefeuille connu du Capitaine, ou si l'adresse n'est plus celle qui a été figée.
    pub async fn tech(&self) -> Result<Arc<Ed25519Signer>, String> {
        self.tech
            .get_or_try_init(|| async {
                let dir = self.secrets_dir.clone().ok_or("dossier des comptes inconnu : le compte technique d'hébergement ne peut pas être dérivé")?;
                let (email, wallet): (String, Option<String>) = self
                    .db
                    .readers()
                    .read(|c| Ok(c.query_row("SELECT email, g1pub_nostr FROM identities WHERE role = 'captain' AND hosted = 1 AND email IS NOT NULL ORDER BY hex LIMIT 1", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).optional()?))
                    .await
                    .map_err(|e| format!("base illisible : {e}"))?
                    .ok_or("MULTIPASS du Capitaine introuvable : aucun compte technique d'hébergement")?;
                let name = self.uplanet_name.clone();
                let signer = tokio::task::spawn_blocking(move || -> Result<Ed25519Signer, String> {
                    let text = std::fs::read_to_string(dir.join(&email).join(".secret.dunikey")).map_err(|e| format!("clé du MULTIPASS du Capitaine illisible : {e}"))?;
                    let captain = Dunikey::parse(&text).map_err(|e| format!("clé du MULTIPASS du Capitaine invalide : {e}"))?;
                    let seed = captain.ed25519_seed();
                    if let Some(w) = wallet.as_deref().and_then(|w| Account::from_str(w).ok())
                        && w != Ed25519Signer::from_seed(*seed).account()
                    {
                        return Err("la clé du MULTIPASS du Capitaine ne correspond pas à son portefeuille : compte technique d'hébergement non dérivé".to_owned());
                    }
                    Ok(Ed25519Signer::from_seed(hosting_seed(&seed, &name)?))
                })
                .await
                .map_err(|e| e.to_string())??;
                self.pin_hosting(&signer.account().ss58()).await?;
                Ok(Arc::new(signer))
            })
            .await
            .cloned()
    }

    /// Fige l'adresse du compte technique à la première dérivation ; une autre adresse ensuite est refusée (le MULTIPASS du
    /// Capitaine a changé) : rien n'est viré tant que le Capitaine n'a pas tranché, plutôt que d'orpheliner des fonds en silence.
    async fn pin_hosting(&self, ss58: &str) -> Result<(), String> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        self.db
            .writer()
            .execute("INSERT OR IGNORE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![HOSTING_SCOPE.to_owned().into(), HOSTING_ADDRESS_KEY.to_owned().into(), ss58.to_owned().into(), now.into()])
            .await
            .map_err(|e| format!("adresse du compte technique non enregistrée : {e}"))?;
        match pinned_hosting_address(&self.db).await {
            Some(known) if known == ss58 => Ok(()),
            Some(known) => Err(format!("le compte technique d'hébergement a changé ({known} → {ss58}) : le MULTIPASS du Capitaine n'est plus le même ; rien n'est viré tant que le Capitaine n'a pas tranché")),
            None => Err("adresse du compte technique illisible après enregistrement".to_owned()),
        }
    }

    /// Destinations du règlement.
    pub async fn coop(&self) -> Result<Arc<Coop>, String> {
        self.coop
            .get_or_try_init(|| async {
                let (node, captain): (Option<String>, Option<String>) = self
                    .db
                    .readers()
                    .read(|c| {
                        let node = c.query_row("SELECT g1pub FROM identities WHERE role = 'node' AND hosted = 1 AND g1pub IS NOT NULL LIMIT 1", [], |r| r.get::<_, String>(0)).optional()?;
                        let captain = c.query_row("SELECT g1pub_nostr FROM identities WHERE role = 'captain' AND hosted = 1 AND g1pub_nostr IS NOT NULL LIMIT 1", [], |r| r.get::<_, String>(0)).optional()?;
                        Ok((node, captain))
                    })
                    .await
                    .map_err(|e| format!("base illisible : {e}"))?;
                let node = node.and_then(|w| Account::from_str(&w).ok()).ok_or("portefeuille Ğ1 du NODE introuvable")?;
                let captain = captain.and_then(|w| Account::from_str(&w).ok()).ok_or("portefeuille Ğ1 du MULTIPASS du Capitaine introuvable")?;
                let name = self.uplanet_name.clone();
                let [impot, treasury, rnd, assets] = tokio::task::spawn_blocking(move || -> Result<[Account; 4], String> {
                    let pick = |suffix: &str| derive(&name, suffix).map(|(_, a)| a);
                    Ok([pick("IMPOT")?, pick("TREASURY")?, pick("RND")?, pick("ASSETS")?])
                })
                .await
                .map_err(|e| e.to_string())??;
                Ok(Arc::new(Coop { node, captain, impot, treasury, rnd, assets }))
            })
            .await
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wallets_are_deterministic_and_distinct_per_suffix() {
        let a = derive("UPlanetTestName", "TREASURY").unwrap().1;
        assert_eq!(derive("UPlanetTestName", "TREASURY").unwrap().1, a);
        assert_ne!(derive("UPlanetTestName", "RND").unwrap().1, a);
        assert_ne!(derive("AutreUPlanet", "TREASURY").unwrap().1, a, "une autre constellation, d'autres portefeuilles");
    }

    fn account_of(seed: &[u8; 32], uplanet: &str) -> Account {
        Ed25519Signer::from_seed(hosting_seed(seed, uplanet).unwrap()).account()
    }

    #[test]
    fn the_hosting_account_depends_on_the_captain_secret_and_on_the_uplanet() {
        let a = account_of(&[0x11; 32], "UPlanetTestName");
        assert_eq!(account_of(&[0x11; 32], "UPlanetTestName"), a, "déterministe");
        assert_ne!(account_of(&[0x12; 32], "UPlanetTestName"), a, "un autre Capitaine, un autre compte");
        assert_ne!(account_of(&[0x11; 32], "AutreUPlanet"), a, "une autre UPlanet, un autre compte");
        // Ce que toute station de la constellation sait calculer (UPLANETNAME + identifiant public) ne donne pas ce compte.
        for public in ["HOSTING.12D3KooWx", "HOSTING", "cap@example.org"] {
            assert_ne!(derive("UPlanetTestName", public).unwrap().1, a, "{public} ne doit pas donner la clé du compte technique");
        }
    }

    struct Rig {
        dir: PathBuf,
        db: Arc<Db>,
    }

    async fn rig(tag: &str, captain_seed: u8) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-coopw-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("accounts/cap@example.org")).unwrap();
        std::fs::write(dir.join("accounts/cap@example.org/.secret.dunikey"), astro_lifecycle::dunikey::render(&[captain_seed; 32])).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let wallet = Ed25519Signer::from_seed([captain_seed; 32]).account().ss58();
        db.writer().execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted) VALUES ('cc', 'captain', 'cap@example.org', ?1, 1)", vec![wallet.into()]).await.unwrap();
        Rig { dir, db }
    }

    fn wallets(r: &Rig) -> Wallets {
        Wallets::new("UPlanetTestName".into(), r.db.clone()).with_secrets_dir(r.dir.join("accounts"))
    }

    #[tokio::test]
    async fn the_technical_account_is_derived_from_the_captain_multipass_and_pinned() {
        let r = rig("derive", 0x11).await;
        assert_eq!(pinned_hosting_address(&r.db).await, None, "rien n'est figé avant la première dérivation");
        let tech = wallets(&r).tech().await.unwrap();
        assert_eq!(tech.account(), account_of(&[0x11; 32], "UPlanetTestName"));
        assert_eq!(pinned_hosting_address(&r.db).await, Some(tech.account().ss58()), "l'adresse publique est figée (balise, page Constellation)");
        assert_eq!(wallets(&r).tech().await.unwrap().account(), tech.account(), "un autre démarrage retrouve le même compte");
        assert_eq!(wallets(&r).signer_of("HOSTING").await.unwrap().account(), tech.account());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_changed_captain_key_is_refused_instead_of_orphaning_the_funds() {
        let r = rig("changed", 0x11).await;
        let first = wallets(&r).tech().await.unwrap().account();
        // Le MULTIPASS du Capitaine change (autre clé, portefeuille mis à jour) : l'adresse figée n'est plus celle qu'on dériverait.
        std::fs::write(r.dir.join("accounts/cap@example.org/.secret.dunikey"), astro_lifecycle::dunikey::render(&[0x22; 32])).unwrap();
        r.db.writer().execute("UPDATE identities SET g1pub_nostr = ?1 WHERE role = 'captain'", vec![Ed25519Signer::from_seed([0x22; 32]).account().ss58().into()]).await.unwrap();
        let err = wallets(&r).tech().await.unwrap_err();
        assert!(err.contains("a changé"), "{err}");
        assert_eq!(pinned_hosting_address(&r.db).await, Some(first.ss58()), "l'adresse figée n'est pas écrasée");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_technical_account_needs_the_captain_own_key() {
        // Le secret lu n'est pas celui du portefeuille connu du Capitaine : rien n'est dérivé.
        let r = rig("mismatch", 0x11).await;
        r.db.writer().execute("UPDATE identities SET g1pub_nostr = ?1 WHERE role = 'captain'", vec![Account([0x45; 32]).ss58().into()]).await.unwrap();
        assert!(wallets(&r).tech().await.unwrap_err().contains("ne correspond pas"));
        assert_eq!(pinned_hosting_address(&r.db).await, None);
        // Sans dossier des comptes : pas de dérivation non plus.
        let r2 = rig("nodir", 0x11).await;
        assert!(Wallets::new("UPlanetTestName".into(), r2.db.clone()).tech().await.unwrap_err().contains("dossier des comptes"));
        let _ = (std::fs::remove_dir_all(&r.dir), std::fs::remove_dir_all(&r2.dir));
    }
}
