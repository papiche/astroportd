//! Hébergement facturé par le Capitaine : **un prix hebdomadaire en ẑ par MULTIPASS hébergé**, viré sur la Ğ1 au
//! **compte technique d'hébergement** ([`crate::coop_wallets`]), puis redistribué chaque semaine par
//! [`crate::settlement`] (NODE, Capitaine, coopérative).
//!
//! (ẑ minuscule : les Ẑen du MULTIPASS, côté Opex. Le Ẑ majuscule est réservé à la ZenCard, côté Capex, qui n'est pas
//! concernée ici.)
//!
//! Réglages du Capitaine, tous dans `kv` (état local, rien à rejouer) :
//! - `hosting_price / <hex>` : prix hebdomadaire en ẑ de ce compte ; `0` = gratuit ;
//! - `hosting / default_price` : prix des comptes qui n'ont pas le leur (absent = `0`) ;
//! - `hosting / default_quota` : quota en octets des MULTIPASS sans quota propre (le « palier gratuit », lu par
//!   `astro_dav::auth`).
//!
//! **C'est la machine d'états du cycle de vie qui décide** ([`astro_lifecycle::state::decide`]), et le prélèvement n'est
//! que son action `Charge` : tous les 7 jours depuis le dernier prélèvement réussi, le prix est viré ; solde
//! insuffisant, le compte entre en **période de grâce** (7 jours, il peut régulariser à tout moment), puis en
//! **suspension** ; il est réactivé dès que le virement passe. Grâce et suspension sont **un statut affiché et un
//! message au titulaire : elles n'affectent jamais le service** (accès, fichiers, restauration), et rien n'est jamais
//! supprimé. Les virements réussis comptent comme loyers (vue `rents`) pour la clôture hebdomadaire.
//!
//! Garde-fous :
//! - on ne facture que les MULTIPASS **hébergés ici**, dont la clé Ğ1 est sur cette station ; ni le Capitaine, ni les
//!   sociétaires (`cooperative_member`) ;
//! - la facturation d'un prix commence **une semaine après qu'il a été fixé** : fixer un prix ne débite jamais sur
//!   l'instant ;
//! - **un virement par cycle**, noté dans `kv('hosting_fee', '<hex>:<début du cycle>')` AVANT l'envoi ; une issue
//!   inconnue après envoi n'est JAMAIS rejouée (le Capitaine est prévenu de vérifier le solde) ;
//! - un prix remis à 0 rétablit un compte en grâce ou suspendu.
//!
//! **Plusieurs UPlanet sur la station** ([`crate::hosting_payer`]) : un compte dont le Capitaine a confié la facture à un
//! compte de la même personne dans un plan voisin n'est plus prélevé ici (son cycle avance comme s'il était réglé) ; c'est
//! le plan payeur qui ajoute son prix à celui de son propre compte, en un seul virement, vers **son** compte technique.
//! Un compte sociétaire (`cooperative_member`) ne paie rien, pas plus pour son espace voisin que pour le sien.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use astro_core::{ActivityBus, Amount as Cents, Audience};
use astro_db::{Db, Statement};
use astro_duniter::{Account, Amount, Chain, ChainError, Ed25519Signer, TransferMode};
use astro_lifecycle::dunikey::Dunikey;
use astro_lifecycle::state::{AccountState, Action, Contract, Cycle, Status, decide};
use astro_lifecycle::store;
use rusqlite::OptionalExtension;
use rusqlite::types::Value;
use serde_json::json;
use tokio::sync::watch;

use crate::coop_wallets::Wallets;
use crate::station::{RESERVE_G1_CENTS, ZEN_PER_G1};
use crate::upload_worker::Notify;

/// Espace des prix par compte.
pub const PRICE_SCOPE: &str = "hosting_price";
/// Espace des réglages par défaut (`default_price`, `default_quota`).
pub const DEFAULT_SCOPE: &str = "hosting";
/// Espace de l'état des virements (`<hex>:<début du cycle>`).
const FEE_SCOPE: &str = "hosting_fee";
/// Intervalle entre deux passages (le virement d'un cycle est idempotent).
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// Suivi des départs décidés par ORIGIN (couche Ẑen), et délai avant la première facturation après le démarrage.
const FOLLOW_EVERY: Duration = Duration::from_secs(300);
const FIRST_BILL: Duration = Duration::from_secs(900);
/// Plafond du prix hebdomadaire : une faute de frappe ne vide pas un compte.
pub const MAX_WEEKLY_ZEN: u64 = 10_000;

/// Prix hebdomadaire (ẑ) de `owner` : le sien, sinon le défaut du Capitaine, sinon 0.
pub fn weekly_price(c: &rusqlite::Connection, owner: &str) -> rusqlite::Result<u64> {
    Ok(price_and_since(c, owner)?.0)
}

/// Prix applicable à `owner` et date (secondes) où il a été fixé.
pub(crate) fn price_and_since(c: &rusqlite::Connection, owner: &str) -> rusqlite::Result<(u64, u64)> {
    let own: Option<(String, i64)> = c.query_row("SELECT value, updated_at FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![PRICE_SCOPE, owner], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let row = match own {
        Some(v) => Some(v),
        None => c.query_row("SELECT value, updated_at FROM kv WHERE scope = ?1 AND key = 'default_price'", [DEFAULT_SCOPE], |r| Ok((r.get(0)?, r.get(1)?))).optional()?,
    };
    Ok(row.map_or((0, 0), |(v, at)| (v.trim().parse().unwrap_or(0), u64::try_from(at).unwrap_or(0))))
}

/// Cycle de vie du compte pour l'affichage : `{ status, last_ok_at, due_at }`, ou `None` s'il n'a jamais été évalué.
pub fn lifecycle_summary(c: &rusqlite::Connection, owner: &str) -> Option<serde_json::Value> {
    let raw: String = c.query_row(store::load_state_sql(), [owner], |r| r.get(0)).ok()?;
    let s = AccountState::from_json(&serde_json::from_str(&raw).ok()?)?;
    let since = s.last_ok_at.unwrap_or(s.created_at);
    Some(json!({ "status": s.status.as_str(), "last_ok_at": s.last_ok_at, "due_at": since + astro_lifecycle::state::CYCLE_SECS }))
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Bilan d'un passage.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Virements partis.
    pub paid: u32,
    /// Comptes entrés en période de grâce.
    pub grace: u32,
    /// Comptes suspendus.
    pub suspended: u32,
    /// Comptes rétablis (prix remis à 0).
    pub restored: u32,
    /// Issues inconnues après envoi (jamais rejouées).
    pub unknown: u32,
    /// Nœud Duniter injoignable avant l'envoi : au prochain passage.
    pub retry: u32,
}

