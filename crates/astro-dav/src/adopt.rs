//! Adoption d'un fichier envoyé par un ami : le destinataire référence le **même blob chiffré** avec la **même clé**
//! (rien n'est ré-encodé ni recopié). Il le range sous `/Partages/De_<expéditeur>/`, visible dans son explorateur et
//! par tout client WebDAV. Utilisé par le partage entre MULTIPASS d'une même station et par la réception d'un fichier
//! envoyé depuis une autre station (message NIP-17 emballé en NIP-59).

use astro_db::Db;
use rusqlite::{OptionalExtension, params};

use crate::vfs::{self, VfsError, vfs_tx};

/// Fichier chiffré à adopter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFile {
    /// CID du blob chiffré (déjà présent sur cette station, ou rapatrié avant l'appel).
    pub cid: String,
    /// Clé de fichier, 64 hexadécimaux.
    pub key_hex: String,
    /// Type MIME.
    pub mime: String,
    /// Taille du clair.
    pub size: u64,
    /// SHA-256 du clair.
    pub sha_plain: String,
    /// Nom du fichier, tel que l'expéditeur l'a donné (nettoyé ici).
    pub name: String,
}

/// Nom de fichier sûr : jamais de barre, ni `.`/`..`, 120 caractères au plus ; `fichier` si rien ne reste.
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\')).take(120).collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim().to_owned();
    if cleaned.is_empty() { "fichier".to_owned() } else { cleaned }
}

