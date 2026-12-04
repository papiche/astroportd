//! **Ventilation** (`docs/design/VENTILATION.md` §5) : une règle, attachée à un portefeuille dont la station tient la clé
//! (MULTIPASS d'un membre ou du Capitaine, compte technique d'hébergement), répartit **ce qui arrive** vers d'autres comptes.
//!
//! - **Sur réception seulement** : chaque virement crédité en Ẑen est ventilé selon la règle, **jamais les fonds déjà
//!   présents** ; la règle ne vaut qu'à partir de son démarrage (création + 1 semaine). Une règle `manual` ne se déclenche
//!   jamais seule : le propriétaire la lance, sur un montant qu'il choisit ([`Ventilation::trigger`]).
//! - **Consentement** : la règle est un événement Nostr kind 30078, chiffré pour son auteur seul (NIP-44 vers soi), signé par
//!   lui ; la station n'exécute que des règles signées. Auteur : le membre (`D_MEMBER`) ; pour le compte technique, le
//!   Capitaine (`D_HOSTING`).
//! - **Montants entiers** : points de base (`10_000` = 100 %) sur des centimes de Ğ1 (`0,01 Ğ1` = `0,10 Ẑen`, l'unité atomique
//!   transférable). Le reste d'arrondi reste chez le propriétaire ; il s'accumule (poussière) jusqu'au seuil de la jambe et
//!   jusqu'à ce que le destinataire dépasse le dépôt d'existence de la chaîne.
//! - **Base** : le virement reçu ; pour le compte technique, **la part Armateur de chaque loyer** (`niveau ARMATEUR / charge
//!   totale`, soit le tiers 1×PAF par défaut, [`crate::levels`]), jamais le brut : le Capitaine et la coopérative restent payables.
//! - **Jusqu'à 100 %** : le propriétaire peut ventiler la totalité de ce qui arrive ([`MAX_TOTAL_BPS`]).
//! - **Anti-boucle** : une ventilation ne se ventile pas. Elle est notée avant l'envoi (`kv('ventilation_expect')`) et le
//!   virement qui en résulte, vu comme une arrivée par un compte de la station, est reconnu et laissé tranquille. Entre
//!   stations, ce repère n'existe pas : un **plafond horaire** par propriétaire ([`RATE_PER_HOUR`]) borne tout cycle (les parts
//!   en trop s'accumulent et le Capitaine est prévenu).
//! - **Mode Île** : si le virement ne passe pas sur la chaîne, le Capitaine peut forcer l'île ([`crate::island`]). Tant
//!   qu'elle est ouverte, la jambe d'un MULTIPASS vers un proche dont la clé est connue devient une **promesse**, réglée en
//!   vraie Ğ1 au retour de la chaîne. Le compte technique n'a pas de crédit d'île : ses parts restent en attente.
//! - **Destinataires** : acceptés seulement s'ils sont de l'UPlanet (primale du maître vérifiée, [`crate::funds`]) ou connus de
//!   la station ([`crate::levels::is_known_destination`]). Un virement privé → ORIGIN reste refusé (`bridge`).
//! - **Garde-fous financiers** : jamais la réserve de 1 Ğ1 ; **une marque avant la signature**, une issue inconnue n'est
//!   jamais rejouée ; le primal de 1 Ğ1 envoyé par le maître n'est pas ventilé.

use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use astro_core::{ActivityBus, Audience};
use astro_crypto::KeySource;
use astro_db::Db;
use astro_duniter::{Account, Amount, Chain, ChainError, Ed25519Signer, TransferMode};
use astro_nostr_proto::{Event, UnsignedEvent, kind};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::coop_wallets::Wallets;
use crate::island::Deferred;
use crate::station::{RESERVE_G1_CENTS, ZEN_PER_G1};

/// Emplacement de l'île, rempli quand elle est construite (le moteur naît avant elle) ; partagé entre les moteurs de la station.
pub type IslandSlot = Arc<OnceLock<Arc<dyn Deferred>>>;

/// Identifiant (`d`) de la règle d'un membre (ou du Capitaine) sur son MULTIPASS.
pub const D_MEMBER: &str = "uplanet/ventilation";
/// Identifiant (`d`) de la règle du Capitaine sur le compte technique d'hébergement.
pub const D_HOSTING: &str = "uplanet/ventilation-hosting";
/// Jambes d'une règle, au plus.
pub const MAX_LEGS: usize = 8;
/// Part maximale ventilée : 100 % de ce qui arrive.
pub const MAX_TOTAL_BPS: u32 = 10_000;
/// Ventilations envoyées par heure et par propriétaire, au plus : borne un cycle entre stations (les parts suivantes s'accumulent).
pub const RATE_PER_HOUR: i64 = 60;
const BPS: u128 = 10_000;
/// Délai avant qu'une règle ne s'applique, secondes.
pub const START_DELAY_SECS: u64 = 7 * 86_400;
const SENT: &str = "ventilation";
const CARRY: &str = "ventilation_carry";
const EXPECT: &str = "ventilation_expect";
/// Une attente d'arrivée de ventilation (anti-boucle) ne vaut que ce temps, secondes.
const EXPECT_TTL: i64 = 600;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Où s'applique une règle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// MULTIPASS du propriétaire.
    Member,
    /// Compte technique d'hébergement (règle du Capitaine).
    Hosting,
}

impl Scope {
    fn d(self) -> &'static str {
        match self {
            Self::Member => D_MEMBER,
            Self::Hosting => D_HOSTING,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::Hosting => "hosting",
        }
    }
}

/// Une jambe : où va la part (adresse ss58), combien (points de base de la base), à partir de quel montant on envoie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leg {
    /// Adresse ss58 du destinataire.
    pub to: String,
    /// Clé Nostr (hex) du destinataire s'il est connu : elle permet la promesse en mode Île.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    /// Part de la base, en points de base.
    pub bps: u16,
    /// Seuil d'envoi, centimes de Ğ1 : en dessous, la part s'accumule.
    #[serde(default)]
    pub min_g1_cents: u64,
}

