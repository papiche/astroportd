//! Système de fichiers virtuel d'un compte, stocké dans `ucloud_entries` / `ucloud_keyring`.
//!
//! Chemins normalisés : absolus, sans `.`/`..`, sans segment vide, `/` pour la racine (implicite, jamais stockée).
//! Les fonctions `*_tx` s'exécutent dans une transaction de l'écrivain unique d'`astro-db`.

use astro_db::DbError;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

/// Longueur maximale d'un chemin et d'un segment.
pub const MAX_PATH: usize = 1024;
/// Longueur maximale d'un nom.
pub const MAX_SEGMENT: usize = 255;

/// Erreurs du VFS.
#[derive(Debug, thiserror::Error)]
pub enum VfsError {
    /// Chemin refusé.
    #[error("chemin invalide")]
    BadPath,
    /// Entrée absente.
    #[error("introuvable")]
    NotFound,
    /// L'entrée existe déjà.
    #[error("existe déjà")]
    Exists,
    /// Le dossier parent n'existe pas.
    #[error("dossier parent absent")]
    ParentMissing,
    /// Opération de fichier sur un dossier.
    #[error("c'est un dossier")]
    IsCollection,
    /// Opération de dossier sur un fichier.
    #[error("ce n'est pas un dossier")]
    NotCollection,
    /// Fichier plus gros que le plafond unitaire.
    #[error("fichier trop volumineux")]
    TooLarge,
    /// Quota total dépassé.
    #[error("quota dépassé")]
    QuotaExceeded,
    /// Déplacement d'un dossier dans lui-même, vers un de ses ancêtres, ou de la racine.
    #[error("déplacement invalide")]
    BadMove,
    /// Condition d'écriture (`If-Match`, `If-None-Match`, version attendue) non remplie.
    #[error("le fichier a changé depuis votre lecture")]
    PreconditionFailed,
    /// Erreur de base.
    #[error("base : {0}")]
    Db(#[from] DbError),
    /// Erreur SQLite brute.
    #[error("sqlite : {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Nature d'une entrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// Fichier chiffré.
    File,
    /// Dossier virtuel.
    Dir,
}

/// Entrée du VFS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Chemin normalisé.
    pub path: String,
    /// Fichier ou dossier.
    pub kind: EntryKind,
    /// CID du blob chiffré (fichiers).
    pub cid: Option<String>,
    /// Type MIME (fichiers).
    pub mime: Option<String>,
    /// Taille du clair en octets (0 pour un dossier).
    pub size: u64,
    /// Dernière modification, secondes UNIX.
    pub mtime: i64,
    /// Propriétés mortes WebDAV `(espace de noms, nom, valeur XML)` posées par PROPPATCH.
    pub dead_props: Vec<DeadProp>,
}

/// Propriété morte : `(espace de noms, nom local, contenu XML)`.
pub type DeadProp = (String, String, String);

/// Fichier à enregistrer après écriture du blob.
#[derive(Debug, Clone)]
pub struct NewFile {
    /// CID du blob UENC.
    pub cid: String,
    /// Taille du blob chiffré.
    pub size_cid: u64,
    /// Taille du clair.
    pub size_plain: u64,
    /// sha256 du clair (hex).
    pub sha_plain: String,
    /// Type MIME.
    pub mime: String,
    /// Clé de fichier (64 hex).
    pub key_hex: String,
    /// Date de modification.
    pub now: i64,
}

/// Limites appliquées à une écriture.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Plafond d'un fichier.
    pub max_file: u64,
    /// Quota total du compte.
    pub quota_total: u64,
}

/// Normalise un chemin de requête (déjà décodé).
pub fn normalize_path(raw: &str) -> Result<String, VfsError> {
    if raw.len() > MAX_PATH || raw.contains('\0') || raw.contains('\\') {
        return Err(VfsError::BadPath);
    }
    let mut out = String::new();
    for seg in raw.split('/').filter(|s| !s.is_empty()) {
        if seg == "." || seg == ".." || seg.len() > MAX_SEGMENT || seg.chars().any(char::is_control) {
            return Err(VfsError::BadPath);
        }
        out.push('/');
        out.push_str(seg);
    }
    Ok(if out.is_empty() { "/".to_owned() } else { out })
}

/// Dossier parent (`/` pour un chemin de premier niveau).
pub fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(i) => path[..i].to_owned(),
    }
}

/// Nom du dernier segment.
pub fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

/// Type MIME deviné d'après l'extension.
pub fn guess_mime(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("pdf") => "application/pdf",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("kdbx" | "kdb") => "application/x-keepass2",
        _ => "application/octet-stream",
    }
}

/// Tiroir **système** du uCloud : ce qui n'est pas un « fichier » au sens de la bibliothèque (mots de passe, carnet
/// d'adresses, agenda) vit sous `/_`, à l'écart des photos et documents. Rien de ce tiroir n'est analysé par FaceCloud,
/// mis en miniature, montré dans la bibliothèque, publié dans `/Public` ni rangé automatiquement.
pub const SYSTEM_DIR: &str = "/_";

/// Dossier du coffre de mots de passe (`/_/Coffre/perso.kdbx`, `/_/Coffre/agents.kdbx`).
pub const VAULT_DIR: &str = "/_/Coffre";

/// Dossiers racine réservés : le tiroir système et les dossiers que la station remplit (copies reçues d'amis, sauvegardes
/// confiées). Ni jeton d'appareil, ni rangement automatique, ni renommage depuis l'interface. **Seule** liste : l'interface
/// web en tient une copie (`m-files.js`), vérifiée par un test.
pub const RESERVED_ROOTS: [&str; 3] = ["_", "Partages", "Sauvegardes"];

/// Anciennes places (avant le tiroir `/_`) et nouvelles : la migration du démarrage les déplace une fois.
pub const MOVED_TO_SYSTEM: [(&str, &str); 3] = [("/Coffre", "/_/Coffre"), ("/Contacts", "/_/Contacts"), ("/Calendrier", "/_/Calendrier")];

/// `path` est le coffre ou s'y trouve. Insensible à la casse : un `/_/coffre` ne doit pas contourner la garde.
/// Le coffre est sauvegardé chez les amis hébergeurs (opaque, chiffré) mais n'est jamais partagé : ni lien d'invité, ni envoi.
#[must_use]
pub fn is_vault(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p == "/_/coffre" || p.starts_with("/_/coffre/")
}

/// `path` est le tiroir système ou s'y trouve.
#[must_use]
pub fn is_system(path: &str) -> bool {
    path == SYSTEM_DIR || path.starts_with("/_/")
}

/// Le premier segment de `path` est-il réservé (tiroir système, `Partages`, `Sauvegardes`) ? Insensible à la casse.
#[must_use]
pub fn is_reserved_root(path: &str) -> bool {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    RESERVED_ROOTS.iter().any(|r| r.eq_ignore_ascii_case(first))
}

