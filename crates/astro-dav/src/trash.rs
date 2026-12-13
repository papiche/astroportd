//! Corbeille du uCloud : ce que le membre supprime **depuis l'interface** y reste [`RETENTION_DAYS`] jours avant d'être
//! effacé (le `DELETE` WebDAV, lui, reste définitif : les clients de synchronisation l'attendent).
//!
//! Mettre à la corbeille ne copie rien : les lignes de la sous-arborescence changent de **propriétaire** (`corbeille:<hex>`,
//! [`owner_of`]) et leur chemin est préfixé par `/<id>` (numéro de l'élément dans `ucloud_trash`), en une seule transaction.
//! Toutes les vues qui filtrent par `owner_hex = ?` (photos, recherche, médiathèque, sauvegardes, manifeste publié,
//! partages…) cessent de voir ces fichiers ; leurs blobs restent référencés ([`vfs::cid_in_use`] regarde tous les
//! propriétaires) et leurs clés suivent dans `ucloud_keyring`, donc rien n'est effacé du magasin avant le vidage.
//!
//! La corbeille est un **état local** : après un `replay`, elle est perdue comme le serait une suppression.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::vfs::{self, EntryKind, VfsError};

/// Durée de garde d'un élément mis à la corbeille.
pub const RETENTION_DAYS: i64 = 30;
/// [`RETENTION_DAYS`] en secondes.
pub const RETENTION_SECS: i64 = RETENTION_DAYS * 86_400;
/// Préfixe du propriétaire des lignes mises à la corbeille.
pub const OWNER_PREFIX: &str = "corbeille:";

/// Propriétaire des lignes de la corbeille de `owner`.
#[must_use]
pub fn owner_of(owner: &str) -> String {
    format!("{OWNER_PREFIX}{owner}")
}

/// Élément de la corbeille.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Numéro de l'élément.
    pub id: i64,
    /// Chemin d'origine.
    pub path: String,
    /// Fichier ou dossier.
    pub kind: EntryKind,
    /// Octets de clair de toute la sous-arborescence.
    pub size: u64,
    /// Type MIME (fichier).
    pub mime: Option<String>,
    /// Mise à la corbeille, secondes UNIX.
    pub at: i64,
}

impl Item {
    /// Date à laquelle l'élément sera effacé.
    #[must_use]
    pub fn expires(&self) -> i64 {
        self.at.saturating_add(RETENTION_SECS)
    }
}

/// Bilan d'un vidage : éléments effacés, octets libérés, blobs à rendre au magasin (`server::release_blobs`, qui ne
/// supprime que ceux que plus rien ne référence).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Emptied {
    /// Éléments effacés.
    pub removed: usize,
    /// Octets de clair libérés.
    pub freed: u64,
    /// Blobs que l'appelant peut libérer.
    pub cids: Vec<String>,
}

/// Le chemin peut-il aller à la corbeille ? `Err` : la raison, en français, pour le membre. Ni la racine, ni les dossiers
/// réservés (tiroir système, `Partages`, `Sauvegardes`), ni un élément caché.
pub fn check_trashable(path: &str) -> Result<(), &'static str> {
    if path == "/" {
        return Err("la racine de votre espace ne peut pas aller à la corbeille");
    }
    if vfs::is_system(path) || vfs::is_reserved_root(path) {
        return Err("ce dossier est géré par la station : il ne peut pas aller à la corbeille");
    }
    if path.split('/').any(|s| s.starts_with('.')) {
        return Err("un élément caché ne peut pas aller à la corbeille");
    }
    Ok(())
}

/// Bornes `[bas, haut[` de la descendance stricte de `path` (voir `vfs::subtree_bounds`).
fn below(path: &str) -> (String, String) {
    (format!("{path}/"), format!("{path}0"))
}