/// Règle de ventilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Jambes (8 au plus).
    pub legs: Vec<Leg>,
    /// `true` : jamais automatique, le propriétaire la lance.
    #[serde(default)]
    pub manual: bool,
    /// Démarrage (secondes Unix) : seuls les virements reçus après sont ventilés.
    pub from_at: u64,
}

impl Rule {
    /// Règle créée à l'instant `now` : elle s'applique une semaine plus tard.
    pub fn new(legs: Vec<Leg>, manual: bool, now: u64) -> Self {
        Self { legs, manual, from_at: now + START_DELAY_SECS }
    }

    /// Règle vide : plus de ventilation (un événement remplaçable ne se supprime pas, il se vide).
    pub fn cleared(now: u64) -> Self {
        Self { legs: Vec::new(), manual: true, from_at: now }
    }

    /// Somme des parts, points de base.
    pub fn total_bps(&self) -> u32 {
        self.legs.iter().map(|l| u32::from(l.bps)).sum()
    }

    /// Forme de la règle.
    pub fn validate(&self) -> Result<(), String> {
        if self.legs.len() > MAX_LEGS {
            return Err(format!("{MAX_LEGS} jambes au plus"));
        }
        let mut seen: Vec<&str> = Vec::new();
        for l in &self.legs {
            if l.bps == 0 {
                return Err("une jambe doit prendre plus de 0 %".into());
            }
            if Account::from_str(&l.to).is_err() {
                return Err(format!("destinataire illisible : « {} »", l.to));
            }
            if seen.contains(&l.to.as_str()) {
                return Err(format!("« {} » apparaît deux fois", l.to));
            }
            seen.push(&l.to);
        }
        if self.total_bps() > MAX_TOTAL_BPS {
            return Err("100 % au plus".into());
        }
        Ok(())
    }
}

/// Dernier événement de la règle de `who` pour `scope` : `(contenu chiffré, date)`.
pub async fn latest(db: &Db, who: &str, scope: Scope) -> Result<Option<(String, u64)>, String> {
    let w = who.to_owned();
    db.readers()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT e.content, e.created_at FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq WHERE e.kind = ?1 AND e.pubkey = ?2 AND t.name = 'd' AND t.value = ?3 ORDER BY e.created_at DESC LIMIT 1",
                rusqlite::params![kind::APP_DATA, w, scope.d()],
                |r| Ok((r.get::<_, String>(0)?, u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0))),
            )
            .optional()?)
        })
        .await
        .map_err(|e| e.to_string())
}

/// Règle de `who` (déchiffrée avec sa clé, détenue par la station) ; `None` s'il n'en a pas, ou si elle est invalide.
pub async fn load(db: &Db, keys: &dyn KeySource, who: &str, scope: Scope) -> Result<Option<(Rule, u64)>, String> {
    let Some((content, at)) = latest(db, who, scope).await? else { return Ok(None) };
    let secret = keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
    let plain = astro_crypto::nip44::decrypt_from_self(&secret, who, &content).map_err(|e| format!("règle illisible : {e}"))?;
    Ok(serde_json::from_str::<Rule>(&plain).ok().filter(|r| r.validate().is_ok()).map(|r| (r, at)))
}

/// Événement de la règle, chiffré pour `who` seul, daté après le précédent (`previous`).
pub fn event(keys: &dyn KeySource, who: &str, scope: Scope, rule: &Rule, now: u64, previous: u64) -> Result<Event, String> {
    rule.validate()?;
    let secret = keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
    let plain = serde_json::to_string(rule).map_err(|e| e.to_string())?;
    let content = astro_crypto::nip44::encrypt_to_self(&secret, who, &plain).map_err(|e| e.to_string())?;
    UnsignedEvent { created_at: now.max(previous + 1), kind: kind::APP_DATA, tags: vec![vec!["d".into(), scope.d().into()]], content }.sign(&secret).map_err(|e| e.to_string())
}

/// Virement reçu, prêt à être ventilé (assemblé par [`crate::funds::FundsWatch`]).
pub struct Arrival {
    /// Rôle du compte qui a reçu : `multipass`, `captain` ou `coop`.
    pub role: String,
    /// Nom du portefeuille coopératif (`HOSTING`…) ou email du compte.
    pub label: String,
    /// Clé Nostr (hex) du titulaire, vide pour un portefeuille coopératif.
    pub hex: String,
    /// Compte qui a reçu.
    pub account: Account,
    /// Émetteur.
    pub from: Account,
    /// Montant reçu, centimes de Ğ1.
    pub cents: u64,
    /// Hash du bloc.
    pub block_hash: [u8; 32],
    /// Clé du compte qui a reçu.
    pub signer: Arc<Ed25519Signer>,
    /// Destinataires de la règle dont la primale est vérifiée.
    pub accepted: Vec<Account>,
}

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Branchement de la ventilation sur [`crate::funds::FundsWatch`].
pub trait VentHook: Send + Sync {
    /// Destinataires de la règle automatique du compte (vide : pas de règle, règle manuelle ou pas encore en vigueur).
    fn destinations<'a>(&'a self, role: &'a str, label: &'a str, hex: &'a str) -> Boxed<'a, Vec<Account>>;
    /// Ventile le virement reçu.
    fn apply(&self, arrival: Arrival) -> Boxed<'_, ()>;
}

/// Pourquoi un déclenchement manuel n'a rien envoyé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerError {
    /// Le portefeuille n'a pas de règle.
    NoRule,
    /// La chaîne n'a pas pris le virement : les parts sont reportées (le Capitaine peut forcer le mode Île).
    Chain,
}