/// Déplace une fois les anciens dossiers système de `owner` (`/Coffre`, `/Contacts`, `/Calendrier`) dans `/_`. Rejouable :
/// une place déjà prise sous `/_` laisse l'ancien dossier tel quel (rien n'est écrasé). Rend les dossiers déplacés.
pub fn migrate_system_dirs_tx(tx: &Transaction<'_>, owner: &str, now: i64) -> Result<Vec<String>, VfsError> {
    let mut moved = Vec::new();
    for (old, new) in MOVED_TO_SYSTEM {
        if get_entry(tx, owner, old)?.is_none() || get_entry(tx, owner, new)?.is_some() {
            continue;
        }
        mkdir_p_tx(tx, owner, SYSTEM_DIR, now)?;
        move_tx(tx, owner, old, new, false, now)?;
        moved.push(new.to_owned());
    }
    Ok(moved)
}

/// Migration du démarrage : chaque compte qui a encore `/Coffre`, `/Contacts` ou `/Calendrier` à la racine les voit
/// déplacés dans `/_`. Rend les comptes touchés (leur manifeste est à republier, pour que la vérité suive).
pub async fn migrate_system_dirs(db: &astro_db::Db) -> Result<Vec<String>, VfsError> {
    let old: Vec<String> = MOVED_TO_SYSTEM.iter().map(|(o, _)| (*o).to_owned()).collect();
    let owners: Vec<String> = db
        .readers()
        .read(move |c| {
            let mut stmt = c.prepare("SELECT DISTINCT owner_hex FROM ucloud_entries WHERE path IN (?1, ?2, ?3)")?;
            Ok(stmt.query_map(params![old[0], old[1], old[2]], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })
        .await?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let mut touched = Vec::new();
    for owner in owners {
        let o = owner.clone();
        if !vfs_tx(db, move |tx| migrate_system_dirs_tx(tx, &o, now)).await?.is_empty() {
            touched.push(owner);
        }
    }
    Ok(touched)
}

/// Bornes `[bas, haut[` de la descendance de `path` : toute chaîne qui commence par `path/` s'y trouve, et rien d'autre (`/` est
/// l'octet 0x2F, `0` le suivant). Un prédicat `path >= bas AND path < haut` suit l'index de `(owner_hex, path)` ; l'ancien
/// `LIKE` le parcourait en entier (100× plus lent mesuré sur 150 000 entrées) et ignorait la casse (`/Docs` et `/docs` se
/// confondaient : supprimer l'un emportait l'autre).
fn subtree_bounds(path: &str) -> (String, String) {
    if path == "/" { ("/".to_owned(), "0".to_owned()) } else { (format!("{path}/"), format!("{path}0")) }
}

const COLS: &str = "path, type, cid, mime, size, mtime, data";

fn parse_props(data: &str) -> Vec<DeadProp> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else { return Vec::new() };
    v.get("props")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p.get("ns")?.as_str()?.to_owned(), p.get("name")?.as_str()?.to_owned(), p.get("value")?.as_str()?.to_owned())))
        .collect()
}

fn row_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let kind: String = r.get(1)?;
    Ok(Entry {
        path: r.get(0)?,
        kind: if kind == "dir" { EntryKind::Dir } else { EntryKind::File },
        cid: r.get(2)?,
        mime: r.get(3)?,
        size: u64::try_from(r.get::<_, Option<i64>>(4)?.unwrap_or(0)).unwrap_or(0),
        mtime: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
        dead_props: parse_props(&r.get::<_, String>(6).unwrap_or_default()),
    })
}

/// Entrée à `path` (la racine est un dossier implicite).
pub fn get_entry(conn: &Connection, owner: &str, path: &str) -> Result<Option<Entry>, VfsError> {
    if path == "/" {
        return Ok(Some(Entry { path: "/".into(), kind: EntryKind::Dir, cid: None, mime: None, size: 0, mtime: 0, dead_props: Vec::new() }));
    }
    Ok(conn
        .query_row(&format!("SELECT {COLS} FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2"), params![owner, path], row_entry)
        .optional()?)
}

/// Enfants directs de `path`, triés par nom.
pub fn list_children(conn: &Connection, owner: &str, path: &str) -> Result<Vec<Entry>, VfsError> {
    let mut stmt = conn.prepare(&format!("SELECT {COLS} FROM ucloud_entries WHERE owner_hex = ?1 AND parent = ?2 ORDER BY path"))?;
    let rows = stmt.query_map(params![owner, path], row_entry)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Toute la descendance de `path`, triée, au plus `cap + 1` entrées (le dépassement signale un arbre trop grand).
pub fn list_subtree(conn: &Connection, owner: &str, path: &str, cap: usize) -> Result<Vec<Entry>, VfsError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLS} FROM ucloud_entries WHERE owner_hex = ?1 AND path >= ?2 AND path < ?3 ORDER BY path LIMIT ?4"
    ))?;
    let (low, high) = subtree_bounds(path);
    let rows = stmt.query_map(params![owner, low, high, i64::try_from(cap + 1).unwrap_or(i64::MAX)], row_entry)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Exécute `f` dans une transaction de l'écrivain ; toute erreur du VFS **annule** la transaction.
pub async fn vfs_tx<T, F>(db: &astro_db::Db, f: F) -> Result<T, VfsError>
where
    T: Send + 'static,
    F: FnOnce(&Transaction<'_>) -> Result<T, VfsError> + Send + 'static,
{
    use std::sync::{Arc, Mutex};
    let slot: Arc<Mutex<Option<VfsError>>> = Arc::new(Mutex::new(None));
    let inner = slot.clone();
    let out = db
        .writer()
        .transaction(move |tx| {
            f(tx).map_err(|e| {
                *inner.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
                DbError::Aborted
            })
        })
        .await;
    match out {
        Ok(v) => Ok(v),
        Err(DbError::Aborted) => Err(slot.lock().unwrap_or_else(|p| p.into_inner()).take().unwrap_or(VfsError::Db(DbError::Aborted))),
        Err(e) => Err(VfsError::Db(e)),
    }
}

/// Octets de clair occupés par le compte : ses fichiers d'uCloud **plus** ceux de sa corbeille (sans quoi mettre à la corbeille
/// contournerait le quota) **plus** les images publiques qu'il a déposées (avatar, envois NIP-96), qui sont des blobs en clair
/// adressés par leur contenu et occupent le disque de la station au même titre.
pub fn used_bytes(conn: &Connection, owner: &str) -> Result<u64, VfsError> {
    let n: i64 = conn.query_row(
        "SELECT COALESCE((SELECT SUM(size) FROM ucloud_entries WHERE owner_hex = ?1 AND type = 'file'), 0) \
         + COALESCE((SELECT SUM(size) FROM ucloud_entries WHERE owner_hex = ?2 AND type = 'file'), 0) \
         + COALESCE((SELECT SUM(size) FROM public_blobs WHERE owner = ?1), 0) \
         - COALESCE((SELECT SUM(size) FROM public_twins WHERE owner = ?1), 0)",
        params![owner, crate::trash::owner_of(owner)],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(n).unwrap_or(0))
}

fn require_dir_parent(tx: &Transaction<'_>, owner: &str, path: &str) -> Result<(), VfsError> {
    match get_entry(tx, owner, &parent_of(path))? {
        None => Err(VfsError::ParentMissing),
        Some(e) if e.kind == EntryKind::File => Err(VfsError::NotCollection),
        Some(_) => Ok(()),
    }
}

/// Liste d'ETag d'une condition : `*` (n'importe quelle version) ou des CID précis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tags {
    /// `*`.
    Any,
    /// CID attendus (sans guillemets). Une liste vide ne correspond à rien.
    List(Vec<String>),
}

