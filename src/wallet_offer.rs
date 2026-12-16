//! **Portefeuille offert** : le Capitaine d'une station qui sert une UPlanet Ẑen (ses bons, sa monnaie d'usage) ouvre un
//! portefeuille à un ami dont le MULTIPASS vit sur ORIGIN, ici ou sur **une autre station**. Rien ne déménage : l'ami garde
//! sa station, ses fichiers et ses amis ; il voit simplement un portefeuille de plus dans *Mes Ẑen*.
//!
//! 1. **Offre** ([`WalletOffers::create`], Capitaine) : un jeton aléatoire (128 bits, 30 jours, usage unique) pour un plan Ẑen
//!    servi par la station. Il se donne en QR ou en lien `https://<station>/wallet/<jeton>`, ou par message à un proche.
//! 2. **Acceptation** ([`WalletOffers::join`], station de l'ami) : connecté chez lui, l'ami accepte ; **sa** station signe la
//!    demande (NIP-98) avec sa clé, qui ne la quitte jamais, et transmet l'email de son MULTIPASS (il le voit avant d'accepter).
//! 3. **Ouverture** ([`WalletOffers::accept`], station qui offre) : le compte est créé avec **cet email** dans le plan Ẑen,
//!    par le registre de ce plan ([`crate::hosting_payer::Guichet::open_wallet`]) ; ses codes reviennent une seule fois.
//! 4. La station de l'ami range le portefeuille (plan, nom, monnaie, symbole, adresse Ğ1) dans sa liste ; le solde se lit sur
//!    la chaîne, publique, depuis n'importe quelle station.
//!
//! **La liste des portefeuilles d'un membre** a pour seule vérité un événement kind 30078 (`d` = [`D_TAG`]) signé par lui et
//! chiffré pour lui seul (NIP-44 vers soi-même), comme ses cercles de proximité : ni les relais ni les autres stations ne
//! savent quels portefeuilles il détient. L'événement voyage avec ses autres événements ; une station perdue la retrouve
//! en rétablissant le compte (crawl), et un `replay` la reconstruit.
//!
//! Garde-fous :
//! - l'email est **déclaré** par la station de l'ami : s'il a déjà un compte sur la station qui offre sous une autre clé que
//!   celle qui signe, c'est refusé (sinon une station pourrait se faire ouvrir un compte au nom de quelqu'un d'autre, que
//!   l'annuaire de la station relierait ensuite à la vraie personne) ;
//! - le jeton est pris **avant** la création, rendu si elle échoue ; un jeton pris, expiré ou retiré ne sert plus ;
//! - la même personne qui revient (même clé) retrouve son portefeuille, sans nouveau compte ni nouveaux codes ;
//! - ORIGIN n'émet pas de portefeuille offert : seule une UPlanet Ẑen de la station le peut.

use std::sync::Arc;

use astro_crypto::KeySource;
use astro_db::Db;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use crate::fetch::{FetchError, FetchLimits};
use crate::person_keys::Sibling;

/// Offres en cours (`kv`, clé = jeton) : `{ plane, label, by, at, expires_at }`.
const OFFER_SCOPE: &str = "wallet_offer";
/// Jetons pris (`kv`, clé = jeton, valeur = clé de l'ami) : l'insertion est la prise, atomique.
const TAKEN_SCOPE: &str = "wallet_offer_taken";
/// Portefeuilles ouverts (`kv`, clé = `<plan>:<hex>`) : `{ holder, home, name, at, token }`.
const HOLDER_SCOPE: &str = "wallet_holder";
/// Côté station de l'ami : sa liste de portefeuilles, kind 30078 chiffré pour lui seul (tableau JSON).
pub const D_TAG: &str = "uplanet/wallets";
/// Durée de validité d'une offre.
const TTL_SECS: i64 = 30 * 86_400;
/// Portefeuilles retenus par membre.
const MAX_WALLETS: usize = 32;

/// Erreur dite à l'humain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferError {
    /// Demande invalide.
    Invalid(String),
    /// Inconnu.
    NotFound(String),
    /// Offre prise, expirée ou retirée.
    Gone,
    /// Conflit (adresse déjà prise sous une autre clé…).
    Conflict(String),
    /// Refusé.
    Forbidden(String),
    /// Service ou station injoignable.
    Unavailable(String),
    /// Erreur interne.
    Internal(String),
}

impl std::fmt::Display for OfferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::NotFound(m) | Self::Conflict(m) | Self::Forbidden(m) | Self::Unavailable(m) | Self::Internal(m) => f.write_str(m),
            Self::Gone => f.write_str("cette offre ne sert plus (utilisée, expirée ou retirée)"),
        }
    }
}

