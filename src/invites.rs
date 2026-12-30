//! Invitations : envoyer des photos à quelqu'un qui n'a pas encore de MULTIPASS, par un lien `/i/<jeton>`.
//!
//! 1. L'expéditeur choisit des photos (ou « toutes celles où Léa apparaît ») : [`Invites::create`] retient la liste et rend
//!    un jeton aléatoire (128 bits), seule preuve de possession du lien. Rien ne part, aucune clé ne sort de la station.
//! 2. Le destinataire ouvre la page publique : [`Invites::preview`] dit qui l'invite et combien de photos ; les vignettes
//!    ([`Invites::thumb`]) sont réduites à quelques pixels : de quoi reconnaître une scène, pas un visage.
//! 3. Il donne **son** adresse : [`Invites::claim`] crée son MULTIPASS, le rend proche réciproque de l'expéditeur (double
//!    suivi), range les photos dans `/Partages/De_<expéditeur>/` (même blob, même clé) et relie la fiche de contact.
//!
//! Le lien est à **usage unique** : la réclamation est prise de façon atomique avant toute création, et rendue si la
//! création échoue (le lien reste utilisable). Une adresse qui a déjà un MULTIPASS ici est refusée : lier deux comptes
//! sur la seule foi d'une adresse saisie serait un moyen de s'imposer comme proche de n'importe qui.

use std::io::Cursor;
use std::net::IpAddr;
use std::sync::Arc;

use astro_core::{ActivityBus, Audience};
use astro_crypto::KeySource;
use astro_crypto::UencKey;
use astro_crypto::uenc;
use astro_dav::adopt::{SharedFile, adopt_shared_file, sender_label};
use astro_dav::blob::{BlobStore, is_cid};
use astro_dav::ManifestPublisher;
use astro_db::Db;
use astro_nostr_proto::{Event, UnsignedEvent, kind};
use astro_sync::Projector;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::identity_links::IdentityLinks;
use crate::fetch::{FetchError, FetchLimits};
use crate::mesh_outbox::MeshOutbox;
use crate::register::{PublishFn, RegisterError, Registered, Registrar};
use crate::sharing::{MAX_FILES, Sharing, resolve_files};

/// Durée de validité par défaut, et maximale.
pub const DEFAULT_DAYS: i64 = 14;
/// Plafond de validité.
pub const MAX_DAYS: i64 = 90;
/// Invitations en attente au plus par compte : un lien oublié ne s'accumule pas indéfiniment.
const MAX_PENDING: i64 = 50;
/// Photos d'une personne au plus par invitation (les plus récentes) : au-delà, le total est rendu et l'écran le dit.
pub const MAX_PERSON_FILES: usize = 2000;
/// Enveloppes remises par page à la station de l'invité, qui les demande.
const PAGE: usize = 50;
/// Pages demandées pendant l'acceptation ; les suivantes le sont en tâche de fond.
const PAGES_NOW: usize = 2;
/// Taille maximale d'une page d'enveloppes.
const PAGE_BYTES: u64 = 4 * 1024 * 1024;
/// Vignettes montrées au plus sur la page publique.
pub const PREVIEW_THUMBS: usize = 8;
/// Plus grand côté d'une vignette d'invitation (pixels).
const BLUR_EDGE: u32 = 16;
/// Une réclamation sans suite depuis ce délai (arrêt en pleine création) est reprise.
const STALE_CLAIM_SECS: i64 = 600;

/// Échec d'une opération sur les invitations.
#[derive(Debug, PartialEq, Eq)]
pub enum InviteError {
    /// Demande refusée (champ invalide).
    Invalid(String),
    /// Lien ou ressource inconnue.
    NotFound(String),
    /// Lien déjà utilisé (`invite_used`), retiré (`invite_revoked`) ou expiré (`invite_expired`) : le code stable est porté.
    Gone(&'static str),
    /// L'adresse a déjà un MULTIPASS ici (`email_taken`).
    EmailTaken,
    /// Conflit (adresse déjà inscrite).
    Conflict(String),
    /// Trop de demandes depuis cette adresse (minutes à attendre dans le message).
    RateLimited(String),
    /// Inscription fermée ou station pleine.
    Unavailable(String),
    /// Défaillance interne : le détail est pour les journaux.
    Internal(String),
}

impl InviteError {
    /// Code stable, pour que l'interface traduise le message sans l'analyser.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid",
            Self::NotFound(_) => "not_found",
            Self::Gone(code) => code,
            Self::EmailTaken => "email_taken",
            Self::Conflict(_) => "conflict",
            Self::RateLimited(_) => "rate_limited",
            Self::Unavailable(_) => "registration_closed",
            Self::Internal(_) => "internal",
        }
    }
}

/// Message (français) d'un lien qui ne sert plus.
pub fn gone_message(code: &str) -> &'static str {
    match code {
        "invite_revoked" => "ce lien a été retiré par la personne qui vous l'a envoyé",
        "invite_expired" => "ce lien a expiré : demandez-en un nouveau",
        "invite_gone" => "ce lien ne sert plus (utilisé, expiré ou retiré)",
        "welcome_full" => "ce lien d'accueil a servi autant de fois que prévu : demandez-en un nouveau",
        _ => "ce lien a déjà été utilisé",
    }
}

fn internal(e: impl std::fmt::Display) -> InviteError {
    InviteError::Internal(e.to_string())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Une demande de création.
#[derive(Debug, Default, Deserialize)]
pub struct CreateRequest {
    /// Fichiers ou dossiers du uCloud à envoyer.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Ou : toutes les photos où cette personne (visage nommé) apparaît.
    #[serde(default)]
    pub person: Option<String>,
    /// Nom du destinataire, tel que l'expéditeur le connaît.
    #[serde(default)]
    pub label: Option<String>,
    /// Adresse du destinataire, si l'expéditeur la connaît.
    #[serde(default)]
    pub email: Option<String>,
    /// Fiche `/_/Contacts/…vcf` à relier au MULTIPASS créé.
    #[serde(default)]
    pub contact_path: Option<String>,
    /// Validité en jours (14 par défaut, 90 au plus).
    #[serde(default)]
    pub days: Option<i64>,
    /// Invitation **sans fichier** : la personne en face n'a pas encore de MULTIPASS ; elle crée le sien et devient proche.
    #[serde(default)]
    pub bare: bool,
}

/// Un fichier retenu à la création. La clé n'y figure jamais : elle reste dans `ucloud_keyring`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Item {
    path: String,
    cid: String,
    name: String,
    mime: String,
    size: u64,
    sha_plain: String,
}

struct Row {
    owner: String,
    label: String,
    email: Option<String>,
    contact_path: Option<String>,
    /// Fichiers retenus à la création (invitations anciennes, ou chemins disparus) ; voir `person` et `paths`.
    items: Vec<Item>,
    /// Nombre de fichiers à la création (`items` est tronquée au-delà de [`MAX_FILES`]).
    count: usize,
    /// Sélecteur : si la personne ou les chemins sont connus, la liste est **recalculée** à chaque lecture et à la réclamation.
    person: Option<String>,
    paths: Vec<String>,
    created_at: i64,
    expires_at: i64,
    opened_at: Option<i64>,
    claimed_at: Option<i64>,
    claimed_by: Option<String>,
    revoked_at: Option<i64>,
}

impl Row {
    /// `pending` (jamais ouvert), `opened`, `claiming` (création en cours), `claimed`, `expired`, `revoked`.
    fn state(&self, at: i64) -> &'static str {
        match (self.revoked_at, self.claimed_by.is_some(), self.claimed_at) {
            (Some(_), ..) => "revoked",
            (_, true, _) => "claimed",
            (_, _, Some(t)) if at - t < STALE_CLAIM_SECS => "claiming",
            _ if self.expires_at <= at => "expired",
            _ if self.opened_at.is_some() => "opened",
            _ => "pending",
        }
    }
}

/// Ce que la réclamation rend à l'API : le compte créé et ce qui lui a été partagé.
pub struct Claimed {
    /// Le MULTIPASS tout juste créé.
    pub registered: Registered,
    /// Nom de l'expéditeur.
    pub from: String,
    /// Fichiers rangés chez le nouveau titulaire.
    pub shared: usize,
    /// Étapes qui n'ont pas abouti (le compte, lui, existe) : dites à l'humain, jamais cachées.
    pub warnings: Vec<String>,
}