impl Tags {
    /// Lit un en-tête `If-Match` / `If-None-Match` (RFC 9110 § 13.1). `weak` : comparaison faible (`W/"x"` vaut `"x"`),
    /// sinon un ETag faible ne correspond jamais (nos ETag sont forts). Un élément mal formé ne correspond à rien.
    pub fn parse(header: &str, weak: bool) -> Self {
        if header.trim() == "*" {
            return Self::Any;
        }
        let tags = header
            .split(',')
            .map(str::trim)
            .filter_map(|t| {
                let (is_weak, rest) = t.strip_prefix("W/").map_or((false, t), |r| (true, r));
                let inner = rest.strip_prefix('"')?.strip_suffix('"')?;
                (weak || !is_weak).then(|| inner.to_owned())
            })
            .collect();
        Self::List(tags)
    }

    /// La version `cid` est-elle désignée ?
    pub fn matches_cid(&self, cid: &str) -> bool {
        match self {
            Self::Any => true,
            Self::List(l) => l.iter().any(|t| t == cid),
        }
    }

    fn matches(&self, current: Option<&Entry>) -> bool {
        match (self, current) {
            (_, None) => false,
            (Self::Any, Some(_)) => true,
            (Self::List(l), Some(e)) => e.cid.as_deref().is_some_and(|c| l.iter().any(|t| t == c)),
        }
    }
}

/// Conditions d'une écriture, vérifiées **dans** la transaction qui écrit (pas de fenêtre entre lecture et écriture).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Precondition {
    /// `If-Match` : la version actuelle doit être l'une de celles-ci (`*` : le fichier doit exister).
    pub if_match: Option<Tags>,
    /// `If-None-Match` : la version actuelle ne doit être aucune de celles-ci (`*` : le fichier ne doit pas exister).
    pub if_none_match: Option<Tags>,
}

impl Precondition {
    /// Écrire seulement si le chemin est libre (création sans écrasement).
    pub fn absent() -> Self {
        Self { if_match: None, if_none_match: Some(Tags::Any) }
    }

    /// Écrire seulement si la version actuelle est `cid`.
    pub fn version(cid: &str) -> Self {
        Self { if_match: Some(Tags::List(vec![cid.to_owned()])), if_none_match: None }
    }

    /// Conditions des en-têtes d'une requête (`If-Match` en comparaison forte, `If-None-Match` en faible).
    pub fn from_headers(if_match: Option<&str>, if_none_match: Option<&str>) -> Self {
        Self { if_match: if_match.map(|h| Tags::parse(h, false)), if_none_match: if_none_match.map(|h| Tags::parse(h, true)) }
    }

    /// Les conditions tiennent-elles pour l'entrée actuelle ?
    pub fn holds(&self, current: Option<&Entry>) -> bool {
        self.if_match.as_ref().is_none_or(|t| t.matches(current)) && self.if_none_match.as_ref().is_none_or(|t| !t.matches(current))
    }
}

/// Enregistre un fichier (création ou remplacement) et sa clé. Retourne l'ancienne entrée remplacée.
pub fn commit_file_tx(tx: &Transaction<'_>, owner: &str, path: &str, f: &NewFile, limits: Limits) -> Result<Option<Entry>, VfsError> {
    commit_file_if_tx(tx, owner, path, f, limits, &Precondition::default())
}

/// Comme [`commit_file_tx`], seulement si `pre` tient pour l'entrée actuelle ([`VfsError::PreconditionFailed`] sinon).
pub fn commit_file_if_tx(tx: &Transaction<'_>, owner: &str, path: &str, f: &NewFile, limits: Limits, pre: &Precondition) -> Result<Option<Entry>, VfsError> {
    commit_inner(tx, owner, path, f, limits, pre).map(|(old, _)| old)
}

/// Écrit l'entrée ; rend l'ancienne et le CID de son ancienne miniature (que l'appelant libère du magasin).
fn commit_inner(tx: &Transaction<'_>, owner: &str, path: &str, f: &NewFile, limits: Limits, pre: &Precondition) -> Result<(Option<Entry>, Option<String>), VfsError> {
    if path == "/" {
        return Err(VfsError::IsCollection);
    }
    require_dir_parent(tx, owner, path)?;
    let old = get_entry(tx, owner, path)?;
    if old.as_ref().is_some_and(|e| e.kind == EntryKind::Dir) {
        return Err(VfsError::IsCollection);
    }
    if !pre.holds(old.as_ref()) {
        return Err(VfsError::PreconditionFailed);
    }
    if f.size_plain > limits.max_file {
        return Err(VfsError::TooLarge);
    }
    let old_thumb: Option<String> = tx
        .query_row("SELECT json_extract(data, '$.thumb.cid') FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2", params![owner, path], |r| r.get(0))
        .optional()?
        .flatten();
    let data = serde_json::json!({
        "type": "file", "cid": f.cid, "enc": "uenc2", "mime": f.mime,
        "size_plain": f.size_plain, "size_cid": f.size_cid, "sha256_plain": f.sha_plain, "mtime": f.now,
    })
    .to_string();
    tx.execute(
        "INSERT OR REPLACE INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, sha_orig, sha_plain, origin, data) \
         VALUES (?1, ?2, ?3, 'file', ?4, ?5, ?6, ?7, ?8, ?8, 'webdav', ?9)",
        params![owner, path, parent_of(path), f.cid, f.mime, f.size_plain as i64, f.now, f.sha_plain, data],
    )?;
    // Quota vérifié **après** l'écriture (l'erreur annule la transaction) : la copie d'une image déjà publiée ne coûte rien de plus.
    if used_bytes(tx, owner)? > limits.quota_total {
        return Err(VfsError::QuotaExceeded);
    }
    tx.execute("INSERT OR REPLACE INTO ucloud_keyring(owner_hex, cid, key_hex, enc) VALUES (?1, ?2, ?3, 'uenc2')", params![owner, f.cid, f.key_hex])?;
    if let Some(prev) = old.as_ref().and_then(|e| e.cid.as_deref()) {
        if prev != f.cid {
            drop_unreferenced_key(tx, owner, prev)?;
        }
    }
    if let Some(thumb) = &old_thumb {
        drop_unreferenced_key(tx, owner, thumb)?;
    }
    Ok((old, old_thumb))
}