/// Blobs (fichiers et miniatures) de `path` et de sa descendance chez `owner`.
fn cids_of(tx: &Connection, owner: &str, path: &str) -> Result<Vec<String>, VfsError> {
    let (low, high) = below(path);
    let mut stmt = tx.prepare(
        "SELECT cid FROM ucloud_entries WHERE owner_hex = ?1 AND cid IS NOT NULL AND (path = ?2 OR (path >= ?3 AND path < ?4)) \
         UNION SELECT json_extract(data, '$.thumb.cid') FROM ucloud_entries WHERE owner_hex = ?1 AND json_extract(data, '$.thumb.cid') IS NOT NULL AND (path = ?2 OR (path >= ?3 AND path < ?4))",
    )?;
    let rows = stmt.query_map(params![owner, path, low, high], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Copie chez `to` les clés de `cids` tenues par `from` (une clé déjà là est gardée).
fn copy_keys(tx: &Transaction<'_>, from: &str, to: &str, cids: &[String]) -> Result<(), VfsError> {
    let mut stmt = tx.prepare(
        "INSERT OR IGNORE INTO ucloud_keyring(owner_hex, cid, key_hex, enc, src_cid) SELECT ?2, cid, key_hex, enc, src_cid FROM ucloud_keyring WHERE owner_hex = ?1 AND cid = ?3",
    )?;
    for cid in cids {
        stmt.execute(params![from, to, cid])?;
    }
    Ok(())
}

/// Retire de `owner` les clés de `cids` que plus aucune de ses entrées ne référence.
fn drop_unreferenced_keys(tx: &Transaction<'_>, owner: &str, cids: &[String]) -> Result<(), VfsError> {
    let mut stmt = tx.prepare(
        "DELETE FROM ucloud_keyring WHERE owner_hex = ?1 AND cid = ?2 AND NOT EXISTS (SELECT 1 FROM ucloud_entries WHERE owner_hex = ?1 AND (cid = ?2 OR json_extract(data, '$.thumb.cid') = ?2))",
    )?;
    for cid in cids {
        stmt.execute(params![owner, cid])?;
    }
    Ok(())
}

/// Déplace chez `to_owner` l'entrée `from` et sa descendance (de `from_owner`), sous le nom `to`.
fn rehome(tx: &Transaction<'_>, from_owner: &str, from: &str, to_owner: &str, to: &str) -> Result<(), VfsError> {
    let (low, high) = below(from);
    let skip = i64::try_from(from.chars().count()).unwrap_or(0) + 1;
    tx.execute(
        "UPDATE ucloud_entries SET owner_hex = ?3, path = ?4 || substr(path, ?5), parent = ?4 || substr(parent, ?5) \
         WHERE owner_hex = ?1 AND path >= ?2 AND path < ?6",
        params![from_owner, low, to_owner, to, skip, high],
    )?;
    tx.execute(
        "UPDATE ucloud_entries SET owner_hex = ?3, path = ?4, parent = ?5 WHERE owner_hex = ?1 AND path = ?2",
        params![from_owner, from, to_owner, to, vfs::parent_of(to)],
    )?;
    Ok(())
}

/// Met `path` (et sa descendance) de `owner` à la corbeille. Rend l'élément créé.
pub fn trash_tx(tx: &Transaction<'_>, owner: &str, path: &str, now: i64) -> Result<Item, VfsError> {
    check_trashable(path).map_err(|_| VfsError::BadPath)?;
    let entry = vfs::get_entry(tx, owner, path)?.ok_or(VfsError::NotFound)?;
    let size = if entry.kind == EntryKind::File {
        entry.size
    } else {
        let (low, high) = below(path);
        let n: i64 = tx.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM ucloud_entries WHERE owner_hex = ?1 AND type = 'file' AND path >= ?2 AND path < ?3",
            params![owner, low, high],
            |r| r.get(0),
        )?;
        u64::try_from(n).unwrap_or(0)
    };
    let kind = if entry.kind == EntryKind::Dir { "dir" } else { "file" };
    tx.execute(
        "INSERT INTO ucloud_trash(owner_hex, path, type, size, mime, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![owner, path, kind, i64::try_from(size).unwrap_or(i64::MAX), entry.mime, now],
    )?;
    let id = tx.last_insert_rowid();
    let bin = owner_of(owner);
    let cids = cids_of(tx, owner, path)?;
    // Comme une suppression : les visages trouvés dans ces photos et leurs analyses en attente s'en vont (la restauration
    // relance l'analyse).
    vfs::drop_faces_below(tx, owner, path)?;
    copy_keys(tx, owner, &bin, &cids)?;
    rehome(tx, owner, path, &bin, &format!("/{id}{path}"))?;
    drop_unreferenced_keys(tx, owner, &cids)?;
    Ok(Item { id, path: path.to_owned(), kind: entry.kind, size, mime: entry.mime, at: now })
}

/// Élément `id` de la corbeille de `owner` (aucun s'il est à un autre).
pub fn get(conn: &Connection, owner: &str, id: i64) -> Result<Option<Item>, VfsError> {
    Ok(conn
        .query_row("SELECT id, path, type, size, mime, at FROM ucloud_trash WHERE id = ?1 AND owner_hex = ?2", params![id, owner], row_item)
        .optional()?)
}

fn row_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    let kind: String = r.get(2)?;
    Ok(Item {
        id: r.get(0)?,
        path: r.get(1)?,
        kind: if kind == "dir" { EntryKind::Dir } else { EntryKind::File },
        size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
        mime: r.get(4)?,
        at: r.get(5)?,
    })
}

