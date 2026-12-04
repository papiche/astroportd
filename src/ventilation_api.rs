//! Interface de la ventilation et des niveaux (`docs/design/VENTILATION.md` §10) : lit et écrit les règles du membre et du
//! Capitaine, fixe les niveaux ARMATEUR / CAPITAINE, déclenche la ventilation à la main. Les montants de l'API sont en
//! **centimes de Ẑ** (100 = 1 Ẑ) ; le moteur compte en centimes de Ğ1 (1 Ğ1 = [`ZEN_PER_G1`] Ẑ).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use astro_crypto::KeySource;
use astro_db::Db;
use astro_duniter::{Account, Chain, Ed25519Signer};
use astro_nostr_proto::is_hex64;
use astro_ui::ApiError;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use crate::coop_wallets::Wallets;
use crate::levels::{self, Leg as LevelLeg, Levels};
use crate::register::PublishFn;
use crate::station::ZEN_PER_G1;
use crate::ventilation::{self, IslandSlot, Leg, MAX_LEGS, MAX_TOTAL_BPS, Rule, Scope, Ventilation};

/// Intervalle entre deux vidages des parts en attente.
const FLUSH_EVERY: std::time::Duration = std::time::Duration::from_secs(30 * 60);

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// Nom affiché d'un compte (clé Nostr).
pub type NameFn = Arc<dyn Fn(String) -> Boxed<String> + Send + Sync>;
/// Primale d'un portefeuille (adresse ss58) : `None` si inconnue ; erreur si les indexeurs ne répondent pas.
pub type PrimalFn = Arc<dyn Fn(String) -> Boxed<Result<Option<String>, String>> + Send + Sync>;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn zen(g1_cents: u64) -> u64 {
    g1_cents.saturating_mul(ZEN_PER_G1)
}

fn bad(m: &str) -> ApiError {
    ApiError::bad_request(m.to_owned())
}

fn internal(context: &str, e: impl std::fmt::Display) -> ApiError {
    eprintln!("interface : ventilation : {context} : {e}");
    ApiError::internal("ventilation momentanément illisible")
}

/// Service de l'interface de la ventilation.
pub struct VentilationApi<C: Chain> {
    db: Arc<Db>,
    chain: Arc<C>,
    keys: Arc<dyn KeySource>,
    wallets: Arc<Wallets>,
    engine: Arc<Ventilation<C>>,
    accounts_dir: PathBuf,
    publish: Option<PublishFn>,
    names: NameFn,
    primal: Option<PrimalFn>,
    weekly_costs: u64,
    plane: Option<String>,
    island: IslandSlot,
}

/// Compte du demandeur : clé Nostr, email et portefeuille Ğ1.
struct Holder {
    email: String,
    wallet: Account,
}