/// Résultat d'un enregistrement dédupliqué.
#[derive(Debug, Clone)]
pub struct Committed {
    /// Ancienne entrée remplacée.
    pub old: Option<Entry>,
    /// Blob qu'on vient d'écrire, devenu redondant (à supprimer du magasin par l'appelant).
    pub redundant: Option<String>,
    /// CID désormais référencé par l'entrée (son ETag).
    pub cid: String,
    /// Miniature de l'ancienne entrée, à libérer du magasin si plus rien ne la référence.
    pub old_thumb: Option<String>,
}

impl Committed {
    /// Blobs que le remplacement a pu rendre orphelins (ancien fichier, ancienne miniature) : à passer à
    /// `server::release_blobs`, qui ne supprime que ceux que plus aucune entrée ne référence.
    pub fn released(&self) -> Vec<String> {
        self.old.as_ref().and_then(|e| e.cid.clone()).into_iter().chain(self.old_thumb.clone()).collect()
    }
}

/// Comme [`commit_file_if_tx`], mais un fichier dont le clair (SHA-256 + taille) existe déjà chez ce compte, chiffré en
/// UENC v2, **réutilise** ce blob et sa clé : une photo déposée deux fois n'occupe qu'une place.
pub fn commit_file_dedup_tx(tx: &Transaction<'_>, owner: &str, path: &str, f: &NewFile, limits: Limits, pre: &Precondition) -> Result<Committed, VfsError> {
    let twin: Option<(String, String, Option<i64>)> = tx
        .query_row(
            "SELECT e.cid, k.key_hex, json_extract(e.data, '$.size_cid') FROM ucloud_entries e \
             JOIN ucloud_keyring k ON k.owner_hex = e.owner_hex AND k.cid = e.cid \
             WHERE e.owner_hex = ?1 AND e.sha_plain = ?2 AND e.size = ?3 AND e.type = 'file' AND k.enc = 'uenc2' AND e.cid <> ?4 LIMIT 1",
            params![owner, f.sha_plain, f.size_plain as i64, f.cid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((cid, key_hex, size_cid)) = twin else {
        return commit_inner(tx, owner, path, f, limits, pre).map(|(old, old_thumb)| Committed { old, redundant: None, cid: f.cid.clone(), old_thumb });
    };
    let shared = NewFile { cid: cid.clone(), key_hex, size_cid: size_cid.map_or(f.size_cid, |n| n as u64), ..f.clone() };
    let (old, old_thumb) = commit_inner(tx, owner, path, &shared, limits, pre)?;
    Ok(Committed { old, redundant: Some(f.cid.clone()), cid, old_thumb })
}

/// Supprime la clé d'un blob que plus aucune entrée du compte ne référence (une copie partage le CID et la clé).
fn drop_unreferenced_key(tx: &Transaction<'_>, owner: &str, cid: &str) -> Result<(), VfsError> {
    tx.execute(
        "DELETE FROM ucloud_keyring WHERE owner_hex = ?1 AND cid = ?2 AND NOT EXISTS (SELECT 1 FROM ucloud_entries WHERE owner_hex = ?1 AND (cid = ?2 OR json_extract(data, '$.thumb.cid') = ?2))",
        params![owner, cid],
    )?;
    Ok(())
}

/// Crée un dossier.
pub fn mkdir_tx(tx: &Transaction<'_>, owner: &str, path: &str, now: i64) -> Result<(), VfsError> {
    if path == "/" || get_entry(tx, owner, path)?.is_some() {
        return Err(VfsError::Exists);
    }
    require_dir_parent(tx, owner, path)?;
    let data = serde_json::json!({ "type": "dir", "mtime": now, "created_at": now }).to_string();
    tx.execute(
        "INSERT INTO ucloud_entries(owner_hex, path, parent, type, mtime, origin, data) VALUES (?1, ?2, ?3, 'dir', ?4, 'webdav', ?5)",
        params![owner, path, parent_of(path), now, data],
    )?;
    Ok(())
}

/// Crée `path` et les dossiers qui manquent au-dessus (comme `mkdir -p`) ; un fichier sur le chemin est une erreur.
pub fn mkdir_p_tx(tx: &Transaction<'_>, owner: &str, path: &str, now: i64) -> Result<(), VfsError> {
    let (mut missing, mut p) = (Vec::new(), path.to_owned());
    while p != "/" {
        match get_entry(tx, owner, &p)? {
            Some(e) if e.kind == EntryKind::Dir => break,
            Some(_) => return Err(VfsError::NotCollection),
            None => {
                missing.push(p.clone());
                p = parent_of(&p);
            }
        }
    }
    for dir in missing.into_iter().rev() {
        mkdir_tx(tx, owner, &dir, now)?;
    }
    Ok(())
}

/// Supprime une entrée et toute sa descendance, avec leurs clés. Retourne les CID des blobs à supprimer.
pub fn delete_tree_tx(tx: &Transaction<'_>, owner: &str, path: &str) -> Result<Vec<String>, VfsError> {
    if path == "/" {
        return Err(VfsError::BadMove);
    }
    if get_entry(tx, owner, path)?.is_none() {
        return Err(VfsError::NotFound);
    }
    let (low, high) = subtree_bounds(path);
    // Les blobs des fichiers et ceux de leurs miniatures.
    let cids: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT cid FROM ucloud_entries WHERE owner_hex = ?1 AND cid IS NOT NULL AND (path = ?2 OR (path >= ?3 AND path < ?4)) \
             UNION SELECT json_extract(data, '$.thumb.cid') FROM ucloud_entries WHERE owner_hex = ?1 AND json_extract(data, '$.thumb.cid') IS NOT NULL AND (path = ?2 OR (path >= ?3 AND path < ?4))",
        )?;
        let rows = stmt.query_map(params![owner, path, low, high], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    drop_faces(tx, owner, path, &low, &high)?;
    tx.execute("DELETE FROM ucloud_entries WHERE owner_hex = ?1 AND (path = ?2 OR (path >= ?3 AND path < ?4))", params![owner, path, low, high])?;
    for cid in &cids {
        drop_unreferenced_key(tx, owner, cid)?;
    }
    Ok(cids)
}

/// Comme [`drop_faces`], pour `path` et toute sa descendance (mise à la corbeille).
pub(crate) fn drop_faces_below(tx: &Transaction<'_>, owner: &str, path: &str) -> Result<(), VfsError> {
    let (low, high) = subtree_bounds(path);
    drop_faces(tx, owner, path, &low, &high)
}

/// Une photo supprimée emporte ses visages (et leurs vecteurs) et son analyse en attente : sans cela, la table de tri
/// afficherait des visages dont la photo n'existe plus. Les visages de référence (contacts, partages) ne sont pas touchés.
fn drop_faces(tx: &Transaction<'_>, owner: &str, path: &str, low: &str, high: &str) -> Result<(), VfsError> {
    let ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT face_id FROM faces WHERE owner_hex = ?1 AND ref IS NULL AND (ucloud_path = ?2 OR (ucloud_path >= ?3 AND ucloud_path < ?4))")?;
        let rows = stmt.query_map(params![owner, path, low, high], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for id in &ids {
        tx.execute("DELETE FROM face_vectors WHERE face_id = ?1", [id])?;
        tx.execute("DELETE FROM faces WHERE face_id = ?1", [id])?;
    }
    tx.execute(
        "DELETE FROM tasks WHERE kind = 'facecloud' AND status = 'pending' AND json_extract(payload, '$.owner') = ?1 AND (json_extract(payload, '$.path') = ?2 OR (json_extract(payload, '$.path') >= ?3 AND json_extract(payload, '$.path') < ?4))",
        params![owner, path, low, high],
    )?;
    Ok(())
}

/// Déplacement ou copie impossible : la racine, sur soi-même, dans sa propre descendance, ou **vers un de ses
/// ancêtres** (`/Photos/2024` → `/Photos`) : écraser la destination effacerait la source avec elle.
fn is_bad_move(from: &str, to: &str) -> bool {
    from == "/" || to == "/" || to == from || to.starts_with(&format!("{from}/")) || from.starts_with(&format!("{to}/"))
}

/// Renomme `from` en `to` (avec sa descendance). Retourne les CID écrasés si `overwrite`.
pub fn move_tx(tx: &Transaction<'_>, owner: &str, from: &str, to: &str, overwrite: bool, now: i64) -> Result<Vec<String>, VfsError> {
    if is_bad_move(from, to) {
        return Err(VfsError::BadMove);
    }
    if get_entry(tx, owner, from)?.is_none() {
        return Err(VfsError::NotFound);
    }
    require_dir_parent(tx, owner, to)?;
    let mut overwritten = Vec::new();
    if get_entry(tx, owner, to)?.is_some() {
        if !overwrite {
            return Err(VfsError::Exists);
        }
        overwritten = delete_tree_tx(tx, owner, to)?;
    }
    let (low, high) = subtree_bounds(from);
    tx.execute(
        "UPDATE ucloud_entries SET path = ?2 || substr(path, ?3), parent = ?2 || substr(parent, ?3) \
         WHERE owner_hex = ?1 AND path >= ?4 AND path < ?5",
        params![owner, to, i64::try_from(from.chars().count()).unwrap_or(0) + 1, low, high],
    )?;
    tx.execute("UPDATE ucloud_entries SET path = ?3, parent = ?4, mtime = ?5 WHERE owner_hex = ?1 AND path = ?2", params![owner, from, to, parent_of(to), now])?;
    retarget_faces(tx, owner, from, to)?;
    Ok(overwritten)
}

/// Les visages gardent le chemin de leur photo (`faces.ucloud_path`, `source_path`) : un déplacement doit les suivre, sinon
/// l'écran Personnes et les filtres de la bibliothèque perdent le lien entre un visage et sa photo.
fn retarget_faces(tx: &Transaction<'_>, owner: &str, from: &str, to: &str) -> Result<(), VfsError> {
    let (low, high) = subtree_bounds(from);
    let skip = i64::try_from(from.chars().count()).unwrap_or(0) + 1;
    for column in ["ucloud_path", "source_path"] {
        tx.execute(&format!("UPDATE faces SET {column} = ?2 || substr({column}, ?3) WHERE owner_hex = ?1 AND {column} >= ?4 AND {column} < ?5"), params![owner, to, skip, low, high])?;
        tx.execute(&format!("UPDATE faces SET {column} = ?3 WHERE owner_hex = ?1 AND {column} = ?2"), params![owner, from, to])?;
    }
    // Les analyses de visages encore en attente désignent leur photo par son chemin : sans cela, elles échoueraient (photo
    // introuvable) et ces photos ne seraient jamais analysées.
    tx.execute(
        "UPDATE tasks SET payload = json_set(payload, '$.path', ?2 || substr(json_extract(payload, '$.path'), ?3)) \
         WHERE kind = 'facecloud' AND status IN ('pending', 'running') AND json_extract(payload, '$.owner') = ?1 AND json_extract(payload, '$.path') >= ?4 AND json_extract(payload, '$.path') < ?5",
        params![owner, to, skip, low, high],
    )?;
    tx.execute(
        "UPDATE tasks SET payload = json_set(payload, '$.path', ?3) \
         WHERE kind = 'facecloud' AND status IN ('pending', 'running') AND json_extract(payload, '$.owner') = ?1 AND json_extract(payload, '$.path') = ?2",
        params![owner, from, to],
    )?;
    Ok(())
}

/// Options d'une copie.
#[derive(Debug, Clone, Copy)]
pub struct CopyOpts {
    /// Remplacer une destination existante.
    pub overwrite: bool,
    /// Copier toute la descendance d'un dossier.
    pub recursive: bool,
    /// Date de la copie.
    pub now: i64,
    /// Quota total du compte.
    pub quota_total: u64,
}

/// Copie `from` vers `to` : les copies de fichiers partagent le CID et la clé du blob (déduplication, aucun ré-encodage).
///
/// `recursive` copie toute la descendance d'un dossier ; sinon seul le dossier lui-même. Le quota est vérifié sur
/// la taille logique ajoutée. Retourne les CID écrasés si `overwrite`.
pub fn copy_tx(tx: &Transaction<'_>, owner: &str, from: &str, to: &str, opts: CopyOpts) -> Result<Vec<String>, VfsError> {
    let CopyOpts { overwrite, recursive, now, quota_total } = opts;
    if is_bad_move(from, to) {
        return Err(VfsError::BadMove);
    }
    let Some(src) = get_entry(tx, owner, from)? else { return Err(VfsError::NotFound) };
    require_dir_parent(tx, owner, to)?;
    let mut overwritten = Vec::new();
    let dest_size = match get_entry(tx, owner, to)? {
        Some(d) => {
            if !overwrite {
                return Err(VfsError::Exists);
            }
            let size = if d.kind == EntryKind::File { d.size } else { list_subtree(tx, owner, to, usize::MAX / 2)?.iter().map(|e| e.size).sum() };
            overwritten = delete_tree_tx(tx, owner, to)?;
            size
        }
        None => 0,
    };
    let added: u64 = if src.kind == EntryKind::File {
        src.size
    } else if recursive {
        list_subtree(tx, owner, from, usize::MAX / 2)?.iter().map(|e| e.size).sum()
    } else {
        0
    };
    if used_bytes(tx, owner)?.saturating_sub(dest_size).saturating_add(added) > quota_total {
        return Err(VfsError::QuotaExceeded);
    }
    let cols = "type, cid, mime, size, mtime, taken_at, sha_orig, sha_plain, faceid_status, origin, phash, lat, lon, desc_text, data";
    if recursive && src.kind == EntryKind::Dir {
        tx.execute(
            &format!(
                "INSERT INTO ucloud_entries(owner_hex, path, parent, {cols}) \
                 SELECT owner_hex, ?2 || substr(path, ?3), ?2 || substr(parent, ?3), {cols} \
                 FROM ucloud_entries WHERE owner_hex = ?1 AND path >= ?4 AND path < ?5"
            ),
            params![owner, to, i64::try_from(from.chars().count()).unwrap_or(0) + 1, subtree_bounds(from).0, subtree_bounds(from).1],
        )?;
    }
    tx.execute(
        &format!(
            "INSERT INTO ucloud_entries(owner_hex, path, parent, {cols}) \
             SELECT owner_hex, ?3, ?4, type, cid, mime, size, ?5, taken_at, sha_orig, sha_plain, faceid_status, origin, phash, lat, lon, desc_text, data \
             FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2"
        ),
        params![owner, from, to, parent_of(to), now],
    )?;
    Ok(overwritten)
}

/// Crée ou met à jour (`Some`) / supprime (`None`) des propriétés mortes d'une entrée.
pub fn set_props_tx(tx: &Transaction<'_>, owner: &str, path: &str, changes: &[(String, String, Option<String>)]) -> Result<(), VfsError> {
    if path == "/" {
        return Err(VfsError::BadMove);
    }
    let data: String = tx
        .query_row("SELECT data FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2", params![owner, path], |r| r.get(0))
        .optional()?
        .ok_or(VfsError::NotFound)?;
    let mut doc: serde_json::Value = serde_json::from_str(&data).unwrap_or_else(|_| serde_json::json!({}));
    let mut props = parse_props(&data);
    for (ns, name, value) in changes {
        props.retain(|(n, l, _)| !(n == ns && l == name));
        if let Some(v) = value {
            props.push((ns.clone(), name.clone(), v.clone()));
        }
    }
    if props.len() > 64 {
        return Err(VfsError::TooLarge);
    }
    if let Some(obj) = doc.as_object_mut() {
        if props.is_empty() {
            obj.remove("props");
        } else {
            obj.insert("props".into(), props.iter().map(|(ns, name, value)| serde_json::json!({ "ns": ns, "name": name, "value": value })).collect());
        }
    }
    tx.execute("UPDATE ucloud_entries SET data = ?3 WHERE owner_hex = ?1 AND path = ?2", params![owner, path, doc.to_string()])?;
    Ok(())
}

/// Le blob `cid` est-il encore référencé par une entrée (de n'importe quel compte) ?
pub fn cid_in_use(conn: &Connection, cid: &str) -> Result<bool, VfsError> {
    // Deux recherches séparées, chacune servie par son index (`ue_cid`, `ue_thumb_cid`) : un `OR` forcerait un parcours
    // complet de la table. La miniature reprend **exactement** l'expression de l'index, sinon SQLite l'ignore.
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM ucloud_entries WHERE cid = ?1) OR EXISTS (SELECT 1 FROM ucloud_entries WHERE {} = ?1)",
        crate::pool::THUMB_CID
    );
    Ok(conn.query_row(&sql, [cid], |r| r.get::<_, bool>(0))?)
}

#[cfg(test)]
mod tests {
    use astro_db::Db;

    use super::*;

    const OWNER: &str = "aa";
    const LIMITS: Limits = Limits { max_file: 1000, quota_total: 1500 };

    struct Tmp(std::path::PathBuf, Db);

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn setup(tag: &str) -> Tmp {
        let dir = std::env::temp_dir().join(format!("astro-vfs-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 1).unwrap();
        Tmp(dir, db)
    }

    fn file(cid: &str, size: u64) -> NewFile {
        NewFile { cid: cid.into(), size_cid: size + 30, size_plain: size, sha_plain: "ab".repeat(32), mime: "text/plain".into(), key_hex: "cd".repeat(32), now: 1_800_000_000 }
    }

    async fn tx<T: Send + 'static>(t: &Tmp, f: impl FnOnce(&Transaction<'_>) -> Result<T, VfsError> + Send + 'static) -> Result<T, VfsError> {
        vfs_tx(&t.1, f).await
    }

    #[test]
    fn paths_are_normalized_and_hostile_ones_refused() {
        assert_eq!(normalize_path("").unwrap(), "/");
        assert_eq!(normalize_path("//a///b/").unwrap(), "/a/b");
        for bad in ["/a/../b", "/a/./b", "/a\0b", "/a\\b", &format!("/{}", "x".repeat(256)), &"/a".repeat(600)] {
            assert!(normalize_path(bad).is_err(), "{bad:?}");
        }
        assert_eq!((parent_of("/a/b"), parent_of("/a"), name_of("/a/b.txt")), ("/a".to_owned(), "/".to_owned(), "b.txt"));
        assert_eq!(guess_mime("/x/Photo.JPG"), "image/jpeg");
        assert_eq!(guess_mime("/x/inconnu"), "application/octet-stream");
    }

    #[test]
    fn the_system_drawer_holds_vault_contacts_and_calendar() {
        for p in ["/_", "/_/Coffre", "/_/Contacts/Léa.vcf", "/_/Calendrier/x.ics"] {
            assert!(is_system(p) && is_reserved_root(p), "{p}");
        }
        for p in ["/__", "/_x/a", "/Photos/_/a", "/Public"] {
            assert!(!is_system(p), "{p}");
        }
        assert!(is_vault("/_/Coffre/perso.kdbx") && is_vault("/_/COFFRE") && !is_vault("/_/Contacts") && !is_vault("/Coffre"));
        assert!(is_reserved_root("/partages/De_Léa") && !is_reserved_root("/Photos"));
        // L'interface web tient une copie de la liste : elle doit rester identique.
        let js = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../astro-ui/web/m-files.js")).unwrap();
        let line = js.lines().find(|l| l.starts_with("const RESERVED = ")).unwrap();
        let listed: Vec<&str> = line.split('\'').skip(1).step_by(2).collect();
        assert_eq!(listed, RESERVED_ROOTS, "m-files.js doit reprendre vfs::RESERVED_ROOTS");
    }

    #[tokio::test]
    async fn the_old_roots_move_once_into_the_system_drawer() {
        let t = setup("drawer");
        for d in ["/Coffre", "/Contacts", "/Calendrier", "/Photos"] {
            let d = d.to_owned();
            tx(&t, move |x| mkdir_tx(x, OWNER, &d, 5)).await.unwrap();
        }
        tx(&t, |x| commit_file_tx(x, OWNER, "/Coffre/perso.kdbx", &file("k1", 10), LIMITS)).await.unwrap();
        tx(&t, |x| commit_file_tx(x, OWNER, "/Contacts/Léa.vcf", &file("v1", 10), LIMITS)).await.unwrap();
        // Un autre compte a déjà un /_/Calendrier : son ancien dossier reste tel quel (rien n'est écrasé).
        tx(&t, |x| mkdir_p_tx(x, "bb", "/_/Calendrier", 5)).await.unwrap();
        tx(&t, |x| mkdir_tx(x, "bb", "/Calendrier", 5)).await.unwrap();

        assert_eq!(migrate_system_dirs(&t.1).await.unwrap(), vec![OWNER.to_owned()], "seul le compte dont quelque chose a bougé");
        let at = |o: &'static str, p: &'static str| tx(&t, move |x| get_entry(x, o, p));
        assert!(at(OWNER, "/_/Coffre/perso.kdbx").await.unwrap().is_some() && at(OWNER, "/_/Contacts/Léa.vcf").await.unwrap().is_some());
        assert!(at(OWNER, "/Coffre").await.unwrap().is_none() && at(OWNER, "/_/Calendrier").await.unwrap().is_some());
        assert!(at(OWNER, "/Photos").await.unwrap().is_some(), "les autres dossiers ne bougent pas");
        assert!(at("bb", "/Calendrier").await.unwrap().is_some(), "place prise : l'ancien dossier reste");
        assert!(migrate_system_dirs(&t.1).await.unwrap().is_empty(), "rejouable : plus rien à déplacer");
    }

    #[tokio::test]
    async fn files_dirs_quota_and_replacement() {
        let t = setup("files");
        assert!(tx(&t, |x| commit_file_tx(x, OWNER, "/a.txt", &file("c1", 10), LIMITS)).await.unwrap().is_none());
        assert!(matches!(tx(&t, |x| commit_file_tx(x, OWNER, "/d/a.txt", &file("c2", 10), LIMITS)).await, Err(VfsError::ParentMissing)));
        tx(&t, |x| mkdir_tx(x, OWNER, "/d", 5)).await.unwrap();
        assert!(matches!(tx(&t, |x| mkdir_tx(x, OWNER, "/d", 5)).await, Err(VfsError::Exists)));
        assert!(matches!(tx(&t, |x| mkdir_tx(x, OWNER, "/a.txt/x", 5)).await, Err(VfsError::NotCollection)));
        tx(&t, |x| commit_file_tx(x, OWNER, "/d/a.txt", &file("c2", 900), LIMITS)).await.unwrap();
        assert!(matches!(tx(&t, |x| commit_file_tx(x, OWNER, "/big", &file("c3", 1001), LIMITS)).await, Err(VfsError::TooLarge)));
        assert!(matches!(tx(&t, |x| commit_file_tx(x, OWNER, "/q", &file("c4", 700), LIMITS)).await, Err(VfsError::QuotaExceeded)), "10 + 900 + 700 > 1500");
        // Remplacer /d/a.txt (900) par 1000 : 10 + 1000 ≤ 1500, et l'ancienne clé disparaît.
        let old = tx(&t, |x| commit_file_tx(x, OWNER, "/d/a.txt", &file("c5", 1000), LIMITS)).await.unwrap().unwrap();
        assert_eq!(old.cid.as_deref(), Some("c2"));
        assert!(matches!(tx(&t, |x| commit_file_tx(x, OWNER, "/d", &file("c6", 1), LIMITS)).await, Err(VfsError::IsCollection)));
        let (keys, used, kids): (i64, u64, Vec<String>) = t
            .1
            .readers()
            .read(|c| {
                let keys: i64 = c.query_row("SELECT count(*) FROM ucloud_keyring WHERE cid = 'c2'", [], |r| r.get(0))?;
                Ok((keys, used_bytes(c, OWNER).unwrap(), list_children(c, OWNER, "/").unwrap().into_iter().map(|e| e.path).collect()))
            })
            .await
            .unwrap();
        assert_eq!((keys, used), (0, 1010));
        assert_eq!(kids, ["/a.txt", "/d"]);
    }

    #[tokio::test]
    async fn subtree_operations_are_case_sensitive_and_never_touch_a_sibling_with_a_longer_name() {
        let t = setup("case");
        tx(&t, |x| {
            for d in ["/Docs", "/docs", "/Docs0", "/Docs-bis"] {
                mkdir_tx(x, OWNER, d, 1)?;
            }
            for (i, f) in ["/Docs/a.txt", "/docs/a.txt", "/Docs0/a.txt", "/Docs-bis/a.txt"].iter().enumerate() {
                commit_file_tx(x, OWNER, f, &file(&format!("c{i}"), 5), LIMITS)?;
            }
            Ok(())
        })
        .await
        .unwrap();
        // `/docs` et `/Docs0` ne sont pas dans `/Docs` : ni la liste, ni la suppression, ni le déplacement ne les voient.
        let listed: Vec<String> = t.1.readers().read(|c| Ok(list_subtree(c, OWNER, "/Docs", 100).unwrap().into_iter().map(|e| e.path).collect())).await.unwrap();
        assert_eq!(listed, ["/Docs/a.txt"]);
        tx(&t, |x| move_tx(x, OWNER, "/Docs", "/Moved", false, 2)).await.unwrap();
        tx(&t, |x| delete_tree_tx(x, OWNER, "/Moved")).await.unwrap();
        let left: Vec<String> = t.1.readers().read(|c| Ok(list_subtree(c, OWNER, "/", 100).unwrap().into_iter().map(|e| e.path).collect())).await.unwrap();
        assert_eq!(left, ["/Docs-bis", "/Docs-bis/a.txt", "/Docs0", "/Docs0/a.txt", "/docs", "/docs/a.txt"]);
    }

    #[tokio::test]
    async fn delete_and_move_trees() {
        let t = setup("tree");
        tx(&t, |x| {
            mkdir_tx(x, OWNER, "/a", 1)?;
            mkdir_tx(x, OWNER, "/a/b", 1)?;
            commit_file_tx(x, OWNER, "/a/b/f.txt", &file("c1", 5), LIMITS)?;
            commit_file_tx(x, OWNER, "/a/g_%.txt", &file("c2", 5), LIMITS)?;
            commit_file_tx(x, OWNER, "/ab.txt", &file("c3", 5), LIMITS).map(|_| ())
        })
        .await
        .unwrap();
        // Déplacer /a vers /z : descendance renommée, sans toucher /ab.txt (préfixe voisin).
        tx(&t, |x| move_tx(x, OWNER, "/a", "/z", false, 9)).await.unwrap();
        let paths: Vec<String> = t.1.readers().read(|c| Ok(list_subtree(c, OWNER, "/", 100).unwrap().into_iter().map(|e| e.path).collect())).await.unwrap();
        assert_eq!(paths, ["/ab.txt", "/z", "/z/b", "/z/b/f.txt", "/z/g_%.txt"]);
        let parents: Vec<String> = t
            .1
            .readers()
            .read(|c| Ok(c.prepare("SELECT parent FROM ucloud_entries WHERE path IN ('/z','/z/b','/z/b/f.txt') ORDER BY path")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?))
            .await
            .unwrap();
        assert_eq!(parents, ["/", "/z", "/z/b"]);
        assert!(matches!(tx(&t, |x| move_tx(x, OWNER, "/z", "/z/b/inside", false, 9)).await, Err(VfsError::BadMove)));
        assert!(matches!(tx(&t, |x| move_tx(x, OWNER, "/z", "/ab.txt", false, 9)).await, Err(VfsError::Exists)));
        let over = tx(&t, |x| move_tx(x, OWNER, "/z/b/f.txt", "/ab.txt", true, 9)).await.unwrap();
        assert_eq!(over, ["c3"], "l'écrasé est rendu pour suppression de son blob");
        // Suppression récursive : clés et entrées partent ensemble.
        let mut gone = tx(&t, |x| delete_tree_tx(x, OWNER, "/z")).await.unwrap();
        gone.sort();
        assert_eq!(gone, ["c2"]);
        assert!(matches!(tx(&t, |x| delete_tree_tx(x, OWNER, "/z")).await, Err(VfsError::NotFound)));
        assert!(matches!(tx(&t, |x| delete_tree_tx(x, OWNER, "/")).await, Err(VfsError::BadMove)));
        let (entries, keys): (i64, i64) = t
            .1
            .readers()
            .read(|c| Ok((c.query_row("SELECT count(*) FROM ucloud_entries", [], |r| r.get(0))?, c.query_row("SELECT count(*) FROM ucloud_keyring", [], |r| r.get(0))?)))
            .await
            .unwrap();
        assert_eq!((entries, keys), (1, 1), "reste /ab.txt (ex-f.txt) et sa clé c1");
    }

    #[tokio::test]
    async fn moving_or_copying_onto_an_ancestor_is_refused_and_deletes_nothing() {
        let t = setup("ancestor");
        tx(&t, |x| {
            mkdir_p_tx(x, OWNER, "/Photos/2024", 1)?;
            commit_file_tx(x, OWNER, "/Photos/2024/a.jpg", &file("c1", 5), LIMITS)?;
            commit_file_tx(x, OWNER, "/Photos/b.jpg", &file("c2", 5), LIMITS).map(|_| ())
        })
        .await
        .unwrap();
        // Overwrite T : avant le correctif, la destination (ancêtre) était effacée, et la source avec elle.
        for to in ["/Photos", "/"] {
            let to = to.to_owned();
            assert!(matches!(tx(&t, { let to = to.clone(); move |x| move_tx(x, OWNER, "/Photos/2024", &to, true, 9) }).await, Err(VfsError::BadMove)), "MOVE vers {to}");
            let opts = CopyOpts { overwrite: true, recursive: true, now: 9, quota_total: 10_000 };
            assert!(matches!(tx(&t, move |x| copy_tx(x, OWNER, "/Photos/2024", &to, opts)).await, Err(VfsError::BadMove)), "COPY");
        }
        assert!(matches!(tx(&t, |x| move_tx(x, OWNER, "/Photos/2024/a.jpg", "/Photos", true, 9)).await, Err(VfsError::BadMove)), "un fichier non plus");
        let (paths, keys): (Vec<String>, i64) = t
            .1
            .readers()
            .read(|c| Ok((list_subtree(c, OWNER, "/", 100).unwrap().into_iter().map(|e| e.path).collect(), c.query_row("SELECT count(*) FROM ucloud_keyring", [], |r| r.get(0))?)))
            .await
            .unwrap();
        assert_eq!(paths, ["/Photos", "/Photos/2024", "/Photos/2024/a.jpg", "/Photos/b.jpg"]);
        assert_eq!(keys, 2, "aucune clé perdue");
        // Un voisin au nom plus long n'est pas un ancêtre.
        tx(&t, |x| mkdir_tx(x, OWNER, "/Photos/2024b", 1)).await.unwrap();
        tx(&t, |x| move_tx(x, OWNER, "/Photos/2024b", "/Photos/2024b-x", false, 9)).await.unwrap();
    }

    #[tokio::test]
    async fn a_conditional_write_is_checked_inside_the_transaction() {
        let t = setup("precond");
        assert!(tx(&t, |x| commit_file_if_tx(x, OWNER, "/a.txt", &file("c1", 5), LIMITS, &Precondition::version("c1"))).await.is_err(), "If-Match sur un fichier absent");
        tx(&t, |x| commit_file_if_tx(x, OWNER, "/a.txt", &file("c1", 5), LIMITS, &Precondition::absent())).await.unwrap();
        assert!(matches!(tx(&t, |x| commit_file_if_tx(x, OWNER, "/a.txt", &file("c2", 5), LIMITS, &Precondition::absent())).await, Err(VfsError::PreconditionFailed)));
        // Deux écritures fondées sur la même version : la première passe, la seconde est refusée et rien ne change.
        tx(&t, |x| commit_file_dedup_tx(x, OWNER, "/a.txt", &file("c2", 6), LIMITS, &Precondition::version("c1"))).await.unwrap();
        assert!(matches!(tx(&t, |x| commit_file_dedup_tx(x, OWNER, "/a.txt", &file("c3", 7), LIMITS, &Precondition::version("c1"))).await, Err(VfsError::PreconditionFailed)));
        let cid = t.1.readers().read(|c| Ok(get_entry(c, OWNER, "/a.txt").unwrap().unwrap().cid)).await.unwrap();
        assert_eq!(cid.as_deref(), Some("c2"));
        // En-têtes : liste, `*`, ETag faible (refusé en If-Match, toléré en If-None-Match), élément mal formé.
        let e = Entry { path: "/a".into(), kind: EntryKind::File, cid: Some("c2".into()), mime: None, size: 1, mtime: 0, dead_props: Vec::new() };
        assert!(Precondition::from_headers(Some("\"x\", \"c2\""), None).holds(Some(&e)));
        assert!(Precondition::from_headers(Some("*"), None).holds(Some(&e)) && !Precondition::from_headers(Some("*"), None).holds(None));
        assert!(!Precondition::from_headers(Some("W/\"c2\""), None).holds(Some(&e)), "comparaison forte");
        assert!(!Precondition::from_headers(None, Some("W/\"c2\"")).holds(Some(&e)), "comparaison faible");
        assert!(!Precondition::from_headers(Some("c2"), None).holds(Some(&e)), "sans guillemets : rien");
        assert!(Precondition::from_headers(None, Some("*")).holds(None));
    }

    #[tokio::test]
    async fn cid_in_use_sees_files_and_thumbnails_through_their_indexes() {
        let t = setup("inuse");
        tx(&t, |x| {
            commit_file_tx(x, OWNER, "/a.jpg", &file("c1", 5), LIMITS)?;
            x.execute("UPDATE ucloud_entries SET data = json_set(data, '$.thumb.cid', 'th1') WHERE path = '/a.jpg'", [])?;
            Ok(())
        })
        .await
        .unwrap();
        let (a, b, c, plan) = t
            .1
            .readers()
            .read(|c| {
                let sql = format!("EXPLAIN QUERY PLAN SELECT EXISTS (SELECT 1 FROM ucloud_entries WHERE cid = ?1) OR EXISTS (SELECT 1 FROM ucloud_entries WHERE {} = ?1)", crate::pool::THUMB_CID);
                let plan: Vec<String> = c.prepare(&sql)?.query_map(["x"], |r| r.get::<_, String>(3))?.collect::<Result<_, _>>()?;
                Ok((cid_in_use(c, "c1").unwrap(), cid_in_use(c, "th1").unwrap(), cid_in_use(c, "zz").unwrap(), plan.join(" | ")))
            })
            .await
            .unwrap();
        assert_eq!((a, b, c), (true, true, false));
        assert!(plan.contains("ue_cid") && plan.contains("ue_thumb_cid") && !plan.contains("SCAN ucloud_entries"), "les deux index servent : {plan}");
    }
}
