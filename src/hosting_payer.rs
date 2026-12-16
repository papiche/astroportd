//! **Qui paie l'hébergement** d'un MULTIPASS quand la station sert plusieurs UPlanet (`astroportd planes`).
//!
//! Le uCloud, les amis et les partages d'un membre restent dans son plan (ORIGIN, le commun) : rien ne déménage, ni ses
//! fichiers ni ses accès WebDAV. Seul le **payeur** change : le Capitaine peut confier la facture d'un compte au compte de la
//! **même personne** dans une UPlanet Ẑen servie par la même station (l'UPlanet Â de la coopérative, par exemple).
//!
//! Répartition des rôles, pour que l'argent d'une UPlanet ne quitte jamais son plan et qu'aucun plan n'écrive chez un autre :
//!
//! - **le plan du compte** (ORIGIN) note seulement le lien `kv('hosting_payer', <hex>) = "<plan>:<hex du payeur>"` (état local)
//!   et cesse de prélever ce compte ; son cycle avance comme s'il était réglé, si bien qu'un lien retiré ne reprend la
//!   facturation qu'une semaine plus tard (jamais deux factures pour la même semaine) ;
//! - **le plan payeur** (Â) lit ces liens dans la base de ses voisins, **en lecture seule**, et prélève avec sa propre clé, vers
//!   son propre compte technique, dans son propre journal : les loyers entrent dans **sa** clôture 3×1/3 ;
//! - le plan payeur ne croit son voisin que sur ce qu'il peut vérifier : il ne prélève que si les deux comptes portent **le
//!   même email** (même personne). Une base voisine altérée ne peut donc pas faire payer quelqu'un d'autre ;
//! - **une seule cadence** suit le compte : le payeur reprend au rythme du dernier prélèvement du plan du compte (ou, sans
//!   prélèvement passé, une semaine après le choix), et le plan du compte, si le lien est retiré, reprend au rythme du dernier
//!   prélèvement du payeur. Au pire quelques jours sont offerts au changement ; jamais deux factures pour la même période.
//!
//! Créer le compte payeur depuis l'écran du Capitaine passe par le **guichet** du plan payeur ([`Guichet`]) : c'est son propre
//! registre qui écrit dans sa propre base. Le guichet n'existe que si les plans tournent dans le même processus.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use astro_db::Db;
use rusqlite::OptionalExtension;
use serde_json::Value;

use crate::person_keys::Sibling;
use crate::register::Registrar;

/// Espace `kv` du lien (dans la base du plan du compte).
pub const SCOPE: &str = "hosting_payer";

/// Payeur d'un compte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payer {
    /// Plan du payeur (`zen1`…).
    pub plane: String,
    /// Clé Nostr du compte payeur dans ce plan.
    pub hex: String,
    /// Date du choix (secondes Unix).
    pub since: u64,
}

/// Valeur rangée dans `kv` : `<plan>:<hex>`.
pub fn encode(plane: &str, hex: &str) -> String {
    format!("{plane}:{hex}")
}

fn decode(value: &str, at: i64) -> Option<Payer> {
    let (plane, hex) = value.split_once(':')?;
    (!plane.is_empty() && astro_nostr_proto::is_hex64(hex)).then(|| Payer { plane: plane.to_owned(), hex: hex.to_owned(), since: u64::try_from(at).unwrap_or(0) })
}

/// Payeur de `owner`, s'il en a un (lecture de la base de ce plan).
///
/// # Errors
/// Base illisible.
pub fn payer_of(c: &rusqlite::Connection, owner: &str) -> rusqlite::Result<Option<Payer>> {
    let row: Option<(String, i64)> = c.query_row("SELECT value, updated_at FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![SCOPE, owner], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    Ok(row.and_then(|(v, at)| decode(&v, at)))
}

/// Compte d'un plan voisin dont l'hébergement est confié à un compte de ce plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sponsored {
    /// Plan du compte hébergé.
    pub plane: String,
    /// Sa clé Nostr dans ce plan.
    pub owner: String,
    /// Son email (doit être celui du payeur).
    pub email: String,
    /// Prix hebdomadaire total (hébergement + IA), en ẑ.
    pub price: u64,
    /// Part de l'IA dans `price`.
    pub ai_price: u64,
    /// Début du cycle dû à ce payeur : le dernier prélèvement du compte dans son plan (sinon le choix du payeur), ou la
    /// date du prix si elle est plus récente.
    pub since: u64,
}