/// Corbeille de `owner`, les plus récents d'abord.
pub fn list(conn: &Connection, owner: &str) -> Result<Vec<Item>, VfsError> {
    let mut stmt = conn.prepare("SELECT id, path, type, size, mime, at FROM ucloud_trash WHERE owner_hex = ?1 ORDER BY at DESC, id DESC")?;
    let rows = stmt.query_map([owner], row_item)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Nombre d'éléments dans la corbeille de `owner`.
pub fn count(conn: &Connection, owner: &str) -> Result<u64, VfsError> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM ucloud_trash WHERE owner_hex = ?1", [owner], |r| r.get(0))?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// Premier chemin libre chez `owner` pour `path` : lui-même, sinon « nom (2).ext », « nom (3).ext »…
fn free_path(tx: &Transaction<'_>, owner: &str, path: &str, kind: EntryKind) -> Result<String, VfsError> {
    if vfs::get_entry(tx, owner, path)?.is_none() {
        return Ok(path.to_owned());
    }
    let (parent, name) = (vfs::parent_of(path), vfs::name_of(path));
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if kind == EntryKind::File && !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for n in 2..10_000 {
        let candidate = format!("{stem} ({n}){ext}");
        let full = if parent == "/" { format!("/{candidate}") } else { format!("{parent}/{candidate}") };
        if candidate.len() > vfs::MAX_SEGMENT || full.len() > vfs::MAX_PATH {
            return Err(VfsError::Exists);
        }
        if vfs::get_entry(tx, owner, &full)?.is_none() {
            return Ok(full);
        }
    }
    Err(VfsError::Exists)
}

/// Remet l'élément `id` de `owner` à sa place (un nom libre à côté si elle est prise, son dossier parent recréé s'il a
/// disparu) et relance l'analyse des visages de ses photos. Rend le chemin réel.
pub fn restore_tx(tx: &Transaction<'_>, owner: &str, id: i64, now: i64) -> Result<String, VfsError> {
    let item = get(tx, owner, id)?.ok_or(VfsError::NotFound)?;
    let bin = owner_of(owner);
    let held = format!("/{id}{}", item.path);
    if vfs::get_entry(tx, &bin, &held)?.is_none() {
        return Err(VfsError::NotFound);
    }
    vfs::mkdir_p_tx(tx, owner, &vfs::parent_of(&item.path), now)?;
    let target = free_path(tx, owner, &item.path, item.kind)?;
    let cids = cids_of(tx, &bin, &held)?;
    copy_keys(tx, &bin, owner, &cids)?;
    rehome(tx, &bin, &held, owner, &target)?;
    drop_unreferenced_keys(tx, &bin, &cids)?;
    tx.execute("DELETE FROM ucloud_trash WHERE id = ?1", [id])?;
    // Les visages sont partis avec la mise à la corbeille : les photos restaurées (hors tiroir système) repassent par
    // FaceCloud, sans doublon dans la file (même charge utile que `astro_facecloud::queue::enqueue`).
    if !vfs::is_system(&target) {
        let (low, high) = below(&target);
        let scope = "owner_hex = ?1 AND type = 'file' AND mime LIKE 'image/%' AND (path = ?2 OR (path >= ?3 AND path < ?4))";
        tx.execute(&format!("UPDATE ucloud_entries SET faceid_status = NULL WHERE {scope}"), params![owner, target, low, high])?;
        tx.execute(
            &format!(
                "INSERT INTO tasks(kind, payload, status, created_at) SELECT 'facecloud', p, 'pending', ?5 FROM \
                 (SELECT json_object('owner', owner_hex, 'path', path) AS p FROM ucloud_entries WHERE {scope}) \
                 WHERE NOT EXISTS (SELECT 1 FROM tasks t WHERE t.kind = 'facecloud' AND t.payload = p AND t.status IN ('pending', 'running'))"
            ),
            params![owner, target, low, high, now],
        )?;
    }
    Ok(target)
}

/// Efface un élément de la corbeille (lignes, clés plus référencées, inscription). Rend `(octets, blobs)`.
fn drop_item(tx: &Transaction<'_>, owner: &str, item: &Item) -> Result<(u64, Vec<String>), VfsError> {
    let bin = owner_of(owner);
    let root = format!("/{}", item.id);
    let cids = cids_of(tx, &bin, &root)?;
    let (low, high) = below(&root);
    tx.execute("DELETE FROM ucloud_entries WHERE owner_hex = ?1 AND (path = ?2 OR (path >= ?3 AND path < ?4))", params![bin, root, low, high])?;
    drop_unreferenced_keys(tx, &bin, &cids)?;
    tx.execute("DELETE FROM ucloud_trash WHERE id = ?1", [item.id])?;
    Ok((item.size, cids))
}

/// Vide la corbeille de `owner` : les éléments `ids` (ceux d'un autre propriétaire sont ignorés), ou tout (`None`).
pub fn empty_tx(tx: &Transaction<'_>, owner: &str, ids: Option<&[i64]>) -> Result<Emptied, VfsError> {
    let items: Vec<Item> = match ids {
        None => list(tx, owner)?,
        Some(ids) => ids.iter().map(|id| get(tx, owner, *id)).filter_map(Result::transpose).collect::<Result<_, _>>()?,
    };
    let mut out = Emptied::default();
    for item in &items {
        let (size, cids) = drop_item(tx, owner, item)?;
        out.removed += 1;
        out.freed = out.freed.saturating_add(size);
        out.cids.extend(cids);
    }
    out.cids.sort();
    out.cids.dedup();
    Ok(out)
}

/// Purge de la nuit : efface, chez tous les membres, les éléments mis à la corbeille avant `before`.
pub fn purge_older_tx(tx: &Transaction<'_>, before: i64) -> Result<Emptied, VfsError> {
    let old: Vec<(String, Item)> = {
        let mut stmt = tx.prepare("SELECT owner_hex, id, path, type, size, mime, at FROM ucloud_trash WHERE at < ?1 ORDER BY id")?;
        let rows = stmt.query_map([before], |r| {
            let kind: String = r.get(3)?;
            Ok((
                r.get(0)?,
                Item { id: r.get(1)?, path: r.get(2)?, kind: if kind == "dir" { EntryKind::Dir } else { EntryKind::File }, size: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0), mime: r.get(5)?, at: r.get(6)? },
            ))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let mut out = Emptied::default();
    for (owner, item) in &old {
        let (size, cids) = drop_item(tx, owner, item)?;
        out.removed += 1;
        out.freed = out.freed.saturating_add(size);
        out.cids.extend(cids);
    }
    out.cids.sort();
    out.cids.dedup();
    Ok(out)
}

/// Purge de la nuit de 20h12 : vide les éléments de plus de [`RETENTION_DAYS`] jours chez tous les membres, puis rend au
/// magasin les blobs que plus rien ne référence. Rend le bilan (les blobs libérés sont dans `cids`).
pub async fn purge_expired<B: crate::BlobStore>(st: &crate::server::DavState<B>, now: i64) -> Result<Emptied, VfsError> {
    let before = now.saturating_sub(RETENTION_SECS);
    let out = vfs::vfs_tx(&st.db, move |tx| purge_older_tx(tx, before)).await?;
    crate::server::release_blobs(st, out.cids.clone()).await;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use astro_db::Db;

    use super::*;
    use crate::vfs::{Limits, NewFile, commit_file_tx, mkdir_p_tx, mkdir_tx, used_bytes, vfs_tx};

    const OWNER: &str = "aa";
    const LIMITS: Limits = Limits { max_file: 1000, quota_total: 1500 };

    struct Tmp(std::path::PathBuf, Db);

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn setup(tag: &str) -> Tmp {
        let dir = std::env::temp_dir().join(format!("astro-trash-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 1).unwrap();
        Tmp(dir, db)
    }

    fn file(cid: &str, size: u64, mime: &str) -> NewFile {
        NewFile { cid: cid.into(), size_cid: size + 30, size_plain: size, sha_plain: cid.repeat(64)[..64].to_owned(), mime: mime.into(), key_hex: "cd".repeat(32), now: 1_800_000_000 }
    }

    async fn tx<T: Send + 'static>(t: &Tmp, f: impl FnOnce(&Transaction<'_>) -> Result<T, VfsError> + Send + 'static) -> Result<T, VfsError> {
        vfs_tx(&t.1, f).await
    }

    async fn read<T: Send + 'static>(t: &Tmp, f: impl FnOnce(&Connection) -> Result<T, VfsError> + Send + 'static) -> T {
        t.1.readers().read(move |c| f(c).map_err(|_| astro_db::DbError::Aborted)).await.unwrap()
    }

    async fn keys(t: &Tmp, owner: &'static str) -> Vec<String> {
        read(t, move |c| {
            let mut s = c.prepare("SELECT cid FROM ucloud_keyring WHERE owner_hex = ?1 ORDER BY cid")?;
            Ok(s.query_map([owner], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?)
        })
        .await
    }

    /// `/Docs` (dossier), `/Docs/a.pdf` (40 o), `/Docs/Sous/b.jpg` (60 o, avec miniature), `/c.txt` (10 o).
    async fn tree(t: &Tmp) {
        tx(t, |x| mkdir_p_tx(x, OWNER, "/Docs/Sous", 5)).await.unwrap();
        tx(t, |x| commit_file_tx(x, OWNER, "/Docs/a.pdf", &file("c1", 40, "application/pdf"), LIMITS)).await.unwrap();
        tx(t, |x| commit_file_tx(x, OWNER, "/Docs/Sous/b.jpg", &file("c2", 60, "image/jpeg"), LIMITS)).await.unwrap();
        tx(t, |x| commit_file_tx(x, OWNER, "/c.txt", &file("c3", 10, "text/plain"), LIMITS)).await.unwrap();
        tx(t, |x| {
            x.execute("UPDATE ucloud_entries SET data = json_set(data, '$.thumb', json('{\"cid\":\"t2\",\"w\":1,\"h\":1}')) WHERE owner_hex = ?1 AND path = '/Docs/Sous/b.jpg'", [OWNER])?;
            x.execute("INSERT INTO ucloud_keyring(owner_hex, cid, key_hex, enc) VALUES (?1, 't2', ?2, 'uenc2')", params![OWNER, "ef".repeat(32)])?;
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_folder_goes_to_the_trash_and_comes_back_whole() {
        let t = setup("roundtrip");
        tree(&t).await;
        let item = tx(&t, |x| trash_tx(x, OWNER, "/Docs", 100)).await.unwrap();
        assert_eq!((item.path.as_str(), item.kind, item.size, item.expires()), ("/Docs", EntryKind::Dir, 100, 100 + RETENTION_SECS));
        // Plus rien chez le membre, sauf ce qui n'a pas bougé ; les clés ont suivi, les blobs restent référencés.
        assert!(read(&t, |c| vfs::get_entry(c, OWNER, "/Docs/a.pdf")).await.is_none());
        assert!(read(&t, |c| vfs::get_entry(c, OWNER, "/c.txt")).await.is_some());
        assert_eq!(keys(&t, OWNER).await, vec!["c3"]);
        assert_eq!(keys(&t, "corbeille:aa").await, vec!["c1", "c2", "t2"]);
        for cid in ["c1", "c2", "t2"] {
            assert!(read(&t, move |c| vfs::cid_in_use(c, cid)).await, "{cid} reste référencé");
        }
        let id = item.id;
        let held = format!("/{id}/Docs/Sous/b.jpg");
        let e = read(&t, move |c| vfs::get_entry(c, "corbeille:aa", &held)).await.unwrap();
        assert_eq!(e.cid.as_deref(), Some("c2"));
        let listed = read(&t, |c| list(c, OWNER)).await;
        assert_eq!(listed, vec![item.clone()]);
        assert_eq!(read(&t, |c| count(c, OWNER)).await, 1);
        assert!(read(&t, move |c| get(c, "bb", id)).await.is_none(), "un autre membre ne le voit pas");

        // Restauration : tout revient, enfants et parents cohérents, clés rendues, analyse des visages relancée.
        let back = tx(&t, move |x| restore_tx(x, OWNER, id, 200)).await.unwrap();
        assert_eq!(back, "/Docs");
        let kids = read(&t, |c| vfs::list_children(c, OWNER, "/Docs")).await;
        assert_eq!(kids.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), vec!["/Docs/Sous", "/Docs/a.pdf"]);
        assert!(read(&t, |c| vfs::get_entry(c, OWNER, "/Docs/Sous/b.jpg")).await.is_some());
        assert_eq!(keys(&t, OWNER).await, vec!["c1", "c2", "c3", "t2"]);
        assert!(keys(&t, "corbeille:aa").await.is_empty());
        assert_eq!(read(&t, |c| count(c, OWNER)).await, 0);
        let queued: Vec<String> = read(&t, |c| {
            let mut s = c.prepare("SELECT payload FROM tasks WHERE kind = 'facecloud' AND status = 'pending'")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?)
        })
        .await;
        assert_eq!(queued, vec![serde_json::json!({ "owner": OWNER, "path": "/Docs/Sous/b.jpg" }).to_string()], "même charge utile que la file FaceCloud");
        // Restaurer encore : l'élément n'existe plus.
        assert!(matches!(tx(&t, move |x| restore_tx(x, OWNER, id, 300)).await, Err(VfsError::NotFound)));
    }

    #[tokio::test]
    async fn a_taken_place_gets_a_new_name_and_a_missing_parent_is_rebuilt() {
        let t = setup("conflict");
        tree(&t).await;
        let a = tx(&t, |x| trash_tx(x, OWNER, "/Docs/a.pdf", 100)).await.unwrap();
        tx(&t, |x| commit_file_tx(x, OWNER, "/Docs/a.pdf", &file("c9", 5, "application/pdf"), LIMITS)).await.unwrap();
        let back = tx(&t, move |x| restore_tx(x, OWNER, a.id, 200)).await.unwrap();
        assert_eq!(back, "/Docs/a (2).pdf");
        let again = tx(&t, |x| trash_tx(x, OWNER, "/Docs/a (2).pdf", 210)).await.unwrap();
        let other = tx(&t, |x| trash_tx(x, OWNER, "/Docs/a.pdf", 220)).await.unwrap();
        // Les deux reviennent, le second prend la place libre, puis le premier un nom à côté.
        assert_eq!(tx(&t, move |x| restore_tx(x, OWNER, other.id, 230)).await.unwrap(), "/Docs/a.pdf");
        assert_eq!(tx(&t, move |x| restore_tx(x, OWNER, again.id, 240)).await.unwrap(), "/Docs/a (2).pdf");

        // Le dossier parent a disparu entre-temps : il est recréé.
        let b = tx(&t, |x| trash_tx(x, OWNER, "/Docs/Sous/b.jpg", 300)).await.unwrap();
        tx(&t, |x| vfs::delete_tree_tx(x, OWNER, "/Docs")).await.unwrap();
        assert_eq!(tx(&t, move |x| restore_tx(x, OWNER, b.id, 310)).await.unwrap(), "/Docs/Sous/b.jpg");
        assert_eq!(read(&t, |c| vfs::get_entry(c, OWNER, "/Docs/Sous")).await.unwrap().kind, EntryKind::Dir);

        // Un dossier de même nom : « Docs (2) ».
        let d = tx(&t, |x| trash_tx(x, OWNER, "/Docs", 400)).await.unwrap();
        tx(&t, |x| mkdir_tx(x, OWNER, "/Docs", 5)).await.unwrap();
        assert_eq!(tx(&t, move |x| restore_tx(x, OWNER, d.id, 410)).await.unwrap(), "/Docs (2)");
        assert!(read(&t, |c| vfs::get_entry(c, OWNER, "/Docs (2)/Sous/b.jpg")).await.is_some());
    }

    #[tokio::test]
    async fn reserved_and_hidden_places_are_refused() {
        let t = setup("refused");
        tx(&t, |x| mkdir_p_tx(x, OWNER, "/_/Coffre", 5)).await.unwrap();
        tx(&t, |x| mkdir_p_tx(x, OWNER, "/Partages/De_léa", 5)).await.unwrap();
        tx(&t, |x| mkdir_p_tx(x, OWNER, "/Photos/.cache", 5)).await.unwrap();
        for p in ["/", "/_", "/_/Coffre", "/Partages", "/partages/De_léa", "/Sauvegardes", "/Photos/.cache", "/.x"] {
            assert!(check_trashable(p).is_err(), "{p}");
            let q = p.to_owned();
            assert!(matches!(tx(&t, move |x| trash_tx(x, OWNER, &q, 1)).await, Err(VfsError::BadPath)), "{p}");
        }
        assert!(check_trashable("/Photos").is_ok());
        assert!(matches!(tx(&t, |x| trash_tx(x, OWNER, "/Absent", 1)).await, Err(VfsError::NotFound)));
        assert_eq!(read(&t, |c| count(c, OWNER)).await, 0, "aucun élément laissé par un refus");
    }

    #[tokio::test]
    async fn the_quota_counts_the_trash() {
        let t = setup("quota");
        tree(&t).await;
        assert_eq!(read(&t, |c| used_bytes(c, OWNER)).await, 110);
        tx(&t, |x| trash_tx(x, OWNER, "/Docs", 100)).await.unwrap();
        assert_eq!(read(&t, |c| used_bytes(c, OWNER)).await, 110, "la corbeille occupe toujours la place");
        // Le quota (1500) refuse un fichier qui ne tiendrait qu'en oubliant la corbeille.
        let big = NewFile { size_plain: 1000, ..file("c8", 1000, "text/plain") };
        let limits = Limits { max_file: 2000, quota_total: 1050 };
        assert!(matches!(tx(&t, move |x| commit_file_tx(x, OWNER, "/big.txt", &big, limits)).await, Err(VfsError::QuotaExceeded)));
        tx(&t, |x| empty_tx(x, OWNER, None)).await.unwrap();
        assert_eq!(read(&t, |c| used_bytes(c, OWNER)).await, 10);
    }

    #[tokio::test]
    async fn emptying_gives_back_the_blobs_and_spares_the_others() {
        let t = setup("empty");
        tree(&t).await;
        // Une copie de b.jpg reste chez le membre : son blob ne doit pas être rendu comme libre.
        tx(&t, |x| vfs::copy_tx(x, OWNER, "/Docs/Sous/b.jpg", "/b-copie.jpg", vfs::CopyOpts { overwrite: false, recursive: false, now: 1, quota_total: 10_000 })).await.unwrap();
        let docs = tx(&t, |x| trash_tx(x, OWNER, "/Docs", 100)).await.unwrap();
        let c = tx(&t, |x| trash_tx(x, OWNER, "/c.txt", 100)).await.unwrap();
        // Un id qui n'est pas au membre est ignoré.
        let none = tx(&t, move |x| empty_tx(x, "bb", Some(&[docs.id, c.id]))).await.unwrap();
        assert_eq!(none, Emptied::default());
        let out = tx(&t, move |x| empty_tx(x, OWNER, Some(&[docs.id]))).await.unwrap();
        assert_eq!((out.removed, out.freed), (1, 100));
        assert_eq!(out.cids, vec!["c1", "c2", "t2"]);
        assert!(!read(&t, |c| vfs::cid_in_use(c, "c1")).await, "c1 n'est plus référencé : l'appelant le libère");
        assert!(read(&t, |c| vfs::cid_in_use(c, "c2")).await, "c2 vit encore dans la copie");
        assert_eq!(keys(&t, "corbeille:aa").await, vec!["c3"]);
        assert_eq!(keys(&t, OWNER).await, vec!["c2", "t2"]);
        assert_eq!(read(&t, |c| list(c, OWNER)).await.iter().map(|i| i.id).collect::<Vec<_>>(), vec![c.id]);
    }

    #[tokio::test]
    async fn the_night_purges_by_age_for_every_member() {
        let t = setup("age");
        tree(&t).await;
        tx(&t, |x| commit_file_tx(x, "bb", "/x.txt", &file("c7", 7, "text/plain"), LIMITS)).await.unwrap();
        let old = tx(&t, |x| trash_tx(x, OWNER, "/Docs", 1_000)).await.unwrap();
        let young = tx(&t, |x| trash_tx(x, OWNER, "/c.txt", 1_000 + RETENTION_SECS)).await.unwrap();
        let theirs = tx(&t, |x| trash_tx(x, "bb", "/x.txt", 500)).await.unwrap();
        let out = tx(&t, |x| purge_older_tx(x, 1_000 + RETENTION_SECS)).await.unwrap();
        assert_eq!((out.removed, out.freed), (2, 107));
        assert_eq!(out.cids, vec!["c1", "c2", "c7", "t2"]);
        assert_eq!(read(&t, |c| list(c, OWNER)).await, vec![young]);
        assert!(read(&t, move |c| get(c, "bb", theirs.id)).await.is_none());
        assert!(read(&t, move |c| get(c, OWNER, old.id)).await.is_none());
    }
}