/// Moteur de ventilation.
pub struct Ventilation<C: Chain> {
    db: Arc<Db>,
    chain: Arc<C>,
    keys: Arc<dyn KeySource>,
    wallets: Arc<Wallets>,
    master: String,
    weekly_costs: u64,
    activity: ActivityBus,
    island: IslandSlot,
}

/// Propriétaire d'une règle.
struct Owner {
    scope: Scope,
    hex: String,
}

impl<C: Chain> Ventilation<C> {
    /// `master` : adresse du portefeuille maître (le primal qu'il envoie n'est pas ventilé) ; `weekly_costs` : charge 3×PAF
    /// de la station, qui commande les niveaux tant que le Capitaine n'en a pas fixé ([`crate::levels`]).
    pub fn new(db: Arc<Db>, chain: Arc<C>, keys: Arc<dyn KeySource>, wallets: Arc<Wallets>, master: String, weekly_costs: u64, activity: ActivityBus) -> Self {
        Self { db, chain, keys, wallets, master, weekly_costs, activity, island: IslandSlot::default() }
    }

    /// Branche l'emplacement de l'île : tant qu'elle est ouverte, une jambe d'un MULTIPASS vers un proche connu devient une promesse.
    #[must_use]
    pub fn with_island_slot(mut self, slot: IslandSlot) -> Self {
        self.island = slot;
        self
    }

    fn alert(&self, text: String) {
        self.activity.publish_to(Audience::Captain, "alert", "ventilation", text, None);
    }

    async fn kv(&self, scope: &'static str, key: String) -> Option<String> {
        self.db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![scope, key], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten()
    }

