//! Inscription d'un MULTIPASS sur la station : depuis l'interface web (`/register`) ou la ligne de commande
//! (`astroportd multipass create`).
//!
//! [`Registrar::register`] enchaîne : limites (quota de comptes, débit par adresse IP) → création des clés et du
//! dossier du compte ([`astro_lifecycle::multipass`]) → base (compte hébergé + événements de naissance, en une
//! transaction) → publication sur les relais. Si la base refuse, le dossier du compte est retiré : jamais de compte à
//! moitié créé.
//!
//! L'inscription est **ouverte** par défaut (choix de la station) ; ses garde-fous sont réglables : `--max-accounts`,
//! `--register-per-hour`, et `--no-register` pour la fermer.

use zeroize::Zeroizing;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use astro_core::ActivityBus;
use astro_db::Db;
use astro_lifecycle::email_alias;
use astro_lifecycle::multipass::{self, MultipassError};
use astro_lifecycle::share::{self, Recovery};
use astro_nostr_proto::Event;
use astro_sync::Projector;
use rusqlite::OptionalExtension;

/// Publication des événements de naissance (relai local et relais de la constellation) ; l'échec n'annule pas
/// l'inscription, il est dit sur le bus d'activité.
pub type PublishFn = Arc<dyn Fn(Event) -> Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Jeton de connexion web d'un compte (dérivé de la clé de la station).
pub type TokenFn = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Recherche, chez les stations sœurs, du DID d'une adresse email ([`astro_sync::Crawler::pull_email_dids`]) : ce qui est
/// trouvé est projeté dans `identities`, l'appelant relit la base.
pub type EmailLookup = Arc<dyn Fn(String) -> Pin<Box<dyn std::future::Future<Output = astro_sync::EmailProbe> + Send>> + Send + Sync>;
/// Emplacement de la recherche d'adresse : rempli par le crawl quand il démarre, vide sans crawl (`--no-crawl`).
pub type EmailLookupSlot = Arc<std::sync::OnceLock<EmailLookup>>;

/// Réglages de l'inscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// L'inscription est ouverte.
    pub open: bool,
    /// Nombre maximal de MULTIPASS hébergés ici (0 = illimité).
    pub max_accounts: u64,
    /// Inscriptions acceptées par adresse IP et par heure (0 = illimité).
    pub per_ip_per_hour: usize,
}

/// L'inscription web publique (`/register`) est-elle ouverte ? Sur ORIGIN, oui sauf `--no-register`. Sur une UPlanet Ẑen ou Â,
/// **non par défaut** : on s'inscrit une seule fois, sur ORIGIN (identité et fichiers), et les comptes d'une UPlanet s'ouvrent
/// par d'autres chemins (Capitaine hérité, compte payeur, portefeuille offert), qui ne passent pas par elle ;
/// `--open-register` la rouvre pour un collectif qui le veut vraiment.
pub fn public_register_open(origin: bool, no_register: bool, open_register: bool) -> bool {
    !no_register && (origin || open_register)
}

impl Default for Limits {
    fn default() -> Self {
        Self { open: true, max_accounts: 500, per_ip_per_hour: 5 }
    }
}

/// Refus d'inscription.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RegisterError {
    /// L'inscription est fermée sur cette station.
    #[error("l'inscription est fermée sur cette station")]
    Closed,
    /// Quota de comptes atteint.
    #[error("cette station a atteint son nombre maximal de MULTIPASS")]
    Full,
    /// La station n'a pas encore de Capitaine : personne ne s'inscrit avant lui.
    #[error("cette station n'a pas encore de Capitaine : l'inscription ouvrira dès que son compte sera créé")]
    NoCaptain,
    /// Trop d'inscriptions depuis cette adresse.
    #[error("trop d'inscriptions depuis cette adresse : réessayez dans {0} min")]
    RateLimited(u64),
    /// Donnée refusée (email, secrets).
    #[error("{0}")]
    Invalid(String),
    /// Email ou clé déjà inscrits.
    #[error("{0}")]
    Conflict(String),
    /// Cette adresse a déjà un compte sur **une autre station** de la constellation : on propose d'y ajouter `+<texte>`
    /// (`fred+nexus@…`), le titulaire choisit le texte. Si c'est bien son compte, il le rétablit avec sa clé de secours.
    #[error("{email} a déjà un compte sur une autre station. Ajoutez +quelquechose avant le @ pour en avoir un ici (par exemple {suggestion}) ; si c'est votre compte, rétablissez-le avec votre clé de secours.")]
    EmailElsewhere {
        /// Adresse demandée.
        email: String,
        /// Première variante libre.
        suggestion: String,
    },
    /// Défaillance interne (détail dans les journaux).
    #[error("inscription impossible : {0}")]
    Internal(String),
}

/// Ce qui est remis au nouveau titulaire, **une seule fois**.
pub struct Registered {
    /// Compte créé.
    pub account: multipass::Created,
    /// Jeton de connexion web (avec l'email : identifiant Basic de l'interface et du WebDAV).
    pub token: String,
    /// `ORIGIN` ou `ẐEN`.
    pub constellation: &'static str,
    /// Compte invité : adresse générée par la station, pas un email réel.
    pub guest: bool,
    /// Part P1 de la clé de secours (`astro-share:v1|…`) à imprimer en QR. Seule, elle ne révèle rien ; avec P3 (gardée par les
    /// amis qui hébergent la sauvegarde) elle rétablit ce compte sur n'importe quelle station de la même UPlanet. Vide pour un
    /// compte dérivé (`derived`) : c'est la clé de secours d'ORIGIN qui le retrouve.
    pub card: String,
    /// Compte d'une UPlanet Ẑen **dérivé** du MULTIPASS ORIGIN de la même personne (même SALT, même PEPPER, formule isolée sur
    /// cette UPlanet) : ni nouveau PASS (son `.pass` est un lien vers celui d'ORIGIN), ni nouvelle clé de secours.
    pub derived: bool,
}

/// Le service d'inscription.
pub struct Registrar {
    db: Arc<Db>,
    nostr_root: PathBuf,
    uplanet_name: String,
    captain_hex: Option<String>,
    relays: Vec<String>,
    station_domain: Option<String>,
    token_of: TokenFn,
    publish: Option<PublishFn>,
    activity: Option<ActivityBus>,
    limits: Limits,
    /// Heures d'inscription récentes par adresse (mémoire : une relance du démon remet les compteurs à zéro).
    recent: Mutex<HashMap<IpAddr, Vec<u64>>>,
    /// Une inscription à la fois : le quota et l'unicité se jugent sur un état stable.
    gate: tokio::sync::Mutex<()>,
    /// Inscriptions web refusées tant qu'aucun Capitaine n'est hébergé ici (voir [`Registrar::require_captain`]).
    require_captain: bool,
    /// `players/.current/.player` : désigne le Capitaine pour la découverte des identités au prochain démarrage.
    player_file: Option<PathBuf>,
    /// `station.conf` : sa ligne `captain_email` suit le Capitaine ([`Registrar::set_captain`]).
    conf_file: Option<PathBuf>,
    /// Recherche de l'adresse chez les stations sœurs avant de créer un compte (voir [`Registrar::taken_anywhere`]).
    email_lookup: Option<EmailLookupSlot>,
    /// Prévenu dès qu'un compte devient hébergé ici (création ou rétablissement) : le pare-feu du relai l'admet aussitôt,
    /// sans attendre son prochain rechargement (sinon le premier profil publié est refusé pendant quelques secondes).
    on_hosted: Option<HostedFn>,
}