impl Report {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Compte à facturer.
struct Member {
    hex: String,
    email: String,
    wallet: String,
    contract: Contract,
    /// Total de la semaine : hébergement + IA.
    price: u64,
    /// Part de l'IA dans `price` (droits du Capitaine, `crate::ai_rights`).
    ai_price: u64,
    price_since: u64,
    state: Option<AccountState>,
    /// Plan voisin qui règle la facture de ce compte (il n'est alors pas prélevé ici), et début du cycle que ce payeur a
    /// couvert en dernier (son dernier prélèvement, sinon la date du choix).
    paid_by: Option<(String, u64)>,
    /// Comptes de plans voisins dont ce compte règle la facture (même personne), déjà comptés dans `price`.
    sponsored: Vec<crate::hosting_payer::Sponsored>,
}

/// Prélèvement hebdomadaire de l'hébergement.
pub struct HostingFees<C: Chain> {
    db: Arc<Db>,
    chain: Arc<C>,
    accounts_dir: PathBuf,
    wallets: Arc<Wallets>,
    activity: ActivityBus,
    notify: Option<Notify>,
    /// Nom de ce plan et plans voisins de la station (`planes.json`) : payeurs confiés ailleurs, factures reprises d'ailleurs.
    plane: String,
    siblings: Vec<crate::person_keys::Sibling>,
    /// Ce plan est ORIGIN : il ne reprend jamais la facture d'un autre plan.
    origin: bool,
}

impl<C: Chain> HostingFees<C> {
    /// `accounts_dir` : dossier des comptes (`~/.zen/game/nostr`), où se trouve le `.secret.dunikey` de chaque MULTIPASS.
    pub fn new(db: Arc<Db>, chain: Arc<C>, accounts_dir: PathBuf, wallets: Arc<Wallets>, activity: ActivityBus, notify: Option<Notify>) -> Self {
        Self { db, chain, accounts_dir, wallets, activity, notify, plane: String::new(), siblings: Vec::new(), origin: true }
    }

    /// Ce plan s'appelle `plane` (ORIGIN si `origin`) et la station sert aussi `siblings` ([`crate::hosting_payer`]).
    #[must_use]
    pub fn with_planes(mut self, plane: String, origin: bool, siblings: Vec<crate::person_keys::Sibling>) -> Self {
        self.plane = plane;
        self.origin = origin;
        self.siblings = siblings;
        self
    }

    async fn tell(&self, owner: &str, text: String) {
        self.activity.publish_to(Audience::Owner(owner.to_owned()), "economy", "hosting", text.clone(), None);
        if let Some(n) = &self.notify {
            n(owner.to_owned(), text).await;
        }
    }

    fn alert(&self, text: String) {
        self.activity.publish_to(Audience::Captain, "alert", "hosting", text, None);
    }

    async fn marker(&self, key: &str) -> Option<String> {
        let k = key.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![FEE_SCOPE, k], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten()
    }

    async fn set_marker(&self, key: &str, value: &str) {
        let _ = self.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![FEE_SCOPE.to_owned().into(), key.to_owned().into(), value.to_owned().into(), now().into()]).await;
    }