/// Ce que rend l'acceptation d'une invitation avec un compte existant.
pub struct Accepted {
    /// Nom de l'expéditeur.
    pub from: String,
    /// Fichiers rangés chez le titulaire.
    pub shared: usize,
    /// Étapes qui n'ont pas abouti (le partage, lui, a eu lieu).
    pub warnings: Vec<String>,
}

/// Le service d'invitations.
pub struct Invites<B: BlobStore> {
    db: Arc<Db>,
    blobs: Arc<B>,
    keys: Arc<dyn KeySource>,
    registrar: Arc<Registrar>,
    links: Option<Arc<IdentityLinks<B>>>,
    publish: PublishFn,
    publisher: Option<ManifestPublisher>,
    activity: Option<ActivityBus>,
    remote: Option<Arc<Sharing<MeshOutbox>>>,
    fetch: FetchLimits,
}

/// Preuve qu'apporte la station d'un destinataire hébergé ailleurs, dans le corps (lié à la signature NIP-98) de sa demande.
#[derive(Debug, Deserialize)]
pub struct RemoteProof {
    /// Liste de contacts (kind 3) du destinataire, signée par lui, qui suit l'expéditeur.
    pub follow: Event,
    /// Station d'accueil du destinataire (`<PeerID>:<NODE_HEX>`) : où lui envoyer les photos.
    #[serde(default)]
    pub home: Option<String>,
}

/// Envois par le maillage au plus par invitation acceptée ailleurs (une nouvelle tentative après un échec reste possible).
const MAX_DELIVERIES: i64 = 3;
/// Une invitation acceptée ailleurs peut déclencher l'envoi pendant ce délai seulement.
const DELIVERY_WINDOW_SECS: i64 = 3600;
/// Taille maximale des réponses de la station d'origine.
const REMOTE_REPLY_BYTES: u64 = 256 * 1024;

impl<B: BlobStore> Invites<B> {
    /// `keys` : clés des comptes hébergés (l'expéditeur et le nouveau titulaire s'abonnent l'un à l'autre) ;
    /// `publish` : relais où partent ces abonnements ; `publisher` : prévient la publication du uCloud du destinataire.
    pub fn new(db: Arc<Db>, blobs: Arc<B>, keys: Arc<dyn KeySource>, registrar: Arc<Registrar>, publish: PublishFn) -> Self {
        Self { db, blobs, keys, registrar, links: None, publish, publisher: None, activity: None, remote: None, fetch: FetchLimits::new(REMOTE_REPLY_BYTES) }
    }

    /// Annuaire : relie la fiche de contact au MULTIPASS créé.
    pub fn with_links(mut self, links: Arc<IdentityLinks<B>>) -> Self {
        self.links = Some(links);
        self
    }

    /// Publication du uCloud du destinataire après l'adoption des photos.
    pub fn with_publisher(mut self, p: ManifestPublisher) -> Self {
        self.publisher = Some(p);
        self
    }

    /// Flux d'activité : l'expéditeur apprend que son invité a rejoint.
    pub fn with_activity(mut self, bus: ActivityBus) -> Self {
        self.activity = Some(bus);
        self
    }

    /// Envoi des photos par le maillage aux destinataires hébergés sur une autre station.
    pub fn with_remote(mut self, sharing: Arc<Sharing<MeshOutbox>>) -> Self {
        self.remote = Some(sharing);
        self
    }

    /// Réglages des appels vers une autre station (les tests y autorisent les adresses locales).
    pub fn with_fetch_limits(mut self, limits: FetchLimits) -> Self {
        self.fetch = limits;
        self
    }

    /// Fiche (UID vCard) qui désigne la personne d'une invitation, si elle en a une.
    async fn card_uid(&self, owner: &str, card: Option<&str>) -> Result<Option<String>, InviteError> {
        match (card, &self.links) {
            (Some(path), Some(links)) => links.uid_of(owner, path).await.map_err(|e| internal(format!("fiche : {e:?}"))),
            _ => Ok(None),
        }
    }