/// Nom de dossier sûr pour un expéditeur : partie locale de l'email, sinon 8 premiers hexadécimaux de sa clé.
pub fn sender_label(email: Option<&str>, sender_hex: &str) -> String {
    let local: String = email.and_then(|e| e.split('@').next()).unwrap_or("").chars().filter(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-')).take(40).collect();
    if local.is_empty() || local == "." || local == ".." { sender_hex[..8.min(sender_hex.len())].to_owned() } else { local }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Racine des **copies de médiathèque** : ce qu'un proche a déjà et dont le membre reçoit le même fichier (même blob, même
/// clé). Séparée de `/Vidéos` et `/Musique`, qui ne contiennent que les fichiers **personnels** du membre : une copie ne
/// se réencode pas, se supprime librement, et ne peut pas être publiée en commun (voir `origin = 'friend-share'`).
pub const MEDIA_ROOT: &str = "/Media";

/// Vrai si `path` est dans [`MEDIA_ROOT`] (une copie, jamais un fichier personnel).
pub fn is_media_copy(path: &str) -> bool {
    path == MEDIA_ROOT || path.strip_prefix(MEDIA_ROOT).is_some_and(|r| r.starts_with('/'))
}

/// Dossier où une copie de média est rangée, sous [`MEDIA_ROOT`] et sans accent : `/Vidéos/Films` → `/Media/Films`,
/// `/Vidéos/Séries/<série>/Saison NN` → `/Media/Series/<série>/Saison NN`, `/Musique/<artiste>/<album>` →
/// `/Media/Music/<artiste>/<album>`, tout autre dossier de `/Vidéos` (`Autres`…) → `/Media/Videos/…`. Le dossier de l'ami
/// doit être sous `/Vidéos/` ou `/Musique/` (ou déjà sous `/Media/`), normalisé, sans segment caché ni plus de 6 niveaux.
/// Tout autre chemin (tiroir système, `/Public`…) : `None`.
pub fn library_dir(dir: &str) -> Option<String> {
    let d = vfs::normalize_path(dir).ok()?;
    let segs: Vec<&str> = d.split('/').filter(|s| !s.is_empty()).collect();
    let ok = segs.len() <= 6 && segs.iter().all(|s| !s.starts_with('.') && s.chars().count() <= 120);
    if !ok {
        return None;
    }
    let rest = |from: usize| segs[from..].join("/");
    let tail = |kind: &str, from: usize| if segs.len() > from { format!("{MEDIA_ROOT}/{kind}/{}", rest(from)) } else { format!("{MEDIA_ROOT}/{kind}") };
    match segs.as_slice() {
        ["Media", "Films" | "Series" | "Music" | "Videos", ..] => Some(format!("{MEDIA_ROOT}/{}", rest(1))),
        ["Vidéos", "Films", ..] => Some(tail("Films", 2)),
        ["Vidéos", "Séries", ..] => Some(tail("Series", 2)),
        ["Vidéos", ..] => Some(tail("Videos", 1)),
        ["Musique", ..] => Some(tail("Music", 1)),
        _ => None,
    }
}

/// Dossier d'un film, d'une vidéo ou d'un morceau reçu par un partage ordinaire (sans dossier de médiathèque indiqué) : il
/// est rangé sous [`MEDIA_ROOT`] comme une copie d'ami, plutôt que dans `/Partages/De_<ami>/`. Le proche reste tracé par `shared_by`.
pub fn plain_media_dir(mime: &str) -> Option<String> {
    if mime.starts_with("video/") {
        Some(format!("{MEDIA_ROOT}/Videos"))
    } else if mime.starts_with("audio/") {
        Some(format!("{MEDIA_ROOT}/Music"))
    } else {
        None
    }
}

/// Migration du démarrage : les copies d'amis déjà reçues (`origin = 'friend-share'`) qui sont encore dans `/Vidéos` ou
/// `/Musique` passent sous `/Media`, à la place que donne [`library_dir`]. Un fichier dont la place est prise reste où il est.
/// Rejouable. Rend les comptes touchés (leur manifeste est à republier).
pub async fn migrate_media_copies(db: &Db) -> Result<Vec<String>, VfsError> {
    let rows: Vec<(String, String)> = db
        .readers()
        .read(|c| {
            let mut st = c.prepare(
                "SELECT owner_hex, path FROM ucloud_entries WHERE type = 'file' AND origin = 'friend-share' \
                 AND ((path >= '/Vidéos/' AND path < '/Vidéos0') OR (path >= '/Musique/' AND path < '/Musique0')) ORDER BY owner_hex, path",
            )?;
            Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)
        })
        .await?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let mut touched: Vec<String> = Vec::new();
    for (owner, path) in rows {
        let (dir, name) = path.rsplit_once('/').map_or(("", path.as_str()), |(d, n)| (d, n));
        let Some(to_dir) = library_dir(dir) else { continue };
        let (o, from, to) = (owner.clone(), path.clone(), format!("{to_dir}/{name}"));
        let moved = vfs_tx(db, move |tx| {
            if vfs::get_entry(tx, &o, &to)?.is_some() {
                return Ok(false);
            }
            vfs::mkdir_p_tx(tx, &o, &to_dir, now)?;
            vfs::move_tx(tx, &o, &from, &to, false, now)?;
            Ok(true)
        })
        .await?;
        if moved && !touched.contains(&owner) {
            touched.push(owner);
        }
    }
    Ok(touched)
}

/// Portée `kv` des dossiers « Ensemble » : clé `<titulaire>:<proche>` → dossier commun du titulaire avec ce proche
/// (`/Ensemble/<nom>`). Ce que ce proche envoie s'y range, au lieu de `/Partages/De_<label>/`.
pub const TOGETHER_SCOPE: &str = "together";

/// Range `file` dans `/Partages/De_<label>/` chez `recipient` (nom suffixé par la fin du CID en cas de collision) et
/// rend son chemin. `origin` : provenance notée dans l'entrée (`facecloud-share`, `friend-share`).
pub async fn adopt_shared_file(db: &Db, recipient: &str, sender_hex: &str, label: &str, file: &SharedFile, origin: &str) -> Result<String, VfsError> {
    adopt_shared_file_into(db, recipient, sender_hex, label, file, origin, None).await
}

/// Comme [`adopt_shared_file`], mais une copie de film ou de morceau demandée par la médiathèque se range **à la même place que
/// chez l'ami** (`library` : son dossier, accepté seulement s'il passe [`library_dir`]) ; sinon `/Partages/De_<label>/`. Jamais
/// d'écrasement : un nom déjà pris par un autre contenu reçoit un suffixe.
pub async fn adopt_shared_file_into(db: &Db, recipient: &str, sender_hex: &str, label: &str, file: &SharedFile, origin: &str, library: Option<&str>) -> Result<String, VfsError> {
    let (recipient, sender_hex, file, origin) = (recipient.to_owned(), sender_hex.to_owned(), file.clone(), origin.to_owned());
    let library = library.and_then(library_dir).or_else(|| plain_media_dir(&file.mime));
    let dir = library.clone().unwrap_or_else(|| format!("/Partages/De_{}", sender_label(Some(label), &sender_hex)));
    vfs_tx(db, move |tx| {
        // Un dossier « Ensemble » avec cet expéditeur : ce qu'il envoie y arrive (hors copie de médiathèque).
        let together: Option<String> = if library.is_some() { None } else { tx.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", params![TOGETHER_SCOPE, format!("{recipient}:{sender_hex}")], |r| r.get(0)).optional()? };
        let dir: String = together.and_then(|d: String| vfs::normalize_path(&d).ok().map(|n| n.to_string())).filter(|d| d.starts_with("/Ensemble/")).unwrap_or(dir);
        if library.is_some() || dir.starts_with("/Ensemble/") {
            vfs::mkdir_p_tx(tx, &recipient, &dir, now())?;
        } else {
            for d in ["/Partages", dir.as_str()] {
                match vfs::mkdir_tx(tx, &recipient, d, now()) {
                    Ok(()) | Err(VfsError::Exists) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let name = safe_file_name(&file.name);
        let mut target = format!("{dir}/{name}");
        if let Some(existing) = vfs::get_entry(tx, &recipient, &target)? {
            // Le même blob déjà rangé sous ce nom : rien à refaire.
            if existing.cid.as_deref() == Some(file.cid.as_str()) {
                return Ok(target);
            }
            let tail = &file.cid[file.cid.len().saturating_sub(8)..];
            target = match name.rsplit_once('.') {
                Some((stem, ext)) => format!("{dir}/{stem}_{tail}.{ext}"),
                None => format!("{dir}/{name}_{tail}"),
            };
        }
        let data = serde_json::json!({ "type": "file", "cid": file.cid, "enc": "uenc2", "mime": file.mime, "size_plain": file.size, "sha256_plain": file.sha_plain, "mtime": now(), "shared_by": sender_hex }).to_string();
        tx.execute(
            "INSERT OR REPLACE INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, sha_orig, sha_plain, origin, data) VALUES (?1, ?2, ?3, 'file', ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10)",
            params![recipient, target, vfs::parent_of(&target), file.cid, file.mime, i64::try_from(file.size).unwrap_or(0), now(), file.sha_plain, origin, data],
        )?;
        tx.execute("INSERT OR REPLACE INTO ucloud_keyring(owner_hex, cid, key_hex, enc) VALUES (?1, ?2, ?3, 'uenc2')", params![recipient, file.cid, file.key_hex])?;
        Ok(target)
    })
    .await
}

/// Note que `cids` du compte `owner` ont quitté leur propriétaire (`kind` : `friend`, `link` ou `invite`) : ils ne sont plus « privés ».
pub async fn mark_shared(db: &Db, owner: &str, cids: Vec<String>, kind: &'static str) {
    let owner = owner.to_owned();
    let _ = vfs_tx(db, move |tx| {
        for cid in &cids {
            tx.execute("INSERT OR IGNORE INTO ucloud_sharing(owner_hex, cid, kind, at) VALUES (?1, ?2, ?3, ?4)", params![owner, cid, kind, now()])?;
        }
        Ok(())
    })
    .await;
}

/// Range chez `host` un blob **chiffré** sauvegardé par `owner_hex` sous `/Sauvegardes/De_<label>/<cid>`. Aucune clé n'est
/// enregistrée : l'hébergeur ne peut pas le lire. Le blob compte dans le quota de l'hébergeur (entrée de `size` octets).
pub async fn adopt_backup_blob(db: &Db, host: &str, owner_hex: &str, label: &str, cid: &str, size: u64) -> Result<String, VfsError> {
    let (host, owner_hex, cid) = (host.to_owned(), owner_hex.to_owned(), cid.to_owned());
    let dir = format!("/Sauvegardes/De_{}", sender_label(Some(label), &owner_hex));
    vfs_tx(db, move |tx| {
        for d in ["/Sauvegardes", dir.as_str()] {
            match vfs::mkdir_tx(tx, &host, d, now()) {
                Ok(()) | Err(VfsError::Exists) => {}
                Err(e) => return Err(e),
            }
        }
        let target = format!("{dir}/{cid}");
        let data = serde_json::json!({ "type": "file", "cid": cid, "enc": "uenc2", "mime": "application/octet-stream", "size_plain": size, "mtime": now(), "backup_of": owner_hex }).to_string();
        tx.execute(
            "INSERT OR REPLACE INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, origin, data) VALUES (?1, ?2, ?3, 'file', ?4, 'application/octet-stream', ?5, ?6, 'backup', ?7)",
            params![host, target, vfs::parent_of(&target), cid, i64::try_from(size).unwrap_or(0), now(), data],
        )?;
        Ok(target)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_labels_are_safe_path_segments() {
        assert_eq!(safe_file_name("../../etc/passwd"), "....etcpasswd".trim_start_matches('.'));
        assert_eq!(safe_file_name("photo 1.jpg"), "photo 1.jpg");
        assert_eq!(safe_file_name("..."), "fichier");
        assert_eq!(safe_file_name("a\\b/c\u{7}"), "abc");
        assert_eq!(safe_file_name(&"x".repeat(500)).chars().count(), 120);
        assert_eq!(sender_label(Some("alice.dupont@example.org"), "ab12cd34ef"), "alice.dupont");
        assert_eq!(sender_label(Some("../../etc@x.org"), "ab12cd34ef"), "....etc");
        assert_eq!(sender_label(None, "ab12cd34ef56"), "ab12cd34");
        assert_eq!(sender_label(Some("..@x.org"), "ab12cd34ef56"), "ab12cd34");
    }

    #[test]
    fn media_copies_live_under_media_and_never_in_the_personal_folders() {
        assert_eq!(library_dir("/Vidéos/Films").as_deref(), Some("/Media/Films"));
        assert_eq!(library_dir("/Vidéos/Séries/Ma Série/Saison 01").as_deref(), Some("/Media/Series/Ma Série/Saison 01"));
        assert_eq!(library_dir("/Vidéos/Autres").as_deref(), Some("/Media/Videos/Autres"));
        assert_eq!(library_dir("/Musique/Artiste/Album").as_deref(), Some("/Media/Music/Artiste/Album"));
        assert_eq!(library_dir("/Media/Series/S/Saison 01").as_deref(), Some("/Media/Series/S/Saison 01"), "déjà sous /Media : inchangé");
        for bad in ["/Public", "/Documents/x", "/_/Coffre", "/Vidéos/.cache", "/Media", "/Media/Documents", "/Vidéos/../Documents"] {
            assert_eq!(library_dir(bad), None, "{bad}");
        }
        assert!(is_media_copy("/Media") && is_media_copy("/Media/Films/x.mp4"));
        assert!(!is_media_copy("/Vidéos/Films/x.mp4") && !is_media_copy("/Mediathèque/x"));
    }
}