fn open_read_only(path: &Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_millis(500));
    Some(c)
}

/// Comptes de `sibling` confiés à un payeur de `plane` : `(hex du payeur, compte)`. Lecture seule, **bloquant** ; une base
/// absente ou illisible ne donne rien (le voisin n'a encore jamais tourné).
pub fn sponsored_in(sibling: &Sibling, plane: &str) -> Vec<(String, Sponsored)> {
    let Some(c) = open_read_only(&sibling.db) else { return Vec::new() };
    let read = || -> rusqlite::Result<Vec<(String, Sponsored)>> {
        let mut stmt = c.prepare(
            "SELECT k.key, k.value, k.updated_at, i.email FROM kv k JOIN identities i ON i.hex = k.key \
             WHERE k.scope = ?1 AND substr(k.value, 1, length(?2) + 1) = ?2 || ':' AND i.hosted = 1 AND i.role = 'multipass' AND i.email IS NOT NULL",
        )?;
        let rows = stmt.query_map(rusqlite::params![SCOPE, plane], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (owner, value, at, email) in rows {
            let Some(p) = decode(&value, at) else { continue };
            let (hosting, hosting_since) = crate::hosting_fee::price_and_since(&c, &owner)?;
            let (ai_price, ai_since) = crate::ai_rights::weekly_price(&c, &owner)?;
            let price = hosting.saturating_add(ai_price).min(crate::hosting_fee::MAX_WEEKLY_ZEN);
            let last_ok = crate::hosting_fee::lifecycle_summary(&c, &owner).and_then(|v| v["last_ok_at"].as_u64());
            let since = last_ok.unwrap_or(p.since).max(hosting_since).max(ai_since);
            out.push((p.hex, Sponsored { plane: sibling.name.clone(), owner, email, price, ai_price, since }));
        }
        Ok(out)
    };
    read().unwrap_or_default()
}

/// Ce que le plan payeur sait du compte `payer` : son cycle de vie (`{status, last_ok_at, due_at}`), lu en lecture seule dans
/// la base de `sibling`, pour l'afficher dans le plan du compte.
pub fn payer_lifecycle(sibling: &Sibling, payer: &str) -> Option<Value> {
    let c = open_read_only(&sibling.db)?;
    crate::hosting_fee::lifecycle_summary(&c, payer)
}

/// Compte hébergé par `sibling` sous cet email (lecture seule) : sa clé.
pub fn hosted_by_email(sibling: &Sibling, email: &str) -> Option<String> {
    let c = open_read_only(&sibling.db)?;
    c.query_row("SELECT hex FROM identities WHERE lower(email) = lower(?1) AND hosted = 1 AND role = 'multipass'", [email], |r| r.get::<_, String>(0)).optional().ok().flatten()
}

/// MULTIPASS de `sibling` (le plan ORIGIN de la station) parti vivre sur une autre station sous cet email : son nouveau
/// domicile. Seul ORIGIN décide d'un départ (`private_backup::leave`, d'après le DID signé du compte) ; une couche Ẑen de la
/// même station s'y range pour le compte dérivé (lecture seule, **bloquant**).
pub fn moved_in(sibling: &Sibling, email: &str) -> Option<String> {
    let c = open_read_only(&sibling.db)?;
    c.query_row(
        "SELECT k.value FROM identities i JOIN kv k ON k.scope = 'moved' AND k.key = i.hex \
         WHERE lower(i.email) = lower(?1) AND i.hosted = 0 AND i.role = 'multipass' \
           AND NOT EXISTS (SELECT 1 FROM identities j WHERE lower(j.email) = lower(?1) AND j.hosted = 1)",
        [email],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// Email du compte `hex` hébergé par `sibling` (lecture seule).
pub fn email_in(sibling: &Sibling, hex: &str) -> Option<String> {
    let c = open_read_only(&sibling.db)?;
    c.query_row("SELECT email FROM identities WHERE hex = ?1 AND hosted = 1", [hex], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten()
}

/// Guichet d'un plan : ce qu'un plan voisin du même processus peut lui demander. Chaque demande s'exécute **chez lui**, avec
/// son registre et son écrivain : aucune base n'est jamais écrite par un autre plan.
pub struct Guichet {
    registrar: Arc<Registrar>,
    db: Arc<Db>,
    billets: Option<crate::ui_backend::BilletFn>,
    desk: std::sync::OnceLock<Desk>,
    island: std::sync::OnceLock<crate::ui_backend::IslandFn>,
    credit: std::sync::OnceLock<crate::ui_backend::BilletFn>,
    member_credit: std::sync::OnceLock<crate::ui_backend::BilletFn>,
    ventilation: std::sync::OnceLock<crate::ui_backend::VentFn>,
}

/// Bureau de la coopérative d'un plan : sa configuration (kind 30800) et la signature de sa charte, exécutées **chez lui**
/// (sa base, son publieur, ses clés). Attaché une fois son interface câblée ([`Guichet::attach_desk`]) : un plan voisin du même
/// processus (ORIGIN) le règle ainsi au nom du **même** Capitaine, sans ouvrir l'adresse de ce plan.
#[derive(Clone)]
pub struct Desk {
    /// Vue de la configuration coopérative.
    pub coop_get: crate::ui_backend::CoopGetFn,
    /// Publication d'une modification.
    pub coop_set: crate::ui_backend::CoopSetFn,
    /// Signature de la charte courante : `(clé du Capitaine dans ce plan, empreinte)`.
    pub charter: crate::ui_backend::CharterFn,
    /// Vision de sa constellation (portefeuilles, économie rejouée, vigilance), vue par une de ses clés : l'écran Caisse est le
    /// même pour toutes les UPlanet de la station.
    pub constellation: crate::ui_backend::ConstellationFn,
    /// Dépenses de sa coopérative (emplacement rempli quand le service de ce plan est construit).
    pub expenses: crate::expenses::ExpensesSlot,
}

impl Guichet {
    /// Guichet du plan servi par `registrar` et `db`.
    pub fn new(registrar: Arc<Registrar>, db: Arc<Db>) -> Self {
        Self { registrar, db, billets: None, desk: std::sync::OnceLock::new(), island: std::sync::OnceLock::new(), credit: std::sync::OnceLock::new(), member_credit: std::sync::OnceLock::new(), ventilation: std::sync::OnceLock::new() }
    }

    /// Ğ1Billets de ce plan : un plan voisin (ORIGIN) y émet au nom du **même** Capitaine, et sa page `/scan` y encaisse
    /// (`?plane=<nom>`) les billets d'un plan sans adresse publique.
    #[must_use]
    pub fn with_billets(mut self, f: Option<crate::ui_backend::BilletFn>) -> Self {
        self.billets = f;
        self
    }

    /// Attache le bureau de la coopérative de ce plan (une seule fois : les suivants sont ignorés).
    pub fn attach_desk(&self, desk: Desk) {
        let _ = self.desk.set(desk);
    }

    /// Bureau de la coopérative de ce plan, s'il est attaché.
    pub fn desk(&self) -> Option<&Desk> {
        self.desk.get()
    }

    /// Attache l'île Ğ1 de ce plan (son instantané, ses promesses, son ouverture) : un plan voisin du même processus la pilote
    /// ainsi au nom du même Capitaine. Une seule fois ; un second appel est ignoré.
    pub fn attach_island(&self, island: crate::ui_backend::IslandFn) {
        let _ = self.island.set(island);
    }

    /// Île Ğ1 de ce plan, si elle tourne (chaîne Ğ1 et clé du NODE présentes).
    pub fn island(&self) -> Option<&crate::ui_backend::IslandFn> {
        self.island.get()
    }

    /// Attache la ventilation et les niveaux de ce plan ([`crate::ventilation_api`]) : un plan voisin du même processus (ORIGIN)
    /// les pilote ainsi au nom du même Capitaine, chez lui (sa base, ses clés, sa monnaie). Une seule fois.
    pub fn attach_ventilation(&self, f: crate::ui_backend::VentFn) {
        let _ = self.ventilation.set(f);
    }

    /// Ventilation et niveaux de ce plan, s'ils sont câblés.
    pub fn ventilation(&self) -> Option<&crate::ui_backend::VentFn> {
        self.ventilation.get()
    }

    /// Attache la caisse de versement de ce plan ([`crate::zen_credit`]) : un plan voisin du même processus (ORIGIN) y vire des
    /// Ẑ au nom du même Capitaine, **entre portefeuilles de ce plan** (la caisse paie depuis les siens). Une seule fois.
    pub fn attach_credit(&self, credit: crate::ui_backend::BilletFn) {
        let _ = self.credit.set(credit);
    }

    /// Attache les opérations d'un **membre** sur son propre portefeuille de ce plan (`recipients`, `preview`, `send`) : le plan
    /// voisin (ORIGIN) y agit au nom du membre qui y a un compte (même adresse), chez lui (sa base, ses clés). Une seule fois.
    pub fn attach_member_credit(&self, credit: crate::ui_backend::BilletFn) {
        let _ = self.member_credit.set(credit);
    }

    /// Opérations d'un membre sur son portefeuille de ce plan, si la caisse tourne.
    pub fn member_credit(&self) -> Option<&crate::ui_backend::BilletFn> {
        self.member_credit.get()
    }

    /// Caisse de versement de ce plan, si elle tourne (chaîne Ğ1 présente).
    pub fn credit(&self) -> Option<&crate::ui_backend::BilletFn> {
        self.credit.get()
    }

    /// Le Capitaine de clé `captain` a-t-il signé la charte courante de ce plan ?
    pub async fn charter_signed(&self, captain: &str) -> bool {
        crate::charter_accept::signed_current(&self.db, self.registrar.uplanet_name(), captain).await
    }

    /// Ce que ce plan montre de sa coopérative : charte, liens OpenCollective, et si la lecture des dons est réglée
    /// (`OCSLUG` et `OCAPIKEY` publiés ; la clé n'est jamais rendue).
    pub async fn coop_state(&self) -> (Value, bool) {
        let stored = match crate::coop_config::coop_keys(self.registrar.uplanet_name()) {
            Ok((_, hex)) => crate::coop_config::load(&self.db, &hex).await,
            Err(_) => None,
        };
        let has = |k: &str| stored.as_ref().and_then(|s| s.values.get(k)).is_some_and(|v| !v.trim().is_empty());
        (crate::coop_config::public_face(stored.as_ref()), has("OCSLUG") && has("OCAPIKEY"))
    }

    /// Nombre de comptes (MULTIPASS et Capitaine) hébergés dans ce plan.
    pub async fn accounts(&self) -> i64 {
        self.db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM identities WHERE hosted = 1 AND role IN ('multipass', 'captain')", [], |r| r.get(0))?)).await.unwrap_or(0)
    }

    /// Ğ1Billets de ce plan, s'ils sont actifs.
    pub fn billets(&self) -> Option<&crate::ui_backend::BilletFn> {
        self.billets.as_ref()
    }

    /// Vrai si ce guichet est celui du plan dont la base est `db` (le plan qui pose la question).
    pub fn serves(&self, db: &Arc<Db>) -> bool {
        Arc::ptr_eq(&self.db, db)
    }

    /// Registre du plan (création de comptes).
    pub fn registrar(&self) -> &Arc<Registrar> {
        &self.registrar
    }

    /// Base de ce plan, pour la **lire** depuis un plan voisin (cockpit de caisse du même Capitaine, comptes du même
    /// membre). Toute écriture passe par les méthodes du guichet, qui l'exécutent ici, avec l'écrivain de ce plan.
    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    /// Compte hébergé dans ce plan sous l'adresse `email` (même personne) : `(clé, adresse Ğ1)`.
    pub async fn account_of(&self, email: &str) -> Option<(String, Option<String>)> {
        let e = email.trim().to_ascii_lowercase();
        self.db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT hex, g1pub_nostr FROM identities WHERE hosted = 1 AND role IN ('multipass', 'captain') AND lower(email) = ?1 ORDER BY hex LIMIT 1", [e], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
            .await
            .ok()
            .flatten()
    }

    /// Efface un **compte portefeuille** de ce plan (celui d'une personne dont le MULTIPASS est ailleurs) : ses données puis son
    /// identité. Refuse un Capitaine, un compte non hébergé et un compte qui a des fichiers ici : ce n'est pas un portefeuille
    /// seul. Le **solde** se vérifie avant, par l'appelant (il lit la chaîne) ; les clés sur disque restent à lui aussi.
    pub async fn forget_wallet(&self, hex: &str, at: i64) -> Result<(), String> {
        let h = hex.to_owned();
        let (role, hosted, files): (String, bool, i64) = self
            .db
            .readers()
            .read(move |c| {
                let row = c.query_row("SELECT role, hosted FROM identities WHERE hex = ?1", [&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))).optional()?;
                let files = crate::member_purge::loss(c, &h)?.files;
                Ok(row.map(|(role, hosted)| (role, hosted, files)))
            })
            .await
            .map_err(|e| e.to_string())?
            .ok_or("compte inconnu dans cette UPlanet")?;
        if role != "multipass" || !hosted {
            return Err("seul un portefeuille hébergé dans cette UPlanet peut être effacé".into());
        }
        if files > 0 {
            return Err(format!("ce compte a {files} fichier(s) dans cette UPlanet : ce n'est pas un portefeuille seul"));
        }
        crate::member_purge::purge(&self.db, hex).await?;
        crate::member_purge::forget_identity(&self.db, hex, at, 0).await
    }

    /// Nom, monnaie et symbole sous lesquels ce plan se présente ([`crate::coop_config::look`]).
    pub async fn look(&self) -> Value {
        crate::coop_config::look(&self.db, self.registrar.uplanet_name()).await
    }

    /// Charte et liens OpenCollective de ce plan ([`crate::coop_config::public_face`]).
    pub async fn public_face(&self) -> Value {
        self.coop_state().await.0
    }

    /// Ouvre dans ce plan un **compte portefeuille** pour `email` ([`crate::wallet_offer`]) : créé par ce registre, dans cette
    /// base ; hébergement gratuit (un portefeuille n'est pas un espace de stockage) ; preuve d'usage notée, car la personne l'a
    /// accepté par une demande signée de sa propre clé : sa transaction primale part, qui le marque comme émis par cette UPlanet.
    ///
    /// # Errors
    /// Adresse invalide ou déjà prise, base injoignable.
    pub async fn open_wallet(&self, email: &str, lang: &str, known: &[String]) -> Result<crate::register::Registered, crate::register::RegisterError> {
        let reg = self.registrar.reopen_for_captain(email, lang, known).await?;
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let hex = reg.account.hex.clone();
        let stmts = vec![
            astro_db::Statement::new("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, '0', ?3)", vec![crate::hosting_fee::PRICE_SCOPE.to_owned().into(), hex.clone().into(), at.into()]),
            astro_db::Statement::new("INSERT OR IGNORE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?3)", vec![crate::member_primo::PROOF_SCOPE.to_owned().into(), hex.into(), at.into()]),
        ];
        self.db.writer().batch(stmts).await.map_err(|e| crate::register::RegisterError::Internal(format!("portefeuille créé, réglages non notés : {e}")))?;
        Ok(reg)
    }

    /// Email du Capitaine de ce plan : seul le même Capitaine peut y créer un compte depuis un plan voisin.
    pub async fn captain_email(&self) -> Option<String> {
        self.captain().await.map(|c| c.1)
    }

    /// Clé et email du Capitaine de ce plan.
    pub async fn captain(&self) -> Option<(String, String)> {
        self.db
            .readers()
            .read(|c| Ok(c.query_row("SELECT hex, email FROM identities WHERE role = 'captain' AND hosted = 1 AND email IS NOT NULL ORDER BY hex LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
            .await
            .ok()
            .flatten()
    }
}

fn guichets() -> &'static Mutex<HashMap<String, Arc<Guichet>>> {
    static G: OnceLock<Mutex<HashMap<String, Arc<Guichet>>>> = OnceLock::new();
    G.get_or_init(Mutex::default)
}

/// Ouvre le guichet du plan `plane` (appelé par `serve` au démarrage du plan).
pub fn open_guichet(plane: &str, g: Arc<Guichet>) {
    guichets().lock().unwrap_or_else(PoisonError::into_inner).insert(plane.to_owned(), g);
}

/// Guichet du plan `plane`, s'il tourne dans ce processus.
pub fn guichet(plane: &str) -> Option<Arc<Guichet>> {
    guichets().lock().unwrap_or_else(PoisonError::into_inner).get(plane).cloned()
}

/// Guichet du plan dont la base est `own` (celui qui pose la question), s'il est ouvert.
pub fn own(own: &Arc<Db>) -> Option<Arc<Guichet>> {
    guichets().lock().unwrap_or_else(PoisonError::into_inner).values().find(|g| g.serves(own)).cloned()
}

/// Guichets des **autres** plans du processus que celui dont la base est `own`, triés par nom.
pub fn others(own: &Arc<Db>) -> Vec<(String, Arc<Guichet>)> {
    let mut v: Vec<_> = guichets().lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|(_, g)| !g.serves(own)).map(|(n, g)| (n.clone(), g.clone())).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// L'UPlanet **Â** est-elle servie par cette station (son guichet est ouvert dans ce processus) ? C'est ce qui dévoile au
/// Capitaine le partage de services entre stations (Réseau › Partages) : sans Â, une station ORIGIN n'ouvre que son SSH
/// d'inspection, à la demande.
pub fn astro_served() -> bool {
    guichets().lock().unwrap_or_else(PoisonError::into_inner).values().any(|g| crate::coop_config::is_astro(g.registrar().uplanet_name()))
}

/// Base d'ORIGIN, quand elle tourne dans ce processus à côté de la base `own` (une UPlanet Ẑen) ; `None` pour ORIGIN elle-même.
pub fn origin_db(own: &Arc<Db>) -> Option<Arc<Db>> {
    others(own).into_iter().map(|(_, g)| g).find(|g| g.registrar().uplanet_name() == crate::init::ORIGIN_UPLANETNAME).map(|g| g.db().clone())
}

/// Issue de [`inherit_captain`].
#[derive(Debug, PartialEq, Eq)]
pub enum Inherit {
    /// Ce plan a déjà son Capitaine, ou c'est ORIGIN : plus rien à faire.
    Settled,
    /// Pas encore possible : ORIGIN ne tourne pas dans ce processus, ou n'a pas encore de Capitaine. À réessayer.
    Wait,
    /// Le Capitaine d'ORIGIN tient désormais aussi la barre de ce plan, sous l'adresse `email` ; `same_pass` : son code
    /// PASS d'ORIGIN ouvre aussi ce compte.
    Taken {
        /// Identifiant du compte Capitaine dans ce plan (celui d'ORIGIN, ou sa variante `+station` s'il est pris ailleurs).
        email: String,
        /// Le PASS d'ORIGIN a été recopié.
        same_pass: bool,
    },
}

/// **Un seul Capitaine pour toutes les UPlanet de la station** : un plan Ẑen qui n'a pas encore de Capitaine (UPlanet
/// rejointe par `plane-setup add --join`, ou créée) le reçoit d'ORIGIN, sans code d'installation ni « Prendre la barre ».
///
/// Le compte est créé **par le registre de ce plan, dans sa base** (ses clés sont dérivées pour cette UPlanet, comme pour
/// tout MULTIPASS) avec l'email et la langue du Capitaine d'ORIGIN ; si une autre station de cette UPlanet tient déjà cet
/// email, sa variante `+<texte>` proposée par le registre est prise. Son fichier `.pass` devient ensuite un **lien** vers
/// celui du Capitaine d'ORIGIN : un seul code PASS pour toutes les UPlanet, et le changer sur ORIGIN le change partout.
/// Chaque plan garde sa propre limite d'essais.
///
/// N'agit que si les plans tournent dans le même processus (guichets) ; sinon le Capitaine passe par « Prendre la barre ».
///
/// # Errors
/// Création du compte refusée par le registre de ce plan (adresse invalide, station pleine, base injoignable).
pub async fn inherit_captain(own: &Arc<Db>, registrar: &Registrar) -> Result<Inherit, crate::register::RegisterError> {
    if registrar.uplanet_name() == crate::init::ORIGIN_UPLANETNAME || registrar.current_captain().await.is_some() {
        return Ok(Inherit::Settled);
    }
    let Some(origin) = others(own).into_iter().map(|(_, g)| g).find(|g| g.registrar().uplanet_name() == crate::init::ORIGIN_UPLANETNAME) else {
        return Ok(Inherit::Wait);
    };
    let Some((_, email)) = origin.captain().await else { return Ok(Inherit::Wait) };
    let dir = origin.registrar().nostr_root().join(&email);
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    let lang = read("LANG").filter(|l| matches!(l.as_str(), "fr" | "en" | "es")).unwrap_or_else(|| "fr".to_owned());
    let shared = read(".pass").is_some_and(|p| matches!(p.len(), 4 | 6) && p.bytes().all(|b| b.is_ascii_digit()));
    let reg = match registrar.register_captain(None, &email, &lang).await {
        Err(crate::register::RegisterError::EmailElsewhere { suggestion, .. }) => registrar.register_captain(None, &suggestion, &lang).await?,
        other => other?,
    };
    let same_pass = shared && share_pass(&dir.join(".pass"), &reg.account.dir.join(".pass")).is_ok();
    Ok(Inherit::Taken { email: reg.account.email.clone(), same_pass })
}

/// Dossier des comptes d'ORIGIN, quand ORIGIN tourne dans ce processus à côté de la base `own` (une UPlanet Ẑen).
pub fn origin_nostr_root(own: &Arc<Db>) -> Option<std::path::PathBuf> {
    others(own).into_iter().map(|(_, g)| g).find(|g| g.registrar().uplanet_name() == crate::init::ORIGIN_UPLANETNAME).map(|g| g.registrar().nostr_root().to_owned())
}

/// Remplace le `.pass` du compte `own` par un lien vers `origin` (le PASS du Capitaine d'ORIGIN), sans jamais laisser le
/// compte sans PASS : le lien est posé à côté, puis renommé par-dessus. Le fichier visé reste en 0600 (`doctor` le vérifie).
pub(crate) fn share_pass(origin: &Path, own: &Path) -> std::io::Result<()> {
    let origin = std::fs::canonicalize(origin)?;
    let tmp = own.with_file_name(".pass.lien");
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&origin, &tmp)?;
    #[cfg(not(unix))]
    std::fs::copy(&origin, &tmp)?; // sans liens : une copie (changer le PASS d'ORIGIN ne suivra pas)
    std::fs::rename(&tmp, own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_a_plane_and_a_key() {
        let k = "ab".repeat(32);
        assert_eq!(decode(&encode("zen1", &k), 7), Some(Payer { plane: "zen1".into(), hex: k.clone(), since: 7 }));
        assert_eq!(decode("zen1:pas-une-cle", 7), None);
        assert_eq!(decode(&format!(":{k}"), 7), None, "plan vide");
        assert_eq!(decode(&k, 7), None, "sans plan");
    }
}