    async fn set_kv(&self, scope: &'static str, key: &str, value: Option<&str>) {
        let w = self.db.writer();
        let r = match value {
            Some(v) => w.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![scope.to_owned().into(), key.to_owned().into(), v.to_owned().into(), now().into()]).await,
            None => w.execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![scope.to_owned().into(), key.to_owned().into()]).await,
        };
        if let Err(e) = r {
            self.alert(format!("ventilation : marque {key} non écrite ({e})"));
        }
    }

    /// À qui appartient la règle du compte qui a reçu : un MULTIPASS (le sien) ou, pour le compte technique, le Capitaine.
    async fn owner(&self, role: &str, label: &str, hex: &str) -> Option<Owner> {
        match (role, label) {
            ("coop", "HOSTING") => {
                let captain: Option<String> = self.db.readers().read(|c| Ok(c.query_row("SELECT hex FROM identities WHERE role = 'captain' AND hosted = 1 ORDER BY hex LIMIT 1", [], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten();
                captain.map(|hex| Owner { scope: Scope::Hosting, hex })
            }
            ("multipass" | "captain", _) if !hex.is_empty() => Some(Owner { scope: Scope::Member, hex: hex.to_owned() }),
            _ => None,
        }
    }

    async fn rule_of(&self, owner: &Owner) -> Option<Rule> {
        match load(&self.db, self.keys.as_ref(), &owner.hex, owner.scope).await {
            Ok(r) => r.map(|(r, _)| r),
            Err(why) => {
                self.alert(format!("ventilation : règle de {} illisible ({why})", &owner.hex[..owner.hex.len().min(8)]));
                None
            }
        }
    }

    /// Base de la règle pour un virement de `cents` : le virement lui-même, ou la part Armateur pour le compte technique.
    async fn base(&self, scope: Scope, cents: u64, at: u64) -> u64 {
        match scope {
            Scope::Member => cents,
            Scope::Hosting => {
                let levels = crate::levels::for_week(&self.db, at, self.weekly_costs).await;
                match levels.total() {
                    0 => 0,
                    total => u64::try_from(u128::from(cents) * u128::from(levels.armateur) / u128::from(total)).unwrap_or(0),
                }
            }
        }
    }

    /// Ventilations parties pour ce propriétaire pendant la dernière heure (virements et promesses).
    async fn sent_last_hour(&self, owner_hex: &str) -> i64 {
        let (since, owner) = (now() - 3_600, owner_hex.to_owned());
        self.db.readers().read(move |c| Ok(c.query_row("SELECT count(*) FROM journal WHERE stream = 'ventilation' AND at >= ?1 AND json_extract(data, '$.owner') = ?2", rusqlite::params![since, owner], |r| r.get::<_, i64>(0))?)).await.unwrap_or(0)
    }

    /// Une attente d'arrivée de ventilation, consommée : vrai si ce virement est la ventilation d'un compte de la station.
    async fn consume_expect(&self, from: &Account, to: &Account, cents: u64) -> bool {
        let key = format!("{}:{}:{cents}", from.ss58(), to.ss58());
        match self.kv(EXPECT, key.clone()).await.and_then(|v| v.parse::<i64>().ok()) {
            Some(at) => {
                self.set_kv(EXPECT, &key, None).await;
                now() - at <= EXPECT_TTL
            }
            None => false,
        }
    }

    async fn known(&self, to: &Account) -> bool {
        match self.wallets.coop().await {
            Ok(coop) => crate::levels::is_known_destination(&self.db, &coop, to).await,
            Err(_) => false,
        }
    }

    /// Envoie les parts de `legs` sur `base`, depuis `account`. `id` rend l'opération unique (arrivée ou déclenchement manuel).
    /// Rend les centimes de Ğ1 envoyés et `true` si la chaîne a empêché au moins un envoi (la part est reportée).
    #[allow(clippy::too_many_arguments)]
    async fn send_legs(&self, owner: &Owner, id: &str, memo_tag: &str, account: Account, signer: &Ed25519Signer, accepted: &[Account], legs: &[Leg], base: u64) -> (u64, bool) {
        let mut left = match self.chain.balance(&account).await {
            Ok(b) => b.spendable(Amount(RESERVE_G1_CENTS)).0,
            Err(e) => {
                self.alert(format!("ventilation : solde illisible ({e}), à refaire au prochain virement"));
                return (0, true);
            }
        };
        let mut sent_total = 0;
        let mut chain_failed = false;
        // Île ouverte (forcée par le Capitaine) : la jambe d'un MULTIPASS vers un proche connu devient une promesse.
        let island = match (owner.scope, self.island.get()) {
            (Scope::Member, Some(gate)) => matches!(gate.quote(&owner.hex).await, Ok(Some(_))).then(|| gate.clone()),
            _ => None,
        };
        for (n, leg) in legs.iter().enumerate() {
            let key = format!("{id}:{n}");
            if self.kv(SENT, key.clone()).await.is_some() {
                continue;
            }
            let Ok(to) = Account::from_str(&leg.to) else { continue };
            if !accepted.contains(&to) && !self.known(&to).await {
                self.alert(format!("ventilation : « {} » n'est pas un compte de l'UPlanet vérifié : sa part reste chez vous", leg.to));
                continue;
            }
            let carry_key = format!("{}:{}:{}", owner.hex, owner.scope.label(), leg.to);
            let carry = self.kv(CARRY, carry_key.clone()).await.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let share = u64::try_from(u128::from(base) * u128::from(leg.bps) / BPS).unwrap_or(0);
            let due = share.saturating_add(carry);
            // Plafond horaire : borne un cycle entre stations ; les parts suivantes s'accumulent.
            if due > 0 && self.sent_last_hour(&owner.hex).await >= RATE_PER_HOUR {
                self.set_kv(CARRY, &carry_key, Some(&due.to_string())).await;
                self.alert(format!("ventilation : plus de {RATE_PER_HOUR} versements en une heure pour ce compte, les parts s'accumulent (un cycle entre stations ?)"));
                continue;
            }
            // Mode Île : une promesse, réglée en Ğ1 au retour de la chaîne (pas de dépôt d'existence à respecter).
            if let (Some(gate), Some(to_hex)) = (&island, leg.hex.as_deref()) {
                if due == 0 || due < leg.min_g1_cents.max(1) {
                    self.set_kv(CARRY, &carry_key, Some(&due.to_string())).await;
                    continue;
                }
                self.set_kv(SENT, &key, Some(&format!("sending:{due}"))).await;
                match gate.promise(&owner.hex, to_hex, &leg.to, due, &key).await {
                    Ok(_) => {
                        self.set_kv(SENT, &key, Some(&format!("promised:{due}"))).await;
                        self.set_kv(CARRY, &carry_key, Some("0")).await;
                        sent_total += due;
                        let record = json!({ "owner": owner.hex, "scope": owner.scope.label(), "from": account.ss58(), "to": leg.to, "g1_cents": due, "zen_cents": due.saturating_mul(ZEN_PER_G1), "id": id, "leg": n, "promised": true });
                        let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('ventilation', ?1, ?2)", vec![now().into(), record.to_string().into()]).await;
                        self.activity.publish_to(Audience::Owner(owner.hex.clone()), "economy", "ventilation", format!("🏝️ {} Ẑen promis selon votre règle, réglés au retour du réseau", astro_core::Amount(due.saturating_mul(ZEN_PER_G1))), None);
                    }
                    Err(why) => {
                        self.set_kv(SENT, &key, None).await;
                        self.set_kv(CARRY, &carry_key, Some(&due.to_string())).await;
                        self.alert(format!("ventilation : promesse impossible ({why}), la part reste en attente"));
                    }
                }
                continue;
            }
            // Le destinataire doit dépasser le dépôt d'existence ; sinon (ou sous le seuil) la part s'accumule.
            let dest_total = self.chain.balance(&to).await.map_or(0, |b| b.total.0);
            if due == 0 || due < leg.min_g1_cents.max(1) || dest_total.saturating_add(due) < self.chain.existential_deposit().0 {
                self.set_kv(CARRY, &carry_key, Some(&due.to_string())).await;
                continue;
            }
            let amount = due.min(left);
            if amount == 0 {
                self.set_kv(CARRY, &carry_key, Some(&due.to_string())).await;
                self.alert("ventilation : rien de disponible au-dessus de la réserve, les parts s'accumulent".into());
                continue;
            }
            self.set_kv(SENT, &key, Some(&format!("sending:{amount}"))).await;
            self.set_kv(EXPECT, &format!("{}:{}:{amount}", account.ss58(), to.ss58()), Some(&now().to_string())).await; // anti-boucle
            let memo = format!("UPLANET:VENT:{memo_tag}:{n}");
            match self.chain.transfer(signer, &to, Amount(amount), TransferMode::KeepAlive, Some(&memo)).await {
                Ok(out) => {
                    self.set_kv(SENT, &key, Some(&format!("done:{amount}"))).await;
                    self.set_kv(CARRY, &carry_key, Some(&(due - amount).to_string())).await;
                    left -= amount;
                    sent_total += amount;
                    let record = json!({ "owner": owner.hex, "scope": owner.scope.label(), "from": account.ss58(), "to": leg.to, "g1_cents": amount, "zen_cents": amount.saturating_mul(ZEN_PER_G1), "id": id, "leg": n, "block": hex::encode(out.block_hash) });
                    let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('ventilation', ?1, ?2)", vec![now().into(), record.to_string().into()]).await;
                    self.activity.publish_to(Audience::Owner(owner.hex.clone()), "economy", "ventilation", format!("💸 {} Ẑen ventilés selon votre règle ({} Ğ1)", astro_core::Amount(amount.saturating_mul(ZEN_PER_G1)), Amount(amount)), None);
                }
                Err(ChainError::Connection(why)) => {
                    self.set_kv(SENT, &key, None).await; // perdu avant l'envoi : la part est reportée à la prochaine arrivée
                    self.set_kv(EXPECT, &format!("{}:{}:{amount}", account.ss58(), to.ss58()), None).await;
                    self.set_kv(CARRY, &carry_key, Some(&due.to_string())).await;
                    chain_failed = true;
                    self.alert(format!("ventilation : nœud injoignable ({why}), part reportée ; le Capitaine peut forcer le mode Île (Ma station › Île) puis régler les parts en attente"));
                }
                Err(ChainError::UnknownOutcome(why)) => {
                    left = left.saturating_sub(amount);
                    self.set_kv(CARRY, &carry_key, Some(&(due - amount).to_string())).await;
                    chain_failed = true;
                    self.alert(format!("ventilation : issue du virement inconnue ({why}) — vérifier le solde avant de rejouer"));
                }
                Err(other) => {
                    self.set_kv(SENT, &key, None).await;
                    self.set_kv(EXPECT, &format!("{}:{}:{amount}", account.ss58(), to.ss58()), None).await;
                    self.set_kv(CARRY, &carry_key, Some(&due.to_string())).await;
                    chain_failed = true;
                    self.alert(format!("ventilation : virement refusé ({other}), part reportée ; le Capitaine peut forcer le mode Île (Ma station › Île) puis régler les parts en attente"));
                }
            }
        }
        (sent_total, chain_failed)
    }

    /// Ventile un virement reçu selon la règle automatique du compte.
    async fn on_arrival(&self, a: Arrival) {
        if a.from == a.account {
            return;
        }
        // Le primal de 1 Ğ1 envoyé par le maître initialise le compte : ce n'est pas un revenu.
        if a.from.ss58() == self.master && a.cents == crate::primal_init::INIT_G1_CENTS {
            return;
        }
        let Some(owner) = self.owner(&a.role, &a.label, &a.hex).await else { return };
        let Some(rule) = self.rule_of(&owner).await else { return };
        let at = u64::try_from(now()).unwrap_or(0);
        if rule.manual || at < rule.from_at {
            return;
        }
        // Une ventilation d'un autre compte de la station ne se ventile pas.
        if self.consume_expect(&a.from, &a.account, a.cents).await {
            return;
        }
        let base = self.base(owner.scope, a.cents, at).await;
        let id = format!("{}:{}:{}:{}", hex::encode(a.block_hash), a.account.ss58(), a.from.ss58(), a.cents);
        let memo_tag = format!("{}:{}", owner.scope.label(), hex::encode(&a.block_hash[..4]));
        let _ = self.send_legs(&owner, &id, &memo_tag, a.account, &a.signer, &a.accepted, &rule.legs, base).await;
    }

    /// **Déclenchement manuel** : applique la règle de `owner_hex` (pour `scope`) à `cents` centimes de Ğ1 pris sur `account`,
    /// jamais au-delà du solde au-dessus de la réserve. `nonce` rend le geste unique (un double clic ne paie pas deux fois).
    /// Le propriétaire a déjà confirmé : l'appelant fournit la clé du compte et les destinataires vérifiés. Rend les centimes
    /// de Ğ1 envoyés.
    #[allow(clippy::too_many_arguments)]
    pub async fn trigger(&self, scope: Scope, owner_hex: &str, account: Account, signer: &Ed25519Signer, accepted: &[Account], cents: u64, nonce: &str) -> Result<u64, TriggerError> {
        let owner = Owner { scope, hex: owner_hex.to_owned() };
        let rule = self.rule_of(&owner).await.ok_or(TriggerError::NoRule)?;
        let id = format!("manual:{}:{}:{nonce}", owner.scope.label(), owner.hex);
        let (sent, chain_failed) = self.send_legs(&owner, &id, &format!("MANUAL:{nonce}"), account, signer, accepted, &rule.legs, cents).await;
        if chain_failed && sent == 0 {
            return Err(TriggerError::Chain);
        }
        Ok(sent)
    }
}

impl<C: Chain + 'static> VentHook for Ventilation<C> {
    fn destinations<'a>(&'a self, role: &'a str, label: &'a str, hex: &'a str) -> Boxed<'a, Vec<Account>> {
        Box::pin(async move {
            let Some(owner) = self.owner(role, label, hex).await else { return Vec::new() };
            let Some(rule) = self.rule_of(&owner).await else { return Vec::new() };
            if rule.manual || u64::try_from(now()).unwrap_or(0) < rule.from_at {
                return Vec::new();
            }
            rule.legs.iter().filter_map(|l| Account::from_str(&l.to).ok()).collect()
        })
    }

    fn apply(&self, arrival: Arrival) -> Boxed<'_, ()> {
        Box::pin(self.on_arrival(arrival))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astro_crypto::StaticKeySource;
    use astro_nostr_proto::pubkey_of;

    use super::*;
    use crate::coop_wallets::Coop;
    use crate::hosting_fee::tests::Node;

    const ALICE: [u8; 32] = [0xA1; 32];
    const BOB: [u8; 32] = [0xB2; 32];
    const MASTER: [u8; 32] = [0x01; 32];

    fn acct(n: u8) -> Account {
        Account([n; 32])
    }

    fn leg(to: &Account, bps: u16, min: u64) -> Leg {
        Leg { to: to.ss58(), hex: None, bps, min_g1_cents: min }
    }

    fn rule(legs: Vec<Leg>) -> Rule {
        Rule { legs, manual: false, from_at: 0 }
    }

    struct Rig {
        dir: std::path::PathBuf,
        db: Arc<Db>,
        node: Arc<Node>,
        keys: Arc<StaticKeySource>,
        coop: Coop,
        vent: Ventilation<Node>,
    }

    async fn give(db: &Db, event: Event) {
        db.writer()
            .transaction(move |tx| {
                astro_db::events::insert_event(tx, &event)?;
                astro_db::apply_statements(tx, &astro_sync::Projector::plan(&event).map_err(|e| astro_db::DbError::Corrupt(e.to_string()))?)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    async fn rig(tag: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-vent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let node = Arc::new(Node { total: Mutex::new(100 + 50_000), sent: Mutex::new(Vec::new()), fail: Mutex::new(None) });
        let keys = Arc::new(StaticKeySource::new().with(ALICE).with(BOB));
        let coop = Coop { node: acct(1), captain: acct(2), impot: acct(3), treasury: acct(4), rnd: acct(5), assets: acct(6) };
        let wallets = Arc::new(Wallets::fixed(db.clone(), Ed25519Signer::from_seed([0x44; 32]), coop.clone()));
        let master = Ed25519Signer::from_seed(MASTER).account().ss58();
        let vent = Ventilation::new(db.clone(), node.clone(), keys.clone(), wallets, master, 4_200, ActivityBus::new());
        Rig { dir, db, node, keys, coop, vent }
    }

    impl Rig {
        async fn set_rule(&self, secret: &[u8; 32], scope: Scope, rule: &Rule) {
            let who = pubkey_of(secret).unwrap();
            let previous = latest(&self.db, &who, scope).await.unwrap().map_or(0, |(_, at)| at);
            give(&self.db, event(self.keys.as_ref(), &who, scope, rule, 100, previous).unwrap()).await;
        }

        fn arrival(&self, secret: &[u8; 32], from: Account, cents: u64, block: u8) -> Arrival {
            Arrival { role: "multipass".into(), label: "alice@exemple.org".into(), hex: pubkey_of(secret).unwrap(), account: acct(0xA1), from, cents, block_hash: [block; 32], signer: Arc::new(Ed25519Signer::from_seed([0x61; 32])), accepted: Vec::new() }
        }

        fn sent(&self) -> Vec<(Account, u64, String)> {
            self.node.sent.lock().unwrap().clone()
        }
    }

    #[test]
    fn a_rule_is_checked_and_can_go_up_to_one_hundred_percent() {
        let ok = rule(vec![leg(&acct(4), 6_000, 0), leg(&acct(5), 4_000, 100)]);
        assert!(ok.validate().is_ok() && ok.total_bps() == 10_000, "100 % : tout ce qui arrive peut être ventilé");
        assert!(rule(vec![leg(&acct(4), 6_000, 0), leg(&acct(5), 4_001, 0)]).validate().is_err(), "plus de 100 %");
        assert!(rule(vec![leg(&acct(4), 0, 0)]).validate().is_err(), "une jambe à 0 %");
        assert!(rule(vec![leg(&acct(4), 100, 0), leg(&acct(4), 100, 0)]).validate().is_err(), "doublon");
        assert!(rule(vec![Leg { to: "pas-une-adresse".into(), hex: None, bps: 100, min_g1_cents: 0 }]).validate().is_err());
        assert!(rule((0..9u8).map(|i| leg(&acct(10 + i), 100, 0)).collect()).validate().is_err(), "9 jambes");
        assert!(Rule::cleared(5).validate().is_ok(), "une règle vide = plus de ventilation");
        assert_eq!(Rule::new(vec![], false, 1_000).from_at, 1_000 + START_DELAY_SECS, "elle ne s'applique qu'une semaine plus tard");
    }

    #[tokio::test]
    async fn a_rule_is_a_private_signed_event_that_comes_back_intact() {
        let r = rig("event").await;
        let alice = pubkey_of(&ALICE).unwrap();
        let treasury = acct(4);
        let wanted = rule(vec![leg(&treasury, 1_000, 5)]);
        let e = event(r.keys.as_ref(), &alice, Scope::Member, &wanted, 50, 0).unwrap();
        assert!(e.verify().is_ok() && e.kind == kind::APP_DATA);
        assert!(!e.content.contains(&treasury.ss58()), "le destinataire n'est pas en clair");
        give(&r.db, e).await;
        assert_eq!(load(&r.db, r.keys.as_ref(), &alice, Scope::Member).await.unwrap().unwrap().0, wanted);
        assert!(load(&r.db, r.keys.as_ref(), &alice, Scope::Hosting).await.unwrap().is_none(), "une règle par portefeuille");
        assert!(event(r.keys.as_ref(), &alice, Scope::Member, &rule(vec![leg(&treasury, 10_500, 0)]), 50, 0).is_err(), "une règle invalide n'est pas signée");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn only_what_arrives_after_the_start_is_split_and_only_once() {
        let r = rig("arrive").await;
        r.set_rule(&ALICE, Scope::Member, &rule(vec![leg(&r.coop.treasury, 1_000, 0)])).await;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 5_000, 7)).await;
        let sent = r.sent();
        assert_eq!((sent[0].0, sent[0].1), (r.coop.treasury, 500), "10 % de ce qui arrive, en centimes de Ğ1");
        assert!(sent[0].2.starts_with("UPLANET:VENT:member:"), "{}", sent[0].2);
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 5_000, 7)).await; // même virement rejoué
        assert_eq!(r.sent().len(), 1, "une seule fois par virement");
        // Une règle pas encore en vigueur, ou manuelle, ne ventile rien.
        r.set_rule(&ALICE, Scope::Member, &Rule { legs: vec![leg(&r.coop.treasury, 1_000, 0)], manual: false, from_at: u64::MAX / 2 }).await;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 5_000, 8)).await;
        r.set_rule(&ALICE, Scope::Member, &Rule { legs: vec![leg(&r.coop.treasury, 1_000, 0)], manual: true, from_at: 0 }).await;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 5_000, 9)).await;
        assert_eq!(r.sent().len(), 1, "ni avant le démarrage, ni en mode manuel");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_dust_below_the_threshold_piles_up_until_it_can_be_sent() {
        let r = rig("dust").await;
        r.set_rule(&ALICE, Scope::Member, &rule(vec![leg(&r.coop.treasury, 1_000, 3)])).await;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 20, 1)).await; // 2 centimes : sous le seuil de 3
        assert!(r.sent().is_empty());
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 20, 2)).await; // 2 + 2 = 4
        assert_eq!(r.sent().iter().map(|t| t.1).collect::<Vec<_>>(), vec![4], "rien n'est perdu");
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 5, 3)).await; // 0 centime : rien, rien de reporté
        assert_eq!(r.sent().len(), 1);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_split_is_never_split_again() {
        let r = rig("loop").await;
        let (alice, bob) = (acct(0xA1), acct(0xB2));
        r.set_rule(&ALICE, Scope::Member, &rule(vec![leg(&bob, 5_000, 0)])).await;
        r.set_rule(&BOB, Scope::Member, &rule(vec![leg(&alice, 5_000, 0)])).await;
        let mut from_alice = r.arrival(&ALICE, acct(9), 1_000, 1);
        from_alice.accepted = vec![bob];
        r.vent.on_arrival(from_alice).await;
        assert_eq!(r.sent().len(), 1, "Alice envoie la moitié à Bob");
        // Bob voit arriver ce virement ; sa règle renverrait la moitié à Alice : c'est une ventilation, elle est laissée.
        let mut at_bob = r.arrival(&BOB, alice, 500, 2);
        at_bob.account = bob;
        at_bob.accepted = vec![alice];
        r.vent.on_arrival(at_bob).await;
        assert_eq!(r.sent().len(), 1, "pas de ricochet");
        // Un vrai revenu de Bob, lui, est ventilé.
        let mut income = r.arrival(&BOB, acct(9), 500, 3);
        income.account = bob;
        income.accepted = vec![alice];
        r.vent.on_arrival(income).await;
        assert_eq!(r.sent().len(), 2);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_technical_account_splits_only_the_armateur_share_of_each_rent() {
        let r = rig("hosting").await;
        let captain = pubkey_of(&ALICE).unwrap();
        r.db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'cap@example.org', 1)", vec![captain.into()]).await.unwrap();
        r.set_rule(&ALICE, Scope::Hosting, &rule(vec![leg(&r.coop.treasury, 5_000, 0)])).await;
        let mut rent = r.arrival(&ALICE, acct(9), 3_000, 1);
        (rent.role, rent.label, rent.hex) = ("coop".into(), "HOSTING".into(), String::new());
        r.vent.on_arrival(rent).await;
        // Niveaux d'avant : ARMATEUR = 1×PAF sur 3×PAF (14 sur 42), soit un tiers du loyer ; la règle en prend la moitié.
        assert_eq!(r.sent().iter().map(|t| t.1).collect::<Vec<_>>(), vec![500], "50 % du tiers de 3 000");
        assert!(r.sent()[0].2.starts_with("UPLANET:VENT:hosting:"));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_masters_primal_and_unverified_destinations_are_left_alone() {
        let r = rig("skip").await;
        let stranger = acct(0x55);
        r.set_rule(&ALICE, Scope::Member, &rule(vec![leg(&stranger, 1_000, 0)])).await;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 5_000, 1)).await;
        assert!(r.sent().is_empty(), "un destinataire ni vérifié ni connu ne reçoit rien");
        let mut ok = r.arrival(&ALICE, acct(9), 5_000, 2);
        ok.accepted = vec![stranger];
        r.vent.on_arrival(ok).await;
        assert_eq!(r.sent().len(), 1, "vérifié par la primale : il reçoit");
        let master = Ed25519Signer::from_seed(MASTER).account();
        r.vent.on_arrival(r.arrival(&ALICE, master, crate::primal_init::INIT_G1_CENTS, 3)).await;
        assert_eq!(r.sent().len(), 1, "le 1 Ğ1 de la transaction primale n'est pas un revenu");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_manual_trigger_splits_a_chosen_amount_once() {
        let r = rig("manual").await;
        r.set_rule(&ALICE, Scope::Member, &Rule { legs: vec![leg(&r.coop.treasury, 1_000, 0)], manual: true, from_at: 0 }).await;
        let (alice, signer) = (pubkey_of(&ALICE).unwrap(), Ed25519Signer::from_seed([0x61; 32]));
        let sent = r.vent.trigger(Scope::Member, &alice, acct(0xA1), &signer, &[], 2_000, "n1").await.unwrap();
        assert_eq!(sent, 200);
        assert!(r.sent()[0].2.starts_with("UPLANET:VENT:MANUAL:n1:"));
        assert_eq!(r.vent.trigger(Scope::Member, &alice, acct(0xA1), &signer, &[], 2_000, "n1").await.unwrap(), 0, "un double clic ne paie pas deux fois");
        assert_eq!(r.vent.trigger(Scope::Member, &alice, acct(0xA1), &signer, &[], 2_000, "n2").await.unwrap(), 200, "un autre geste, un autre versement");
        assert_eq!(r.vent.trigger(Scope::Hosting, &alice, acct(0xA1), &signer, &[], 2_000, "n3").await, Err(TriggerError::NoRule), "pas de règle pour ce portefeuille");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn an_unknown_outcome_is_never_replayed_and_a_lost_connection_is_carried_over() {
        let r = rig("fail").await;
        r.set_rule(&ALICE, Scope::Member, &rule(vec![leg(&r.coop.treasury, 1_000, 0)])).await;
        *r.node.fail.lock().unwrap() = Some(ChainError::Connection("coupé".into()));
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 1_000, 1)).await;
        *r.node.fail.lock().unwrap() = None;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 1_000, 2)).await;
        assert_eq!(r.sent().iter().map(|t| t.1).collect::<Vec<_>>(), vec![200], "100 reportés + 100 du virement suivant");
        *r.node.fail.lock().unwrap() = Some(ChainError::UnknownOutcome("délai".into()));
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 1_000, 3)).await;
        *r.node.fail.lock().unwrap() = None;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 1_000, 3)).await; // même virement : jamais rejoué
        assert_eq!(r.sent().len(), 1);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// Île de test : ouverte ou fermée, elle note les promesses.
    struct FakeIsland {
        open: bool,
        promised: Mutex<Vec<(String, String, u64)>>,
    }

    impl Deferred for FakeIsland {
        fn quote<'a>(&'a self, _: &'a str) -> crate::island::BoxFut<'a, Result<Option<serde_json::Value>, crate::island::IslandFail>> {
            Box::pin(async move { Ok(self.open.then(|| json!({ "island": "i1" }))) })
        }
        fn promise<'a>(&'a self, payer: &'a str, to: &'a str, _: &'a str, g1_cents: u64, _: &'a str) -> crate::island::BoxFut<'a, Result<serde_json::Value, crate::island::IslandFail>> {
            Box::pin(async move {
                self.promised.lock().unwrap().push((payer.to_owned(), to.to_owned(), g1_cents));
                Ok(json!({}))
            })
        }
    }

    #[tokio::test]
    async fn a_hundred_percent_rule_gives_everything_and_a_forced_island_turns_the_leg_into_a_promise() {
        let r = rig("island").await;
        let friend = pubkey_of(&BOB).unwrap();
        let mut l = leg(&r.coop.treasury, 10_000, 0);
        l.hex = Some(friend.clone());
        r.set_rule(&ALICE, Scope::Member, &rule(vec![l])).await;
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 1_000, 1)).await;
        assert_eq!(r.sent().iter().map(|t| t.1).collect::<Vec<_>>(), vec![1_000], "100 % de ce qui arrive");
        // Le virement ne passe plus : le Capitaine force l'île ; la jambe devient une promesse à ce proche.
        let island = Arc::new(FakeIsland { open: true, promised: Mutex::new(Vec::new()) });
        let slot = IslandSlot::default();
        assert!(slot.set(island.clone()).is_ok());
        let vent = Ventilation::new(r.db.clone(), r.node.clone(), r.keys.clone(), Arc::new(Wallets::fixed(r.db.clone(), Ed25519Signer::from_seed([0x44; 32]), r.coop.clone())), Ed25519Signer::from_seed(MASTER).account().ss58(), 4_200, ActivityBus::new()).with_island_slot(slot);
        vent.on_arrival(r.arrival(&ALICE, acct(9), 600, 2)).await;
        assert_eq!(r.sent().len(), 1, "aucun virement sur la chaîne pendant l'île");
        let promised = island.promised.lock().unwrap().clone();
        assert_eq!(promised, vec![(pubkey_of(&ALICE).unwrap(), friend, 600)]);
        vent.on_arrival(r.arrival(&ALICE, acct(9), 600, 2)).await; // même virement : une seule promesse
        assert_eq!(island.promised.lock().unwrap().len(), 1);
        // Un compte technique n'a pas de crédit d'île : la part n'est jamais promise.
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_closed_island_changes_nothing_and_pending_parts_can_be_settled_by_hand() {
        let r = rig("pending").await;
        r.set_rule(&ALICE, Scope::Member, &rule(vec![leg(&r.coop.treasury, 5_000, 0)])).await;
        *r.node.fail.lock().unwrap() = Some(ChainError::Connection("coupé".into()));
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 1_000, 1)).await; // 500 reportés
        *r.node.fail.lock().unwrap() = None;
        let (alice, signer) = (pubkey_of(&ALICE).unwrap(), Ed25519Signer::from_seed([0x61; 32]));
        assert!(r.sent().is_empty());
        // « Régler les parts en attente » : un déclenchement sur 0 envoie ce qui était reporté.
        assert_eq!(r.vent.trigger(Scope::Member, &alice, acct(0xA1), &signer, &[], 0, "flush").await.unwrap(), 500);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_cycle_between_stations_is_throttled_by_the_hourly_cap() {
        let r = rig("rate").await;
        r.set_rule(&ALICE, Scope::Member, &rule(vec![leg(&r.coop.treasury, 10_000, 0)])).await;
        let owner = pubkey_of(&ALICE).unwrap();
        for _ in 0..RATE_PER_HOUR {
            r.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('ventilation', ?1, ?2)", vec![now().into(), json!({ "owner": owner }).to_string().into()]).await.unwrap();
        }
        r.vent.on_arrival(r.arrival(&ALICE, acct(9), 1_000, 1)).await;
        assert!(r.sent().is_empty(), "au-delà du plafond horaire, la part s'accumule au lieu de partir");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_manual_trigger_the_chain_refuses_says_so_and_keeps_the_parts() {
        let r = rig("chain").await;
        r.set_rule(&ALICE, Scope::Member, &Rule { legs: vec![leg(&r.coop.treasury, 5_000, 0)], manual: true, from_at: 0 }).await;
        let (alice, signer) = (pubkey_of(&ALICE).unwrap(), Ed25519Signer::from_seed([0x61; 32]));
        *r.node.fail.lock().unwrap() = Some(ChainError::Connection("coupé".into()));
        assert_eq!(r.vent.trigger(Scope::Member, &alice, acct(0xA1), &signer, &[], 2_000, "n1").await, Err(TriggerError::Chain));
        *r.node.fail.lock().unwrap() = None;
        // Les parts sont reportées : « régler les parts en attente » les envoie quand la chaîne répond.
        assert_eq!(r.vent.trigger(Scope::Member, &alice, acct(0xA1), &signer, &[], 0, "n2").await, Ok(1_000));
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