fn internal(e: impl std::fmt::Display) -> OfferError {
    OfferError::Internal(e.to_string())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

fn is_token(t: &str) -> bool {
    t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `(origine, jeton)` d'un lien `https://<station>/wallet/<jeton>` (http admis pour les tests seulement).
///
/// # Errors
/// Lien qui n'est pas celui d'un portefeuille offert.
pub fn parse_link(url: &str, allow_http: bool) -> Result<(String, String), OfferError> {
    let bad = || OfferError::Invalid("ce lien n'est pas celui d'un portefeuille offert (https://<station>/wallet/<jeton>)".into());
    let u = url::Url::parse(url.trim()).map_err(|_| bad())?;
    let host = u.host_str().ok_or_else(bad)?;
    if !(u.scheme() == "https" || (allow_http && u.scheme() == "http")) || !u.username().is_empty() || u.password().is_some() {
        return Err(bad());
    }
    let token = u.path().strip_prefix("/wallet/").filter(|t| is_token(t)).ok_or_else(bad)?.to_ascii_lowercase();
    let origin = match u.port() {
        Some(p) => format!("{}://{host}:{p}", u.scheme()),
        None => format!("{}://{host}", u.scheme()),
    };
    Ok((origin, token))
}

fn open_read_only(path: &std::path::Path) -> Option<rusqlite::Connection> {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_millis(500));
    Some(c)
}

fn hosted_hex(c: &rusqlite::Connection, email: &str) -> Option<String> {
    c.query_row("SELECT hex FROM identities WHERE lower(email) = lower(?1) AND hosted = 1 AND role IN ('multipass', 'captain')", [email], |r| r.get::<_, String>(0)).optional().ok().flatten()
}

/// Lignes `(clé, valeur)` d'un espace `kv`.
type Rows = Vec<(String, String)>;

/// Portefeuilles offerts : côté station qui offre, et côté station de l'ami.
pub struct WalletOffers {
    db: Arc<Db>,
    siblings: Vec<Sibling>,
    keys: Arc<dyn KeySource>,
    fetch: FetchLimits,
    /// Adresse publique de cette station (`https://…`) : un lien vers elle-même s'accepte sans passer par le réseau.
    public_base: Option<String>,
    /// Publication des événements des membres (ici et sur leurs relais) : la liste chiffrée de leurs portefeuilles.
    publish: Option<crate::register::PublishFn>,
    /// Historique des virements d'une adresse Ğ1 (le même que « Mes Ẑen ») : lu pour le détenteur d'un portefeuille offert.
    history: Option<crate::ui_backend::MemberHistoryFn>,
}

impl WalletOffers {
    /// `siblings` : les autres plans de la station ; `keys` : clés des comptes hébergés (signature des acceptations).
    pub fn new(db: Arc<Db>, siblings: Vec<Sibling>, keys: Arc<dyn KeySource>, public_base: Option<String>) -> Self {
        Self { db, siblings, keys, fetch: FetchLimits::new(64 * 1024), public_base: public_base.map(|b| b.trim_end_matches('/').to_owned()), publish: None, history: None }
    }

    /// Publie (ici et sur les relais) la liste chiffrée des portefeuilles des membres.
    #[must_use]
    pub fn with_publisher(mut self, publish: crate::register::PublishFn) -> Self {
        self.publish = Some(publish);
        self
    }

    /// Lecture de l'historique des virements, pour les portefeuilles que cette station a offerts ([`Self::holder_call`]).
    #[must_use]
    pub fn with_history(mut self, history: crate::ui_backend::MemberHistoryFn) -> Self {
        self.history = Some(history);
        self
    }

    /// Limites des appels vers d'autres stations (les tests admettent les adresses locales).
    #[must_use]
    pub fn with_fetch_limits(mut self, limits: FetchLimits) -> Self {
        self.fetch = limits;
        self
    }

    /// UPlanet Ẑen de la station qui peuvent émettre un portefeuille.
    pub fn planes(&self) -> Vec<String> {
        self.siblings.iter().filter(|s| !s.origin).map(|s| s.name.clone()).collect()
    }

    async fn look(plane: &str) -> Value {
        match crate::hosting_payer::guichet(plane) {
            Some(g) => g.look().await,
            None => json!({ "name": plane, "currency": "Ẑen", "symbol": "Ẑ", "origin": false }),
        }
    }

    async fn kv_get(&self, scope: &'static str, key: &str) -> Result<Option<(String, i64)>, OfferError> {
        let k = key.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT value, updated_at FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![scope, k], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)).await.map_err(internal)
    }

    async fn kv_set(&self, scope: &'static str, key: &str, value: &str) -> Result<(), OfferError> {
        self.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![scope.to_owned().into(), key.to_owned().into(), value.to_owned().into(), now().into()]).await.map(|_| ()).map_err(internal)
    }

    async fn kv_del(&self, scope: &'static str, key: &str) {
        let _ = self.db.writer().execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![scope.to_owned().into(), key.to_owned().into()]).await;
    }

    // ── Station qui offre ────────────────────────────────────────────────────────────────────────────────────────────────

    /// Le Capitaine `by` offre un portefeuille du plan `plane`. Rend `{ token, path, expires_at, plane, look }`.
    ///
    /// # Errors
    /// Plan inconnu, ORIGIN, ou qui ne tourne pas dans ce processus.
    pub async fn create(&self, by: &str, plane: &str, label: &str) -> Result<Value, OfferError> {
        if !self.planes().iter().any(|p| p == plane) {
            return Err(OfferError::NotFound(format!("« {plane} » n'est pas une UPlanet Ẑen servie par cette station")));
        }
        if crate::hosting_payer::guichet(plane).is_none() {
            return Err(OfferError::Unavailable(format!("l'UPlanet « {plane} » ne tourne pas avec ce plan : démarrez la station avec « astroportd planes »")));
        }
        let label: String = label.trim().chars().take(80).collect();
        let token = crate::invites::new_token().map_err(|e| internal(format!("{e:?}")))?;
        let (at, expires_at) = (now(), now() + TTL_SECS);
        self.kv_set(OFFER_SCOPE, &token, &json!({ "plane": plane, "label": label, "by": by, "at": at, "expires_at": expires_at }).to_string()).await?;
        Ok(json!({ "token": token, "path": format!("/wallet/{token}"), "expires_at": expires_at, "plane": plane, "label": label, "look": Self::look(plane).await }))
    }

    /// Offres et portefeuilles ouverts, pour le Capitaine.
    ///
    /// # Errors
    /// Base illisible.
    pub async fn list(&self) -> Result<Value, OfferError> {
        let (offers, taken, holders): (Rows, Rows, Rows) = self
            .db
            .readers()
            .read(|c| {
                let rows = |scope: &str| -> rusqlite::Result<Rows> { c.prepare("SELECT key, value FROM kv WHERE scope = ?1 ORDER BY updated_at DESC LIMIT 500")?.query_map([scope], |r| Ok((r.get(0)?, r.get(1)?)))?.collect() };
                Ok((rows(OFFER_SCOPE)?, rows(TAKEN_SCOPE)?, rows(HOLDER_SCOPE)?))
            })
            .await
            .map_err(internal)?;
        let at = now();
        let mut out = Vec::new();
        for (token, raw) in offers {
            let v: Value = serde_json::from_str(&raw).unwrap_or_default();
            if taken.iter().any(|(t, _)| *t == token) || v["expires_at"].as_i64().is_some_and(|e| e <= at) {
                continue;
            }
            out.push(json!({ "token": token, "path": format!("/wallet/{token}"), "plane": v["plane"], "label": v["label"], "at": v["at"], "expires_at": v["expires_at"] }));
        }
        let wallets: Vec<Value> = holders.into_iter().map(|(k, raw)| {
            let v: Value = serde_json::from_str(&raw).unwrap_or_default();
            let (plane, hex) = k.split_once(':').unwrap_or(("", &k));
            json!({ "plane": plane, "hex": hex, "holder": v["holder"], "name": v["name"], "label": v["label"], "at": v["at"] })
        }).collect();
        Ok(json!({ "offers": out, "wallets": wallets, "planes": self.planes() }))
    }

    /// Retire une offre pas encore prise.
    ///
    /// # Errors
    /// Offre inconnue.
    pub async fn revoke(&self, token: &str) -> Result<Value, OfferError> {
        if !is_token(token) || self.kv_get(OFFER_SCOPE, token).await?.is_none() {
            return Err(OfferError::NotFound("offre inconnue".into()));
        }
        self.kv_del(OFFER_SCOPE, token).await;
        Ok(json!({ "revoked": token }))
    }

    async fn offer(&self, token: &str) -> Result<Value, OfferError> {
        if !is_token(token) {
            return Err(OfferError::Gone);
        }
        let v: Value = self.kv_get(OFFER_SCOPE, token).await?.and_then(|(raw, _)| serde_json::from_str(&raw).ok()).ok_or(OfferError::Gone)?;
        if v["expires_at"].as_i64().is_some_and(|e| e <= now()) {
            return Err(OfferError::Gone);
        }
        Ok(v)
    }

    /// Ce que dit l'offre, publiquement : le plan, son nom, sa monnaie, le mot du Capitaine, l'échéance.
    ///
    /// # Errors
    /// Offre prise, expirée ou retirée.
    pub async fn preview(&self, token: &str) -> Result<Value, OfferError> {
        let v = self.offer(token).await?;
        if self.kv_get(TAKEN_SCOPE, token).await?.is_some() {
            return Err(OfferError::Gone);
        }
        let plane = v["plane"].as_str().unwrap_or_default().to_owned();
        Ok(json!({ "plane": plane, "look": Self::look(&plane).await, "label": v["label"], "expires_at": v["expires_at"] }))
    }

    /// Ouvre le portefeuille offert par `token` à `signer` (clé Nostr prouvée par la signature de sa station), sous `email`.
    /// Rend `{ plane, look, hex, g1pub, email, created }` (`created` : les codes, une seule fois ; `null` si la même personne
    /// revient).
    ///
    /// # Errors
    /// Offre invalide ou prise, adresse prise sous une autre clé, plan injoignable.
    pub async fn accept(&self, token: &str, signer: &str, email: &str, name: &str, home: Option<&str>, lang: &str) -> Result<Value, OfferError> {
        let v = self.offer(token).await?;
        let plane = v["plane"].as_str().unwrap_or_default().to_owned();
        let email = astro_lifecycle::multipass::normalize_email(email).map_err(|e| OfferError::Invalid(format!("adresse invalide : {e}")))?;
        let target = self.siblings.iter().find(|s| s.name == plane && !s.origin).cloned().ok_or_else(|| OfferError::Unavailable(format!("l'UPlanet « {plane} » n'est plus servie par cette station")))?;
        // Qui porte déjà cette adresse sur la station ? Ici, elle doit être celle du signataire ; ailleurs, seulement le
        // portefeuille que ce même signataire a déjà reçu.
        let e = email.clone();
        let here = self.db.readers().read(move |c| Ok(hosted_hex(c, &e))).await.map_err(internal)?;
        let local_person = match &here {
            Some(h) if h == signer => true,
            Some(_) => return Err(OfferError::Conflict("cette adresse a déjà un compte sur cette station : acceptez depuis ce compte-là".into())),
            None => false,
        };
        let mut existing: Option<String> = None;
        for s in &self.siblings {
            let (path, e) = (s.db.clone(), email.clone());
            let Some(hex) = tokio::task::spawn_blocking(move || open_read_only(&path).and_then(|c| hosted_hex(&c, &e))).await.ok().flatten() else { continue };
            if s.name == plane {
                let holder = self.kv_get(HOLDER_SCOPE, &format!("{plane}:{hex}")).await?.and_then(|(raw, _)| serde_json::from_str::<Value>(&raw).ok()).and_then(|h| h["holder"].as_str().map(str::to_owned));
                if holder.as_deref() == Some(signer) || local_person {
                    existing = Some(hex);
                    continue;
                }
            } else if local_person {
                continue; // la même personne, prouvée par son compte d'ici : l'annuaire de la station la connaît déjà
            }
            return Err(OfferError::Conflict(format!("cette adresse a déjà un compte dans l'UPlanet « {} » de cette station, sous une autre clé", s.name)));
        }
        // Prise du jeton, atomique, avant toute création.
        let taken = self.db.writer().execute("INSERT OR IGNORE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![TAKEN_SCOPE.to_owned().into(), token.to_owned().into(), signer.to_owned().into(), now().into()]).await.map_err(internal)?;
        if taken.changes == 0 {
            return Err(OfferError::Gone);
        }
        let opened = match existing {
            Some(hex) => Ok((hex, Value::Null)),
            None => match crate::hosting_payer::guichet(&plane) {
                None => Err(OfferError::Unavailable(format!("l'UPlanet « {plane} » ne tourne pas avec ce plan"))),
                Some(g) => match g.open_wallet(&email, lang, &self.known_in(signer, local_person, &plane).await).await {
                    Ok(reg) => Ok((reg.account.hex.clone(), json!({ "email": reg.account.email, "pass": reg.account.pass, "token": reg.token, "card": reg.card, "card_svg": astro_ui::qr::svg(&reg.card) }))),
                    Err(e) => Err(OfferError::Conflict(format!("ouverture du portefeuille refusée : {e}"))),
                },
            },
        };
        let (hex, created) = match opened {
            Ok(x) => x,
            Err(e) => {
                self.kv_del(TAKEN_SCOPE, token).await; // la création a échoué : l'offre reste utilisable
                return Err(e);
            }
        };
        let name: String = name.trim().chars().take(80).collect();
        let holder = json!({ "holder": signer, "home": home, "name": name, "label": v["label"], "at": now(), "token": token });
        self.kv_set(HOLDER_SCOPE, &format!("{plane}:{hex}"), &holder.to_string()).await?;
        let (path, h) = (target.db.clone(), hex.clone());
        let g1pub = tokio::task::spawn_blocking(move || open_read_only(&path).and_then(|c| c.query_row("SELECT g1pub_nostr FROM identities WHERE hex = ?1", [h], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten())).await.ok().flatten();
        Ok(json!({ "plane": plane, "look": Self::look(&plane).await, "hex": hex, "g1pub": g1pub, "email": email, "created": created }))
    }

    /// Clés des portefeuilles de `plane` que la liste du membre hébergé ici connaît déjà (rétablie avec son MULTIPASS) : la
    /// réouverture d'un de ceux-là n'est pas une naissance. Vide pour une personne d'une autre station ou une liste illisible.
    async fn known_in(&self, signer: &str, local_person: bool, plane: &str) -> Vec<String> {
        if !local_person {
            return Vec::new();
        }
        self.mine(signer).await.unwrap_or_default().iter().filter(|w| w["plane"].as_str() == Some(plane)).filter_map(|w| w["hex"].as_str().map(str::to_owned)).collect()
    }

    // ── Station qui tient le portefeuille offert : son détenteur agit depuis chez lui ─────────────────

    /// Opérations du **détenteur** d'un portefeuille que cette station a offert, signées (NIP-98) par sa station d'attache :
    /// `history`, `recipients`, `preview`, `send`. `signer` est la clé prouvée par la signature, jamais une déclaration : elle doit
    /// être celle qui a accepté l'offre (`wallet_holder`). L'opération se fait sous l'identité du compte dans CE plan, jamais
    /// une autre ; le corps ne porte ni identité ni nom de plan à la caisse. Une erreur d'usage (solde, destinataire…) revient en
    /// `{ ok: false, error, code }` pour que la station du détenteur la dise telle quelle.
    ///
    /// # Errors
    /// Demande mal formée, signataire qui n'est pas le détenteur, plan ou compte inconnu, caisse absente.
    pub async fn holder_call(&self, signer: &str, op: &str, body: &Value) -> Result<Value, OfferError> {
        let op: &'static str = match op {
            "history" => "history",
            "recipients" => "recipients",
            "preview" => "preview",
            "send" => "send",
            _ => return Err(OfferError::Invalid("opération inconnue".into())),
        };
        let plane = body["plane"].as_str().filter(|p| !p.is_empty() && p.len() <= 64 && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))).ok_or_else(|| OfferError::Invalid("UPlanet attendue".into()))?;
        let hex = body["hex"].as_str().filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(|| OfferError::Invalid("compte attendu".into()))?.to_ascii_lowercase();
        // Le détenteur, et lui seul : celui dont la station a signé l'acceptation de cette offre.
        let holder = self.kv_get(HOLDER_SCOPE, &format!("{plane}:{hex}")).await?.and_then(|(raw, _)| serde_json::from_str::<Value>(&raw).ok()).and_then(|h| h["holder"].as_str().map(str::to_owned));
        if holder.as_deref() != Some(signer) {
            return Err(OfferError::Forbidden("cette clé n'est pas celle du détenteur de ce portefeuille".into()));
        }
        let g = crate::hosting_payer::guichet(plane).filter(|g| !g.serves(&self.db)).ok_or_else(|| OfferError::Unavailable(format!("l'UPlanet « {plane} » ne tourne pas avec ce plan")))?;
        let h = hex.clone();
        let account: Option<(String, Option<String>)> = g
            .db()
            .readers()
            .read(move |c| Ok(c.query_row("SELECT email, g1pub_nostr FROM identities WHERE hex = ?1 AND hosted = 1 AND role = 'multipass'", [h], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))).optional()?.and_then(|(e, g1)| e.map(|e| (e, g1)))))
            .await
            .map_err(internal)?;
        let (email, g1pub) = account.ok_or_else(|| OfferError::NotFound("ce portefeuille n'existe plus dans cette UPlanet".into()))?;
        if op == "history" {
            let f = self.history.as_ref().ok_or_else(|| OfferError::Unavailable("historique des virements non disponible sur cette station".into()))?;
            let after = body["after"].as_str().filter(|a| !a.is_empty());
            if after.is_some_and(|a| a.len() > 256 || !a.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'=' | b'+' | b'/' | b'-' | b'_'))) {
                return Err(OfferError::Invalid("curseur invalide".into()));
            }
            let g1pub = g1pub.ok_or_else(|| OfferError::Unavailable("adresse du portefeuille inconnue".into()))?;
            return match f(g1pub, after.map(str::to_owned)).await {
                Ok(v) => Ok(json!({ "ok": true, "result": v })),
                Err(e) => {
                    eprintln!("portefeuille offert : historique de « {plane} » : {e}");
                    Ok(json!({ "ok": false, "error": "l'historique des virements ne répond pas pour l'instant : réessayez dans un moment", "code": "history_unavailable" }))
                }
            };
        }
        let f = g.member_credit().ok_or_else(|| OfferError::Unavailable(format!("versement de Ẑen non activé dans l'UPlanet « {plane} »")))?;
        let mut payload = body.as_object().cloned().unwrap_or_default();
        for k in ["plane", "hex", "g1pub", "op", "after"] {
            payload.remove(k);
        }
        payload.insert("_who".into(), json!({ "hex": hex, "email": email, "captain": false }));
        Ok(match f(None, op, Value::Object(payload)).await {
            Ok(v) => json!({ "ok": true, "result": v }),
            Err(e) => json!({ "ok": false, "error": e.to_string(), "code": e.code() }),
        })
    }

    // ── Station de l'ami ─────────────────────────────────────────────────────────────────────────────────────────────────

    async fn signed(&self, member: &str, method: &str, url: &str, body: Option<&str>) -> Result<String, OfferError> {
        let secret = self.keys.secret(member).ok_or_else(|| OfferError::Invalid("ce compte n'est pas hébergé sur cette station".into()))?;
        astro_crypto::nip98::authorization_header(&secret, method, url, body.map(str::as_bytes), u64::try_from(now()).unwrap_or(0)).map_err(|e| internal(format!("signature : {e}")))
    }

    fn remote(e: FetchError) -> OfferError {
        match e {
            FetchError::Status(404 | 410) => OfferError::Gone,
            FetchError::Status(409) => OfferError::Conflict("la station qui offre ce portefeuille l'a refusé pour cette adresse (déjà prise sous une autre clé)".into()),
            FetchError::Status(401 | 403) => OfferError::Forbidden("la station qui offre ce portefeuille a refusé la signature : son adresse publique est-elle bien celle du lien ?".into()),
            other => OfferError::Unavailable(format!("station qui offre le portefeuille injoignable ({other})")),
        }
    }

    fn is_here(&self, origin: &str) -> bool {
        // « local » : portefeuille offert par cette station alors qu'elle n'avait pas d'adresse publique (voir `join`).
        origin == "local" || self.public_base.as_deref() == Some(origin)
    }

    /// Le membre `member` (hébergé ici, email `email`) regarde, puis accepte si `confirm`, le portefeuille offert par le lien
    /// `url`. Sans `confirm` : l'aperçu (`{ origin, plane, look, label }`). Avec : le portefeuille est ouvert là-bas, rangé ici, et
    /// la réponse porte ses codes, une seule fois.
    ///
    /// # Errors
    /// Lien invalide, offre prise, station injoignable, refus.
    pub async fn join(&self, member: &str, email: &str, name: &str, url: &str, confirm: bool, lang: &str) -> Result<Value, OfferError> {
        // Station sans adresse publique : l'offre n'a qu'un chemin, `/wallet/<jeton>` (« le lien ne servira qu'ici »). Ce chemin
        // seul désigne cette station-ci : sans lui, un membre ne pouvait pas accepter le portefeuille offert par son propre Capitaine.
        let bare = url.trim().strip_prefix("/wallet/").map(str::to_ascii_lowercase).filter(|t| is_token(t));
        let (origin, token, local) = match bare {
            Some(t) => (self.public_base.clone().unwrap_or_else(|| "local".to_owned()), t, true),
            None => {
                let (o, t) = parse_link(url, self.fetch.allow_private)?;
                let here = self.is_here(&o);
                (o, t, here)
            }
        };
        let preview = if local {
            self.preview(&token).await?
        } else {
            let u = format!("{origin}/api/v1/wallet-offer/{token}");
            let got = crate::fetch::fetch_with(&u, &[], &self.fetch).await.map_err(Self::remote)?;
            let mut raw = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut tokio::io::AsyncReadExt::take(got.body, self.fetch.max_bytes + 1), &mut raw).await.map_err(|e| OfferError::Unavailable(format!("lecture : {e}")))?;
            if raw.len() as u64 > self.fetch.max_bytes {
                return Err(OfferError::Unavailable("réponse trop volumineuse".into()));
            }
            serde_json::from_slice(&raw).map_err(|_| OfferError::Unavailable("réponse illisible de la station qui offre".into()))?
        };
        let host = origin.split("://").nth(1).unwrap_or(&origin).to_owned();
        if !confirm {
            return Ok(json!({ "origin": origin, "host": host, "plane": preview["plane"], "look": preview["look"], "label": preview["label"], "email": email }));
        }
        let home = self.public_base.clone();
        let got = if local {
            self.accept(&token, member, email, name, home.as_deref(), lang).await?
        } else {
            let u = format!("{origin}/api/v1/wallet-offer/{token}/accept");
            let body = json!({ "email": email, "name": name, "home": home, "lang": lang }).to_string();
            let auth = self.signed(member, "POST", &u, Some(&body)).await?;
            let raw = crate::fetch::post_json_with(&u, &body, &[("authorization", auth)], &self.fetch).await.map_err(Self::remote)?;
            serde_json::from_slice(&raw).map_err(|_| OfferError::Unavailable("réponse illisible de la station qui offre".into()))?
        };
        let g1pub = got["g1pub"].as_str().filter(|g| g.len() >= 40 && g.len() <= 60 && g.bytes().all(|b| b.is_ascii_alphanumeric())).ok_or_else(|| OfferError::Unavailable("la station qui offre n'a pas donné l'adresse du portefeuille".into()))?.to_owned();
        let look = got["look"].clone();
        let entry = json!({
            "origin": origin, "host": host, "plane": got["plane"], "hex": got["hex"], "g1pub": g1pub, "email": got["email"],
            "name": look["name"], "currency": look["currency"], "symbol": look["symbol"], "label": preview["label"], "added_at": now(),
        });
        let mut mine = self.mine(member).await?;
        mine.retain(|w| w["g1pub"].as_str() != Some(g1pub.as_str()));
        mine.insert(0, entry.clone());
        mine.truncate(MAX_WALLETS);
        // Le portefeuille est ouvert là-bas : si la liste ne peut pas être publiée, les codes sont rendus quand même (ils ne le
        // seraient plus) et l'échec est dit.
        let saved = self.save(member, mine).await.err().map(|e| e.to_string());
        Ok(json!({ "wallet": entry, "created": got["created"], "warning": saved }))
    }

    /// Agit sur un portefeuille que `member` détient sur **une autre station** (`g1pub` : celui de sa liste) : sa station signe la
    /// demande avec sa clé (qui ne la quitte pas) et la station qui tient le portefeuille l'exécute (`holder_call`).
    /// `op` : `history`, `recipients`, `preview`, `send`. Rend le résultat tel que la station l'a donné ; une erreur d'usage
    /// (solde, destinataire…) revient avec son message et son code.
    ///
    /// # Errors
    /// `(message, code)` : portefeuille absent de la liste ou local, station injoignable, signature refusée, ou refus de la caisse.
    pub async fn remote_call(&self, member: &str, g1pub: &str, op: &str, payload: &Value) -> Result<Value, (String, Option<String>)> {
        let fail = |m: String| (m, None::<String>);
        if !matches!(op, "history" | "recipients" | "preview" | "send") {
            return Err(fail("opération inconnue".into()));
        }
        let entry = self.mine(member).await.map_err(|e| fail(e.to_string()))?.into_iter().find(|w| w["g1pub"].as_str() == Some(g1pub)).ok_or_else(|| fail("ce portefeuille n'est pas dans votre liste".into()))?;
        let origin = entry["origin"].as_str().filter(|o| !o.is_empty()).ok_or_else(|| fail("station de ce portefeuille inconnue".into()))?.to_owned();
        if self.is_here(&origin) {
            return Err(fail("ce portefeuille est sur cette station : utilisez ses gestes habituels".into()));
        }
        let mut body = payload.as_object().cloned().unwrap_or_default();
        for k in ["plane", "hex", "g1pub", "op", "_who"] {
            body.remove(k);
        }
        body.insert("plane".into(), entry["plane"].clone());
        body.insert("hex".into(), entry["hex"].clone());
        let body = Value::Object(body).to_string();
        let u = format!("{origin}/api/v1/wallet-account/{op}");
        let auth = self.signed(member, "POST", &u, Some(&body)).await.map_err(|e| fail(e.to_string()))?;
        let raw = crate::fetch::post_json_with(&u, &body, &[("authorization", auth)], &self.fetch).await.map_err(|e| fail(match e {
            FetchError::Status(401 | 403) => "la station qui tient ce portefeuille a refusé votre signature : êtes-vous toujours son détenteur ?".to_owned(),
            FetchError::Status(404 | 410) => "ce portefeuille n'existe plus sur la station qui l'a offert".to_owned(),
            other => format!("station qui tient ce portefeuille injoignable ({other})"),
        }))?;
        let v: Value = serde_json::from_slice(&raw).map_err(|_| fail("réponse illisible de la station qui tient ce portefeuille".into()))?;
        if v["ok"].as_bool() == Some(true) {
            Ok(v["result"].clone())
        } else {
            Err((v["error"].as_str().unwrap_or("refusé par la station qui tient ce portefeuille").chars().take(300).collect(), v["code"].as_str().map(str::to_owned)))
        }
    }

    /// Dernier événement de la liste de `member` : `(contenu chiffré, date)`.
    async fn latest(&self, member: &str) -> Result<Option<(String, u64)>, OfferError> {
        let m = member.to_owned();
        self.db
            .readers()
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT e.content, e.created_at FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq WHERE e.kind = ?1 AND e.pubkey = ?2 AND t.name = 'd' AND t.value = ?3 ORDER BY e.created_at DESC LIMIT 1",
                    rusqlite::params![astro_nostr_proto::kind::APP_DATA, m, D_TAG],
                    |r| Ok((r.get::<_, String>(0)?, u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0))),
                )
                .optional()?)
            })
            .await
            .map_err(internal)
    }

    /// Portefeuilles du membre `member` (liste déchiffrée avec sa clé, détenue par sa station). Vide s'il n'en a aucun.
    ///
    /// # Errors
    /// Base illisible, clé absente, liste illisible.
    pub async fn mine(&self, member: &str) -> Result<Vec<Value>, OfferError> {
        let Some((content, _)) = self.latest(member).await? else { return Ok(Vec::new()) };
        let secret = self.keys.secret(member).ok_or_else(|| OfferError::Invalid("ce compte n'est pas hébergé sur cette station".into()))?;
        let plain = astro_crypto::nip44::decrypt_from_self(&secret, member, &content).map_err(|e| internal(format!("liste des portefeuilles illisible : {e}")))?;
        Ok(serde_json::from_str::<Vec<Value>>(&plain).unwrap_or_default())
    }

    /// Publie la nouvelle liste de `member` : un événement chiffré pour lui seul, daté après le précédent.
    async fn save(&self, member: &str, list: Vec<Value>) -> Result<(), OfferError> {
        let publish = self.publish.as_ref().ok_or_else(|| OfferError::Unavailable("publication indisponible sur cette station : liste des portefeuilles non enregistrée".into()))?;
        let secret = self.keys.secret(member).ok_or_else(|| OfferError::Invalid("ce compte n'est pas hébergé sur cette station".into()))?;
        let previous = self.latest(member).await?.map_or(0, |(_, at)| at);
        let plain = Value::Array(list).to_string();
        let content = astro_crypto::nip44::encrypt_to_self(&secret, member, &plain).map_err(internal)?;
        let at = u64::try_from(now()).unwrap_or(0).max(previous + 1);
        let event = astro_nostr_proto::UnsignedEvent { created_at: at, kind: astro_nostr_proto::kind::APP_DATA, tags: vec![vec!["d".into(), D_TAG.into()]], content }.sign(&secret).map_err(internal)?;
        publish(event).await.map_err(|e| OfferError::Unavailable(format!("liste des portefeuilles non publiée : {e}")))
    }

    /// Le membre retire un portefeuille de sa liste (le compte, lui, reste sur la station qui l'a ouvert).
    ///
    /// # Errors
    /// Portefeuille absent de la liste.
    pub async fn forget(&self, member: &str, g1pub: &str) -> Result<Value, OfferError> {
        let mut mine = self.mine(member).await?;
        let before = mine.len();
        mine.retain(|w| w["g1pub"].as_str() != Some(g1pub));
        if mine.len() == before {
            return Err(OfferError::NotFound("ce portefeuille n'est pas dans votre liste".into()));
        }
        self.save(member, mine).await?;
        Ok(json!({ "forgotten": g1pub }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wallet_link_gives_its_station_and_token() {
        let t = "ab".repeat(16);
        assert_eq!(parse_link(&format!("https://bons.example.org/wallet/{t}"), false), Ok(("https://bons.example.org".into(), t.clone())));
        assert_eq!(parse_link(&format!("https://bons.example.org:8443/wallet/{}", t.to_uppercase()), false), Ok(("https://bons.example.org:8443".into(), t.clone())));
        assert!(parse_link(&format!("http://bons.example.org/wallet/{t}"), false).is_err(), "https seulement");
        assert!(parse_link(&format!("https://x@bons.example.org/wallet/{t}"), false).is_err(), "sans identifiants");
        assert!(parse_link(&format!("https://bons.example.org/w/{t}"), false).is_err(), "le lien d'accueil n'est pas un portefeuille");
        assert!(parse_link("https://bons.example.org/wallet/court", false).is_err());
    }
}