    async fn clear_marker(&self, key: &str) {
        let _ = self.db.writer().execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![FEE_SCOPE.to_owned().into(), key.to_owned().into()]).await;
    }

    async fn save(&self, hex: &str, state: &AccountState, at: u64) {
        let status = Value::Text(state.status.as_str().to_owned());
        let stmts = vec![store::save_state(hex, state, at), Statement::new("UPDATE identities SET status = ?2 WHERE hex = ?1 AND status IS NOT ?2", vec![Value::Text(hex.to_owned()), status])];
        if let Err(e) = self.db.writer().batch(stmts).await {
            self.alert(format!("cycle de vie de {} : état non enregistré ({e})", &hex[..hex.len().min(8)]));
        }
    }

    /// Couche Ẑen : un compte dérivé dont le MULTIPASS ORIGIN de cette station est parti vivre ailleurs (station rallumée
    /// après une restauration chez une autre) n'est plus hébergé ici non plus. Sinon la station revenue le facturerait en
    /// double avec la nouvelle, qui a rouvert le même compte (scénario `lab/scenarios/perte_totale.py`, 3.13.2). Rien n'est
    /// effacé : le compte cesse seulement d'être hébergé (`hosted = 0`), comme côté ORIGIN.
    async fn follow_origin_departures(&self, at: u64) {
        let Some(origin) = self.siblings.iter().find(|s| s.origin).cloned().filter(|_| !self.origin) else { return };
        let rows: Vec<(String, String)> = self
            .db
            .readers()
            .read(|c| {
                let mut stmt = c.prepare("SELECT hex, email FROM identities WHERE hosted = 1 AND role = 'multipass' AND email IS NOT NULL")?;
                Ok(stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).collect_rows()?)
            })
            .await
            .unwrap_or_default();
        for (hex, email) in rows {
            let (s, e) = (origin.clone(), email.clone());
            let Ok(Some(home)) = tokio::task::spawn_blocking(move || crate::hosting_payer::moved_in(&s, &e)).await else { continue };
            let stmts = vec![
                Statement::new("UPDATE identities SET hosted = 0, home_station = ?2 WHERE hex = ?1 AND hosted = 1", vec![Value::Text(hex.clone()), Value::Text(home.clone())]),
                Statement::new(
                    "INSERT INTO kv(scope, key, value, updated_at) VALUES ('moved', ?1, ?2, ?3) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    vec![Value::Text(hex.clone()), Value::Text(home.clone()), Value::Integer(i64::try_from(at).unwrap_or(i64::MAX))],
                ),
            ];
            match self.db.writer().batch(stmts).await {
                Ok(_) => {
                    self.activity.publish_to(Audience::Captain, "system", "hosting", format!("{email} a déménagé vers {home} : ce plan n'héberge plus son compte, il n'est plus facturé ici"), None);
                }
                Err(e) => self.alert(format!("déménagement de {email} non suivi dans ce plan ({e})")),
            }
        }
    }

    async fn members(&self) -> Result<Vec<Member>, String> {
        // Seule une UPlanet Ẑen voisine règle la facture d'un compte d'ici.
        let neighbours: Vec<String> = self.siblings.iter().filter(|s| !s.origin).map(|s| s.name.clone()).collect();
        let rows = self
            .db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare("SELECT hex, email, g1pub_nostr, contract FROM identities WHERE hosted = 1 AND role = 'multipass' AND email IS NOT NULL AND g1pub_nostr IS NOT NULL ORDER BY hex")?;
                let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?))).collect_rows()?;
                let mut out = Vec::new();
                for (hex, email, wallet, contract) in rows {
                    let (hosting, hosting_since) = price_and_since(c, &hex)?;
                    // L'IA s'ajoute à l'hébergement : un seul virement, un seul cycle, compté dans les loyers.
                    let (ai_price, ai_since) = crate::ai_rights::weekly_price(c, &hex)?;
                    let (price, price_since) = (hosting.saturating_add(ai_price).min(MAX_WEEKLY_ZEN), hosting_since.max(ai_since));
                    let state = c
                        .query_row(store::load_state_sql(), [&hex], |r| r.get::<_, String>(0))
                        .optional()?
                        .and_then(|raw| serde_json::from_str(&raw).ok())
                        .and_then(|v| AccountState::from_json(&v));
                    let contract = if contract.as_deref() == Some("cooperative_member") { Contract::CooperativeMember } else { Contract::ActiveRental };
                    // Un payeur dans un plan que la station ne sert plus ne vaut rien : la facture revient ici.
                    let paid_by = crate::hosting_payer::payer_of(c, &hex)?.filter(|p| neighbours.contains(&p.plane));
                    out.push((Member { hex, email, wallet, contract, price, ai_price, price_since, state, paid_by: None, sponsored: Vec::new() }, paid_by));
                }
                Ok(out)
            })
            .await
            .map_err(|e| format!("base illisible : {e}"))?;
        let mut members: Vec<Member> = Vec::with_capacity(rows.len());
        for (mut m, payer) in rows {
            if let Some(p) = payer {
                // Cadence du payeur : son dernier prélèvement, lu en lecture seule dans sa base.
                let sibling = self.siblings.iter().find(|s| s.name == p.plane).cloned();
                let payer_hex = p.hex.clone();
                let last_ok = match sibling {
                    Some(s) => tokio::task::spawn_blocking(move || crate::hosting_payer::payer_lifecycle(&s, &payer_hex)).await.ok().flatten().and_then(|v| v["last_ok_at"].as_u64()),
                    None => None,
                };
                m.paid_by = Some((p.plane, last_ok.unwrap_or(p.since)));
            }
            members.push(m);
        }
        self.take_over(&mut members).await;
        Ok(members)
    }

    /// Ajoute aux comptes d'ici les factures que des comptes de plans voisins leur ont confiées. Seulement entre comptes de la
    /// **même personne** (même email) : la base voisine n'est crue que sur ce qui se vérifie ici.
    async fn take_over(&self, members: &mut [Member]) {
        if self.plane.is_empty() || self.origin {
            return;
        }
        for sibling in &self.siblings {
            let (s, plane) = (sibling.clone(), self.plane.clone());
            let Ok(found) = tokio::task::spawn_blocking(move || crate::hosting_payer::sponsored_in(&s, &plane)).await else { continue };
            for (payer, sp) in found {
                let Some(m) = members.iter_mut().find(|m| m.hex == payer) else {
                    self.alert(format!("Hébergement confié par {} ({}) à un compte que ce plan n'héberge pas : ignoré", sp.email, sp.plane));
                    continue;
                };
                if !m.email.eq_ignore_ascii_case(&sp.email) {
                    self.alert(format!("Hébergement de {} ({}) confié au compte de {} : refusé, ce n'est pas la même personne", sp.email, sp.plane, m.email));
                    continue;
                }
                if sp.price == 0 {
                    continue;
                }
                m.price = m.price.saturating_add(sp.price).min(MAX_WEEKLY_ZEN);
                m.ai_price = m.ai_price.saturating_add(sp.ai_price).min(m.price);
                m.price_since = m.price_since.max(sp.since);
                m.sponsored.push(sp);
            }
        }
    }

    /// Signataire du MULTIPASS `m` : sa clé Ğ1 doit correspondre à son portefeuille connu.
    fn signer_of(&self, m: &Member) -> Option<Ed25519Signer> {
        let dk = std::fs::read_to_string(self.accounts_dir.join(&m.email).join(".secret.dunikey")).ok().and_then(|t| Dunikey::parse(&t).ok())?;
        let signer = Ed25519Signer::from_seed(*dk.ed25519_seed());
        (Account::from_str(&m.wallet).ok() == Some(signer.account())).then_some(signer)
    }

    /// Un passage à l'instant `at` (secondes Unix) : évalue chaque compte facturé et fait ce que la machine ordonne.
    pub async fn run_cycles(&self, at: u64) -> Result<Report, String> {
        self.follow_origin_departures(at).await;
        let mut report = Report::default();
        let mut tech: Option<Account> = None;
        for m in self.members().await? {
            if m.contract != Contract::ActiveRental {
                continue;
            }
            let who = m.email.split('@').next().unwrap_or(&m.email).to_owned();
            let mut state = m.state.clone().unwrap_or_else(|| AccountState::new(m.contract, at));
            if let Some((plane, covered)) = &m.paid_by {
                // Réglé par un plan voisin : rien n'est prélevé ici, et le cycle suit celui du payeur. Si le lien est retiré,
                // la facture d'ici reprend à son rythme : jamais deux factures pour la même période.
                let was_late = matches!(state.status, Status::GracePeriod | Status::Suspended);
                if was_late {
                    state.status = Status::good_standing(m.contract);
                    state.status_since = at;
                }
                let next = state.last_ok_at.unwrap_or(state.created_at).max(*covered).min(at);
                if m.state.is_some() && state.last_ok_at == Some(next) && !was_late {
                    continue;
                }
                state.last_ok_at = Some(next);
                self.save(&m.hex, &state, at).await;
                if was_late {
                    self.tell(&m.hex, format!("✅ Votre hébergement est désormais réglé par votre compte {plane} : votre compte est rétabli.")).await;
                    report.restored += 1;
                }
                continue;
            }
            if m.price == 0 {
                if matches!(state.status, Status::GracePeriod | Status::Suspended) {
                    state.status = Status::good_standing(m.contract);
                    state.status_since = at;
                    state.last_ok_at = Some(at);
                    self.save(&m.hex, &state, at).await;
                    self.tell(&m.hex, "✅ Votre hébergement est gratuit : votre compte est rétabli.".into()).await;
                    report.restored += 1;
                }
                continue;
            }
            // Un prix fixé aujourd'hui ne débite que dans une semaine ; un compte jamais évalué part d'aujourd'hui.
            let cycle_start = state.last_ok_at.unwrap_or(state.created_at).max(m.price_since);
            if m.state.is_none() || cycle_start > state.last_ok_at.unwrap_or(state.created_at) {
                state.last_ok_at = Some(cycle_start);
            }
            let Some(signer) = self.signer_of(&m) else {
                self.alert(format!("Hébergement de {who} : clé Ğ1 du MULTIPASS illisible sur cette station"));
                continue;
            };
            let balance = match self.chain.balance(&signer.account()).await {
                Ok(b) => b.spendable(Amount(RESERVE_G1_CENTS)).0.saturating_mul(ZEN_PER_G1),
                Err(_) => {
                    report.retry += 1;
                    continue;
                }
            };
            let decision = decide(&state, &Cycle { rent_due: Cents(m.price.saturating_mul(100)), balance: Cents(balance), shares_valid: true }, at);
            match decision.action {
                Action::NotDue | Action::StillInGrace | Action::StillSuspended | Action::SharesValidated | Action::Reactivated(None) => {
                    if m.state.is_none() {
                        self.save(&m.hex, &state, at).await; // premier passage : le cycle commence
                    }
                }
                Action::Charge(_) | Action::Reactivated(Some(_)) => {
                    let to = match &tech {
                        Some(t) => *t,
                        None => *tech.insert(self.wallets.tech().await?.account()),
                    };
                    let reactivated = matches!(decision.action, Action::Reactivated(_));
                    match self.charge(&m, &signer, &to, cycle_start, &decision.state, at).await {
                        Step::Paid => {
                            report.paid += 1;
                            if reactivated {
                                self.tell(&m.hex, "✅ Hébergement réglé : votre compte est rétabli.".into()).await;
                            }
                        }
                        Step::Unknown => report.unknown += 1,
                        Step::Retry => report.retry += 1,
                        Step::Skipped => {}
                    }
                }
                Action::EnteredGrace => {
                    self.save(&m.hex, &decision.state, at).await;
                    self.tell(&m.hex, format!("⚠️ Hébergement de {} ẑ non réglé (solde insuffisant) : période de grâce de 7 jours. Votre service continue ; rechargez votre portefeuille, le prélèvement se fera tout seul.", m.price)).await;
                    self.alert(format!("Hébergement de {who} ({} ẑ) non réglé : période de grâce de 7 jours", m.price));
                    report.grace += 1;
                }
                Action::Suspended => {
                    self.save(&m.hex, &decision.state, at).await;
                    self.tell(&m.hex, format!("⛔ Hébergement de {} ẑ toujours non réglé : compte noté « suspendu ». Votre service et vos fichiers ne sont pas touchés ; le statut sera levé dès que le prélèvement passera.", m.price)).await;
                    self.alert(format!("Hébergement de {who} : compte noté suspendu (le service n'est pas coupé, rien n'est supprimé)"));
                    report.suspended += 1;
                }
            }
        }
        Ok(report)
    }

    /// Le virement du cycle : noté avant l'envoi, jamais rejoué si son issue est inconnue.
    async fn charge(&self, m: &Member, signer: &Ed25519Signer, to: &Account, cycle_start: u64, next: &AccountState, at: u64) -> Step {
        let key = format!("{}:{cycle_start}", m.hex);
        match self.marker(&key).await.as_deref() {
            Some("paid") => {
                // Le virement est parti mais l'état n'avait pas été enregistré (arrêt brutal) : on le rattrape sans rien virer.
                self.save(&m.hex, next, at).await;
                return Step::Skipped;
            }
            Some(_) => return Step::Skipped, // `sending` : issue inconnue, le Capitaine vérifie
            None => {}
        }
        let who = m.email.split('@').next().unwrap_or(&m.email);
        let g1_cents = m.price.saturating_mul(100) / ZEN_PER_G1;
        self.set_marker(&key, "sending").await;
        let memo = format!("UPLANET:HOSTING:{cycle_start}:{}", &m.hex[..m.hex.len().min(8)]);
        match self.chain.transfer(signer, to, Amount(g1_cents), TransferMode::KeepAlive, Some(&memo)).await {
            Ok(out) => {
                self.set_marker(&key, "paid").await;
                let on_behalf: Vec<_> = m.sponsored.iter().map(|sp| json!({ "plane": sp.plane, "owner": sp.owner, "zen": sp.price })).collect();
                let record = json!({ "owner": m.hex, "cycle": cycle_start, "zen": m.price, "hosting_zen": m.price - m.ai_price.min(m.price), "ai_zen": m.ai_price.min(m.price), "g1_cents": g1_cents, "block": hex::encode(out.block_hash), "for": on_behalf });
                let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('hosting_fee', ?1, ?2)", vec![now().into(), record.to_string().into()]).await;
                self.save(&m.hex, next, at).await;
                let ai = if m.ai_price > 0 { format!(", dont {} ẑ pour l'IA", m.ai_price) } else { String::new() };
                let elsewhere: String = m.sponsored.iter().map(|sp| format!(", dont {} ẑ pour votre espace {}", sp.price, sp.plane)).collect();
                self.tell(&m.hex, format!("🏠 Hébergement : {} ẑ envoyés{ai}{elsewhere} (prochain prélèvement dans 7 jours).", m.price)).await;
                Step::Paid
            }
            Err(ChainError::Connection(_)) => {
                self.clear_marker(&key).await; // perdu AVANT l'envoi : réessayer est sans danger
                Step::Retry
            }
            Err(ChainError::UnknownOutcome(why)) => {
                self.alert(format!("Hébergement de {who} : issue du virement inconnue ({why}) — vérifier son solde avant de rejouer"));
                Step::Unknown
            }
            Err(other) => {
                self.clear_marker(&key).await;
                self.alert(format!("Hébergement de {who} : virement refusé ({other})"));
                Step::Retry
            }
        }
    }

    /// Boucle de fond : les départs décidés par ORIGIN sont suivis toutes les 5 min ; la facturation passe 15 min après le
    /// démarrage (une station rallumée apprend d'abord, par le crawl, qu'un membre vit ailleurs), puis toutes les 6 h.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut next_bill = tokio::time::Instant::now() + FIRST_BILL;
        loop {
            tokio::select! {
                () = tokio::time::sleep(FOLLOW_EVERY) => {}
                _ = stop.changed() => return,
            }
            let Ok(at) = astro_core::solar::system_now_checked() else { continue };
            self.follow_origin_departures(at).await;
            if tokio::time::Instant::now() < next_bill {
                continue;
            }
            next_bill = tokio::time::Instant::now() + EVERY;
            match self.run_cycles(at).await {
                Ok(r) if !r.is_empty() => println!("Hébergement : {} viré(s), {} en grâce, {} suspendu(s), {} rétabli(s), {} incertain(s), {} à retenter", r.paid, r.grace, r.suspended, r.restored, r.unknown, r.retry),
                Ok(_) => {}
                Err(why) => self.alert(why),
            }
        }
    }
}