impl<C: Chain + 'static> VentilationApi<C> {
    /// `accounts_dir` : dossier des comptes (clé Ğ1 du MULTIPASS) ; `engine` : le moteur de la station.
    #[allow(clippy::too_many_arguments)]
    pub fn new(db: Arc<Db>, chain: Arc<C>, keys: Arc<dyn KeySource>, wallets: Arc<Wallets>, engine: Arc<Ventilation<C>>, accounts_dir: PathBuf, names: NameFn, weekly_costs: u64, island: IslandSlot) -> Self {
        Self { db, chain, keys, wallets, engine, accounts_dir, publish: None, names, primal: None, weekly_costs, plane: None, island }
    }

    /// Publie les règles signées vers les relais.
    #[must_use]
    pub fn with_publisher(mut self, publish: PublishFn) -> Self {
        self.publish = Some(publish);
        self
    }

    /// Vérification de primale des destinataires hors station (indexeurs).
    #[must_use]
    pub fn with_primal(mut self, primal: PrimalFn) -> Self {
        self.primal = Some(primal);
        self
    }

    /// Nom de cette UPlanet, montré avec les niveaux.
    #[must_use]
    pub fn with_plane(mut self, plane: String) -> Self {
        self.plane = Some(plane);
        self
    }

    /// Une opération de l'interface au nom de `who` (clé Nostr). Les opérations `hosting_*` et `levels_*` sont réservées au Capitaine :
    /// les routes le contrôlent, et `who` doit être le Capitaine de cette station.
    pub async fn handle(&self, op: &str, who: &str, body: &Value) -> Result<Value, ApiError> {
        match op {
            "get" => self.view(who, Scope::Member).await,
            "set" => self.set(who, Scope::Member, body).await,
            "trigger" => self.trigger(who, Scope::Member, body).await,
            "people" => self.people(who).await,
            "hosting_get" => self.view(who, Scope::Hosting).await,
            "hosting_set" => self.set(who, Scope::Hosting, body).await,
            "hosting_trigger" => self.trigger(who, Scope::Hosting, body).await,
            "hosting_price_get" => self.price_view().await,
            "hosting_price_set" => self.price_set(who, body).await,
            "levels_get" => self.levels_view().await,
            "levels_set" => self.levels_set(body).await,
            _ => Err(ApiError::not_found("opération inconnue")),
        }
    }

    // ───────────────────────── lectures communes ─────────────────────────

    async fn holder(&self, hex: &str) -> Result<Holder, ApiError> {
        let h = hex.to_owned();
        let row: Option<(String, Option<String>)> = self
            .db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT email, g1pub_nostr FROM identities WHERE hex = ?1 AND hosted = 1 AND role IN ('multipass', 'captain') AND email IS NOT NULL", [h], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
            .await
            .map_err(|e| internal("compte", e))?;
        let (email, wallet) = row.ok_or_else(|| ApiError::forbidden("compte non hébergé sur cette station"))?;
        let wallet = wallet.and_then(|w| Account::from_str(&w).ok()).ok_or_else(|| bad("portefeuille Ğ1 du compte inconnu"))?;
        Ok(Holder { email, wallet })
    }

    fn member_signer(&self, h: &Holder) -> Result<Ed25519Signer, ApiError> {
        let text = std::fs::read_to_string(self.accounts_dir.join(&h.email).join(".secret.dunikey")).map_err(|e| internal("clé du compte", e))?;
        let key = astro_lifecycle::dunikey::Dunikey::parse(&text).map_err(|e| internal("clé du compte", e))?;
        let signer = Ed25519Signer::from_seed(*key.ed25519_seed());
        if signer.account() != h.wallet {
            return Err(internal("clé du compte", "ne correspond pas au portefeuille"));
        }
        Ok(signer)
    }

    async fn captain_hex(&self) -> Option<String> {
        self.db.readers().read(|c| Ok(c.query_row("SELECT hex FROM identities WHERE role = 'captain' AND hosted = 1 ORDER BY hex LIMIT 1", [], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten()
    }

    /// Cercle (1 ou 2) de `hex` pour `owner`, s'il y est.
    async fn circle(&self, owner: &str, hex: &str) -> Option<u8> {
        let (o, h) = (owner.to_owned(), hex.to_owned());
        self.db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT level FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level IN (1, 2)", [o, h], |r| r.get::<_, i64>(0)).optional()?))
            .await
            .ok()
            .flatten()
            .and_then(|l| u8::try_from(l).ok())
    }

    async fn wallet_of(&self, hex: &str) -> Option<String> {
        let h = hex.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT g1pub_nostr FROM identities WHERE hex = ?1 AND role IN ('multipass', 'captain') AND g1pub_nostr IS NOT NULL", [h], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten()
    }

    async fn hex_of_wallet(&self, ss58: &str) -> Option<String> {
        let s = ss58.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT hex FROM identities WHERE g1pub_nostr = ?1 AND role IN ('multipass', 'captain') ORDER BY hosted DESC LIMIT 1", [s], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten()
    }

    /// Nom et cercle affichables d'un destinataire (adresse ss58).
    async fn describe(&self, owner: &str, ss58: &str) -> (Option<String>, String, Option<&'static str>) {
        if ss58 == levels::CAPTAIN {
            return (None, "Moi".to_owned(), Some("captain"));
        }
        if crate::coop_wallets::pinned_hosting_address(&self.db).await.as_deref() == Some(ss58) {
            return (None, "Ma station".to_owned(), Some("station"));
        }
        if let Ok(coop) = self.wallets.coop().await {
            let named = [(coop.captain, "Capitaine"), (coop.impot, "Impôts"), (coop.treasury, "Trésorerie"), (coop.rnd, "Recherche et développement"), (coop.assets, "Actifs")];
            if let Ok(a) = Account::from_str(ss58) {
                if let Some((_, n)) = named.iter().find(|(w, _)| *w == a) {
                    return (None, (*n).to_owned(), Some(if a == coop.captain { "captain" } else { "coop" }));
                }
            }
        }
        match self.hex_of_wallet(ss58).await {
            Some(hex) => {
                let circle = match self.circle(owner, &hex).await {
                    Some(1) => Some("N1"),
                    Some(_) => Some("N2"),
                    None => None,
                };
                let label = (self.names)(hex.clone()).await;
                (Some(hex), label, circle)
            }
            None => (None, format!("{}…", ss58.chars().take(8).collect::<String>()), None),
        }
    }

    async fn island_open(&self, who: &str) -> bool {
        match self.island.get() {
            Some(g) => matches!(g.quote(who).await, Ok(Some(_))),
            None => false,
        }
    }

    // ───────────────────────── règles de ventilation ─────────────────────────

    async fn view(&self, who: &str, scope: Scope) -> Result<Value, ApiError> {
        let owner = self.owner_of(who, scope).await?;
        let loaded = ventilation::load(&self.db, self.keys.as_ref(), &owner, scope).await.map_err(|e| internal("règle", e))?;
        let label = match scope {
            Scope::Member => "member",
            Scope::Hosting => "hosting",
        };
        let rule = match loaded {
            Some((r, _)) if !r.legs.is_empty() => {
                let mut legs = Vec::new();
                for l in &r.legs {
                    let (hex, name, circle) = self.describe(&owner, &l.to).await;
                    legs.push(json!({ "to_hex": l.hex.clone().or(hex), "to": l.to, "label": name, "circle": circle, "bps": l.bps, "min_zen_cents": zen(l.min_g1_cents) }));
                }
                json!({ "legs": legs, "manual": r.manual, "from_at": r.from_at, "in_force": !r.manual && r.from_at <= now() && !r.legs.is_empty() })
            }
            _ => Value::Null,
        };
        let (prefix, o) = (format!("{owner}:{label}:"), owner.clone());
        let (carry, recent): (u64, Vec<Value>) = self
            .db
            .readers()
            .read(move |c| {
                let mut st = c.prepare("SELECT value FROM kv WHERE scope = 'ventilation_carry' AND key LIKE ?1")?;
                let carry = st.query_map([format!("{prefix}%")], |r| r.get::<_, String>(0))?.filter_map(Result::ok).filter_map(|v| v.parse::<u64>().ok()).sum();
                let mut st = c.prepare("SELECT at, data FROM journal WHERE stream = 'ventilation' AND json_extract(data, '$.owner') = ?1 AND json_extract(data, '$.scope') = ?2 ORDER BY id DESC LIMIT 10")?;
                let rows = st.query_map(rusqlite::params![o, label], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?.filter_map(Result::ok).collect::<Vec<_>>();
                Ok((carry, rows.into_iter().filter_map(|(at, d)| serde_json::from_str::<Value>(&d).ok().map(|v| json!({ "at": at, "to": v["to"], "zen_cents": v["zen_cents"], "promised": v["promised"] == true }))).collect()))
            })
            .await
            .map_err(|e| internal("historique", e))?;
        let mut recent_named = Vec::new();
        for r in recent {
            let (_, name, _) = self.describe(&owner, r["to"].as_str().unwrap_or_default()).await;
            recent_named.push(json!({ "at": r["at"], "label": name, "zen_cents": r["zen_cents"], "promised": r["promised"] }));
        }
        let mut out = json!({ "scope": label, "rule": rule, "carry_zen_cents": zen(carry), "island_open": self.island_open(&owner).await, "recent": recent_named, "max_bps": MAX_TOTAL_BPS, "max_legs": MAX_LEGS });
        if scope == Scope::Hosting {
            let l = levels::for_week(&self.db, now(), self.weekly_costs).await;
            out["armateur_share_bps"] = json!(match l.total() {
                0 => 0,
                t => u64::try_from(u128::from(l.armateur) * 10_000 / u128::from(t)).unwrap_or(0),
            });
        }
        Ok(out)
    }

    /// Clé Nostr de l'auteur de la règle : le membre, ou pour le compte technique le Capitaine (qui doit être `who`).
    async fn owner_of(&self, who: &str, scope: Scope) -> Result<String, ApiError> {
        self.holder(who).await?;
        if scope == Scope::Hosting && self.captain_hex().await.as_deref() != Some(who) {
            return Err(ApiError::forbidden("réservé au Capitaine de la station"));
        }
        Ok(who.to_owned())
    }

    /// Adresse d'un destinataire désigné par `{ to_hex }` ou `{ to: "station" }`, vérifié comme du cercle N¹ ∪ N² de `owner`.
    async fn resolve(&self, owner: &str, leg: &Value) -> Result<(String, Option<String>), ApiError> {
        if leg["to"].as_str() == Some("station") {
            let a = crate::coop_wallets::pinned_hosting_address(&self.db).await.ok_or_else(|| bad("le compte d'hébergement de la station n'est pas encore connu"))?;
            return Ok((a, None));
        }
        // Un compte déjà lu dans la règle sans clé Nostr (portefeuille de la coopérative, du Capitaine, compte hébergé ici) revient tel quel.
        if leg["to_hex"].is_null() {
            if let (Some(to), Ok(coop)) = (leg["to"].as_str(), self.wallets.coop().await) {
                if let Ok(a) = Account::from_str(to) {
                    if levels::is_known_destination(&self.db, &coop, &a).await {
                        return Ok((a.ss58(), None));
                    }
                }
            }
        }
        let hex = leg["to_hex"].as_str().map(str::to_ascii_lowercase).filter(|h| is_hex64(h)).ok_or_else(|| bad("destinataire illisible"))?;
        if hex == owner {
            return Err(bad("vous ne pouvez pas vous ventiler à vous-même"));
        }
        if self.circle(owner, &hex).await.is_none() {
            return Err(bad("cette personne n'est pas dans vos cercles"));
        }
        let wallet = self.wallet_of(&hex).await.ok_or_else(|| bad("cette personne n'a pas de portefeuille connu de la station"))?;
        Ok((wallet, Some(hex)))
    }

    /// Un destinataire qui n'est ni de cette station ni de la coopérative doit être de l'UPlanet : primale du maître. Sans indexeur,
    /// on ne tranche pas ici (le moteur vérifie à chaque arrivée).
    async fn check_primal(&self, ss58: &str, strict: bool) -> Result<(), ApiError> {
        let account = Account::from_str(ss58).map_err(|_| bad("destinataire illisible"))?;
        if let Ok(coop) = self.wallets.coop().await {
            if levels::is_known_destination(&self.db, &coop, &account).await {
                return Ok(());
            }
        }
        let master = self.wallets.master().await.map_err(|e| internal("maître", e))?.account().ss58();
        let Some(primal) = &self.primal else {
            return if strict { Err(bad("vérification impossible : aucun indexeur n'est configuré sur cette station")) } else { Ok(()) };
        };
        match primal(ss58.to_owned()).await {
            Ok(Some(p)) if p == master => Ok(()),
            Ok(Some(_)) => Err(bad("ce portefeuille n'est pas de cette UPlanet")),
            Ok(None) | Err(_) if !strict => Ok(()),
            Ok(None) => Err(bad("ce portefeuille n'a pas encore reçu sa première transaction : il n'est pas vérifiable")),
            Err(e) => Err(bad(&format!("vérification impossible pour le moment ({e})"))),
        }
    }

    async fn set(&self, who: &str, scope: Scope, body: &Value) -> Result<Value, ApiError> {
        let owner = self.owner_of(who, scope).await?;
        let raw = body["legs"].as_array().ok_or_else(|| bad("legs attendues"))?;
        let manual = body["manual"].as_bool().unwrap_or(false);
        let mut legs = Vec::new();
        for l in raw {
            let bps = l["bps"].as_u64().and_then(|b| u16::try_from(b).ok()).filter(|b| (1..=10_000).contains(b)).ok_or_else(|| bad("chaque part doit être entre 0,01 % et 100 %"))?;
            let min_g1 = l["min_zen_cents"].as_u64().unwrap_or(0) / ZEN_PER_G1;
            let (to, hex) = self.resolve(&owner, l).await?;
            self.check_primal(&to, false).await?;
            legs.push(Leg { to, hex, bps, min_g1_cents: min_g1 });
        }
        let at = now();
        let rule = if legs.is_empty() { Rule::cleared(at) } else { Rule::new(legs, manual, at) };
        rule.validate().map_err(|e| bad(&e))?;
        let previous = ventilation::latest(&self.db, &owner, scope).await.map_err(|e| internal("règle", e))?.map_or(0, |(_, t)| t);
        let event = ventilation::event(self.keys.as_ref(), &owner, scope, &rule, at, previous).map_err(|e| internal("signature", e))?;
        astro_sync::ingest_event(self.db.writer(), event.clone(), "ventilation").await.map_err(|e| internal("enregistrement", e))?;
        if let Some(publish) = &self.publish {
            if let Err(e) = publish(event).await {
                eprintln!("interface : ventilation : publication vers les relais impossible ({e}) ; la règle reste ici");
            }
        }
        self.view(who, scope).await
    }

    async fn trigger(&self, who: &str, scope: Scope, body: &Value) -> Result<Value, ApiError> {
        let owner = self.owner_of(who, scope).await?;
        if body["confirm"].as_bool() != Some(true) {
            return Err(bad("confirmation attendue"));
        }
        let nonce = body["nonce"].as_str().filter(|n| (1..=64).contains(&n.len()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).ok_or_else(|| bad("identifiant du geste illisible"))?;
        let zen_cents = body["zen_cents"].as_u64().ok_or_else(|| bad("montant attendu"))?;
        let (account, signer): (Account, Arc<Ed25519Signer>) = match scope {
            Scope::Member => {
                let h = self.holder(&owner).await?;
                (h.wallet, Arc::new(self.member_signer(&h)?))
            }
            Scope::Hosting => {
                let s = self.wallets.tech().await.map_err(ApiError::unavailable)?;
                (s.account(), s)
            }
        };
        // Destinataires de la règle dont la primale est vérifiée (les autres, connus de la station, passent d'eux-mêmes).
        let mut accepted = Vec::new();
        if let Some((rule, _)) = ventilation::load(&self.db, self.keys.as_ref(), &owner, scope).await.map_err(|e| internal("règle", e))? {
            for l in &rule.legs {
                if self.check_primal(&l.to, true).await.is_ok() {
                    if let Ok(a) = Account::from_str(&l.to) {
                        accepted.push(a);
                    }
                }
            }
        }
        let promised = scope == Scope::Member && self.island_open(&owner).await;
        let sent = self.engine.trigger(scope, &owner, account, &signer, &accepted, zen_cents / ZEN_PER_G1, nonce).await.map_err(|e| match e {
            ventilation::TriggerError::NoRule => bad("aucune règle de ventilation"),
            ventilation::TriggerError::Chain => ApiError::bad_gateway("le virement n'a pas pu partir sur la chaîne : les parts restent en attente. Le Capitaine peut forcer le mode Île (Ma station › Île), puis vous réglez les parts en attente"),
        })?;
        Ok(json!({ "sent_zen_cents": zen(sent), "promised": promised && sent > 0 }))
    }

    async fn people(&self, who: &str) -> Result<Value, ApiError> {
        self.holder(who).await?;
        let w = who.to_owned();
        let rows: Vec<(String, i64)> = self
            .db
            .readers()
            .read(move |c| {
                let mut st = c.prepare(
                    "SELECT g.pubkey, g.level FROM social_graph g JOIN identities i ON i.hex = g.pubkey AND i.g1pub_nostr IS NOT NULL AND i.role IN ('multipass', 'captain') \
                     WHERE g.owner_hex = ?1 AND g.level IN (1, 2) AND g.pubkey <> ?1 ORDER BY g.level, g.pubkey LIMIT 600",
                )?;
                Ok(st.query_map([w], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?)
            })
            .await
            .map_err(|e| internal("cercles", e))?;
        let mut people = Vec::with_capacity(rows.len());
        for (hex, level) in rows {
            people.push(json!({ "hex": hex.clone(), "label": (self.names)(hex).await, "circle": if level == 1 { "N1" } else { "N2" } }));
        }
        people.sort_by(|a, b| a["circle"].as_str().cmp(&b["circle"].as_str()).then_with(|| a["label"].as_str().map(str::to_lowercase).cmp(&b["label"].as_str().map(str::to_lowercase))));
        let station = crate::coop_wallets::pinned_hosting_address(&self.db).await.is_some();
        Ok(json!({ "people": people, "station": station }))
    }

    // ───────────────────────── parts en attente ─────────────────────────

    /// Envoie les parts en attente (sous le seuil d'une jambe, destinataire sous le dépôt d'existence, chaîne coupée) des règles
    /// **automatiques** dont c'est l'heure, sans attendre un nouveau virement. Rend le nombre de propriétaires dont une part est
    /// partie. Une chaîne qui ne répond pas est passée sous silence : le passage suivant reprend (pas d'alerte à chaque tour).
    pub async fn flush_pending(&self) -> usize {
        let rows: Vec<(String, String)> = self
            .db
            .readers()
            .read(|c| {
                let mut st = c.prepare("SELECT key, value FROM kv WHERE scope = 'ventilation_carry'")?;
                Ok(st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.filter_map(Result::ok).collect())
            })
            .await
            .unwrap_or_default();
        let mut owners: Vec<(String, Scope)> = Vec::new();
        for (key, value) in rows {
            if value.parse::<u64>().unwrap_or(0) == 0 {
                continue;
            }
            let mut parts = key.splitn(3, ':');
            let (Some(hex), Some(scope)) = (parts.next(), parts.next()) else { continue };
            let scope = if scope == "hosting" { Scope::Hosting } else { Scope::Member };
            if !owners.iter().any(|(h, s)| h == hex && *s == scope) {
                owners.push((hex.to_owned(), scope));
            }
        }
        let (at, mut flushed) = (now(), 0);
        for (owner, scope) in owners {
            let Ok(Some((rule, _))) = ventilation::load(&self.db, self.keys.as_ref(), &owner, scope).await else { continue };
            if rule.manual || rule.from_at > at || rule.legs.is_empty() {
                continue; // une règle manuelle ne part que sur geste ; une règle effacée n'envoie plus rien
            }
            let resolved: Result<(Account, Arc<Ed25519Signer>), ApiError> = match scope {
                Scope::Member => match self.holder(&owner).await {
                    Ok(h) => self.member_signer(&h).map(|s| (h.wallet, Arc::new(s))),
                    Err(e) => Err(e),
                },
                Scope::Hosting => self.wallets.tech().await.map(|s| (s.account(), s)).map_err(ApiError::unavailable),
            };
            let Ok((account, signer)) = resolved else { continue };
            if self.chain.balance(&account).await.is_err() {
                continue; // chaîne injoignable : au prochain passage, sans bruit
            }
            let mut accepted = Vec::new();
            for l in &rule.legs {
                if self.check_primal(&l.to, true).await.is_ok() {
                    if let Ok(a) = Account::from_str(&l.to) {
                        accepted.push(a);
                    }
                }
            }
            let nonce = format!("auto{}", at / FLUSH_EVERY.as_secs());
            if matches!(self.engine.trigger(scope, &owner, account, &signer, &accepted, 0, &nonce).await, Ok(n) if n > 0) {
                flushed += 1;
            }
        }
        flushed
    }

    /// Boucle de fond : un passage peu après le démarrage, puis toutes les 30 minutes.
    pub async fn run(self: Arc<Self>, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut wait = std::time::Duration::from_secs(120);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            wait = FLUSH_EVERY;
            let n = self.flush_pending().await;
            if n > 0 {
                println!("Ventilation : les parts en attente de {n} compte(s) sont parties");
            }
        }
    }

    // ───────────────────────── prix des loyers de ce plan ─────────────────────────

    /// Prix hebdomadaire par défaut des MULTIPASS hébergés dans ce plan (dans sa monnaie), et à partir de quand il est facturé.
    async fn price_view(&self) -> Result<Value, ApiError> {
        let (price, members, own): (Option<(u64, u64)>, i64, i64) = self
            .db
            .readers()
            .read(|c| {
                let price = c
                    .query_row("SELECT value, updated_at FROM kv WHERE scope = ?1 AND key = 'default_price'", [crate::hosting_fee::DEFAULT_SCOPE], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .optional()?
                    .and_then(|(v, at)| Some((v.trim().parse::<u64>().ok()?, u64::try_from(at).unwrap_or(0))));
                let members = c.query_row("SELECT count(*) FROM identities WHERE hosted = 1 AND role = 'multipass'", [], |r| r.get::<_, i64>(0))?;
                let own = c.query_row("SELECT count(*) FROM kv k JOIN identities i ON i.hex = k.key AND i.hosted = 1 AND i.role = 'multipass' WHERE k.scope = ?1", [crate::hosting_fee::PRICE_SCOPE], |r| r.get::<_, i64>(0))?;
                Ok((price, members, own))
            })
            .await
            .map_err(|e| internal("prix", e))?;
        let billing_from = price.map(|(_, at)| at + 7 * 86_400).filter(|from| *from > now());
        Ok(json!({
            "plane": self.plane,
            "price_zen_cents": price.map_or(0, |(p, _)| p.saturating_mul(100)),
            "set": price.is_some(),
            "since": price.map(|(_, at)| at),
            "billing_from": billing_from,
            "max_zen_cents": crate::hosting_fee::MAX_WEEKLY_ZEN * 100,
            "hosted_members": members,
            "members_with_own_price": own,
        }))
    }

    /// Fixe le prix par défaut en Ẑ **entiers** (`0` : gratuit). Un prix fixé aujourd'hui n'est facturé qu'une semaine plus tard.
    async fn price_set(&self, who: &str, body: &Value) -> Result<Value, ApiError> {
        self.owner_of(who, Scope::Hosting).await?;
        let cents = body["price_zen_cents"].as_u64().ok_or_else(|| bad("prix attendu"))?;
        if cents % 100 != 0 {
            return Err(bad("le prix se règle en Ẑ entiers"));
        }
        let zen = cents / 100;
        if zen > crate::hosting_fee::MAX_WEEKLY_ZEN {
            return Err(bad(&format!("prix hebdomadaire au plus {} Ẑ", crate::hosting_fee::MAX_WEEKLY_ZEN)));
        }
        self.db
            .writer()
            .execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, 'default_price', ?2, ?3)", vec![crate::hosting_fee::DEFAULT_SCOPE.to_owned().into(), zen.to_string().into(), i64::try_from(now()).unwrap_or(0).into()])
            .await
            .map_err(|e| internal("prix", e))?;
        self.price_view().await
    }

    // ───────────────────────── niveaux ─────────────────────────

    async fn levels_json(&self, owner: &str, l: &Levels) -> Value {
        let mut legs = Vec::new();
        for leg in &l.captain {
            let (hex, label, _) = self.describe(owner, &leg.to).await;
            legs.push(json!({ "to": leg.to, "to_hex": hex, "label": label, "zen_cents": leg.zen_cents }));
        }
        json!({ "armateur_zen_cents": l.armateur, "legs": legs, "total_zen_cents": l.total() })
    }

    async fn levels_view(&self) -> Result<Value, ApiError> {
        let owner = self.captain_hex().await.ok_or_else(|| ApiError::unavailable("Capitaine introuvable"))?;
        let at = now();
        let current = levels::for_week(&self.db, at, self.weekly_costs).await;
        let pending = match levels::pending(&self.db, at).await {
            Some((since, l)) => json!({ "since": since, "levels": self.levels_json(&owner, &l).await }),
            None => Value::Null,
        };
        let address = crate::coop_wallets::pinned_hosting_address(&self.db).await;
        let balance = match address.as_deref().and_then(|a| Account::from_str(a).ok()) {
            Some(a) => self.chain.balance(&a).await.ok().map(|b| zen(b.total.0)),
            None => None,
        };
        Ok(json!({
            "levels": self.levels_json(&owner, &current).await,
            "pending": pending,
            "standard": self.levels_json(&owner, &Levels::standard(self.weekly_costs)).await,
            "plane": self.plane,
            "wallet": { "address": address, "zen_cents": balance },
        }))
    }

    async fn levels_set(&self, body: &Value) -> Result<Value, ApiError> {
        let owner = self.captain_hex().await.ok_or_else(|| ApiError::unavailable("Capitaine introuvable"))?;
        let armateur = body["armateur_zen_cents"].as_u64().ok_or_else(|| bad("niveau Armateur attendu"))?;
        let raw = body["legs"].as_array().ok_or_else(|| bad("legs attendues"))?;
        let mut legs = Vec::new();
        let mut verified = Vec::new();
        for l in raw {
            let zen_cents = l["zen_cents"].as_u64().filter(|z| *z > 0).ok_or_else(|| bad("chaque jambe doit verser plus de 0 Ẑ"))?;
            if l["to"].as_str() == Some(levels::CAPTAIN) {
                legs.push(LevelLeg { to: levels::CAPTAIN.to_owned(), zen_cents });
                continue;
            }
            let (to, _) = self.resolve(&owner, l).await?;
            self.check_primal(&to, true).await?;
            if let Ok(a) = Account::from_str(&to) {
                verified.push(a);
            }
            legs.push(LevelLeg { to, zen_cents });
        }
        let new = Levels { armateur, captain: legs };
        levels::save_with(&self.db, &self.wallets, new, now(), self.weekly_costs, &verified).await.map_err(|e| bad(&e))?;
        self.levels_view().await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astro_core::ActivityBus;
    use astro_crypto::StaticKeySource;
    use astro_nostr_proto::pubkey_of;

    use super::*;
    use crate::coop_wallets::Coop;
    use crate::hosting_fee::tests::Node;

    const ME: [u8; 32] = [0xA1; 32];
    const FRIEND: [u8; 32] = [0xB2; 32];
    const STRANGER: [u8; 32] = [0xC3; 32];
    const MASTER: [u8; 32] = [0x01; 32];
    const SEED: [u8; 32] = [0x61; 32];

    struct Rig {
        dir: PathBuf,
        db: Arc<Db>,
        node: Arc<Node>,
        api: VentilationApi<Node>,
        me: String,
        friend: String,
        stranger: String,
    }

    fn friend_wallet() -> Account {
        Account([0x77; 32])
    }

    async fn rig(tag: &str, with_primal: bool) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-ventapi-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("accounts/me@exemple.org")).unwrap();
        std::fs::write(dir.join("accounts/me@exemple.org/.secret.dunikey"), astro_lifecycle::dunikey::render(&SEED)).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let (me, friend, stranger) = (pubkey_of(&ME).unwrap(), pubkey_of(&FRIEND).unwrap(), pubkey_of(&STRANGER).unwrap());
        let wallet = Ed25519Signer::from_seed(SEED).account().ss58();
        let w = db.writer();
        w.execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted) VALUES (?1, 'captain', 'me@exemple.org', ?2, 1)", vec![me.clone().into(), wallet.into()]).await.unwrap();
        w.execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted) VALUES (?1, 'multipass', 'ami@ailleurs.org', ?2, 0)", vec![friend.clone().into(), friend_wallet().ss58().into()]).await.unwrap();
        w.execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted) VALUES (?1, 'multipass', 'inconnu@ailleurs.org', ?2, 0)", vec![stranger.clone().into(), Account([0x78; 32]).ss58().into()]).await.unwrap();
        w.execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 0)", vec![me.clone().into(), friend.clone().into()]).await.unwrap();
        let node = Arc::new(Node { total: Mutex::new(100 + 50_000), sent: Mutex::new(Vec::new()), fail: Mutex::new(None) });
        let keys: Arc<dyn KeySource> = Arc::new(StaticKeySource::new().with(ME).with(FRIEND));
        let coop = Coop { node: Account([1; 32]), captain: Account([2; 32]), impot: Account([3; 32]), treasury: Account([4; 32]), rnd: Account([5; 32]), assets: Account([6; 32]) };
        let wallets = Arc::new(Wallets::fixed(db.clone(), Ed25519Signer::from_seed([0x44; 32]), coop).with_master(Ed25519Signer::from_seed(MASTER)));
        let master = Ed25519Signer::from_seed(MASTER).account().ss58();
        let slot = IslandSlot::default();
        let engine = Arc::new(Ventilation::new(db.clone(), node.clone(), keys.clone(), wallets.clone(), master.clone(), 4_200, ActivityBus::new()).with_island_slot(slot.clone()));
        let names: NameFn = Arc::new(|hex: String| Box::pin(async move { format!("Nom {}", &hex[..4]) }));
        let mut api = VentilationApi::new(db.clone(), node.clone(), keys, wallets, engine, dir.join("accounts"), names, 4_200, slot).with_plane("origin".into());
        if with_primal {
            api = api.with_primal(Arc::new(move |_| {
                let m = master.clone();
                Box::pin(async move { Ok(Some(m)) })
            }));
        }
        Rig { dir, db, node, api, me, friend, stranger }
    }

    fn msg(e: &ApiError) -> String {
        format!("{e:?}")
    }

    #[tokio::test]
    async fn the_circles_list_only_people_whose_wallet_is_known_and_the_station_is_an_option() {
        let r = rig("people", false).await;
        r.db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 2, 0)", vec![r.me.clone().into(), r.stranger.clone().into()]).await.unwrap();
        let ghost = "dd".repeat(32);
        r.db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 0)", vec![r.me.clone().into(), ghost.into()]).await.unwrap();
        let v = r.api.handle("people", &r.me, &Value::Null).await.unwrap();
        let circles: Vec<(&str, &str)> = v["people"].as_array().unwrap().iter().map(|p| (p["circle"].as_str().unwrap(), p["hex"].as_str().unwrap())).collect();
        assert_eq!(circles, vec![("N1", r.friend.as_str()), ("N2", r.stranger.as_str())], "N¹ puis N², sans la personne dont le portefeuille est inconnu");
        assert_eq!(v["station"], json!(false), "le compte technique n'est pas encore connu");
        r.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('hosting_wallet', 'address', ?1, 0)", vec![Account([0x99; 32]).ss58().into()]).await.unwrap();
        assert_eq!(r.api.handle("people", &r.me, &Value::Null).await.unwrap()["station"], json!(true));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_rule_is_signed_stored_read_back_cleared_and_never_goes_beyond_the_circles_or_a_hundred_percent() {
        let r = rig("rule", false).await;
        assert!(r.api.handle("get", &r.me, &Value::Null).await.unwrap()["rule"].is_null());
        let body = json!({ "legs": [{ "to_hex": r.friend, "bps": 10_000, "min_zen_cents": 500 }] });
        let v = r.api.handle("set", &r.me, &body).await.unwrap();
        let rule = &v["rule"];
        assert_eq!((rule["legs"][0]["bps"].as_u64(), rule["legs"][0]["min_zen_cents"].as_u64(), rule["legs"][0]["circle"].as_str()), (Some(10_000), Some(500), Some("N1")), "100 % : tout peut être ventilé");
        assert_eq!(rule["legs"][0]["label"].as_str(), Some(format!("Nom {}", &r.friend[..4]).as_str()));
        assert_eq!(rule["in_force"], json!(false), "elle ne s'applique qu'une semaine plus tard");
        assert!(rule["from_at"].as_u64().unwrap() > now() + 6 * 86_400);
        // Hors de ses cercles, trop de pourcent, aucune part : refusé.
        let e = r.api.handle("set", &r.me, &json!({ "legs": [{ "to_hex": "ee".repeat(32), "bps": 100 }] })).await.unwrap_err();
        assert!(msg(&e).contains("cercles"), "{e:?}");
        let e = r.api.handle("set", &r.me, &json!({ "legs": [{ "to_hex": r.friend, "bps": 10_001 }] })).await.unwrap_err();
        assert!(msg(&e).contains("100 %"), "{e:?}");
        assert!(r.api.handle("set", &r.me, &json!({ "legs": [{ "to_hex": r.friend, "bps": 0 }] })).await.is_err());
        assert!(r.api.handle("set", &r.me, &json!({ "legs": [{ "to_hex": r.me, "bps": 100 }] })).await.is_err(), "pas à soi-même");
        // Une règle vide efface.
        let cleared = r.api.handle("set", &r.me, &json!({ "legs": [] })).await.unwrap();
        assert!(cleared["rule"].is_null());
        // La règle du compte technique est celle du Capitaine : un autre compte n'y touche pas.
        let other = r.api.handle("hosting_get", &r.friend, &Value::Null).await.unwrap_err();
        assert!(msg(&other).to_lowercase().contains("hébergé") || msg(&other).to_lowercase().contains("capitaine"), "{other:?}");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_manual_trigger_needs_a_confirmation_and_splits_the_chosen_amount_once() {
        let r = rig("trigger", true).await;
        r.api.handle("set", &r.me, &json!({ "legs": [{ "to_hex": r.friend, "bps": 5_000 }], "manual": true })).await.unwrap();
        let go = |nonce: &str, confirm: bool, zen: u64| json!({ "zen_cents": zen, "nonce": nonce, "confirm": confirm });
        assert!(r.api.handle("trigger", &r.me, &go("n1", false, 2_000)).await.is_err(), "sans confirmation");
        assert!(r.api.handle("trigger", &r.me, &go("mauvais nonce !", true, 2_000)).await.is_err());
        let v = r.api.handle("trigger", &r.me, &go("n1", true, 2_000)).await.unwrap();
        assert_eq!(v["sent_zen_cents"], json!(1_000), "la moitié de 20 Ẑ");
        let sent = r.node.sent.lock().unwrap().clone();
        assert_eq!((sent[0].0, sent[0].1), (friend_wallet(), 100), "10 Ẑ = 1 Ğ1 = 100 centimes");
        assert_eq!(r.api.handle("trigger", &r.me, &go("n1", true, 2_000)).await.unwrap()["sent_zen_cents"], json!(0), "un double clic ne paie pas deux fois");
        let recent = &r.api.handle("get", &r.me, &Value::Null).await.unwrap()["recent"];
        assert_eq!(recent[0]["zen_cents"], json!(1_000));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_levels_are_set_by_the_captain_for_next_week_and_a_friend_must_be_verified() {
        let r = rig("levels", true).await;
        let v = r.api.handle("levels_get", &r.me, &Value::Null).await.unwrap();
        assert_eq!((v["levels"]["armateur_zen_cents"].as_u64(), v["levels"]["total_zen_cents"].as_u64(), v["plane"].as_str()), (Some(1_400), Some(4_200), Some("origin")), "niveaux standard : 1×PAF et 2×PAF");
        assert!(v["pending"].is_null());
        let body = json!({ "armateur_zen_cents": 600, "legs": [{ "to": "captain", "zen_cents": 1_000 }, { "to_hex": r.friend, "zen_cents": 500 }] });
        let v = r.api.handle("levels_set", &r.me, &body).await.unwrap();
        assert_eq!(v["pending"]["levels"]["total_zen_cents"], json!(2_100));
        assert_eq!(v["levels"]["total_zen_cents"], json!(4_200), "les anciens niveaux restent en vigueur cette semaine");
        assert_eq!(v["pending"]["levels"]["legs"][1]["label"].as_str(), Some(format!("Nom {}", &r.friend[..4]).as_str()));
        // Sans indexeur, un proche ne peut pas être vérifié : refusé.
        let r2 = rig("levels-noprimal", false).await;
        let e = r2.api.handle("levels_set", &r2.me, &body).await.unwrap_err();
        assert!(msg(&e).contains("indexeur"), "{e:?}");
        let _ = (std::fs::remove_dir_all(&r.dir), std::fs::remove_dir_all(&r2.dir));
    }

    #[tokio::test]
    async fn pending_parts_leave_by_themselves_for_an_automatic_rule_only() {
        let r = rig("flush", true).await;
        let friend_wallet = friend_wallet().ss58();
        let leg = |hex: &str| Leg { to: friend_wallet.clone(), hex: Some(hex.to_owned()), bps: 5_000, min_g1_cents: 0 };
        let put = |rule: Rule| {
            let (db, keys, me) = (r.db.clone(), r.api.keys.clone(), r.me.clone());
            async move {
                let previous = ventilation::latest(&db, &me, Scope::Member).await.unwrap().map_or(0, |(_, t)| t);
                let e = ventilation::event(keys.as_ref(), &me, Scope::Member, &rule, 100, previous).unwrap();
                astro_sync::ingest_event(db.writer(), e, "ventilation").await.unwrap();
            }
        };
        let key = format!("{}:member:{friend_wallet}", r.me);
        r.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('ventilation_carry', ?1, '500', 0)", vec![key.clone().into()]).await.unwrap();
        // Règle manuelle : rien ne part sans geste.
        put(Rule { legs: vec![leg(&r.friend)], manual: true, from_at: 0 }).await;
        assert_eq!(r.api.flush_pending().await, 0);
        assert!(r.node.sent.lock().unwrap().is_empty());
        // Règle automatique en vigueur : la part en attente part, une seule fois.
        put(Rule { legs: vec![leg(&r.friend)], manual: false, from_at: 0 }).await;
        *r.node.fail.lock().unwrap() = None;
        assert_eq!(r.api.flush_pending().await, 1);
        let sent = r.node.sent.lock().unwrap().clone();
        assert_eq!((sent[0].0, sent[0].1), (Account([0x77; 32]), 500));
        assert_eq!(r.api.flush_pending().await, 0, "plus rien en attente");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_default_rent_of_a_plane_is_set_in_whole_zen_and_billed_a_week_later() {
        let r = rig("price", false).await;
        let v = r.api.handle("hosting_price_get", &r.me, &Value::Null).await.unwrap();
        assert_eq!((v["set"].as_bool(), v["price_zen_cents"].as_u64(), v["billing_from"].is_null()), (Some(false), Some(0), true), "rien de fixé : gratuit");
        let v = r.api.handle("hosting_price_set", &r.me, &json!({ "price_zen_cents": 300 })).await.unwrap();
        assert_eq!((v["set"].as_bool(), v["price_zen_cents"].as_u64()), (Some(true), Some(300)));
        assert!(v["billing_from"].as_u64().unwrap() > now() + 6 * 86_400, "facturé à partir de la semaine suivante");
        assert!(r.api.handle("hosting_price_set", &r.me, &json!({ "price_zen_cents": 350 })).await.is_err(), "Ẑ entiers seulement");
        assert!(r.api.handle("hosting_price_set", &r.me, &json!({ "price_zen_cents": 100 * (crate::hosting_fee::MAX_WEEKLY_ZEN + 1) })).await.is_err(), "plafond");
        assert!(r.api.handle("hosting_price_set", &r.friend, &json!({ "price_zen_cents": 100 })).await.is_err(), "réservé au Capitaine");
        // Le prix est celui que la facturation lit : le défaut de ce plan.
        let stored: String = r.db.readers().read(|c| Ok(c.query_row("SELECT value FROM kv WHERE scope = 'hosting' AND key = 'default_price'", [], |x| x.get(0))?)).await.unwrap();
        assert_eq!(stored, "3");
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