/// Rappel « ce compte est désormais hébergé ici » (clé hexadécimale).
pub type HostedFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Résultat de [`Registrar::set_captain`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptainChange {
    /// Nouveau Capitaine.
    pub email: String,
    /// Capitaine précédent (reste un MULTIPASS ordinaire).
    pub previous: Option<String>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn create_error(e: MultipassError) -> RegisterError {
    match e {
        MultipassError::Exists(_) | MultipassError::IdentityConflict(_) => RegisterError::Conflict(e.to_string()),
        MultipassError::BadEmail(_) | MultipassError::BadSecrets | MultipassError::BadCard(_) | MultipassError::OtherUplanet | MultipassError::HexMismatch => RegisterError::Invalid(e.to_string()),
        other => RegisterError::Internal(other.to_string()),
    }
}

/// Alias d'une adresse générée : minuscules ASCII sans accent, lettres et chiffres, 20 caractères au plus ; `membre` à défaut.
fn guest_alias(raw: Option<&str>) -> String {
    let mut out = String::new();
    for c in raw.unwrap_or("").chars().flat_map(char::to_lowercase) {
        let c = match c {
            'à' | 'â' | 'ä' | 'á' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' => 'i',
            'ô' | 'ö' | 'ó' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() && out.len() < 20 {
            out.push(c);
        }
    }
    if out.is_empty() { "membre".to_owned() } else { out }
}

/// Clé Nostr (hex) que donnent le SALT et le PEPPER d'un MULTIPASS ORIGIN dans l'UPlanet `uplanet` (formule isolée, la même que
/// [`multipass::create_with`]) ; `None` si le calcul échoue.
async fn derived_hex(salt: &Zeroizing<String>, pepper: &Zeroizing<String>, uplanet: &str) -> Option<String> {
    let (salt, pepper, uplanet) = (salt.clone(), pepper.clone(), uplanet.to_owned());
    tokio::task::spawn_blocking(move || {
        let input = astro_core::formula::FormulaInput { salt: &salt, pepper: &pepper, uplanet_name: &uplanet, coop_suffix: None };
        Some(astro_core::formula::KeyFormula::Isolated.credentials(&input).ok()?.seed().ok()?.nostr_keys().ok()?.pubkey_hex())
    })
    .await
    .ok()
    .flatten()
}

/// 6 caractères aléatoires (minuscules et chiffres), tirés sans biais.
fn random_suffix() -> Result<String, getrandom::Error> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(6);
    let mut buf = [0u8; 32];
    while out.len() < 6 {
        getrandom::fill(&mut buf)?;
        // 36 caractères : on rejette au-delà de 252 (= 36 × 7) pour que chacun soit équiprobable.
        out.extend(buf.iter().filter(|b| **b < 252).map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char).take(6 - out.len()));
    }
    Ok(out)
}

impl Registrar {
    /// Service d'inscription de la constellation `uplanet_name`, dossiers de comptes `nostr_root`.
    pub fn new(db: Arc<Db>, nostr_root: PathBuf, uplanet_name: String, token_of: TokenFn, limits: Limits) -> Self {
        Self { db, nostr_root, uplanet_name, captain_hex: None, relays: Vec::new(), station_domain: None, token_of, publish: None, activity: None, limits, recent: Mutex::default(), gate: tokio::sync::Mutex::new(()), require_captain: false, player_file: None, conf_file: None, email_lookup: None, on_hosted: None }
    }

    /// Rappel appelé dès qu'un compte devient hébergé ici (voir le champ `on_hosted`).
    pub fn with_on_hosted(mut self, f: HostedFn) -> Self {
        self.on_hosted = Some(f);
        self
    }

    /// Inscriptions publiques (`/register`, invité) fermées tant que la station n'a pas de Capitaine. Sans cela, sur un
    /// domaine public, un inconnu pourrait prendre l'email du Capitaine avant lui (les emails sont uniques), et chaque
    /// membre inscrit suivrait un Capitaine qui n'existe pas. La ligne de commande (`multipass create --captain`) n'est
    /// pas concernée.
    pub fn require_captain(mut self) -> Self {
        self.require_captain = true;
        self
    }

    /// Capitaine hébergé ici : celui donné au démarrage, sinon celui de la base (créé pendant que la station tourne).
    pub(crate) async fn current_captain(&self) -> Option<String> {
        if let Some(hex) = &self.captain_hex {
            return Some(hex.clone());
        }
        self.db
            .readers()
            .read(|c| Ok(c.query_row("SELECT hex FROM identities WHERE role = 'captain' AND hosted = 1 ORDER BY hex LIMIT 1", [], |r| r.get::<_, String>(0)).optional()?))
            .await
            .ok()
            .flatten()
    }

    /// Fichier `players/.current/.player` à écrire quand le Capitaine est créé depuis la page `/welcome`.
    pub fn with_player_file(mut self, path: Option<PathBuf>) -> Self {
        self.player_file = path;
        self
    }

    /// `station.conf` dont la ligne `captain_email` doit suivre un changement de Capitaine.
    pub fn with_conf_file(mut self, path: Option<PathBuf>) -> Self {
        self.conf_file = path;
        self
    }

    /// Désigne un MULTIPASS **hébergé ici** comme Capitaine (l'ancien redevient un MULTIPASS ordinaire).
    ///
    /// Ordre : `.player` d'abord (l'ancien contenu est gardé), puis la base en une transaction, puis `.g1pub` (s'il était tenu à
    /// jour) et `station.conf`. Si la base refuse, `.player` retrouve sa valeur : jamais deux Capitaines, jamais un Capitaine
    /// sans compte. Le démon ne relit son Capitaine qu'au démarrage : un redémarrage est nécessaire ensuite.
    pub async fn set_captain(&self, hex: &str) -> Result<CaptainChange, RegisterError> {
        let _one_at_a_time = self.gate.lock().await;
        let file = self.player_file.clone().ok_or_else(|| RegisterError::Internal("dossier `players/.current` inconnu".into()))?;
        let h = hex.to_owned();
        let (row, previous) = self
            .db
            .readers()
            .read(move |c| {
                let row = c.query_row("SELECT role, email FROM identities WHERE hex = ?1 AND hosted = 1", [&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).optional()?;
                let previous = c.query_row("SELECT email FROM identities WHERE role = 'captain' AND hosted = 1 AND hex <> ?1 LIMIT 1", [&h], |r| r.get::<_, Option<String>>(0)).optional()?.flatten();
                Ok((row, previous))
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?;
        let (role, email) = row.ok_or_else(|| RegisterError::Invalid("compte non hébergé ici".into()))?;
        let email = email.ok_or_else(|| RegisterError::Invalid("compte sans adresse".into()))?;
        match role.as_str() {
            "captain" => return Err(RegisterError::Conflict(format!("{email} est déjà le Capitaine de cette station"))),
            "multipass" => {}
            _ => return Err(RegisterError::Invalid("seul un MULTIPASS peut devenir Capitaine".into())),
        }
        let io = |f: &Path, e: std::io::Error| RegisterError::Internal(format!("{} : {e}", f.display()));
        let old = std::fs::read_to_string(&file).ok();
        file.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| io(&file, e))?;
        std::fs::write(&file, format!("{email}\n")).map_err(|e| io(&file, e))?;
        let h = hex.to_owned();
        let done = self
            .db
            .writer()
            .transaction(move |tx| {
                tx.execute("UPDATE identities SET role = 'multipass' WHERE role = 'captain' AND hosted = 1 AND hex <> ?1", [&h])?;
                tx.execute("UPDATE identities SET role = 'captain' WHERE hex = ?1 AND hosted = 1", [&h])?;
                Ok(())
            })
            .await;
        if let Err(e) = done {
            let _ = match old {
                Some(text) => std::fs::write(&file, text),
                None => std::fs::remove_file(&file),
            };
            return Err(RegisterError::Internal(format!("rôle de Capitaine non enregistré, rien n'a changé : {e}")));
        }
        // Portefeuille d'exploitation : seulement s'il était déjà tenu à jour, avec celui du nouveau Capitaine.
        let g1pub = file.with_file_name(".g1pub");
        if g1pub.exists() {
            if let Some(key) = std::fs::read_to_string(self.nostr_root.join(&email).join("G1PUBNOSTR")).ok().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
                std::fs::write(&g1pub, format!("{key}\n")).map_err(|e| io(&g1pub, e))?;
            }
        }
        if let Some(conf) = self.conf_file.as_ref().filter(|c| c.exists()) {
            crate::station_domain::set_conf_value(conf, "captain_email", &email).map_err(|e| io(conf, e))?;
        }
        if let Some(bus) = &self.activity {
            bus.publish_to(astro_core::Audience::Captain, "system", "register", format!("{email} est le nouveau Capitaine de la station{} : redémarrez-la pour que le changement soit complet", previous.as_deref().map(|p| format!(" (à la place de {p})")).unwrap_or_default()), None);
        }
        Ok(CaptainChange { email, previous })
    }

    /// Crée le compte du **Capitaine** depuis la page `/welcome`. L'appelant a vérifié le code d'installation ; ici, on
    /// refuse seulement s'il existe déjà un Capitaine. Même résultat que `multipass create --captain`.
    pub async fn register_captain(&self, ip: Option<IpAddr>, email: &str, lang: &str) -> Result<Registered, RegisterError> {
        if self.current_captain().await.is_some() {
            return Err(RegisterError::Conflict("cette station a déjà un Capitaine".into()));
        }
        let email = multipass::normalize_email(email).map_err(|e| RegisterError::Invalid(e.to_string()))?;
        let reg = self.create(ip, vec![email], lang, false, &[]).await?;
        self.db
            .writer()
            .execute("UPDATE identities SET role = 'captain' WHERE hex = ?1", vec![reg.account.hex.clone().into()])
            .await
            .map_err(|e| RegisterError::Internal(format!("rôle de Capitaine non enregistré : {e}")))?;
        if let Some(file) = &self.player_file {
            let written = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(file, format!("{}\n", reg.account.email)));
            written.map_err(|e| RegisterError::Internal(format!("{} : {e}", file.display())))?;
        }
        Ok(reg)
    }

    /// Vrai si l'inscription publique attend la création du Capitaine.
    pub async fn awaiting_captain(&self) -> bool {
        self.require_captain && self.current_captain().await.is_none()
    }

    /// Clé du Capitaine, que chaque nouveau MULTIPASS suit.
    pub fn with_captain(mut self, hex: Option<String>) -> Self {
        self.captain_hex = hex;
        self
    }

    /// Relais annoncés (NIP-65, kind 10002) dans l'événement de naissance de chaque nouveau MULTIPASS.
    pub fn with_relays(mut self, relays: Vec<String>) -> Self {
        self.relays = relays;
        self
    }

    /// Domaine de la station (`--domain`) : repli pour les adresses générées si la configuration coopérative n'en donne pas.
    pub fn with_station_domain(mut self, domain: Option<String>) -> Self {
        self.station_domain = domain;
        self
    }

    /// Publication des événements de naissance.
    pub fn with_publisher(mut self, publish: PublishFn, activity: Option<ActivityBus>) -> Self {
        self.publish = Some(publish);
        self.activity = activity;
        self
    }

    /// `ORIGIN` ou `ẐEN`.
    pub fn constellation(&self) -> &'static str {
        multipass::constellation_label(&self.uplanet_name)
    }

    /// Réglages.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Cette adresse est-elle déjà celle d'un MULTIPASS ou d'un Capitaine **d'une autre station** (DID reçus par le maillage) ?
    pub async fn taken_elsewhere(&self, email: &str) -> Result<bool, RegisterError> {
        let e = email.trim().to_ascii_lowercase();
        self.db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT COUNT(*) FROM identities WHERE hosted = 0 AND role IN ('multipass', 'captain') AND lower(email) = ?1", [&e], |r| r.get::<_, i64>(0))? > 0))
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))
    }

    /// L'adresse est-elle tenue, sur une autre station, par une autre clé que `hex` ?
    async fn held_by_other(&self, email: &str, hex: &str) -> Result<bool, RegisterError> {
        let (e, h) = (email.trim().to_ascii_lowercase(), hex.to_owned());
        self.db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT COUNT(*) FROM identities WHERE hosted = 0 AND role IN ('multipass', 'captain') AND lower(email) = ?1 AND hex <> ?2", [&e, &h], |r| r.get::<_, i64>(0))? > 0))
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))
    }

    /// Branche la recherche de l'adresse chez les stations sœurs (voir [`EmailLookupSlot`]).
    pub fn with_email_lookup(mut self, slot: EmailLookupSlot) -> Self {
        self.email_lookup = Some(slot);
        self
    }

    /// Comme [`Registrar::taken_elsewhere`], mais si la base ne connaît pas l'adresse, la station la demande d'abord aux
    /// relais de ses stations sœurs : le crawl ne rapporte que le cercle social et les Capitaines, si bien qu'un simple membre
    /// d'une station voisine passerait inaperçu. Une station sœur muette n'empêche pas l'inscription ; si aucune n'a répondu,
    /// le Capitaine en est averti.
    pub async fn taken_anywhere(&self, email: &str) -> Result<bool, RegisterError> {
        if self.taken_elsewhere(email).await? {
            return Ok(true);
        }
        let Some(lookup) = self.email_lookup.as_ref().and_then(|s| s.get()).cloned() else { return Ok(false) };
        let probe = lookup(email.to_owned()).await;
        if let Some(bus) = &self.activity {
            if let Some(e) = &probe.error {
                bus.publish_to(astro_core::Audience::Captain, "alert", "register", format!("{email} : adresse trouvée chez une station sœur mais non enregistrée ici ({e})"), None);
            } else if probe.asked > 0 && probe.answered == 0 {
                bus.publish_to(astro_core::Audience::Captain, "alert", "register", format!("{email} : aucune des {} stations sœurs n'a répondu à temps ; l'adresse n'a pas pu être vérifiée chez elles", probe.asked), None);
            }
        }
        if probe.found == 0 {
            return Ok(false);
        }
        self.taken_elsewhere(email).await
    }

    /// Première variante `base+<texte>@domaine` libre (ici comme ailleurs). `tag` : texte choisi par le titulaire ; sans lui,
    /// le nom de la machine.
    pub async fn suggest_email(&self, email: &str, tag: Option<&str>) -> String {
        let base = email_alias::base_email(email);
        let (local, domain) = base.split_once('@').unwrap_or((&base, ""));
        let pattern = format!("{}%@{}", local.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"), domain.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let known: std::collections::HashSet<String> = self
            .db
            .readers()
            .read(move |c| {
                let mut st = c.prepare("SELECT lower(email) FROM identities WHERE email IS NOT NULL AND lower(email) LIKE ?1 ESCAPE '\\'")?;
                let rows = st.query_map([&pattern], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?;
                Ok(rows)
            })
            .await
            .unwrap_or_default();
        let default_tag = crate::init::hostname().split('.').next().unwrap_or("station").to_owned();
        let tag = tag.map_or(default_tag, str::to_owned);
        let root = self.nostr_root.clone();
        email_alias::suggest(email, &tag, &|c| known.contains(c) || root.join(c).exists())
    }

    /// MULTIPASS hébergés ici.
    pub async fn hosted_accounts(&self) -> Result<u64, RegisterError> {
        self.db
            .readers()
            .read(|c| Ok(c.query_row("SELECT COUNT(*) FROM identities WHERE hosted = 1 AND role = 'multipass'", [], |r| r.get::<_, i64>(0))?))
            .await
            .map(|n| u64::try_from(n).unwrap_or(0))
            .map_err(|e| RegisterError::Internal(e.to_string()))
    }

    /// Limite de débit : au plus `per_ip_per_hour` inscriptions par adresse et par heure glissante.
    fn throttle(&self, ip: Option<IpAddr>, at: u64) -> Result<(), RegisterError> {
        let (Some(ip), true) = (ip, self.limits.per_ip_per_hour > 0) else { return Ok(()) };
        let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        recent.retain(|_, v| {
            v.retain(|t| at.saturating_sub(*t) < 3_600);
            !v.is_empty()
        });
        let hits = recent.entry(astro_relay::limits::source(ip)).or_default();
        if hits.len() >= self.limits.per_ip_per_hour {
            let oldest = hits.iter().min().copied().unwrap_or(at);
            return Err(RegisterError::RateLimited((3_600 - at.saturating_sub(oldest)).div_ceil(60).max(1)));
        }
        hits.push(at);
        Ok(())
    }

    /// Crée un MULTIPASS. `ip` est l'adresse du client (absente en ligne de commande : pas de limite de débit).
    pub async fn register(&self, ip: Option<IpAddr>, email: &str, lang: &str) -> Result<Registered, RegisterError> {
        if !self.limits.open {
            return Err(RegisterError::Closed);
        }
        if self.awaiting_captain().await {
            return Err(RegisterError::NoCaptain);
        }
        let email = multipass::normalize_email(email).map_err(|e| RegisterError::Invalid(e.to_string()))?;
        self.create(ip, vec![email], lang, false, &[]).await
    }

    /// Crée un MULTIPASS à la demande du **Capitaine** (interface web, Membres) : même chemin que l'inscription publique, mais
    /// valable inscriptions fermées. Le quota de comptes s'applique ; l'adresse prise sur une autre station reçoit la proposition
    /// `+<texte>` ([`RegisterError::EmailElsewhere`]).
    pub async fn register_for_captain(&self, email: &str, lang: &str) -> Result<Registered, RegisterError> {
        let email = multipass::normalize_email(email).map_err(|e| RegisterError::Invalid(e.to_string()))?;
        self.create(None, vec![email], lang, false, &[]).await
    }

    /// Comme [`Self::register_for_captain`], pour rouvrir le portefeuille dérivé d'un membre dont la liste (rétablie avec son
    /// MULTIPASS) connaît déjà ces clés (`known`) : c'est le même compte qui revient, sans naissance ni seconde primale, même
    /// quand aucune station sœur ne le connaît plus (l'ancienne a brûlé).
    pub async fn reopen_for_captain(&self, email: &str, lang: &str, known: &[String]) -> Result<Registered, RegisterError> {
        let email = multipass::normalize_email(email).map_err(|e| RegisterError::Invalid(e.to_string()))?;
        self.create(None, vec![email], lang, false, known).await
    }

    /// Crée un MULTIPASS **invité** pour quelqu'un qui préfère ne pas donner son email : l'adresse `<alias>-<6 caractères>@<domaine>`
    /// est un identifiant UPlanet (nostr et IPFS) ; la station ne crée aucune boîte aux lettres (le domaine étant celui de la zone OVH, une messagerie SMTP/IMAP pourra la servir plus tard). L'unicité est contrôlée (nouveau tirage en cas de collision).
    pub async fn register_guest(&self, ip: Option<IpAddr>, alias: Option<&str>, lang: &str) -> Result<Registered, RegisterError> {
        if !self.limits.open {
            return Err(RegisterError::Closed);
        }
        if self.awaiting_captain().await {
            return Err(RegisterError::NoCaptain);
        }
        let (domain, base) = (self.mail_domain().await, guest_alias(alias));
        let mut candidates = Vec::new();
        for _ in 0..5 {
            let email = format!("{base}-{}@{domain}", random_suffix().map_err(|e| RegisterError::Internal(e.to_string()))?);
            candidates.push(multipass::normalize_email(&email).map_err(|e| RegisterError::Internal(e.to_string()))?);
        }
        self.create(ip, candidates, lang, true, &[]).await
    }

    /// Rétablit sur cette station un MULTIPASS **existant** (panne de son ancienne station, ou déménagement) depuis sa carte
    /// secrète : même clé, donc mêmes amis, mêmes fichiers et même identité.
    ///
    /// Aucun événement de naissance n'est publié (profil et contacts sont remplaçables : ils écraseraient les vrais). Le compte
    /// est marqué « restauration en cours » : la station retrouve ses événements par le crawl, puis demande à chaque proche
    /// ses sauvegardes et annonce sa nouvelle station d'accueil ([`crate::private_backup`]). Tant que le manifeste n'est
    /// pas rétabli, aucun manifeste vide n'est publié : il remplacerait celui que les amis détiennent.
    pub async fn recover(&self, ip: Option<IpAddr>, recovery: &Recovery, lang: &str) -> Result<Registered, RegisterError> {
        if !self.limits.open {
            return Err(RegisterError::Closed);
        }
        let _one_at_a_time = self.gate.lock().await;
        if self.limits.max_accounts > 0 && self.hosted_accounts().await? >= self.limits.max_accounts {
            return Err(RegisterError::Full);
        }
        let at = now();
        self.throttle(ip, at)?;
        let (root, name, lang) = (self.nostr_root.clone(), self.uplanet_name.clone(), lang.to_owned());
        let (wanted, given) = (recovery.card.clone(), recovery.shares.clone());
        let account = tokio::task::spawn_blocking(move || {
            let account = multipass::recover(&root, &wanted, &name, &lang)?;
            // Parts retrouvées d'après les deux données (P1 et P3 restent valables) ; une ancienne carte complète donne un nouveau découpage.
            let shares = match given {
                Some(s) => s,
                None => share::split_card(&wanted)?,
            };
            match share::write_shares(&account.dir, &shares) {
                Ok(()) => Ok((account, shares)),
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&account.dir);
                    Err(e)
                }
            }
        })
        .await
        .map_err(|e| RegisterError::Internal(e.to_string()))?
        .map_err(create_error)?;
        let (account, shares) = account;

        let (hex, email, formula) = (account.hex.clone(), account.email.clone(), account.formula.as_str());
        let stored = self
            .db
            .writer()
            .transaction(move |tx| {
                astro_db::apply_statements(tx, &[Projector::mark_hosted(&hex, "multipass"), astro_dav::auth::bump_token_epoch(&hex)])?;
                // Sa liste de contacts est souvent déjà là : le secours par les gardiens l'a fait rapatrier par le crawl AVANT que le
                // compte ne soit hébergé ici, et la projection d'un kind 3 n'écrit le graphe social que d'un compte hébergé. Sans
                // cette reprise, le compte rétabli n'avait aucun ami, et la restauration attendait sans fin « la liste d'amis ».
                let contacts = {
                    let mut st = tx.prepare("SELECT id, pubkey, kind, created_at, content, sig, tags FROM nostr_events WHERE pubkey = ?1 AND kind = 3 ORDER BY created_at DESC LIMIT 1")?;
                    let mut rows = st.query([&hex])?;
                    match rows.next()? {
                        Some(r) => Some(astro_db::events::row_to_event(r)?),
                        None => None,
                    }
                };
                if let Some(e) = contacts {
                    astro_db::apply_statements(tx, &Projector::plan(&e).map_err(|err| astro_db::DbError::Corrupt(err.to_string()))?)?;
                }
                // La génération du jeton **monte** : un compte qui revient sur une station qu'il avait quittée ne fait jamais revivre
                // un ancien jeton (le remettre à 0 redonnerait le premier).
                let epoch: i64 = tx.query_row("SELECT CAST(value AS INTEGER) FROM kv WHERE scope = 'token_epoch' AND key = ?1", [&hex], |r| r.get(0))?;
                tx.execute("UPDATE identities SET email = ?2, key_formula = ?3 WHERE hex = ?1", rusqlite::params![hex, email, formula])?;
                tx.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES ('restore', ?1, 'pending', ?2)", rusqlite::params![hex, i64::try_from(at).unwrap_or(0)])?;
                Ok(epoch)
            })
            .await
            .map_err(|e| e.to_string());
        let epoch = match stored {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&account.dir);
                return Err(if e.contains("UNIQUE") { RegisterError::Conflict(format!("{} a déjà un MULTIPASS", account.email)) } else { RegisterError::Internal(e) });
            }
        };
        if let Some(f) = &self.on_hosted {
            f(&account.hex);
        }
        if let Some(bus) = &self.activity {
            bus.publish_to(astro_core::Audience::Captain, "system", "register", format!("MULTIPASS {} rétabli depuis sa carte secrète (restauration en cours, {})", account.email, self.constellation()), None);
        }
        // Jeton de la génération en vigueur (même calcul que `astro_dav::auth::account_token`).
        let token = (self.token_of)(&format!("{}#{epoch}", account.hex));
        let card = shares.iter().find(|s| s.index == 1).map(share::SecretShare::to_text).unwrap_or_default();
        Ok(Registered { account, token, constellation: self.constellation(), guest: false, card, derived: false })
    }

    /// Enregistre (ou efface, `None`) la position d'un compte hébergé, **arrondie à la maille UMAP** (0,01°, ≈ 1 km, comme `makecoord` d'Astroport.ONE) : la
    /// station ne garde jamais la position exacte. Écrit aussi les fichiers `GPS` et `ZUMAP` du compte, au format
    /// d'Astroport.ONE (`NOSTR.UMAP.refresh.sh` les lit encore). Renvoie la maille (`_43.60_1.44`).
    pub async fn set_position(&self, hex: &str, pos: Option<(f64, f64)>) -> Result<Option<String>, RegisterError> {
        let cell = match pos {
            Some((lat, lon)) => {
                if !(lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)) {
                    return Err(RegisterError::Invalid("position hors du globe".into()));
                }
                // Maille UMAP : arrondi à 0,01° comme `makecoord` (`printf %.2f`) d'Astroport.ONE.
                let umap = crate::geo_lease::cells_of(lat, lon)[0].clone();
                let (la, lo) = crate::geo_lease::center(&umap).ok_or_else(|| RegisterError::Invalid("position hors du globe".into()))?;
                Some((la, lo, umap))
            }
            None => None,
        };
        let h = hex.to_owned();
        let email: Option<String> = self
            .db
            .readers()
            .read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT email FROM identities WHERE hex = ?1 AND hosted = 1", [&h], |r| r.get::<_, Option<String>>(0)))?.flatten()))
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?;
        let (h, c2) = (hex.to_owned(), cell.clone());
        self.db
            .writer()
            .transaction(move |tx| {
                match &c2 {
                    Some((la, lo, u)) => tx.execute("UPDATE identities SET lat = ?2, lon = ?3, umap = ?4 WHERE hex = ?1 AND hosted = 1", rusqlite::params![h, la, lo, u])?,
                    None => tx.execute("UPDATE identities SET lat = NULL, lon = NULL, umap = NULL WHERE hex = ?1 AND hosted = 1", [&h])?,
                };
                Ok(())
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?;
        if let Some(email) = email {
            let dir = self.nostr_root.join(&email);
            let c3 = cell.clone();
            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                if !dir.is_dir() {
                    return Ok(());
                }
                match c3 {
                    Some((la, lo, u)) => {
                        std::fs::write(dir.join("GPS"), format!("LAT={la:.2}; LON={lo:.2};\n"))?;
                        std::fs::write(dir.join("ZUMAP"), format!("{u}\n"))?;
                    }
                    None => {
                        for f in ["GPS", "ZUMAP"] {
                            match std::fs::remove_file(dir.join(f)) {
                                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                                _ => {}
                            }
                        }
                    }
                }
                Ok(())
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?
            .map_err(|e| RegisterError::Internal(format!("position non écrite dans le dossier du compte : {e}")))?;
        }
        Ok(cell.map(|c| c.2))
    }

    /// Éjecte un MULTIPASS **créé ici** qui n'a jamais prouvé la réception de ses clés (aucune connexion) en 24 h, et n'a
    /// donc jamais reçu de transaction primale. Le dossier des clés n'est pas effacé mais rangé dans la corbeille
    /// (`~/.zen/game/trash/ejected/<email>.<date>`, effacée après 30 jours, voir [`crate::trash`]) ; le compte cesse d'être
    /// hébergé ici et l'adresse peut se réinscrire.
    pub async fn eject(&self, hex: &str) -> Result<String, RegisterError> {
        let at = i64::try_from(now()).unwrap_or(0);
        let email = self.ejectable(hex).await?;
        let dir = self.nostr_root.join(&email);
        let game = self.nostr_root.parent().map_or_else(|| self.nostr_root.clone(), Path::to_path_buf);
        let (dir2, name) = (dir.clone(), email.clone());
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            if dir2.is_dir() {
                crate::trash::put(&game, "ejected", &name, &dir2, at)?;
            }
            Ok(())
        })
        .await
        .map_err(|e| RegisterError::Internal(e.to_string()))?
        .map_err(|e| RegisterError::Internal(format!("dossier {} non rangé : {e}", dir.display())))?;
        let h = hex.to_owned();
        self.db
            .writer()
            .transaction(move |tx| {
                tx.execute("DELETE FROM identities WHERE hex = ?1 AND hosted = 1", [&h])?;
                tx.execute("DELETE FROM kv WHERE key = ?1 AND scope IN ('member_born', 'member_proof', 'member_primo', 'token_epoch', 'guest', 'lifecycle')", [&h])?;
                Ok(())
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?;
        if let Some(bus) = &self.activity {
            bus.publish_to(astro_core::Audience::Captain, "system", "register", format!("MULTIPASS {email} éjecté (aucune connexion en 24 h) ; clés dans la corbeille (trash/ejected, 30 jours)"), None);
        }
        Ok(email)
    }

    /// Le compte peut-il être retiré (MULTIPASS sans activité depuis 30 jours, [`crate::member_activity`]) ? Renvoie son email.
    pub async fn removable(&self, hex: &str) -> Result<String, RegisterError> {
        let at = i64::try_from(now()).unwrap_or(0);
        let h = hex.to_owned();
        let (role, email, last) = self
            .db
            .readers()
            .read(move |c| {
                let row = rusqlite::OptionalExtension::optional(c.query_row("SELECT role, email FROM identities WHERE hex = ?1 AND hosted = 1", [&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))))?;
                let (last, _) = crate::member_activity::read(c, &h, at)?;
                Ok(row.map(|(role, email)| (role, email, last)))
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?
            .ok_or_else(|| RegisterError::Invalid("compte non hébergé ici".into()))?;
        crate::member_activity::removable(&role, last, at).map_err(RegisterError::Invalid)?;
        email.ok_or_else(|| RegisterError::Internal("compte sans email".into()))
    }

    /// Retire un MULTIPASS resté sans activité plus de 30 jours : ses clés vont dans la corbeille
    /// (`trash/removed/<email>.<date>`, effacée après 30 jours), il cesse d'être hébergé ici ; ses fichiers restent.
    /// Réversible pendant 30 jours (voir [`crate::member_activity`]).
    pub async fn remove_inactive(&self, hex: &str) -> Result<String, RegisterError> {
        let at = i64::try_from(now()).unwrap_or(0);
        let email = self.removable(hex).await?;
        let dir = self.nostr_root.join(&email);
        let game = self.nostr_root.parent().map_or_else(|| self.nostr_root.clone(), Path::to_path_buf);
        let (dir2, name) = (dir.clone(), email.clone());
        let aside = tokio::task::spawn_blocking(move || -> std::io::Result<Option<PathBuf>> { if dir2.is_dir() { crate::trash::put(&game, crate::member_activity::TRASH_REASON, &name, &dir2, at).map(Some) } else { Ok(None) } })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?
            .map_err(|e| RegisterError::Internal(format!("dossier {} non rangé : {e}", dir.display())))?;
        let h = hex.to_owned();
        self.db
            .writer()
            .transaction(move |tx| {
                tx.execute("UPDATE identities SET hosted = 0 WHERE hex = ?1 AND hosted = 1", [&h])?;
                tx.execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('member_removed', ?1, ?2, ?2) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at", rusqlite::params![h, at])?;
                Ok(())
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?;
        if let Some(bus) = &self.activity {
            let place = aside.map_or_else(|| "aucun dossier de clés ici".to_owned(), |p| format!("clés dans {} (30 jours)", p.display()));
            bus.publish_to(astro_core::Audience::Captain, "system", "register", format!("MULTIPASS {email} retiré par le Capitaine (plus de 30 jours sans activité) ; {place} ; ses fichiers restent"), None);
        }
        Ok(email)
    }

    /// Le compte peut-il être **supprimé complètement** ([`crate::member_purge`]) ? Tout MULTIPASS hébergé ici ou déjà retiré,
    /// sans attente (le Capitaine fait beaucoup d'essais) : jamais le Capitaine. La garde est la confirmation par l'adresse
    /// retapée (`account_delete`) ; ses Ğ1 reviennent d'abord à la coopérative. Renvoie son email.
    pub async fn deletable(&self, hex: &str) -> Result<String, RegisterError> {
        let h = hex.to_owned();
        let (role, email, hosted, removed) = self
            .db
            .readers()
            .read(move |c| {
                Ok(c.query_row("SELECT role, email, hosted, EXISTS (SELECT 1 FROM kv WHERE scope = 'member_removed' AND key = ?1) FROM identities WHERE hex = ?1", [&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?, r.get::<_, bool>(3)?))).optional()?)
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?
            .ok_or_else(|| RegisterError::Invalid("compte inconnu ici".into()))?;
        if !(hosted || removed) {
            return Err(RegisterError::Invalid("compte qui n'est pas hébergé ici : rien à supprimer".into()));
        }
        if role != "multipass" {
            return Err(RegisterError::Invalid("seul un MULTIPASS peut être supprimé".into()));
        }
        email.ok_or_else(|| RegisterError::Internal("compte sans email".into()))
    }

    /// Efface pour de bon les dossiers de clés du compte (vivant et corbeille). Dernière étape d'une suppression complète.
    pub async fn delete_keys(&self, email: &str) -> Result<usize, RegisterError> {
        let dirs = crate::member_purge::key_dirs(&self.nostr_root, email);
        let n = dirs.len();
        tokio::task::spawn_blocking(move || dirs.iter().try_for_each(std::fs::remove_dir_all))
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?
            .map_err(|e| RegisterError::Internal(format!("clés du compte non effacées : {e}")))?;
        Ok(n)
    }

    /// Dossier des comptes (`~/.zen/game/nostr`).
    pub fn nostr_root(&self) -> &Path {
        &self.nostr_root
    }

    /// Nom de la constellation (`UPLANETNAME`).
    pub fn uplanet_name(&self) -> &str {
        &self.uplanet_name
    }

    /// Le compte peut-il être éjecté ? Renvoie son email. Voir [`Self::eject`].
    pub async fn ejectable(&self, hex: &str) -> Result<String, RegisterError> {
        let at = i64::try_from(now()).unwrap_or(0);
        let h = hex.to_owned();
        let (role, email, onboarding) = self
            .db
            .readers()
            .read(move |c| {
                let row = rusqlite::OptionalExtension::optional(c.query_row("SELECT role, email FROM identities WHERE hex = ?1 AND hosted = 1", [&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))))?;
                let ob = crate::member_primo::onboarding(c, &h)?;
                Ok(row.map(|(role, email)| (role, email, ob)))
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?
            .ok_or_else(|| RegisterError::Invalid("compte non hébergé ici".into()))?;
        if role != "multipass" {
            return Err(RegisterError::Invalid("seul un MULTIPASS peut être éjecté".into()));
        }
        let Some(ob) = onboarding else { return Err(RegisterError::Invalid("compte antérieur à cette station : il ne s'éjecte pas d'ici".into())) };
        if !ob.ejectable(at) {
            return Err(RegisterError::Invalid(if ob.proved_at.is_some() || ob.primo.is_some() { "ce compte s'est déjà connecté : il ne s'éjecte pas".into() } else { "attendez 24 h après la création : le membre n'a peut-être pas encore ouvert son espace".into() }));
        }
        email.ok_or_else(|| RegisterError::Internal("compte sans email".into()))
    }

    /// Domaine des adresses générées : la zone OVH (`OVH_ZONE`) de la configuration coopérative, sinon le domaine de la station
    /// (`--domain`), sinon `uplanet.local`.
    pub async fn mail_domain(&self) -> String {
        if let Some(d) = crate::coop_config::domain(&self.db, &self.uplanet_name).await {
            return d;
        }
        self.station_domain.clone().filter(|d| crate::coop_config::valid_domain(d)).unwrap_or_else(|| "uplanet.local".to_owned())
    }

    /// MULTIPASS ORIGIN de la même personne, quand ORIGIN tourne dans ce processus et que cette UPlanet n'est pas ORIGIN :
    /// son dossier, son SALT et son PEPPER (`.multipass.json`). L'adresse `nom+texte@…` (variante prise quand l'adresse est
    /// tenue par une autre station de l'UPlanet) renvoie au compte `nom@…`.
    fn origin_card(&self, email: &str) -> Option<(PathBuf, Zeroizing<String>, Zeroizing<String>)> {
        if crate::init::is_origin(&self.uplanet_name) {
            return None;
        }
        let root = crate::hosting_payer::origin_nostr_root(&self.db)?;
        let base = match email.split_once('@') {
            Some((local, domain)) => format!("{}@{domain}", local.split('+').next().unwrap_or(local)),
            None => email.to_owned(),
        };
        [email.to_owned(), base].into_iter().find_map(|e| {
            let dir = root.join(&e);
            let text = Zeroizing::new(std::fs::read_to_string(dir.join(".multipass.json")).ok()?);
            let card: serde_json::Value = serde_json::from_str(&text).ok()?;
            let field = |k: &str| card[k].as_str().filter(|v| !v.is_empty()).map(|v| Zeroizing::new(v.to_owned()));
            Some((dir, field("salt")?, field("pepper")?))
        })
    }

    /// Crée le compte avec la première des adresses `emails` qui est libre. Dans une UPlanet Ẑen, le compte d'une personne qui
    /// a son MULTIPASS sur ORIGIN ici en est **dérivé** ([`Registered::derived`]) : une seule clé de secours pour toutes ses
    /// UPlanet, et restaurer son MULTIPASS ORIGIN retrouve aussi ses portefeuilles Ẑen.
    async fn create(&self, ip: Option<IpAddr>, emails: Vec<String>, lang: &str, guest: bool, known: &[String]) -> Result<Registered, RegisterError> {
        let _one_at_a_time = self.gate.lock().await;
        if self.limits.max_accounts > 0 && self.hosted_accounts().await? >= self.limits.max_accounts {
            return Err(RegisterError::Full);
        }
        // Le débit est compté avant le travail coûteux (scrypt) : un client qui insiste n'use pas le processeur.
        let at = now();
        self.throttle(ip, at)?;
        let origin = match emails.as_slice() {
            [email] if !guest => self.origin_card(email),
            _ => None,
        };
        // Une adresse déjà prise sur une autre station : on propose `+<texte>` au lieu de créer deux comptes pour un même email.
        // Sauf si c'est le compte DÉRIVÉ de cette même personne qui la tient (sa station a été détruite, ou elle déménage) :
        // mêmes clés, donc le même compte qui revient, pas un doublon. Il revient sans naissance (ni profil par défaut publié par-dessus le
        // sien, ni seconde transaction primale), comme un MULTIPASS rétabli.
        let mut returning = false;
        // Portefeuille dérivé déjà inscrit dans la liste du membre : ses clés sont celles d'avant, c'est lui qui revient.
        if let Some((_, salt, pepper)) = &origin
            && !known.is_empty()
            && derived_hex(salt, pepper, &self.uplanet_name).await.is_some_and(|hex| known.contains(&hex))
        {
            returning = true;
        }
        if let [email] = emails.as_slice() {
            if !returning && !guest && self.taken_anywhere(email).await? {
                let own = match &origin {
                    Some((_, salt, pepper)) => derived_hex(salt, pepper, &self.uplanet_name).await,
                    None => None,
                };
                match own {
                    Some(hex) if !self.held_by_other(email, &hex).await? => returning = true,
                    _ => return Err(RegisterError::EmailElsewhere { suggestion: self.suggest_email(email, None).await, email: email.clone() }),
                }
            }
        }
        let mut created = None;
        let last = emails.len().saturating_sub(1);
        for (i, email) in emails.into_iter().enumerate() {
            let (root, name, lang, from) = (self.nostr_root.clone(), self.uplanet_name.clone(), lang.to_owned(), origin.clone());
            let result = tokio::task::spawn_blocking(move || {
                if let Some((dir, salt, pepper)) = from {
                    // Dérivé du MULTIPASS ORIGIN : mêmes SALT et PEPPER, autre UPlanet donc autres clés ; le PASS est celui d'ORIGIN.
                    let account = multipass::create_with(&root, &email, &name, &lang, &salt, &pepper)?;
                    if let Err(e) = crate::hosting_payer::share_pass(&dir.join(".pass"), &account.dir.join(".pass")) {
                        let _ = std::fs::remove_dir_all(&account.dir);
                        return Err(MultipassError::Io { path: account.dir.join(".pass"), why: format!("PASS d'ORIGIN non relié : {e}") });
                    }
                    return Ok((account, Vec::new()));
                }
                let account = multipass::create(&root, &email, &name, &lang)?;
                // La clé de secours en trois parts est écrite avec le compte : P1 pour le membre, P2 gardée ici, P3 pour ses amis.
                let shares = share::split_card(&multipass::SecretCard::of(&account, &name)).and_then(|s| share::write_shares(&account.dir, &s).map(|()| s));
                match shares {
                    Ok(s) => Ok((account, s)),
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&account.dir);
                        Err(e)
                    }
                }
            })
            .await
            .map_err(|e| RegisterError::Internal(e.to_string()))?;
            match result {
                Ok(pair) => {
                    created = Some(pair);
                    break;
                }
                Err(MultipassError::Exists(_) | MultipassError::IdentityConflict(_)) if i < last => {}
                Err(e) => return Err(create_error(e)),
            }
        }
        let (account, shares) = created.ok_or_else(|| RegisterError::Internal("aucune adresse libre".into()))?;

        let captain = self.current_captain().await;
        let events = if returning { Vec::new() } else { multipass::birth_events(&account, &self.uplanet_name, captain.as_deref(), &self.relays, at).map_err(|e| RegisterError::Internal(e.to_string()))? };
        // Un compte qui revient ne republie rien (son profil et son DID existent déjà) : sa ligne d'identité est remplie ici,
        // sinon elle resterait vide tant que le crawl n'a pas rapporté son DID d'une station sœur (scénario de perte totale :
        // portefeuille Ẑen rouvert sans adresse Ğ1, 3.13.2).
        let known_fields = returning.then(|| [account.email.clone(), account.npub.clone(), account.g1_v1.clone(), account.lang.clone()]);
        if let Err(e) = self.store(&account.hex, &events, guest, !returning, known_fields).await {
            // Base refusée : on retire le dossier, l'adresse pourra se réinscrire.
            let _ = std::fs::remove_dir_all(&account.dir);
            return Err(if e.contains("UNIQUE") { RegisterError::Conflict(format!("{} a déjà un MULTIPASS", account.email)) } else { RegisterError::Internal(e) });
        }
        if let Some(f) = &self.on_hosted {
            f(&account.hex);
        }
        if let Some(publish) = self.publish.clone() {
            let activity = self.activity.clone();
            let who = account.email.clone();
            tokio::spawn(async move {
                for e in events {
                    if let Err(why) = publish(e).await {
                        if let Some(bus) = &activity {
                            bus.publish_to(astro_core::Audience::Captain, "alert", "register", format!("MULTIPASS {who} : événement de naissance non publié ({why})"), None);
                        }
                    }
                }
            });
        }
        if let Some(bus) = &self.activity {
            bus.publish_to(astro_core::Audience::Captain, "system", "register", format!("nouveau MULTIPASS {}{} ({})", account.email, if guest { " [invité]" } else { "" }, self.constellation()), None);
        }
        let token = (self.token_of)(&account.hex);
        let card = shares.iter().find(|s| s.index == 1).map(share::SecretShare::to_text).unwrap_or_default();
        Ok(Registered { account, token, constellation: self.constellation(), guest, card, derived: origin.is_some() })
    }

    /// Compte hébergé, événements de naissance et leur projection : une transaction.
    /// `born` : compte né ici (marque `member_born`, transaction primale à la première connexion) ; faux pour un compte qui revient.
    /// `known` : `[email, npub, clé Ğ1, langue]` d'un compte qui revient sans événement de naissance.
    async fn store(&self, hex: &str, events: &[Event], guest: bool, born: bool, known: Option<[String; 4]>) -> Result<(), String> {
        let (hex, events) = (hex.to_owned(), events.to_vec());
        self.db
            .writer()
            .transaction(move |tx| {
                astro_db::apply_statements(tx, &[Projector::mark_hosted(&hex, "multipass")])?;
                if let Some([email, npub, g1, lang]) = &known {
                    tx.execute(
                        "UPDATE identities SET email = COALESCE(email, ?2), npub = COALESCE(npub, ?3), g1pub_nostr = COALESCE(g1pub_nostr, ?4), lang = COALESCE(lang, ?5) WHERE hex = ?1",
                        rusqlite::params![hex, email, npub, g1, lang],
                    )?;
                }
                // Un compte (re)créé repart à la génération 0 du jeton (celle que `token_of` calcule).
                tx.execute("DELETE FROM kv WHERE scope = 'token_epoch' AND key = ?1", [&hex])?;
                if guest {
                    tx.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES ('guest', ?1, '1', ?2)", rusqlite::params![hex, i64::try_from(now()).unwrap_or(0)])?;
                }
                // Naissance ici : la transaction primale attendra la première connexion (crate::member_primo).
                if born {
                    let at = i64::try_from(now()).unwrap_or(0);
                    tx.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?3)", rusqlite::params![crate::member_primo::BORN_SCOPE, hex, at])?;
                }
                for e in &events {
                    astro_db::events::insert_event(tx, e)?;
                    astro_db::apply_statements(tx, &Projector::plan(e).map_err(|err| astro_db::DbError::Corrupt(err.to_string()))?)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_registration_is_for_origin_unless_a_zen_uplanet_reopens_it() {
        assert!(public_register_open(true, false, false), "ORIGIN : ouverte");
        assert!(!public_register_open(true, true, false), "ORIGIN : --no-register la ferme");
        assert!(!public_register_open(false, false, false), "UPlanet Ẑen ou Â : fermée par défaut");
        assert!(public_register_open(false, false, true), "--open-register la rouvre");
        assert!(!public_register_open(false, true, true), "--no-register l'emporte");
    }

    fn setup(tag: &str, limits: Limits) -> (PathBuf, Arc<Db>, Registrar) {
        let dir = std::env::temp_dir().join(format!("astroportd-register-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let r = Registrar::new(db.clone(), dir.join("nostr"), "0".repeat(64), Arc::new(|hex| format!("jeton-{}", &hex[..8])), limits).with_captain(Some("cd".repeat(32)));
        (dir, db, r)
    }

    #[tokio::test]
    async fn the_neighbourhood_is_rounded_and_an_account_never_used_can_be_ejected_after_a_day() {
        let (dir, db, r) = setup("eject", Limits::default());
        let reg = r.register(None, "bob@exemple.org", "fr").await.unwrap();
        let hex = reg.account.hex.clone();
        // Position arrondie à la maille UMAP, jamais exacte ; fichiers du legacy écrits.
        assert_eq!(r.set_position(&hex, Some((43.60789, 1.44321))).await.unwrap().as_deref(), Some("_43.61_1.44"));
        assert_eq!(std::fs::read_to_string(dir.join("nostr/bob@exemple.org/ZUMAP")).unwrap().trim(), "_43.61_1.44");
        assert!(r.set_position(&hex, Some((123.0, 0.0))).await.is_err(), "hors du globe");
        // Trop tôt : refusé.
        assert!(matches!(r.eject(&hex).await, Err(RegisterError::Invalid(_))));
        // 25 h plus tard, sans aucune connexion : éjecté, clés rangées, adresse libre.
        let old = i64::try_from(now()).unwrap() - 25 * 3600;
        db.writer().execute("UPDATE kv SET value = ?2 WHERE scope = 'member_born' AND key = ?1", vec![hex.clone().into(), old.to_string().into()]).await.unwrap();
        assert_eq!(r.eject(&hex).await.unwrap(), "bob@exemple.org");
        assert!(!dir.join("nostr/bob@exemple.org").exists());
        assert_eq!(std::fs::read_dir(dir.join("trash/ejected")).unwrap().count(), 1);
        assert!(r.register(None, "bob@exemple.org", "fr").await.is_ok(), "l'adresse se réinscrit");
        // Un compte qui s'est connecté ne s'éjecte pas.
        let hex2 = r.register(None, "carol@exemple.org", "fr").await.unwrap().account.hex;
        db.writer().execute("UPDATE kv SET value = ?2 WHERE scope = 'member_born' AND key = ?1", vec![hex2.clone().into(), old.to_string().into()]).await.unwrap();
        db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('member_proof', ?1, '1', 0)", vec![hex2.clone().into()]).await.unwrap();
        assert!(r.eject(&hex2).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_account_is_removed_only_after_a_month_without_activity_and_its_keys_wait_in_the_trash() {
        let (dir, db, r) = setup("remove", Limits::default());
        let hex = r.register(None, "dave@exemple.org", "fr").await.unwrap().account.hex;
        // Compte neuf : sa création compte comme activité.
        assert!(matches!(r.remove_inactive(&hex).await, Err(RegisterError::Invalid(_))), "créé à l'instant");
        // Tout ce qu'il a laissé date de 40 jours…
        let old = i64::try_from(now()).unwrap() - 40 * 86_400;
        db.writer().execute("UPDATE kv SET value = ?2 WHERE scope = 'member_born' AND key = ?1", vec![hex.clone().into(), old.to_string().into()]).await.unwrap();
        db.writer().execute("UPDATE identities SET created_at = ?2 WHERE hex = ?1", vec![hex.clone().into(), old.into()]).await.unwrap();
        db.writer().execute("UPDATE nostr_events SET created_at = ?2 WHERE pubkey = ?1", vec![hex.clone().into(), old.into()]).await.unwrap();
        // … mais il s'est connecté il y a 29 jours : refusé.
        let recent = i64::try_from(now()).unwrap() - 29 * 86_400;
        db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('member_seen', ?1, ?2, 0)", vec![hex.clone().into(), recent.to_string().into()]).await.unwrap();
        let e = r.remove_inactive(&hex).await.unwrap_err().to_string();
        assert!(e.contains("29 jour"), "{e}");
        // Sa dernière connexion a 31 jours : retiré, clés dans la corbeille, plus hébergé, l'identité reste dans le cache.
        db.writer().execute("UPDATE kv SET value = ?2 WHERE scope = 'member_seen' AND key = ?1", vec![hex.clone().into(), (old + 9 * 86_400).to_string().into()]).await.unwrap();
        assert_eq!(r.remove_inactive(&hex).await.unwrap(), "dave@exemple.org");
        assert!(!dir.join("nostr/dave@exemple.org").exists());
        assert_eq!(std::fs::read_dir(dir.join("trash/removed")).unwrap().count(), 1);
        let h = hex.clone();
        let hosted: i64 = db.readers().read(move |c| Ok(c.query_row("SELECT hosted FROM identities WHERE hex = ?1", [h], |r| r.get(0))?)).await.unwrap();
        assert_eq!(hosted, 0);
        assert!(r.remove_inactive(&hex).await.is_err(), "déjà retiré");
        // Le Capitaine ne se retire jamais.
        let cap = "cd".repeat(32);
        db.writer().execute("INSERT INTO identities(hex, role, hosted) VALUES (?1, 'captain', 1)", vec![cap.clone().into()]).await.unwrap();
        assert!(r.remove_inactive(&cap).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn any_multipass_can_be_deleted_right_away_but_never_the_captain() {
        let (dir, db, r) = setup("deletable-now", Limits::default());
        // Compte d'essai tout juste créé et actif : supprimable sans attendre 30 jours.
        let reg = r.register(None, "essai@exemple.org", "fr").await.unwrap();
        assert_eq!(r.deletable(&reg.account.hex).await.unwrap(), "essai@exemple.org");
        let cap = "cd".repeat(32);
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'cap@exemple.org', 1)", vec![cap.clone().into()]).await.unwrap();
        assert!(r.deletable(&cap).await.is_err(), "jamais le Capitaine");
        let ailleurs = "ef".repeat(32);
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'loin@exemple.org', 0)", vec![ailleurs.clone().into()]).await.unwrap();
        assert!(r.deletable(&ailleurs).await.is_err(), "compte d'une autre station : rien à supprimer ici");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_registration_creates_keys_hosts_the_account_and_projects_its_birth() {
        let (dir, db, r) = setup("ok", Limits::default());
        let reg = r.register(None, "Alice@Exemple.org", "fr").await.unwrap();
        assert_eq!((reg.constellation, reg.account.email.as_str()), ("ORIGIN", "alice@exemple.org"));
        assert_eq!(reg.token, format!("jeton-{}", &reg.account.hex[..8]));
        assert!(dir.join("nostr/alice@exemple.org/.secret.nostr").is_file());
        let hex = reg.account.hex.clone();
        let (row, follows, events): ((String, i64, Option<String>), i64, i64) = db
            .readers()
            .read(move |c| {
                let row = c.query_row("SELECT role, hosted, email FROM identities WHERE hex = ?1", [&hex], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                let follows = c.query_row("SELECT COUNT(*) FROM social_graph WHERE owner_hex = ?1 AND level = 1", [&hex], |r| r.get(0))?;
                let events = c.query_row("SELECT COUNT(*) FROM nostr_events WHERE pubkey = ?1", [&hex], |r| r.get(0))?;
                Ok((row, follows, events))
            })
            .await
            .unwrap();
        assert_eq!(row, ("multipass".to_owned(), 1, Some("alice@exemple.org".to_owned())));
        assert_eq!((follows, events), (1, 3), "suit le Capitaine ; profil + contacts + DID stockés");
        assert_eq!(r.hosted_accounts().await.unwrap(), 1);
        // Même email (autre casse) : refusé, rien de plus n'est créé.
        assert!(matches!(r.register(None, "ALICE@exemple.org", "fr").await, Err(RegisterError::Conflict(_))));
        assert_eq!(std::fs::read_dir(dir.join("nostr")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_address_known_on_another_station_gets_a_plus_suggestion() {
        let (dir, db, r) = setup("elsewhere", Limits::default());
        // Le Capitaine d'une autre station (DID reçu par le maillage) porte déjà cette adresse.
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'fred@qwantic.com', 0)", vec!["ab".repeat(32).into()]).await.unwrap();
        assert!(r.taken_elsewhere("Fred@Qwantic.com").await.unwrap());
        assert!(!r.taken_elsewhere("autre@qwantic.com").await.unwrap());
        let refused = r.register(None, "Fred@Qwantic.com", "fr").await.err();
        assert!(matches!(refused, Some(RegisterError::EmailElsewhere { .. })), "conflit attendu : {refused:?}");
        let (email, suggestion) = match refused {
            Some(RegisterError::EmailElsewhere { email, suggestion }) => (email, suggestion),
            _ => return,
        };
        assert_eq!(email, "fred@qwantic.com");
        assert!(suggestion.starts_with("fred+") && suggestion.ends_with("@qwantic.com"), "{suggestion}");
        assert!(!dir.join("nostr/fred@qwantic.com").exists(), "rien n'est créé");
        // Le titulaire choisit son texte : l'adresse avec sous-adresse est acceptée, une autre station peut prendre la sienne.
        let reg = r.register(None, "fred+maison@qwantic.com", "fr").await.unwrap();
        assert_eq!(reg.account.email, "fred+maison@qwantic.com");
        // La suggestion saute les adresses prises (ici ou ailleurs) et respecte le texte demandé.
        assert_eq!(r.suggest_email("fred@qwantic.com", Some("maison")).await, "fred+maison2@qwantic.com");
        assert_eq!(r.suggest_email("fred@qwantic.com", Some("nexus")).await, "fred+nexus@qwantic.com");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_address_of_a_plain_member_of_a_sister_station_is_asked_before_creating() {
        let (dir, db, r) = setup("sister-lookup", Limits::default());
        // Le crawl ne connaît pas ce membre (hors de tout cercle) : la recherche chez les stations sœurs le trouve et le projette.
        let slot: EmailLookupSlot = Arc::default();
        let (asked, w) = (Arc::new(Mutex::new(Vec::new())), db.clone());
        let seen = asked.clone();
        let _ = slot.set(Arc::new(move |email: String| {
            let (w, seen) = (w.clone(), seen.clone());
            Box::pin(async move {
                seen.lock().unwrap().push(email.clone());
                if email != "frenault@linkeo.com" {
                    return astro_sync::EmailProbe { asked: 1, answered: 1, ..Default::default() };
                }
                w.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'frenault@linkeo.com', 0)", vec!["cf".repeat(32).into()]).await.unwrap();
                astro_sync::EmailProbe { asked: 2, answered: 1, found: 1, error: None }
            })
        }));
        let r = r.with_email_lookup(slot);
        let refused = r.register(None, "Frenault@Linkeo.com", "fr").await.err();
        assert!(matches!(&refused, Some(RegisterError::EmailElsewhere { suggestion, .. }) if suggestion.starts_with("frenault+")), "{refused:?}");
        assert!(!dir.join("nostr/frenault@linkeo.com").exists(), "rien n'est créé");
        // Désormais connu ici : la base suffit, les stations sœurs ne sont plus interrogées pour lui.
        assert!(r.register(None, "frenault@linkeo.com", "fr").await.is_err());
        // Une adresse que personne ne porte est créée après la question.
        assert_eq!(r.register(None, "libre@linkeo.com", "fr").await.unwrap().account.email, "libre@linkeo.com");
        assert_eq!(*asked.lock().unwrap(), ["frenault@linkeo.com", "libre@linkeo.com"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_captain_can_create_an_account_even_when_sign_ups_are_closed() {
        let (dir, db, r) = setup("captain-create", Limits { open: false, ..Limits::default() });
        assert!(matches!(r.register(None, "membre@exemple.org", "fr").await, Err(RegisterError::Closed)), "le public est refusé");
        let reg = r.register_for_captain("Membre@Exemple.org", "fr").await.unwrap();
        assert_eq!(reg.account.email, "membre@exemple.org");
        // Même adresse connue d'une autre station : proposition `+texte`, comme pour le public.
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'ailleurs@exemple.org', 0)", vec!["ab".repeat(32).into()]).await.unwrap();
        assert!(matches!(r.register_for_captain("ailleurs@exemple.org", "fr").await, Err(RegisterError::EmailElsewhere { .. })));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_captain_can_be_changed_to_another_hosted_multipass() {
        let (dir, db, r) = setup("captain-set", Limits::default());
        let player = dir.join("game/players/.current/.player");
        let conf = dir.join("station.conf");
        std::fs::write(&conf, "mode = origin\ncaptain_email = fred@qwantic.com\n").unwrap();
        let r = r.with_player_file(Some(player.clone())).with_conf_file(Some(conf.clone()));
        let old = r.register(None, "fred@qwantic.com", "fr").await.unwrap().account;
        let new = r.register(None, "fred+nexus@qwantic.com", "fr").await.unwrap().account;
        db.writer().execute("UPDATE identities SET role = 'captain' WHERE hex = ?1", vec![old.hex.clone().into()]).await.unwrap();
        // Un compte inconnu ou le Capitaine lui-même : refusé.
        assert!(matches!(r.set_captain(&"ee".repeat(32)).await, Err(RegisterError::Invalid(_))));
        assert!(matches!(r.set_captain(&old.hex).await, Err(RegisterError::Conflict(_))));
        let change = r.set_captain(&new.hex).await.unwrap();
        assert_eq!((change.email.as_str(), change.previous.as_deref()), ("fred+nexus@qwantic.com", Some("fred@qwantic.com")));
        assert_eq!(std::fs::read_to_string(&player).unwrap(), "fred+nexus@qwantic.com\n");
        assert!(std::fs::read_to_string(&conf).unwrap().contains("captain_email = fred+nexus@qwantic.com"));
        let roles: Vec<(String, String)> = db.readers().read(|c| Ok(c.prepare("SELECT email, role FROM identities WHERE hosted = 1 ORDER BY email")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)).await.unwrap();
        assert_eq!(roles, vec![("fred+nexus@qwantic.com".to_owned(), "captain".to_owned()), ("fred@qwantic.com".to_owned(), "multipass".to_owned())]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_station_can_close_cap_and_throttle_registrations() {
        let (dir, _db, closed) = setup("closed", Limits { open: false, ..Limits::default() });
        assert_eq!(closed.register(None, "a@b.co", "fr").await.err(), Some(RegisterError::Closed));
        assert!(!dir.join("nostr").exists());

        let (_d2, _db2, capped) = setup("cap", Limits { max_accounts: 1, ..Limits::default() });
        capped.register(None, "un@exemple.org", "fr").await.unwrap();
        assert_eq!(capped.register(None, "deux@exemple.org", "fr").await.err(), Some(RegisterError::Full));

        let (_d3, _db3, slow) = setup("rate", Limits { per_ip_per_hour: 2, ..Limits::default() });
        let ip: IpAddr = "203.0.113.7".parse().unwrap();
        slow.register(Some(ip), "a@exemple.org", "fr").await.unwrap();
        slow.register(Some(ip), "b@exemple.org", "fr").await.unwrap();
        assert!(matches!(slow.register(Some(ip), "c@exemple.org", "fr").await, Err(RegisterError::RateLimited(m)) if (1..=60).contains(&m)));
        // Une autre adresse n'est pas pénalisée ; la ligne de commande (sans IP) non plus.
        slow.register(Some("203.0.113.8".parse().unwrap()), "d@exemple.org", "fr").await.unwrap();
        slow.register(None, "e@exemple.org", "fr").await.unwrap();
        // Un email invalide est refusé avant tout travail et ne consomme pas le débit.
        assert!(matches!(slow.register(Some("203.0.113.9".parse().unwrap()), "../etc@x.y", "fr").await, Err(RegisterError::Invalid(_))));
        for d in [dir, _d2, _d3] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[tokio::test]
    async fn nobody_registers_on_the_web_before_the_captain_and_members_follow_the_one_created_later() {
        let dir = std::env::temp_dir().join(format!("astroportd-register-nocap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        // Station neuve : aucun Capitaine connu au démarrage.
        let r = Registrar::new(db.clone(), dir.join("nostr"), "0".repeat(64), Arc::new(|hex| format!("jeton-{}", &hex[..8])), Limits::default()).require_captain();
        assert!(r.awaiting_captain().await);
        assert_eq!(r.register(Some("203.0.113.9".parse().unwrap()), "capitaine@exemple.org", "fr").await.err(), Some(RegisterError::NoCaptain), "l'email du Capitaine ne peut pas être pris");
        assert_eq!(r.register_guest(None, Some("eve"), "fr").await.err(), Some(RegisterError::NoCaptain));
        assert!(!dir.join("nostr").exists(), "rien n'est créé");
        // Le Capitaine est créé pendant que la station tourne (ligne de commande) : l'inscription s'ouvre et le suit.
        let captain = "cd".repeat(32);
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'capitaine@exemple.org', 1)", vec![captain.clone().into()]).await.unwrap();
        assert!(!r.awaiting_captain().await);
        let reg = r.register(None, "alice@exemple.org", "fr").await.unwrap();
        let hex = reg.account.hex.clone();
        let follows: i64 = db.readers().read(move |c| Ok(c.query_row("SELECT COUNT(*) FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level = 1", [&hex, &captain], |r| r.get(0))?)).await.unwrap();
        assert_eq!(follows, 1, "le nouveau membre suit le Capitaine créé après le démarrage");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_database_failure_leaves_no_half_created_account() {
        let (dir, db, r) = setup("rollback", Limits::default());
        // Le writer est arrêté : la transaction échoue après la création des fichiers.
        db.writer().shutdown().await.unwrap();
        let err = r.register(None, "z@exemple.org", "fr").await.err();
        assert!(matches!(err, Some(RegisterError::Internal(_))), "{err:?}");
        assert!(!dir.join("nostr/z@exemple.org").exists(), "le dossier du compte est retiré");
        let _ = std::fs::remove_dir_all(dir);
    }
    #[tokio::test]
    async fn a_guest_gets_a_unique_generated_address_on_the_ovh_zone_then_the_station_domain() {
        let (dir, db, r) = setup("guest", Limits::default());
        let r = r.with_station_domain(Some("station.exemple.org".into()));
        // Sans zone OVH : le domaine de la station.
        let a = r.register_guest(None, Some("Léa Martin!"), "fr").await.unwrap();
        assert!(a.guest && a.account.email.starts_with("leamartin-") && a.account.email.ends_with("@station.exemple.org"), "{}", a.account.email);
        let suffix = a.account.email.trim_start_matches("leamartin-").trim_end_matches("@station.exemple.org");
        assert!(suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()), "{suffix}");
        assert_eq!(a.account.pass.len(), 6, "PASS à 6 chiffres pour un compte neuf");
        // Avec la zone OVH de la configuration coopérative : elle l'emporte.
        let (secret, hex) = crate::coop_config::coop_keys(&"0".repeat(64)).unwrap();
        let ev = astro_nostr_proto::UnsignedEvent { created_at: 10, kind: crate::coop_config::KIND, tags: vec![vec!["d".into(), crate::coop_config::D_TAG.into()]], content: r#"{"OVH_ZONE":"CopylaRadio.com"}"#.into() }.sign(&secret).unwrap();
        db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &ev).map(|_| ())).await.unwrap();
        let _ = hex;
        let b = r.register_guest(None, None, "fr").await.unwrap();
        assert!(b.account.email.starts_with("membre-") && b.account.email.ends_with("@copylaradio.com"), "{}", b.account.email);
        assert_ne!(a.account.email, b.account.email);
        // Marqué « invité » en base ; un compte à email réel ne l'est pas.
        let real = r.register(None, "vrai@exemple.org", "fr").await.unwrap();
        assert!(!real.guest);
        let (g, h) = (a.account.hex.clone(), real.account.hex.clone());
        let flags: (i64, i64) = db.readers().read(move |c| Ok((c.query_row("SELECT COUNT(*) FROM kv WHERE scope = 'guest' AND key = ?1", [&g], |r| r.get(0))?, c.query_row("SELECT COUNT(*) FROM kv WHERE scope = 'guest' AND key = ?1", [&h], |r| r.get(0))?))).await.unwrap();
        assert_eq!(flags, (1, 0));
        // Un domaine invalide dans la configuration est ignoré (repli sur la station) ; sans aucun domaine : uplanet.local.
        assert!(crate::coop_config::valid_domain("copylaradio.com") && !crate::coop_config::valid_domain("pas un domaine") && !crate::coop_config::valid_domain("localhost"));
        let (_d2, _db2, bare) = setup("guest-bare", Limits::default());
        assert!(bare.register_guest(None, None, "fr").await.unwrap().account.email.ends_with("@uplanet.local"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn one_email_is_one_multipass_even_if_the_folder_check_were_bypassed() {
        let (dir, db, r) = setup("unique", Limits::default());
        r.register(None, "Pierre@Exemple.org", "fr").await.unwrap();
        // L'index unique de la base refuse un second MULTIPASS hébergé de même adresse (casse comprise)…
        let dup = db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'PIERRE@exemple.org', 1)", vec!["ee".repeat(32).into()]).await;
        assert!(dup.is_err(), "doublon refusé");
        // …mais la ZenCard ou le Capitaine du même membre peuvent porter la même adresse.
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'zencard', 'pierre@exemple.org', 1)", vec!["ff".repeat(32).into()]).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