enum Step {
    Paid,
    Skipped,
    Unknown,
    Retry,
}

/// Petit confort : `query_map(..)` puis collecte des lignes en une seule expression.
trait CollectRows<T> {
    fn collect_rows(self) -> rusqlite::Result<Vec<T>>;
}

impl<T, I: Iterator<Item = rusqlite::Result<T>>> CollectRows<T> for rusqlite::Result<I> {
    fn collect_rows(self) -> rusqlite::Result<Vec<T>> {
        self?.collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use astro_duniter::{Balance, TransferEvent, TxOutcome};

    use super::*;
    use crate::coop_wallets::Coop;

    /// Chaîne factice partagée avec les tests du règlement.
    pub(crate) struct Node {
        pub total: Mutex<u64>,
        pub sent: Mutex<Vec<(Account, u64, String)>>,
        pub fail: Mutex<Option<ChainError>>,
    }

    impl Chain for Node {
        async fn balance(&self, _: &Account) -> Result<Balance, ChainError> {
            { let t = *self.total.lock().unwrap(); Ok(Balance { total: Amount(t), transferable: Amount(t), unclaimed_uds: Amount(0) }) }
        }
        async fn transfer(&self, _: &Ed25519Signer, to: &Account, amount: Amount, _: TransferMode, memo: Option<&str>) -> Result<TxOutcome, ChainError> {
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(e);
            }
            self.sent.lock().unwrap().push((*to, amount.0, memo.unwrap_or_default().to_owned()));
            Ok(TxOutcome { block_hash: [7; 32], transferred: amount })
        }
        async fn watch_transfers(&self, _: tokio::sync::mpsc::Sender<TransferEvent>) -> Result<(), ChainError> {
            std::future::pending().await
        }
        fn existential_deposit(&self) -> Amount {
            Amount(100)
        }
    }