    /// Photos où apparaît la personne nommée `name` : les [`MAX_PERSON_FILES`] plus récentes, et leur nombre **total**. Avec sa fiche
    /// (`card`), c'est le lien du visage à la fiche qui fait foi : un homonyme relié à une autre fiche n'est jamais envoyé ; un visage
    /// sans fiche compte par son nom. Une seule requête, quel que soit le nombre de photos.
    async fn person_items(&self, owner: &str, name: &str, card: Option<&str>) -> Result<(Vec<Item>, usize), InviteError> {
        let uid = self.card_uid(owner, card).await?;
        let (o, n) = (owner.to_owned(), name.to_owned());
        self.db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare(&format!(
                    "SELECT e.path, e.cid, COALESCE(e.mime, 'application/octet-stream'), COALESCE(e.size, 0), COALESCE(e.sha_plain, ''), COUNT(*) OVER () {PERSON_FROM} ORDER BY f.seen DESC, e.path LIMIT ?4"
                ))?;
                let mut total = 0;
                let rows = stmt
                    .query_map(rusqlite::params![o, n, uid, i64::try_from(MAX_PERSON_FILES).unwrap_or(i64::MAX)], |r| {
                        total = usize::try_from(r.get::<_, i64>(5)?).unwrap_or(0);
                        let path: String = r.get(0)?;
                        let name = astro_dav::vfs::name_of(&path).to_owned();
                        Ok(Item { path, cid: r.get(1)?, name, mime: r.get(2)?, size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0), sha_plain: r.get(4)? })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                // Le coffre de mots de passe ne part jamais (aucun visage n'y est cherché : simple ceinture).
                Ok((rows.into_iter().filter(|i| !astro_dav::vfs::is_vault(&i.path)).collect(), total))
            })
            .await
            .map_err(internal)
    }

    /// Nombre de photos de la personne d'une invitation, à cet instant (sans les lire : pour la liste des invitations).
    async fn person_total(&self, owner: &str, name: &str, card: Option<&str>) -> Result<usize, InviteError> {
        let uid = self.card_uid(owner, card).await?;
        let (o, n) = (owner.to_owned(), name.to_owned());
        let total: i64 = self.db.readers().read(move |c| Ok(c.query_row(&format!("SELECT COUNT(*) {PERSON_FROM}"), rusqlite::params![o, n, uid], |r| r.get(0))?)).await.map_err(internal)?;
        Ok(usize::try_from(total).unwrap_or(0))
    }

    /// Fichiers de `owner` désignés par `paths` (au plus [`MAX_FILES`]) et par les photos où apparaît `person` (au plus
    /// [`MAX_PERSON_FILES`]), et leur nombre total avant plafond.
    async fn resolve_items(&self, owner: &str, paths: &[String], person: Option<&str>, card: Option<&str>) -> Result<(Vec<Item>, usize), InviteError> {
        let mut files = if paths.is_empty() { Vec::new() } else { resolve_files(&self.db, owner, paths).await.map_err(internal)? };
        files.sort_by(|a, b| a.0.cmp(&b.0));
        files.dedup_by(|a, b| a.0 == b.0);
        if files.len() > MAX_FILES {
            return Err(InviteError::Invalid(format!("trop de fichiers (maximum {MAX_FILES})")));
        }
        let mut items: Vec<Item> = files.into_iter().map(|(path, f)| Item { path, cid: f.cid, name: f.name, mime: f.mime, size: f.size, sha_plain: f.sha_plain }).collect();
        let mut over = 0;
        if let Some(person) = person {
            let (found, total) = self.person_items(owner, person, card).await?;
            over = total.saturating_sub(found.len());
            items.extend(found);
        }
        items.sort_by(|a, b| a.path.cmp(&b.path));
        items.dedup_by(|a, b| a.path == b.path);
        let total = items.len() + over;
        Ok((items, total))
    }

    /// Fichiers à partager **maintenant** : si l'invitation porte un sélecteur (personne, chemins), il est recalculé, de sorte que les
    /// photos traitées entre la création du lien et son acceptation en font partie, et que celles supprimées n'en font plus partie.
    async fn current_items(&self, row: &Row) -> Result<Vec<Item>, InviteError> {
        if row.person.is_some() || !row.paths.is_empty() {
            return Ok(self.resolve_items(&row.owner, &row.paths, row.person.as_deref(), row.contact_path.as_deref()).await?.0);
        }
        Ok(row.items.clone())
    }

    /// Crée une invitation. Rend `{ token, count, label, expires_at }` ; l'adresse du lien se construit côté appelant.
    pub async fn create(&self, owner: &str, req: CreateRequest) -> Result<Value, InviteError> {
        let label = req.label.as_deref().map(str::trim).unwrap_or_default().to_owned();
        if label.chars().count() > 80 || label.chars().any(char::is_control) {
            return Err(InviteError::Invalid("nom : 80 caractères au plus, sans caractère de contrôle".into()));
        }
        let email = req.email.as_deref().map(str::trim).filter(|e| !e.is_empty()).map(str::to_ascii_lowercase);
        if email.as_deref().is_some_and(|e| !e.contains('@') || e.len() > 120 || e.chars().any(|c| c.is_control() || c.is_whitespace())) {
            return Err(InviteError::Invalid("adresse email invalide".into()));
        }
        if req.contact_path.as_deref().is_some_and(|p| astro_dav::carddav::card_file(p).is_none()) {
            return Err(InviteError::Invalid("fiche attendue dans le carnet d'adresses".into()));
        }
        let days = req.days.unwrap_or(DEFAULT_DAYS);
        if !(1..=MAX_DAYS).contains(&days) {
            return Err(InviteError::Invalid(format!("validité : 1 à {MAX_DAYS} jours")));
        }
        let person = req.person.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned);
        let mut paths = req.paths;
        paths.sort();
        paths.dedup();
        if req.bare && (!paths.is_empty() || person.is_some()) {
            return Err(InviteError::Invalid("une invitation sans fichier ne désigne ni photos ni personne".into()));
        }
        if paths.is_empty() && person.is_none() && !req.bare {
            return Err(InviteError::Invalid("rien à envoyer : choisissez des photos, ou une personne qui en a".into()));
        }
        if paths.len() > MAX_FILES * 4 {
            return Err(InviteError::Invalid("trop de chemins".into()));
        }
        let (mut items, total) = self.resolve_items(owner, &paths, person.as_deref(), req.contact_path.as_deref()).await?;
        if items.is_empty() && !req.bare {
            return Err(InviteError::Invalid("aucun fichier à envoyer (chemins introuvables, dossiers vides, ou personne sans photo reconnue)".into()));
        }
        let count = items.len();
        // La liste est recalculée à chaque lecture : ce qui est retenu ici ne sert que de repli, inutile d'y garder des milliers de lignes.
        items.truncate(MAX_FILES);
        let (at, o) = (now(), owner.to_owned());
        let pending: i64 = self
            .db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT COUNT(*) FROM invites WHERE owner_hex = ?1 AND claimed_at IS NULL AND revoked_at IS NULL AND expires_at > ?2", rusqlite::params![o, at], |r| r.get(0))?))
            .await
            .map_err(internal)?;
        if pending >= MAX_PENDING {
            return Err(InviteError::Conflict(format!("{MAX_PENDING} invitations déjà en attente : retirez-en avant d'en créer")));
        }
        let token = new_token()?;
        let expires_at = at + days * 86_400;
        self.db
            .writer()
            .execute(
                "INSERT INTO invites(token, owner_hex, label, email, contact_path, items, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                vec![token.clone().into(), owner.to_owned().into(), label.clone().into(), email.into(), req.contact_path.into(), serde_json::to_string(&json!({ "items": items, "count": count, "person": person, "paths": paths })).map_err(internal)?.into(), at.into(), expires_at.into()],
            )
            .await
            .map_err(internal)?;
        Ok(json!({ "token": token, "count": count, "total": total, "label": label, "expires_at": expires_at }))
    }

    /// Invitations de `owner` (les plus récentes d'abord) : jeton, état, dates.
    pub async fn list(&self, owner: &str) -> Result<Value, InviteError> {
        let o = owner.to_owned();
        let rows = self
            .db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare("SELECT token FROM invites WHERE owner_hex = ?1 ORDER BY created_at DESC LIMIT 200")?;
                let tokens = stmt.query_map([&o], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                Ok(tokens)
            })
            .await
            .map_err(internal)?;
        let at = now();
        let mut out = Vec::new();
        for token in rows {
            if let Some(r) = self.load(&token).await? {
                // Lien encore ouvert vers les photos d'une personne : le nombre est celui de maintenant, comme à l'acceptation.
                let total = match r.person.as_deref() {
                    Some(p) if r.paths.is_empty() && matches!(r.state(at), "pending" | "opened") => self.person_total(&r.owner, p, r.contact_path.as_deref()).await?,
                    _ => r.count,
                };
                out.push(json!({
                    "token": token, "label": r.label, "email": r.email, "contact_path": r.contact_path, "count": total.min(MAX_PERSON_FILES), "total": total, "state": r.state(at),
                    "created_at": r.created_at, "expires_at": r.expires_at, "opened_at": r.opened_at, "claimed_at": r.claimed_by.as_ref().and(r.claimed_at), "claimed_by": r.claimed_by,
                }));
            }
        }
        Ok(json!({ "invites": out }))
    }

    /// Retire une invitation (le lien cesse de fonctionner). Les photos déjà reçues restent à leur nouveau titulaire.
    pub async fn revoke(&self, owner: &str, token: &str) -> Result<Value, InviteError> {
        let (t, o, at) = (token.to_owned(), owner.to_owned(), now());
        let out = self.db.writer().execute("UPDATE invites SET revoked_at = ?3 WHERE token = ?1 AND owner_hex = ?2 AND revoked_at IS NULL AND claimed_by IS NULL", vec![t.into(), o.into(), at.into()]).await.map_err(internal)?;
        if out.changes == 0 {
            return Err(InviteError::NotFound("invitation introuvable, déjà utilisée ou déjà retirée".into()));
        }
        Ok(json!({ "revoked": true }))
    }

    async fn load(&self, token: &str) -> Result<Option<Row>, InviteError> {
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let t = token.to_owned();
        let raw = self
            .db
            .readers()
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT owner_hex, label, email, contact_path, items, created_at, expires_at, opened_at, claimed_at, claimed_by, revoked_at FROM invites WHERE token = ?1",
                    [t],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, String>(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
                )
                .optional()?)
            })
            .await
            .map_err(internal)?;
        let Some((owner, label, email, contact_path, items, created_at, expires_at, opened_at, claimed_at, claimed_by, revoked_at)) = raw else { return Ok(None) };
        let parsed: Value = serde_json::from_str(&items).map_err(|e| internal(format!("invitation illisible : {e}")))?;
        let (list, person, paths) = (
            parsed["items"].clone(),
            parsed["person"].as_str().map(str::to_owned),
            parsed["paths"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        );
        let items: Vec<Item> = serde_json::from_value(list).map_err(|e| internal(format!("invitation illisible : {e}")))?;
        let count = parsed["count"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(items.len());
        Ok(Some(Row { owner, label, email, contact_path, items, count, person, paths, created_at, expires_at, opened_at, claimed_at, claimed_by, revoked_at }))
    }

    /// Nom affiché d'un compte : son profil, sinon le début de son email (pour les liens d'accueil).
    pub async fn display_name(&self, hex: &str) -> String {
        self.sender_name(hex).await
    }

    /// Amitié réciproque entre deux comptes hébergés ici : chacun ajoute l'autre à sa liste de contacts (kind 3, signée et
    /// publiée). Rend les erreurs des deux côtés, sans s'arrêter à la première.
    pub async fn befriend(&self, a: &str, b: &str) -> Vec<String> {
        let mut errs = Vec::new();
        for (who, target) in [(a, b), (b, a)] {
            if let Err(e) = self.follow(who, target).await {
                errs.push(e);
            }
        }
        // Amis noués par la station : chacun trouve l'autre dans son carnet (fiche reliée à sa clé, celle qui existait sinon).
        if let Some(links) = &self.links {
            for (owner, other) in [(a, b), (b, a)] {
                if self.keys.secret(owner).is_none() {
                    continue; // compte d'une autre station : son carnet n'est pas ici
                }
                let o = other.to_owned();
                let email: Option<String> = self.db.readers().read(move |c| Ok(c.query_row("SELECT email FROM identities WHERE hex = ?1", [o], |r| r.get(0)).optional()?.flatten())).await.unwrap_or_default();
                if let Err(e) = links.card_for(owner, other, &self.display_name(other).await, email.as_deref()).await {
                    errs.push(format!("fiche du carnet non créée : {e:?}"));
                }
            }
        }
        errs
    }

    /// Service d'inscription (création des comptes des liens d'accueil).
    pub fn registrar(&self) -> &Arc<Registrar> {
        &self.registrar
    }

    /// Nom sous lequel l'expéditeur se présente : son profil Nostr, sinon la partie locale de son email.
    async fn sender_name(&self, owner: &str) -> String {
        let o = owner.to_owned();
        self.db
            .readers()
            .read(move |c| {
                let name: Option<String> = c.query_row("SELECT json_extract(content, '$.name') FROM nostr_events WHERE pubkey = ?1 AND kind = 0 ORDER BY created_at DESC LIMIT 1", [&o], |r| r.get(0)).optional()?.flatten();
                let email: Option<String> = c.query_row("SELECT email FROM identities WHERE hex = ?1", [&o], |r| r.get(0)).optional()?.flatten();
                Ok(name.filter(|n| !n.trim().is_empty()).or_else(|| email.map(|e| e.split('@').next().unwrap_or_default().to_owned())).filter(|n| !n.is_empty()).unwrap_or_else(|| o.chars().take(8).collect()))
            })
            .await
            .unwrap_or_default()
    }

    /// Ce que voit le porteur du lien : qui invite, combien de photos, jusqu'à quand. Note la première ouverture.
    pub async fn preview(&self, token: &str, with_owner: bool) -> Result<Value, InviteError> {
        let row = self.load(token).await?.ok_or_else(|| InviteError::NotFound("lien inconnu".into()))?;
        let at = now();
        let state = row.state(at);
        match state {
            "revoked" => return Err(InviteError::Gone("invite_revoked")),
            "claimed" | "claiming" => return Err(InviteError::Gone("invite_used")),
            "expired" => return Err(InviteError::Gone("invite_expired")),
            _ => {}
        }
        if row.opened_at.is_none() {
            let _ = self.db.writer().execute("UPDATE invites SET opened_at = ?2 WHERE token = ?1 AND opened_at IS NULL", vec![token.to_owned().into(), at.into()]).await;
        }
        let items = self.current_items(&row).await?;
        let photos = items.iter().filter(|i| astro_dav::thumb::is_thumbable(&i.mime)).count();
        let mut out = json!({
            "from": self.sender_name(&row.owner).await, "label": row.label, "count": items.len(), "photos": photos,
            "thumbs": items.iter().take(PREVIEW_THUMBS).enumerate().filter(|(_, i)| astro_dav::thumb::is_thumbable(&i.mime)).map(|(n, _)| n).collect::<Vec<_>>(),
            "expires_at": row.expires_at, "email_hint": row.email.as_deref().map(mask_email),
        });
        // La clé de l'expéditeur n'est donnée qu'à une station qui prouve, par une signature, qui demande (accept_elsewhere).
        if with_owner {
            out["owner"] = json!(row.owner);
        }
        Ok(out)
    }

    /// Vignette n° `index` réduite à quelques pixels (PNG) : la page la montre agrandie et floutée.
    pub async fn thumb(&self, token: &str, index: usize) -> Result<Vec<u8>, InviteError> {
        let row = self.load(token).await?.ok_or_else(|| InviteError::NotFound("lien inconnu".into()))?;
        if !matches!(row.state(now()), "pending" | "opened") || index >= PREVIEW_THUMBS {
            return Err(InviteError::NotFound("pas de vignette".into()));
        }
        let items = self.current_items(&row).await?;
        let item = items.get(index).ok_or_else(|| InviteError::NotFound("pas de vignette".into()))?;
        let (o, cid) = (row.owner.clone(), item.cid.clone());
        let found: Option<(String, String)> = self
            .db
            .readers()
            .read(move |c| {
                let t: Option<String> = c.query_row("SELECT json_extract(data, '$.thumb.cid') FROM ucloud_entries WHERE owner_hex = ?1 AND cid = ?2 AND json_extract(data, '$.thumb.cid') IS NOT NULL LIMIT 1", [&o, &cid], |r| r.get(0)).optional()?.flatten();
                let Some(t) = t else { return Ok(None) };
                let key: Option<String> = c.query_row("SELECT key_hex FROM ucloud_keyring WHERE owner_hex = ?1 AND cid = ?2", [&o, &t], |r| r.get(0)).optional()?;
                Ok(key.map(|k| (t, k)))
            })
            .await
            .map_err(internal)?;
        let (thumb_cid, key_hex) = found.ok_or_else(|| InviteError::NotFound("pas de vignette".into()))?;
        if !is_cid(&thumb_cid) {
            return Err(InviteError::NotFound("pas de vignette".into()));
        }
        let key = UencKey::from_hex(&key_hex).map_err(internal)?;
        let (mut reader, _) = self.blobs.open(&thumb_cid).await.map_err(|e| internal(format!("vignette : {e}")))?;
        let mut webp = Vec::new();
        uenc::decrypt_stream(&key, &mut reader, &mut webp).await.map_err(|e| internal(format!("vignette illisible : {e}")))?;
        tokio::task::spawn_blocking(move || blur_png(&webp)).await.map_err(internal)?
    }

    /// Réclame l'invitation : crée le MULTIPASS de `email`, l'abonne à l'expéditeur (et inversement), range les photos.
    pub async fn claim(&self, token: &str, ip: Option<IpAddr>, email: &str, lang: &str) -> Result<Claimed, InviteError> {
        self.claim_as(token, ip, Some(email), None, lang).await
    }

    /// Comme [`Invites::claim`], pour quelqu'un qui préfère ne pas donner son email : la station génère l'adresse
    /// (`<alias>-<6 caractères>@<domaine>` : aucune boîte aux lettres n'est créée par la station).
    pub async fn claim_guest(&self, token: &str, ip: Option<IpAddr>, alias: Option<&str>, lang: &str) -> Result<Claimed, InviteError> {
        self.claim_as(token, ip, None, alias, lang).await
    }

    async fn claim_as(&self, token: &str, ip: Option<IpAddr>, email: Option<&str>, alias: Option<&str>, lang: &str) -> Result<Claimed, InviteError> {
        let row = self.take(token).await?;
        let registered = match match email {
            Some(email) => self.registrar.register(ip, email, lang).await,
            None => self.registrar.register_guest(ip, alias, lang).await,
        } {
            Ok(r) => r,
            Err(e) => {
                // La création a échoué : le lien reste valable, la personne peut corriger son adresse.
                let _ = self.db.writer().execute("UPDATE invites SET claimed_at = NULL WHERE token = ?1 AND claimed_by IS NULL", vec![token.to_owned().into()]).await;
                return Err(match e {
                    RegisterError::Closed | RegisterError::Full | RegisterError::NoCaptain => InviteError::Unavailable(e.to_string()),
                    RegisterError::RateLimited(_) => InviteError::RateLimited(e.to_string()),
                    RegisterError::Invalid(m) => InviteError::Invalid(m),
                    RegisterError::Conflict(_) => InviteError::EmailTaken,
                    RegisterError::EmailElsewhere { .. } => InviteError::Conflict(e.to_string()),
                    RegisterError::Internal(m) => internal(m),
                });
            }
        };
        let recipient = registered.account.hex.clone();
        let label = if row.label.is_empty() { registered.account.email.clone() } else { row.label.clone() };
        let (shared, from, warnings) = self.finish(token, &row, &recipient, &label).await;
        Ok(Claimed { registered, from, shared, warnings })
    }

    /// Accepte l'invitation avec un compte **déjà hébergé ici** (`recipient`, authentifié par l'appelant) : pas de formulaire, pas de
    /// nouveau compte. L'identité est prouvée par la session, jamais par une adresse saisie. Même suite que la réclamation : double
    /// suivi, photos rangées, fiche reliée, expéditeur prévenu.
    pub async fn accept(&self, token: &str, recipient: &str) -> Result<Accepted, InviteError> {
        let peek = self.load(token).await?.ok_or_else(|| InviteError::NotFound("lien inconnu".into()))?;
        if peek.owner == recipient {
            return Err(InviteError::Invalid("c'est votre propre invitation".into()));
        }
        let row = self.take(token).await?;
        let r = recipient.to_owned();
        let label: Option<String> = self.db.readers().read(move |c| Ok(c.query_row("SELECT email FROM identities WHERE hex = ?1", [r], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())).await.ok().flatten();
        let label = if row.label.is_empty() { label.unwrap_or_else(|| recipient.chars().take(8).collect()) } else { row.label.clone() };
        let (shared, from, warnings) = self.finish(token, &row, recipient, &label).await;
        Ok(Accepted { from, shared, warnings })
    }

    /// Accepte l'invitation au nom d'un destinataire hébergé sur **une autre station** (sa station l'appelle, signée NIP-98 : `bob`
    /// est la clé qui a signé). Établit le suivi des deux côtés et rend la liste de contacts de l'expéditeur, que l'autre station
    /// range avant de recevoir quoi que ce soit : elle n'accepte un fichier que d'un proche réciproque. Les photos ne partent
    /// qu'ensuite, sur demande ([`Self::deliver_remote`]).
    pub async fn accept_remote(&self, token: &str, bob: &str, proof: RemoteProof) -> Result<Value, InviteError> {
        let peek = self.load(token).await?.ok_or_else(|| InviteError::NotFound("lien inconnu".into()))?;
        if peek.owner == bob {
            return Err(InviteError::Invalid("c'est votre propre invitation".into()));
        }
        let f = &proof.follow;
        let follows_owner = f.tags.iter().any(|t| t.first().map(String::as_str) == Some("p") && t.get(1).map(String::as_str) == Some(peek.owner.as_str()));
        if f.kind != kind::CONTACTS || f.pubkey != bob || !follows_owner || f.verify().is_err() || f.tags.len() > 5000 || f.created_at > u64::try_from(now() + 86_400).unwrap_or(0) {
            return Err(InviteError::Invalid("liste de contacts du destinataire invalide : elle doit être signée par lui et suivre l'expéditeur".into()));
        }
        let home = match proof.home.as_deref() {
            None | Some("") => None,
            Some(h) if valid_home(h) => Some(h.to_owned()),
            Some(_) => return Err(InviteError::Invalid("station d'accueil invalide (<PeerID>:<clé du NODE> attendu)".into())),
        };
        let row = self.take(token).await?;
        let release = || async { let _ = self.db.writer().execute("UPDATE invites SET claimed_at = NULL WHERE token = ?1 AND claimed_by IS NULL", vec![token.to_owned().into()]).await; };
        if let Err(e) = self.store_event(f.clone()).await {
            release().await;
            return Err(internal(format!("liste de contacts du destinataire : {e}")));
        }
        let (b, h) = (bob.to_owned(), home);
        // La station d'accueil n'est jamais écrasée : elle vient d'un DID signé, pas d'une déclaration du destinataire.
        let known = self
            .db
            .writer()
            .execute(
                "INSERT INTO identities(hex, role, home_station, hosted) VALUES (?1, 'multipass', ?2, 0) ON CONFLICT(hex) DO UPDATE SET home_station = COALESCE(identities.home_station, excluded.home_station) WHERE identities.hosted = 0",
                vec![b.into(), h.map_or(rusqlite::types::Value::Null, rusqlite::types::Value::Text)],
            )
            .await;
        let mut warnings = Vec::new();
        if let Err(e) = known {
            warnings.push(format!("station d'accueil non retenue : {e}"));
        }
        let _ = self.db.writer().execute("UPDATE invites SET claimed_by = ?2 WHERE token = ?1", vec![token.to_owned().into(), bob.to_owned().into()]).await;
        if let Err(e) = self.follow(&row.owner, bob).await {
            warnings.push(format!("abonnement : {e}"));
        }
        self.owner_card(&row, bob, &row.label, &mut warnings).await;
        let count = self.current_items(&row).await.map_or(row.count, |i| i.len());
        if let Some(bus) = &self.activity {
            bus.publish_to(Audience::Owner(row.owner.clone()), "facecloud", "invite", format!("{} a accepté votre invitation depuis une autre station{}", if row.label.is_empty() { bob.chars().take(8).collect() } else { row.label.clone() }, if count == 0 { " : vous voilà proches".to_owned() } else { format!(" : {count} fichier(s) en route") }), None);
        }
        let follow = self.latest_contacts(&row.owner).await;
        Ok(json!({ "from": self.sender_name(&row.owner).await, "owner": row.owner, "count": count, "follow": follow, "warnings": warnings }))
    }

    /// Invitation acceptée par `bob` depuis une autre station, encore dans le délai d'envoi.
    async fn accepted_by(&self, token: &str, bob: &str) -> Result<Row, InviteError> {
        let row = self.load(token).await?.ok_or_else(|| InviteError::NotFound("lien inconnu".into()))?;
        let fresh = row.claimed_at.is_some_and(|t| now() - t < DELIVERY_WINDOW_SECS);
        if row.claimed_by.as_deref() != Some(bob) || !fresh {
            return Err(InviteError::Invalid("cette invitation n'a pas été acceptée par vous, ou depuis trop longtemps".into()));
        }
        Ok(row)
    }

    /// Compte un envoi entier : quelques essais seulement par invitation.
    async fn count_delivery(&self, token: &str) -> Result<(), InviteError> {
        let tries = self
            .db
            .writer()
            .execute(
                "INSERT INTO kv(scope, key, value, updated_at) VALUES ('invite_delivery', ?1, '1', ?2) ON CONFLICT(scope, key) DO UPDATE SET value = CAST(value AS INTEGER) + 1, updated_at = excluded.updated_at WHERE CAST(value AS INTEGER) < ?3",
                vec![token.to_owned().into(), now().into(), MAX_DELIVERIES.into()],
            )
            .await
            .map_err(internal)?;
        if tries.changes == 0 {
            return Err(InviteError::Conflict("les photos ont déjà été envoyées plusieurs fois : demandez un nouveau lien".into()));
        }
        Ok(())
    }

    /// Remet à la station de `bob` les enveloppes des photos, [`PAGE`] à la fois : `after` est le CID du dernier fichier déjà remis
    /// (vide pour commencer), un repère qui ne dit rien des dossiers de l'expéditeur et ne se décale pas si une photo s'ajoute.
    pub async fn deliver_page(&self, token: &str, bob: &str, after: &str) -> Result<Value, InviteError> {
        let row = self.accepted_by(token, bob).await?;
        let sharing = self.remote.as_ref().ok_or_else(|| InviteError::Unavailable("envoi vers une autre station non disponible ici".into()))?;
        if after.is_empty() {
            self.count_delivery(token).await?;
        }
        let mut items = self.current_items(&row).await?;
        items.sort_by(|a, b| a.cid.cmp(&b.cid));
        items.dedup_by(|a, b| a.cid == b.cid);
        items.retain(|i| i.cid.as_str() > after);
        let left = items.len().saturating_sub(PAGE);
        items.truncate(PAGE);
        let next = items.last().filter(|_| left > 0).map(|i| i.cid.clone());
        let files = self.shared_files(&row.owner, &items).await;
        let (wraps, error) = sharing.wraps(&row.owner, bob, &files).await;
        Ok(json!({ "wraps": wraps, "next": next, "left": left, "skipped": items.len() - files.len(), "error": error }))
    }

    /// Pousse par le maillage les photos d'une invitation acceptée par `bob` depuis une station qui ne sait pas demander des pages
    /// ([`Self::deliver_page`]). Elle le demande une fois qu'elle suit l'expéditeur : l'enveloppe arrivée trop tôt serait écartée.
    pub async fn deliver_remote(&self, token: &str, bob: &str) -> Result<Value, InviteError> {
        let row = self.accepted_by(token, bob).await?;
        let sharing = self.remote.as_ref().ok_or_else(|| InviteError::Unavailable("envoi vers une autre station non disponible ici".into()))?;
        self.count_delivery(token).await?;
        let items = self.current_items(&row).await?;
        let files = self.shared_files(&row.owner, &items).await;
        let (sent, error) = sharing.deliver_remote(&row.owner, bob, &files).await;
        Ok(json!({ "sent": sent, "skipped": items.len() - files.len(), "error": error }))
    }

    /// Côté station du destinataire : accepte l'invitation d'une **autre** station (`origin`, ex. `https://station-a.org`) pour
    /// `recipient`, hébergé ici. Le destinataire suit l'expéditeur, prouve son identité à la station d'origine par une signature
    /// NIP-98 faite ici avec sa clé (qui ne quitte jamais cette station), puis demande l'envoi des photos.
    pub async fn accept_elsewhere(&self, recipient: &str, origin: &str, token: &str) -> Result<Value, InviteError> {
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(InviteError::NotFound("lien inconnu".into()));
        }
        let origin = origin_of(origin, self.fetch.allow_private)?;
        let base = format!("{origin}/api/v1/invite/{token}");
        // 1. Aperçu public : l'expéditeur (sa clé), et surtout, que le lien est encore valable.
        let secret = self.keys.secret(recipient).ok_or_else(|| InviteError::Invalid("ce compte n'est pas hébergé sur cette station".into()))?;
        let auth = astro_crypto::nip98::authorization_header(&secret, "GET", &base, None, u64::try_from(now()).unwrap_or(0)).map_err(|e| internal(format!("signature : {e}")))?;
        let got = crate::fetch::fetch_with(&base, &[("authorization", auth)], &self.fetch).await.map_err(remote_error)?;
        let preview: Value = serde_json::from_slice(&read_capped(got.body, self.fetch.max_bytes).await?).map_err(|_| InviteError::Unavailable("réponse illisible de la station d'origine".into()))?;
        let owner = preview["owner"].as_str().filter(|o| o.len() == 64 && o.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(|| InviteError::Unavailable("la station d'origine n'a pas annoncé l'expéditeur : version trop ancienne ?".into()))?.to_ascii_lowercase();
        if owner == recipient {
            return Err(InviteError::Invalid("c'est votre propre invitation".into()));
        }
        // 2. Le destinataire suit l'expéditeur ici, avant tout envoi.
        self.follow(recipient, &owner).await.map_err(|e| internal(format!("abonnement : {e}")))?;
        let mine = self.latest_contacts(recipient).await.ok_or_else(|| internal("liste de contacts introuvable après l'abonnement"))?;
        let r = recipient.to_owned();
        let home: Option<String> = self.db.readers().read(move |c| Ok(c.query_row("SELECT home_station FROM identities WHERE hex = ?1 AND hosted = 1", [r], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())).await.ok().flatten();
        let body = json!({ "follow": mine, "home": home }).to_string();
        // 3. Acceptation signée.
        let reply = signed_post(&self.fetch, &secret, &format!("{base}/accept"), &body).await?;
        let from = reply["from"].as_str().unwrap_or("?").to_owned();
        let mut warnings: Vec<String> = reply["warnings"].as_array().map(|a| a.iter().filter_map(|w| w.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        // 4. La liste de contacts de l'expéditeur (elle suit le destinataire) : sans elle, ses photos seraient écartées à l'arrivée.
        match serde_json::from_value::<Event>(reply["follow"].clone()) {
            Ok(e) if e.kind == kind::CONTACTS && e.pubkey == owner && e.verify().is_ok() && e.tags.iter().any(|t| t.first().map(String::as_str) == Some("p") && t.get(1).map(String::as_str) == Some(recipient)) => {
                self.store_event(e).await.map_err(|e| internal(format!("liste de contacts de l'expéditeur : {e}")))?;
            }
            _ => warnings.push("la station d'origine n'a pas rendu sa liste de contacts : les photos peuvent être écartées".into()),
        }
        self.recipient_card(recipient, &owner, &from, &mut warnings).await;
        // Invitation sans fichier : rien à demander, on est proches.
        if reply["count"].as_u64() == Some(0) {
            return Ok(json!({ "from": from, "origin": origin, "owner": owner, "count": 0, "sent": 0, "warnings": warnings }));
        }
        // 5. Les photos : cette station demande leurs enveloppes, page par page. L'acceptation a eu lieu : un échec ici se dit, il ne
        // la défait pas.
        let url = format!("{base}/deliver");
        let puller = Puller { db: self.db.clone(), fetch: FetchLimits { max_bytes: PAGE_BYTES, ..self.fetch.clone() }, secret, url, recipient: recipient.to_owned() };
        let (mut sent, mut later, mut after) = (0, 0, Some(String::new()));
        for _ in 0..PAGES_NOW {
            let Some(from_cid) = after.take() else { break };
            match puller.page(&from_cid).await {
                Ok(p) => {
                    sent += p.got;
                    later = p.left;
                    warnings.extend(p.error.map(|e| format!("envoi : {e}")));
                    after = p.next;
                }
                Err(e) => {
                    warnings.push(format!("envoi des photos : {}", reason(e)));
                    break;
                }
            }
        }
        if let Some(next) = after {
            let (bus, who, from) = (self.activity.clone(), recipient.to_owned(), from.clone());
            tokio::spawn(async move {
                let end = puller.rest(next).await;
                if let Some(bus) = bus {
                    let text = match end {
                        (n, None) => format!("les photos de {from} sont toutes en route ({n} de plus)"),
                        (n, Some(why)) => format!("photos de {from} : {n} de plus en route, puis arrêt ({why}) ; demandez-lui un nouveau lien pour la suite"),
                    };
                    bus.publish_to(Audience::Owner(who), "ucloud", "invite", text, None);
                }
            });
        }
        Ok(json!({ "from": from, "origin": origin, "owner": owner, "count": reply["count"], "sent": sent, "later": later, "warnings": warnings }))
    }

    /// Range un événement signé (insertion et projection), sans le publier : il vient d'ailleurs, ou l'a déjà été.
    async fn store_event(&self, event: Event) -> Result<(), String> {
        store_event(&self.db, event).await
    }

    /// Dernière liste de contacts (kind 3) connue de `who`.
    async fn latest_contacts(&self, who: &str) -> Option<Event> {
        let w = who.to_owned();
        self.db
            .readers()
            .read(move |c| {
                Ok(c.query_row("SELECT id, created_at, content, tags, sig FROM nostr_events WHERE pubkey = ?1 AND kind = 3 ORDER BY created_at DESC LIMIT 1", [&w], |r| {
                    let tags: String = r.get(3)?;
                    Ok(Event { id: r.get(0)?, pubkey: w.clone(), created_at: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0), kind: kind::CONTACTS, tags: serde_json::from_str(&tags).unwrap_or_default(), content: r.get(2)?, sig: r.get(4)? })
                })
                .optional()?)
            })
            .await
            .ok()
            .flatten()
    }

    /// Fichiers de `items` avec leur clé : ceux dont la clé manque (supprimés depuis) sont écartés.
    async fn shared_files(&self, owner: &str, items: &[Item]) -> Vec<SharedFile> {
        let mut out = Vec::new();
        for item in items {
            let (o, cid) = (owner.to_owned(), item.cid.clone());
            let key: Option<String> = self.db.readers().read(move |c| Ok(c.query_row("SELECT key_hex FROM ucloud_keyring WHERE owner_hex = ?1 AND cid = ?2", [&o, &cid], |r| r.get(0)).optional()?)).await.ok().flatten();
            if let Some(key_hex) = key {
                out.push(SharedFile { cid: item.cid.clone(), key_hex, mime: item.mime.clone(), size: item.size, sha_plain: item.sha_plain.clone(), name: item.name.clone() });
            }
        }
        out
    }

    /// Prend la réclamation de façon **atomique** (une seule requête gagne, même si deux personnes valident en même temps) et rend
    /// l'invitation ; `Gone` si elle ne sert plus.
    async fn take(&self, token: &str) -> Result<Row, InviteError> {
        let row = self.load(token).await?.ok_or_else(|| InviteError::NotFound("lien inconnu".into()))?;
        let at = now();
        match row.state(at) {
            "revoked" => return Err(InviteError::Gone("invite_revoked")),
            "claimed" | "claiming" => return Err(InviteError::Gone("invite_used")),
            "expired" => return Err(InviteError::Gone("invite_expired")),
            _ => {}
        }
        let taken = self
            .db
            .writer()
            .execute(
                "UPDATE invites SET claimed_at = ?2, claimed_by = NULL WHERE token = ?1 AND revoked_at IS NULL AND expires_at > ?2 AND (claimed_at IS NULL OR (claimed_by IS NULL AND claimed_at < ?3))",
                vec![token.to_owned().into(), at.into(), (at - STALE_CLAIM_SECS).into()],
            )
            .await
            .map_err(internal)?;
        if taken.changes == 0 {
            return Err(InviteError::Gone("invite_used"));
        }
        Ok(row)
    }

    /// Suite commune d'une réclamation et d'une acceptation, une fois le compte du destinataire connu : l'invitation est marquée
    /// utilisée, les deux comptes se suivent, les photos (liste recalculée) sont rangées, la fiche reliée, l'expéditeur prévenu.
    /// Rend `(fichiers rangés, nom de l'expéditeur, étapes en échec)` : le compte existe, rien n'est défait.
    async fn finish(&self, token: &str, row: &Row, recipient: &str, label: &str) -> (usize, String, Vec<String>) {
        let _ = self.db.writer().execute("UPDATE invites SET claimed_by = ?2 WHERE token = ?1", vec![token.to_owned().into(), recipient.to_owned().into()]).await;
        let mut warnings = Vec::new();
        for (who, target) in [(&row.owner, recipient), (&recipient.to_owned(), row.owner.as_str())] {
            if let Err(e) = self.follow(who, target).await {
                warnings.push(format!("abonnement mutuel : {e}"));
            }
        }
        let items = match self.current_items(row).await {
            Ok(i) => i,
            Err(e) => {
                warnings.push(format!("liste des fichiers : {}", e.code()));
                row.items.clone()
            }
        };
        let (shared, skipped) = self.adopt_all(&row.owner, &items, recipient).await;
        if skipped > 0 {
            warnings.push(format!("{skipped} fichier(s) n'ont pas pu être partagés (supprimés depuis l'invitation ?)"));
        }
        self.owner_card(row, recipient, label, &mut warnings).await;
        let from = self.sender_name(&row.owner).await;
        self.recipient_card(recipient, &row.owner, &from, &mut warnings).await;
        if let Some(bus) = &self.activity {
            bus.publish_to(Audience::Owner(row.owner.clone()), "facecloud", "invite", if items.is_empty() { format!("{label} a accepté votre invitation : vous voilà proches") } else { format!("{label} a rejoint la constellation grâce à votre invitation : {shared} fichier(s) partagé(s)") }, None);
        }
        (shared, from, warnings)
    }

    /// Carnet de l'expéditeur : la fiche choisie est reliée au destinataire ; sans fiche choisie, la sienne est retrouvée ou créée.
    async fn owner_card(&self, row: &Row, recipient: &str, label: &str, warnings: &mut Vec<String>) {
        let Some(links) = &self.links else { return };
        let done = match row.contact_path.as_deref() {
            Some(path) => links.link(&row.owner, path, Some(recipient)).await.map(|_| ()),
            None => {
                let name = if label.is_empty() { self.sender_name(recipient).await } else { label.to_owned() };
                links.card_for(&row.owner, recipient, &name, None).await.map(|_| ())
            }
        };
        if let Err(e) = done {
            warnings.push(format!("fiche de contact non reliée : {e:?}"));
        }
    }

    /// Carnet du destinataire, hébergé ici : il y trouve la personne qui l'a invité.
    async fn recipient_card(&self, recipient: &str, owner: &str, from: &str, warnings: &mut Vec<String>) {
        let Some(links) = &self.links else { return };
        if let Err(e) = links.card_for(recipient, owner, from, None).await {
            warnings.push(format!("fiche de {from} non créée : {e:?}"));
        }
    }

    /// Range chaque fichier de l'invitation chez le destinataire. Rend `(rangés, écartés)`.
    async fn adopt_all(&self, owner: &str, items: &[Item], recipient: &str) -> (usize, usize) {
        let label = {
            let o = owner.to_owned();
            self.db.readers().read(move |c| Ok(c.query_row("SELECT email FROM identities WHERE hex = ?1", [&o], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())).await.ok().flatten()
        };
        let label = sender_label(label.as_deref(), owner);
        let (mut done, mut skipped) = (0usize, 0usize);
        for item in items {
            let (o, cid) = (owner.to_owned(), item.cid.clone());
            let key: Option<String> = self.db.readers().read(move |c| Ok(c.query_row("SELECT key_hex FROM ucloud_keyring WHERE owner_hex = ?1 AND cid = ?2", [&o, &cid], |r| r.get(0)).optional()?)).await.ok().flatten();
            let Some(key_hex) = key else {
                skipped += 1;
                continue;
            };
            let file = SharedFile { cid: item.cid.clone(), key_hex, mime: item.mime.clone(), size: item.size, sha_plain: item.sha_plain.clone(), name: item.name.clone() };
            match adopt_shared_file(&self.db, recipient, owner, &label, &file, "invite").await {
                Ok(_) => done += 1,
                Err(_) => skipped += 1,
            }
        }
        if done > 0 {
            if let Some(p) = &self.publisher {
                p.notify(recipient);
            }
        }
        (done, skipped)
    }

    /// Preuve de présence de `who` à l'instant `at` (code « rencontre » montré à l'écran), signée avec sa clé.
    pub fn meet_proof(&self, who: &str, at: u64) -> Option<String> {
        let secret = self.keys.secret(who)?;
        astro_economy::meet::proof(&secret, at)
    }

    /// `who` atteste sa rencontre avec `target` (kind 30855, `how` = `qr` avec la preuve, ou `named`) : rangée et projetée
    /// tout de suite, puis publiée.
    pub async fn attest_meeting(&self, who: &str, target: &str, how: &str, proof: Option<&str>) -> Result<(), String> {
        let secret = self.keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
        let created_at = u64::try_from(now()).unwrap_or(0);
        let event = UnsignedEvent { created_at, kind: kind::MEETING, tags: astro_economy::meet::tags(target, how, proof), content: String::new() }.sign(&secret).map_err(|e| e.to_string())?;
        self.store_and_publish(event, "rencontre").await
    }

    /// Clés des comptes hébergés (signature et déchiffrement pour soi-même : niveaux de proximité).
    pub fn keys(&self) -> &Arc<dyn KeySource> {
        &self.keys
    }

    /// Range et projette `event` tout de suite, puis le publie ; un échec de publication est dit au Capitaine (`what`).
    pub async fn store_and_publish(&self, event: Event, what: &'static str) -> Result<(), String> {
        self.store_event(event.clone()).await?;
        let (publish, bus) = (self.publish.clone(), self.activity.clone());
        tokio::spawn(async move {
            if let Err(why) = publish(event).await {
                if let Some(bus) = bus {
                    bus.publish_to(Audience::Captain, "alert", "invite", format!("{what} non publiée ({why})"), None);
                }
            }
        });
        Ok(())
    }

    /// `who` suit `target` : nouvelle liste de contacts (kind 3) signée avec la clé de `who`, rangée et projetée tout de
    /// suite (le double suivi doit être visible avant l'envoi des photos), puis publiée sur les relais.
    pub async fn follow(&self, who: &str, target: &str) -> Result<(), String> {
        self.follow_many(who, &[target.to_owned()]).await.map(|_| ())
    }

    /// `who` suit d'un coup toutes les clés de `targets` : **une seule** liste de contacts signée et publiée pour le lot (le
    /// rattrapage de l'équipage, [`crate::crew`], ne publie pas une liste par membre). Rend le nombre de clés ajoutées.
    pub async fn follow_many(&self, who: &str, targets: &[String]) -> Result<usize, String> {
        let secret = self.keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
        let w = who.to_owned();
        let latest: Option<(String, String, i64)> = self
            .db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT content, tags, created_at FROM nostr_events WHERE pubkey = ?1 AND kind = 3 ORDER BY created_at DESC LIMIT 1", [w], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?))
            .await
            .map_err(|e| e.to_string())?;
        let (content, mut tags, previous) = match latest {
            Some((c, t, at)) => (c, serde_json::from_str::<Vec<Vec<String>>>(&t).map_err(|e| format!("liste de contacts illisible : {e}"))?, at),
            None => (String::new(), Vec::new(), 0),
        };
        let mut added = 0;
        for target in targets {
            if !tags.iter().any(|t| t.first().map(String::as_str) == Some("p") && t.get(1) == Some(target)) {
                tags.push(vec!["p".into(), target.clone()]);
                added += 1;
            }
        }
        if added == 0 {
            return Ok(0);
        }
        let created_at = u64::try_from(now().max(previous + 1)).unwrap_or(0);
        let event = UnsignedEvent { created_at, kind: kind::CONTACTS, tags, content }.sign(&secret).map_err(|e| e.to_string())?;
        let e2 = event.clone();
        self.db
            .writer()
            .transaction(move |tx| {
                astro_db::events::insert_event(tx, &e2)?;
                astro_db::apply_statements(tx, &Projector::plan(&e2).map_err(|err| astro_db::DbError::Corrupt(err.to_string()))?)?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
        let publish = self.publish.clone();
        let bus = self.activity.clone();
        tokio::spawn(async move {
            if let Err(why) = publish(event).await {
                if let Some(bus) = bus {
                    bus.publish_to(Audience::Captain, "alert", "invite", format!("liste de contacts non publiée ({why})"), None);
                }
            }
        });
        Ok(added)
    }
}

/// Une page d'enveloppes rangée chez l'invité.
struct Pulled {
    /// Fichiers en route (enveloppes rangées, ou poussées par une station d'origine ancienne).
    got: usize,
    /// Ce qu'il reste à recevoir.
    left: usize,
    /// Repère de la page suivante.
    next: Option<String>,
    error: Option<String>,
}

/// Retire, pour `recipient`, les enveloppes de ses photos à la station d'origine. `ShareInbox` les ouvre ensuite comme les autres :
/// mêmes contrôles (proche réciproque, porte « fichiers »), mêmes nouveaux essais.
struct Puller {
    db: Arc<Db>,
    fetch: FetchLimits,
    secret: zeroize::Zeroizing<[u8; 32]>,
    url: String,
    recipient: String,
}

impl Puller {
    async fn page(&self, after: &str) -> Result<Pulled, InviteError> {
        let v = signed_post(&self.fetch, &self.secret, &self.url, &json!({ "after": after }).to_string()).await?;
        let error = v["error"].as_str().map(str::to_owned);
        let num = |k: &str| v[k].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        // Station d'origine plus ancienne : elle ignore `after` et pousse elle-même ses enveloppes.
        let Some(wraps) = v["wraps"].as_array() else { return Ok(Pulled { got: num("sent"), left: num("later"), next: None, error }) };
        let mut got = 0;
        for w in wraps.iter().take(PAGE) {
            let Ok(e) = serde_json::from_value::<Event>(w.clone()) else { continue };
            // Rien d'autre qu'une enveloppe signée, adressée à l'invité.
            if e.kind == kind::GIFT_WRAP && e.tag_value("p") == Some(self.recipient.as_str()) && e.verify().is_ok() {
                store_event(&self.db, e).await.map_err(internal)?;
                got += 1;
            }
        }
        // Un repère qui n'avance pas ferait tourner la boucle sans fin.
        let next = v["next"].as_str().filter(|n| *n > after && is_cid(n)).map(str::to_owned);
        Ok(Pulled { got, left: num("left"), next, error })
    }

    /// Les pages suivantes, chacune essayée trois fois. Rend le nombre d'enveloppes rangées et ce qui a arrêté, le cas échéant.
    async fn rest(&self, first: String) -> (usize, Option<String>) {
        let (mut done, mut after) = (0, first);
        for _ in 0..MAX_PERSON_FILES.div_ceil(PAGE) {
            let mut tries = 0;
            let page = loop {
                match self.page(&after).await {
                    Ok(p) => break p,
                    Err(_) if tries < 2 => tries += 1,
                    Err(e) => return (done, Some(reason(e))),
                }
                tokio::time::sleep(std::time::Duration::from_secs(10 * tries)).await;
            };
            done += page.got;
            match page.next {
                Some(n) => after = n,
                None => break,
            }
        }
        (done, None)
    }
}

/// Ce qui se dit d'une erreur à l'humain.
fn reason(e: InviteError) -> String {
    match e {
        InviteError::Unavailable(m) | InviteError::Invalid(m) | InviteError::Conflict(m) => m,
        other => other.code().to_owned(),
    }
}

/// `POST` signé NIP-98 par `secret` vers une autre station ; rend la réponse JSON.
async fn signed_post(fetch: &FetchLimits, secret: &[u8; 32], url: &str, body: &str) -> Result<Value, InviteError> {
    let auth = astro_crypto::nip98::authorization_header(secret, "POST", url, Some(body.as_bytes()), u64::try_from(now()).unwrap_or(0)).map_err(|e| internal(format!("signature : {e}")))?;
    let raw = crate::fetch::post_json_with(url, body, &[("authorization", auth)], fetch).await.map_err(remote_error)?;
    serde_json::from_slice(&raw).map_err(|_| InviteError::Unavailable("réponse illisible de la station d'origine".into()))
}

/// Range et projette un événement signé, sans le publier.
async fn store_event(db: &Db, event: Event) -> Result<(), String> {
    let plan = Projector::plan(&event).map_err(|e| e.to_string())?;
    db.writer()
        .transaction(move |tx| {
            astro_db::events::insert_event(tx, &event)?;
            astro_db::apply_statements(tx, &plan)?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())
}

/// Photos d'une personne (`?1` propriétaire, `?2` nom, `?3` fiche ou NULL) encore dans le uCloud, avec leur clé.
const PERSON_FROM: &str = "FROM (SELECT ucloud_path AS path, MAX(ts) AS seen FROM faces WHERE owner_hex = ?1 AND ((?3 IS NULL AND name = ?2) OR contact_uid = ?3 OR (contact_uid IS NULL AND name = ?2)) \
     AND ref IS NULL AND ucloud_path IS NOT NULL GROUP BY ucloud_path) f \
     JOIN ucloud_entries e ON e.owner_hex = ?1 AND e.path = f.path AND e.type = 'file' AND e.cid IS NOT NULL \
     JOIN ucloud_keyring k ON k.owner_hex = ?1 AND k.cid = e.cid";

/// `<PeerID>:<NODE_HEX>` : un PeerID alphanumérique et la clé Nostr du NODE en 64 hexadécimaux.
fn valid_home(h: &str) -> bool {
    h.split_once(':').is_some_and(|(peer, node)| (10..=64).contains(&peer.len()) && peer.bytes().all(|b| b.is_ascii_alphanumeric()) && node.len() == 64 && node.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Origine (`https://hôte[:port]`) d'une adresse saisie par un humain : https seulement (http n'est admis que pour les tests),
/// sans identifiants ni chemin.
fn origin_of(input: &str, allow_http: bool) -> Result<String, InviteError> {
    let bad = || InviteError::Invalid("adresse de la station d'origine invalide (https://… attendu)".into());
    let raw = input.trim();
    let url = url::Url::parse(&if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") }).map_err(|_| bad())?;
    let host = url.host_str().ok_or_else(bad)?;
    if !(url.scheme() == "https" || (allow_http && url.scheme() == "http")) || !url.username().is_empty() || url.password().is_some() {
        return Err(bad());
    }
    Ok(match url.port() {
        Some(p) => format!("{}://{host}:{p}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

/// Erreur d'un appel vers une autre station, dite à l'humain.
fn remote_error(e: FetchError) -> InviteError {
    match e {
        FetchError::Status(404 | 410) => InviteError::Gone("invite_gone"),
        FetchError::Status(401 | 403) => InviteError::Invalid("la station d'origine a refusé la signature : son adresse publique est-elle bien celle saisie ?".into()),
        other => InviteError::Unavailable(format!("station d'origine injoignable ({other})")),
    }
}

/// Lit au plus `max` octets.
async fn read_capped(mut body: impl tokio::io::AsyncRead + Unpin, max: u64) -> Result<Vec<u8>, InviteError> {
    use tokio::io::AsyncReadExt;
    let mut out = Vec::new();
    body.read_to_end(&mut out).await.map_err(|e| InviteError::Unavailable(format!("lecture de la réponse : {e}")))?;
    if out.len() as u64 > max {
        return Err(InviteError::Unavailable("réponse trop volumineuse".into()));
    }
    Ok(out)
}

/// 128 bits aléatoires en hexadécimal.
pub(crate) fn new_token() -> Result<String, InviteError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| internal(format!("aléa du système indisponible : {e}")))?;
    Ok(hex::encode(b))
}

/// `lea@exemple.org` → `l**@exemple.org`.
fn mask_email(e: &str) -> String {
    match e.split_once('@') {
        Some((local, domain)) => format!("{}{}@{domain}", local.chars().next().map(String::from).unwrap_or_default(), "*".repeat(local.chars().count().saturating_sub(1).min(6))),
        None => "***".into(),
    }
}

/// Décode une vignette (WebP) et la réduit à [`BLUR_EDGE`] pixels : trop peu pour reconnaître un visage.
fn blur_png(webp: &[u8]) -> Result<Vec<u8>, InviteError> {
    let img = image::load_from_memory(webp).map_err(|e| internal(format!("vignette : {e}")))?;
    let small = img.thumbnail(BLUR_EDGE, BLUR_EDGE);
    let mut out = Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png).map_err(|e| internal(format!("vignette : {e}")))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_are_masked_and_tokens_are_unguessable_hex() {
        assert_eq!(mask_email("lea@exemple.org"), "l**@exemple.org");
        assert_eq!(mask_email("x@y.fr"), "x@y.fr");
        assert_eq!(mask_email("pas-un-email"), "***");
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn states_follow_the_life_of_a_link() {
        let mut r = Row { owner: String::new(), label: String::new(), email: None, contact_path: None, items: vec![], count: 0, person: None, paths: vec![], created_at: 0, expires_at: 1000, opened_at: None, claimed_at: None, claimed_by: None, revoked_at: None };
        assert_eq!(r.state(10), "pending");
        r.opened_at = Some(5);
        assert_eq!(r.state(10), "opened");
        assert_eq!(r.state(1000), "expired");
        r.claimed_at = Some(20);
        assert_eq!(r.state(30), "claiming");
        assert_eq!(r.state(20 + STALE_CLAIM_SECS), "opened");
        r.claimed_by = Some("ab".into());
        assert_eq!(r.state(2000), "claimed");
        r.revoked_at = Some(1);
        assert_eq!(r.state(0), "revoked");
    }
}