    const ALICE: &str = "aa";
    const BOB: &str = "bb";
    const T0: u64 = 1_800_000_000;
    const DAY: u64 = 86_400;

    struct Rig {
        dir: PathBuf,
        db: Arc<Db>,
        node: Arc<Node>,
        told: Arc<Mutex<Vec<String>>>,
        fees: HostingFees<Node>,
        tech: Account,
    }

    async fn rig(tag: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-hosting-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        db.writer().execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted) VALUES ('cc', 'captain', 'cap@example.org', ?1, 1)", vec![Account([0x45; 32]).ss58().into()]).await.unwrap();
        for (hex, email, seed) in [(ALICE, "alice@example.org", 0x11u8), (BOB, "bob@example.org", 0x12)] {
            std::fs::create_dir_all(dir.join("accounts").join(email)).unwrap();
            std::fs::write(dir.join("accounts").join(email).join(".secret.dunikey"), astro_lifecycle::dunikey::render(&[seed; 32])).unwrap();
            let wallet = Ed25519Signer::from_seed([seed; 32]).account().ss58();
            db.writer().execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted, contract) VALUES (?1, 'multipass', ?2, ?3, 1, 'active_rental')", vec![hex.to_owned().into(), email.to_owned().into(), wallet.into()]).await.unwrap();
        }
        let tech_signer = Ed25519Signer::from_seed([0x44; 32]);
        let tech = tech_signer.account();
        let coop = Coop { node: Account([1; 32]), captain: Account([2; 32]), impot: Account([3; 32]), treasury: Account([4; 32]), rnd: Account([5; 32]), assets: Account([6; 32]) };
        let wallets = Arc::new(Wallets::fixed(db.clone(), tech_signer, coop));
        let node = Arc::new(Node { total: Mutex::new(100 + 2_000), sent: Mutex::new(Vec::new()), fail: Mutex::new(None) }); // réserve + 20 Ğ1 = 200 ẑ
        let told = Arc::new(Mutex::new(Vec::new()));
        let log = told.clone();
        let notify: Notify = Arc::new(move |_, text| {
            let log = log.clone();
            Box::pin(async move { log.lock().unwrap().push(text) })
        });
        let fees = HostingFees::new(db.clone(), node.clone(), dir.join("accounts"), wallets, ActivityBus::new(), Some(notify));
        Rig { dir, db, node, told, fees, tech }
    }

    async fn set(r: &Rig, scope: &str, key: &str, value: &str, at: u64) {
        r.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![scope.to_owned().into(), key.to_owned().into(), value.to_owned().into(), i64::try_from(at).unwrap().into()]).await.unwrap();
    }

    async fn status(r: &Rig, hex: &str) -> Option<String> {
        let h = hex.to_owned();
        r.db.readers().read(move |c| Ok(lifecycle_summary(c, &h).and_then(|v| v["status"].as_str().map(str::to_owned)))).await.unwrap()
    }

    #[tokio::test]
    async fn nothing_is_charged_until_the_captain_sets_a_price() {
        let r = rig("free").await;
        assert!(r.fees.run_cycles(T0).await.unwrap().is_empty());
        assert!(r.fees.run_cycles(T0 + 30 * DAY).await.unwrap().is_empty());
        assert!(r.node.sent.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_new_price_is_charged_a_week_later_then_every_week_to_the_technical_account() {
        let r = rig("paid").await;
        set(&r, PRICE_SCOPE, ALICE, "3", T0).await; // 128 Go à 3 ẑ
        set(&r, PRICE_SCOPE, BOB, "0", T0).await; // gratuit
        for d in [0, 3, 6] {
            assert_eq!(r.fees.run_cycles(T0 + d * DAY).await.unwrap().paid, 0, "jour {d} : fixer un prix ne débite pas");
        }
        assert_eq!(r.fees.run_cycles(T0 + 7 * DAY).await.unwrap().paid, 1);
        {
            let sent = r.node.sent.lock().unwrap();
            assert_eq!(sent.len(), 1);
            assert_eq!((sent[0].0, sent[0].1), (r.tech, 30), "3 ẑ = 0,3 Ğ1 = 30 centimes de Ğ1, vers le compte technique");
            assert!(sent[0].2.starts_with("UPLANET:HOSTING:") && sent[0].2.ends_with(":aa"), "{}", sent[0].2);
        }
        // Passages répétés dans le même cycle : rien de plus ; le suivant, une semaine plus tard.
        for h in [1, 7, 70] {
            assert_eq!(r.fees.run_cycles(T0 + 7 * DAY + h * 3_600).await.unwrap().paid, 0);
        }
        assert_eq!(r.fees.run_cycles(T0 + 14 * DAY).await.unwrap().paid, 1);
        assert_eq!(r.node.sent.lock().unwrap().len(), 2);
        assert_eq!(status(&r, ALICE).await.as_deref(), Some("active_rental"));
        // Les virements comptent comme loyers (clôture hebdomadaire et cycle de vie).
        let rents: i64 = r.db.readers().read(|c| Ok(c.query_row("SELECT COALESCE(SUM(amount_cents), 0) FROM rents WHERE owner_hex = 'aa'", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(rents, 600);
        assert!(r.told.lock().unwrap().iter().any(|t| t.contains("3 ẑ envoyés")));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// Le prix de l'IA réglé par le Capitaine s'ajoute à l'hébergement : un seul virement, compté dans les loyers (3×1/3) ;
    /// un membre dont l'IA est fermée ne la paie pas.
    #[tokio::test]
    async fn the_ai_price_is_charged_with_hosting_and_counted_as_rent() {
        let r = rig("ai").await;
        set(&r, PRICE_SCOPE, ALICE, "3", T0).await;
        set(&r, PRICE_SCOPE, BOB, "0", T0).await;
        set(&r, crate::ai_rights::KV_SCOPE, ALICE, r#"{"mode":"station","quota_tokens_week":0,"price_zen_week":2}"#, T0).await;
        set(&r, crate::ai_rights::KV_SCOPE, BOB, r#"{"mode":"off","quota_tokens_week":0,"price_zen_week":4}"#, T0).await;
        r.fees.run_cycles(T0).await.unwrap();
        assert_eq!(r.fees.run_cycles(T0 + 7 * DAY).await.unwrap().paid, 1, "Bob : IA fermée, hébergement gratuit : rien");
        assert_eq!(r.node.sent.lock().unwrap()[0].1, 50, "3 + 2 ẑ = 0,5 Ğ1");
        let (rents, detail): (i64, String) = r.db.readers().read(|c| Ok(c.query_row("SELECT (SELECT SUM(amount_cents) FROM rents WHERE owner_hex = 'aa'), (SELECT data FROM journal WHERE stream = 'hosting_fee')", [], |r| Ok((r.get(0)?, r.get(1)?)))?)).await.unwrap();
        assert_eq!(rents, 500);
        assert!(detail.contains("\"ai_zen\":2") && detail.contains("\"hosting_zen\":3"), "{detail}");
        assert!(r.told.lock().unwrap().iter().any(|t| t.contains("5 ẑ envoyés, dont 2 ẑ pour l'IA")));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_default_price_applies_to_accounts_without_their_own() {
        let r = rig("default").await;
        set(&r, DEFAULT_SCOPE, "default_price", "2", T0).await;
        set(&r, PRICE_SCOPE, BOB, "0", T0).await;
        r.fees.run_cycles(T0).await.unwrap(); // le cycle commence
        assert_eq!(r.fees.run_cycles(T0 + 7 * DAY).await.unwrap().paid, 1, "Alice au prix par défaut, Bob gratuit");
        assert_eq!(r.node.sent.lock().unwrap()[0].1, 20);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn an_empty_wallet_goes_grace_then_suspended_nothing_is_cut_and_it_is_restored_when_paid() {
        let r = rig("poor").await;
        set(&r, PRICE_SCOPE, ALICE, "5", T0).await;
        *r.node.total.lock().unwrap() = 100 + 10; // 1 ẑ disponible
        r.fees.run_cycles(T0).await.unwrap(); // le cycle commence
        let week1 = r.fees.run_cycles(T0 + 7 * DAY).await.unwrap();
        assert_eq!((week1.paid, week1.grace), (0, 1));
        assert_eq!(status(&r, ALICE).await.as_deref(), Some("grace_period"));
        assert_eq!(r.fees.run_cycles(T0 + 10 * DAY).await.unwrap(), Report::default(), "toujours en grâce : rien de plus, pas de répétition du message");
        let week2 = r.fees.run_cycles(T0 + 14 * DAY).await.unwrap();
        assert_eq!(week2.suspended, 1);
        assert_eq!(status(&r, ALICE).await.as_deref(), Some("suspended"));
        assert_eq!(r.told.lock().unwrap().iter().filter(|t| t.contains("période de grâce")).count(), 1);
        assert!(r.node.sent.lock().unwrap().is_empty());
        // Le portefeuille est rechargé : le prochain passage prélève et rétablit.
        *r.node.total.lock().unwrap() = 100 + 2_000;
        assert_eq!(r.fees.run_cycles(T0 + 20 * DAY).await.unwrap().paid, 1);
        assert_eq!(status(&r, ALICE).await.as_deref(), Some("active_rental"));
        assert!(r.told.lock().unwrap().iter().any(|t| t.contains("rétabli")));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_price_set_back_to_zero_restores_a_suspended_account() {
        let r = rig("zero").await;
        set(&r, PRICE_SCOPE, ALICE, "5", T0).await;
        *r.node.total.lock().unwrap() = 100;
        for d in [0, 7, 14] {
            r.fees.run_cycles(T0 + d * DAY).await.unwrap();
        }
        assert_eq!(status(&r, ALICE).await.as_deref(), Some("suspended"));
        set(&r, PRICE_SCOPE, ALICE, "0", T0 + 15 * DAY).await;
        assert_eq!(r.fees.run_cycles(T0 + 15 * DAY).await.unwrap().restored, 1);
        assert_eq!(status(&r, ALICE).await.as_deref(), Some("active_rental"));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn an_unknown_outcome_is_never_replayed_and_an_unreachable_node_is_retried() {
        let r = rig("unknown").await;
        set(&r, PRICE_SCOPE, ALICE, "3", T0).await;
        r.fees.run_cycles(T0).await.unwrap();
        *r.node.fail.lock().unwrap() = Some(ChainError::Connection("coupé".into()));
        assert_eq!(r.fees.run_cycles(T0 + 7 * DAY).await.unwrap().retry, 1);
        *r.node.fail.lock().unwrap() = Some(ChainError::UnknownOutcome("délai".into()));
        assert_eq!(r.fees.run_cycles(T0 + 7 * DAY + 3_600).await.unwrap().unknown, 1);
        *r.node.fail.lock().unwrap() = None;
        let again = r.fees.run_cycles(T0 + 8 * DAY).await.unwrap();
        assert_eq!((again.paid, again.unknown), (0, 0), "jamais rejoué : le Capitaine vérifie le solde");
        assert!(r.node.sent.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_captain_and_cooperative_members_are_never_billed() {
        let r = rig("cap").await;
        set(&r, PRICE_SCOPE, "cc", "9", T0).await;
        r.db.writer().execute("UPDATE identities SET contract = 'cooperative_member' WHERE hex = 'bb'", vec![]).await.unwrap();
        set(&r, PRICE_SCOPE, BOB, "4", T0).await;
        assert_eq!(r.fees.run_cycles(T0 + 8 * DAY).await.unwrap().paid, 0);
        assert!(r.node.sent.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    fn with_planes(r: Rig, plane: &str, origin: bool, siblings: Vec<crate::person_keys::Sibling>) -> Rig {
        Rig { fees: r.fees.with_planes(plane.to_owned(), origin, siblings), dir: r.dir, db: r.db, node: r.node, told: r.told, tech: r.tech }
    }

    fn sibling(r: &Rig, name: &str, origin: bool) -> crate::person_keys::Sibling {
        crate::person_keys::Sibling { name: name.into(), db: r.dir.join("u.db"), game: None, origin }
    }

    /// Deux UPlanet sur la station. Alice (ORIGIN) confie sa facture à son compte Ẑen (autre clé, même email) : ORIGIN ne la
    /// prélève plus, le plan Ẑen la prélève sur SON portefeuille et la compte dans SES loyers, au rythme d'ORIGIN. Une base
    /// ORIGIN qui confierait la facture de Bob au compte d'Alice n'obtient rien. Lien retiré : ORIGIN reprend à son rythme,
    /// sans facturer deux fois la même période.
    #[tokio::test]
    async fn a_bill_entrusted_to_the_same_person_in_a_zen_plane_is_charged_there_never_twice() {
        let (o, z) = (rig("payer-origin").await, rig("payer-zen").await);
        let alice_zen = "a1".repeat(32);
        let wallet = Ed25519Signer::from_seed([0x11; 32]).account().ss58();
        z.db.writer().execute("DELETE FROM identities WHERE hex = 'aa'", vec![]).await.unwrap();
        z.db.writer().execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted, contract) VALUES (?1, 'multipass', 'alice@example.org', ?2, 1, 'active_rental')", vec![alice_zen.clone().into(), wallet.into()]).await.unwrap();
        let (so, sz) = (sibling(&o, "origin", true), sibling(&z, "zen1", false));
        let (o, z) = (with_planes(o, "origin", true, vec![sz]), with_planes(z, "zen1", false, vec![so]));

        set(&o, PRICE_SCOPE, ALICE, "3", T0).await;
        set(&o, PRICE_SCOPE, BOB, "0", T0).await;
        o.fees.run_cycles(T0).await.unwrap(); // le cycle ORIGIN d'Alice commence
        set(&o, crate::hosting_payer::SCOPE, ALICE, &crate::hosting_payer::encode("zen1", &alice_zen), T0 + 2 * DAY).await;
        z.fees.run_cycles(T0 + 2 * DAY).await.unwrap(); // le plan Ẑen reprend la facture : rien sur l'instant
        assert_eq!(o.fees.run_cycles(T0 + 7 * DAY).await.unwrap().paid, 0, "ORIGIN ne prélève plus Alice");
        assert_eq!(z.fees.run_cycles(T0 + 8 * DAY).await.unwrap().paid, 0, "le choix du payeur ne débite pas sur l'instant");
        assert_eq!(z.fees.run_cycles(T0 + 9 * DAY).await.unwrap().paid, 1);
        assert!(o.node.sent.lock().unwrap().is_empty());
        assert_eq!(z.node.sent.lock().unwrap()[0].1, 30, "3 ẑ prélevés sur le portefeuille Ẑen d'Alice");
        let (rents, detail): (i64, String) = z.db.readers().read(|c| Ok(c.query_row("SELECT (SELECT SUM(amount_cents) FROM rents), (SELECT data FROM journal WHERE stream = 'hosting_fee')", [], |r| Ok((r.get(0)?, r.get(1)?)))?)).await.unwrap();
        assert_eq!(rents, 300, "loyer compté dans la clôture du plan Ẑen");
        assert!(detail.contains("\"plane\":\"origin\"") && detail.contains("\"owner\":\"aa\""), "{detail}");
        assert!(z.told.lock().unwrap().iter().any(|t| t.contains("dont 3 ẑ pour votre espace origin")));

        // Une base ORIGIN altérée confie la facture de Bob au compte d'Alice : refusé, ce n'est pas la même personne.
        set(&o, PRICE_SCOPE, BOB, "4", T0 + 10 * DAY).await;
        set(&o, crate::hosting_payer::SCOPE, BOB, &crate::hosting_payer::encode("zen1", &alice_zen), T0 + 10 * DAY).await;
        assert_eq!(z.fees.run_cycles(T0 + 16 * DAY).await.unwrap().paid, 1);
        assert_eq!(z.node.sent.lock().unwrap()[1].1, 30, "Bob n'est pas facturé à Alice");
        o.db.writer().execute("DELETE FROM kv WHERE scope = ?1 AND key = 'bb'", vec![crate::hosting_payer::SCOPE.to_owned().into()]).await.unwrap();

        // ORIGIN suit la cadence du payeur, puis reprend après le retrait du lien, une période après le dernier prélèvement Ẑen.
        o.fees.run_cycles(T0 + 16 * DAY + 3_600).await.unwrap();
        o.db.writer().execute("DELETE FROM kv WHERE scope = ?1 AND key = 'aa'", vec![crate::hosting_payer::SCOPE.to_owned().into()]).await.unwrap();
        for d in [17, 22] {
            assert_eq!(o.fees.run_cycles(T0 + d * DAY).await.unwrap().paid, 0, "jour {d} : période déjà réglée par le plan Ẑen");
        }
        assert_eq!(o.fees.run_cycles(T0 + 23 * DAY).await.unwrap().paid, 1, "ORIGIN reprend à son rythme");
        assert_eq!(z.fees.run_cycles(T0 + 23 * DAY).await.unwrap().paid, 0, "le plan Ẑen ne facture plus Alice");
        assert_eq!(status(&o, ALICE).await.as_deref(), Some("active_rental"));
        let _ = std::fs::remove_dir_all(&o.dir);
        let _ = std::fs::remove_dir_all(&z.dir);
    }

    /// Station rallumée après la restauration d'Alice ailleurs (3.13.2) : ORIGIN l'a laissée partir (`moved`, plus hébergée),
    /// la couche Ẑen de la même station cesse aussi d'héberger son compte dérivé et ne le facture plus. Bob, resté, l'est.
    #[tokio::test]
    async fn a_zen_layer_stops_billing_an_account_whose_origin_multipass_moved_away() {
        let (o, z) = (rig("moved-origin").await, rig("moved-zen").await);
        let home = "12D3KooWNouvelle:ab".to_owned();
        let so = sibling(&o, "origin", true);
        let z = with_planes(z, "zen1", false, vec![so]);
        set(&z, PRICE_SCOPE, ALICE, "3", T0).await;
        set(&z, PRICE_SCOPE, BOB, "2", T0).await;
        z.fees.run_cycles(T0).await.unwrap();
        // Pas de départ : rien ne change.
        assert_eq!(z.fees.run_cycles(T0 + DAY).await.unwrap().paid, 0);
        o.db.writer().execute("UPDATE identities SET hosted = 0, home_station = ?1 WHERE hex = ?2", vec![home.clone().into(), ALICE.to_owned().into()]).await.unwrap();
        set(&o, "moved", ALICE, &home, T0 + 2 * DAY).await;
        assert_eq!(z.fees.run_cycles(T0 + 8 * DAY).await.unwrap().paid, 1, "Bob seul");
        assert!(z.node.sent.lock().unwrap().iter().all(|s| s.2.ends_with(":bb")), "Alice n'est plus prélevée ici");
        let (hosted, moved): (i64, String) = z.db.readers().read(|c| Ok(c.query_row("SELECT (SELECT hosted FROM identities WHERE hex = 'aa'), (SELECT value FROM kv WHERE scope = 'moved' AND key = 'aa')", [], |r| Ok((r.get(0)?, r.get(1)?)))?)).await.unwrap();
        assert_eq!((hosted, moved), (0, home));
        let _ = std::fs::remove_dir_all(&o.dir);
        let _ = std::fs::remove_dir_all(&z.dir);
    }

    /// ORIGIN ne règle jamais la facture d'un autre plan, et un payeur dans un plan que la station ne sert plus ne vaut rien.
    #[tokio::test]
    async fn origin_never_pays_and_a_vanished_payer_plane_brings_the_bill_back() {
        let (o, z) = (rig("payer-o2").await, rig("payer-z2").await);
        let (so, sz) = (sibling(&o, "origin", true), sibling(&z, "zen1", false));
        // Le plan Ẑen confie (à tort) la facture de Bob à ORIGIN : ORIGIN ne la reprend pas, le plan Ẑen la garde.
        set(&z, PRICE_SCOPE, BOB, "2", T0).await;
        set(&z, crate::hosting_payer::SCOPE, BOB, &crate::hosting_payer::encode("origin", &"bb".repeat(32)), T0).await;
        let (o, z) = (with_planes(o, "origin", true, vec![sz]), with_planes(z, "zen1", false, vec![so]));
        z.fees.run_cycles(T0).await.unwrap();
        assert_eq!(z.fees.run_cycles(T0 + 7 * DAY).await.unwrap().paid, 1, "un payeur ORIGIN n'est pas un payeur");
        assert!(o.fees.run_cycles(T0 + 7 * DAY).await.unwrap().is_empty());
        // Côté ORIGIN, un payeur dans un plan inconnu de la station : la facture reste ici.
        set(&o, PRICE_SCOPE, ALICE, "1", T0).await;
        set(&o, crate::hosting_payer::SCOPE, ALICE, &crate::hosting_payer::encode("zen9", &"a1".repeat(32)), T0).await;
        o.fees.run_cycles(T0 + 7 * DAY).await.unwrap();
        assert_eq!(o.fees.run_cycles(T0 + 14 * DAY).await.unwrap().paid, 1);
        let _ = std::fs::remove_dir_all(&o.dir);
        let _ = std::fs::remove_dir_all(&z.dir);
    }
}
