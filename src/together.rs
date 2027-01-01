//! **Ensemble** : le dossier commun de deux proches, ouvert au moment de se rencontrer (`#/ensemble`).
//!
//! - Chacun a son dossier `/Ensemble/<nom de l'autre>` (créé par [`open`], noté en `kv` portée
//!   [`astro_dav::adopt::TOGETHER_SCOPE`], clé `<titulaire>:<proche>`).
//! - Ce que le titulaire **dépose** dans ce dossier (interface, WebDAV, téléphone synchronisé) part chez le proche
//!   ([`upload_hook`] → [`crate::sharing::Sharing::send`]) ; ce que le proche envoie **arrive** dans ce même dossier
//!   ([`astro_dav::adopt::adopt_shared_file_into`]). Ce qui arrive ne repart pas : la réception n'appelle pas le crochet.
//! - Une photo envoyée ainsi est notée dans `face_shares` (comme un envoi de FaceCloud, `local` ou `nip17`) : FaceCloud, qui envoie de lui-même les photos où
//!   l'ami est reconnu, ne l'envoie pas une seconde fois.
//! - Seuls les proches **réciproques** ont un dossier commun ; la porte « Me envoyer des fichiers » du proche s'applique comme
//!   pour tout envoi.

use std::sync::{Arc, OnceLock};

use astro_core::{ActivityBus, Audience};
use astro_dav::adopt::{TOGETHER_SCOPE, safe_file_name};
use astro_dav::vfs::{self, vfs_tx};
use astro_db::Db;
use rusqlite::{OptionalExtension, params};

/// Racine des dossiers communs.
pub const ROOT: &str = "/Ensemble";
/// Portée `kv` inverse : `<titulaire>:<dossier>` → proche (le crochet de dépôt la lit à chaque fichier).
const DIR_SCOPE: &str = "together_dir";

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Dossier commun de `owner` avec `friend`, s'il existe.
pub async fn dir_of(db: &Db, owner: &str, friend: &str) -> Option<String> {
    let key = format!("{owner}:{friend}");
    db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", params![TOGETHER_SCOPE, key], |r| r.get(0)).optional()?)).await.ok().flatten()
}

/// Ouvre (ou retrouve) le dossier commun de `owner` avec `friend`, nommé d'après `label` : `/Ensemble/<label>`, suffixé si
/// un autre proche porte déjà ce nom. Le dossier est (re)créé s'il a été supprimé. Rend son chemin.
pub async fn open(db: &Db, owner: &str, friend: &str, label: &str) -> Result<String, String> {
    let (o, f) = (owner.to_owned(), friend.to_owned());
    let base = safe_file_name(label);
    vfs_tx(db, move |tx| {
        let key = format!("{o}:{f}");
        let known: Option<String> = tx.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", params![TOGETHER_SCOPE, key], |r| r.get(0)).optional()?;
        let dir = match known {
            Some(d) => d,
            None => {
                // Un nom par proche : « Léa », puis « Léa 2 » si une autre Léa a déjà le sien.
                let mut dir = format!("{ROOT}/{base}");
                for n in 2..100 {
                    let taken: Option<String> = tx.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", params![DIR_SCOPE, format!("{o}:{dir}")], |r| r.get(0)).optional()?;
                    if taken.is_none() {
                        break;
                    }
                    dir = format!("{ROOT}/{base} {n}");
                }
                tx.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", params![TOGETHER_SCOPE, key, dir, now()])?;
                tx.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", params![DIR_SCOPE, format!("{o}:{dir}"), f, now()])?;
                dir
            }
        };
        vfs::mkdir_p_tx(tx, &o, &dir, now())?;
        Ok(dir)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Le proche à qui va un fichier déposé en `path` par `owner` (son dossier est un dossier commun), sinon `None`.
pub async fn friend_of_upload(db: &Db, owner: &str, path: &str) -> Option<String> {
    let key = format!("{owner}:{}", vfs::parent_of(path));
    db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", params![DIR_SCOPE, key], |r| r.get(0)).optional()?)).await.ok().flatten()
}

/// Envoi branché après coup (le partage a besoin de l'état WebDAV, qui a besoin du crochet de dépôt).
pub type SharingCell = Arc<OnceLock<crate::ui_backend::SendFn>>;

/// Crochet de dépôt : un fichier déposé dans un dossier commun part chez le proche ; le reste est confié à `next`.
pub fn upload_hook(db: Arc<Db>, cell: SharingCell, activity: ActivityBus, next: Option<astro_dav::server::UploadHook>) -> astro_dav::server::UploadHook {
    Arc::new(move |owner: &str, path: &str, mime: &str| {
        if let Some(next) = &next {
            next(owner, path, mime);
        }
        if !path.starts_with(ROOT) || !path[ROOT.len()..].starts_with('/') {
            return;
        }
        let (db, cell, activity, owner, path) = (db.clone(), cell.clone(), activity.clone(), owner.to_owned(), path.to_owned());
        tokio::spawn(async move {
            let Some(friend) = friend_of_upload(&db, &owner, &path).await else { return };
            let name = vfs::name_of(&path).to_owned();
            let say = |why: String| {
                activity.publish_to(Audience::Owner(owner.clone()), "alert", "ensemble", format!("« {name} » n'est pas parti dans votre dossier commun : {why}"), None);
            };
            let Some(send) = cell.get().cloned() else {
                say("la station démarre, redéposez-le dans un instant".into());
                return;
            };
            // Déjà parti par ce dossier : FaceCloud ne le renverra pas.
            let (o, p, f) = (owner.clone(), path.clone(), friend.clone());
            if let Err(e) = db
                .writer()
                .execute(
                    "INSERT OR IGNORE INTO face_shares(owner_hex, cid, recipient_hex, via, at) SELECT owner_hex, cid, ?3, CASE WHEN EXISTS (SELECT 1 FROM identities WHERE hex = ?3 AND hosted = 1) THEN 'local' ELSE 'nip17' END, ?4 FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2 AND cid IS NOT NULL",
                    vec![o.into(), p.into(), f.into(), now().into()],
                )
                .await
            {
                say(e.to_string());
                return;
            }
            match send(owner.clone(), vec![path.clone()], vec![friend.clone()]).await {
                Ok(r) => {
                    if let Some(err) = r["results"].as_array().and_then(|a| a.iter().find_map(|x| x["error"].as_str())) {
                        say(err.to_owned());
                    }
                }
                Err(e) => {
                    say(e);
                }
            }
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const A: &str = "aa";
    const B: &str = "bb";
    const C: &str = "cc";

    fn db(tag: &str) -> (Arc<Db>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("astroportd-together-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (Arc::new(Db::open(&dir.join("u.db"), 2).unwrap()), dir)
    }

    async fn is_dir(db: &Db, owner: &str, path: &str) -> bool {
        let (o, p) = (owner.to_owned(), path.to_owned());
        db.readers().read(move |c| Ok(vfs::get_entry(c, &o, &p).ok().flatten().is_some_and(|e| e.kind == vfs::EntryKind::Dir))).await.unwrap()
    }

    #[tokio::test]
    async fn one_shared_folder_per_friend_named_after_them_and_recreated_if_deleted() {
        let (db, dir) = db("open");
        let d = open(&db, A, B, "Léa").await.unwrap();
        assert_eq!(d, "/Ensemble/Léa");
        assert!(is_dir(&db, A, &d).await);
        assert_eq!(open(&db, A, B, "Léa Martin").await.unwrap(), d, "le même proche garde son dossier");
        assert_eq!(open(&db, A, C, "Léa").await.unwrap(), "/Ensemble/Léa 2", "une autre Léa a le sien");
        assert_eq!(dir_of(&db, A, B).await.as_deref(), Some("/Ensemble/Léa"));
        assert_eq!(dir_of(&db, B, A).await, None, "chacun ouvre le sien");
        assert_eq!(friend_of_upload(&db, A, "/Ensemble/Léa/photo.jpg").await.as_deref(), Some(B));
        assert_eq!(friend_of_upload(&db, A, "/Ensemble/Léa/sous/photo.jpg").await, None, "seulement le dossier lui-même");
        assert_eq!(friend_of_upload(&db, B, "/Ensemble/Léa/photo.jpg").await, None, "le dossier d'un autre titulaire");
        // Supprimé à la main : rouvrir le recrée au même endroit.
        db.writer().execute("DELETE FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2", vec![A.to_owned().into(), d.clone().into()]).await.unwrap();
        assert_eq!(open(&db, A, B, "Léa").await.unwrap(), d);
        assert!(is_dir(&db, A, &d).await);
        // Un nom hostile reste un seul segment, dans /Ensemble.
        let evil = open(&db, A, "dd", "../../_/Coffre").await.unwrap();
        assert!(evil.starts_with("/Ensemble/") && !evil["/Ensemble/".len()..].contains('/'), "{evil}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn what_a_friend_sends_lands_in_the_shared_folder_once_it_exists() {
        let (db, dir) = db("adopt");
        let file = |cid: &str| astro_dav::adopt::SharedFile { cid: cid.into(), key_hex: "00".repeat(32), mime: "image/jpeg".into(), size: 3, sha_plain: "11".repeat(32), name: "photo.jpg".into() };
        // Sans dossier commun : la boîte habituelle.
        let p = astro_dav::adopt::adopt_shared_file(&db, B, A, "alice", &file("cid1"), "friend-share").await.unwrap();
        assert_eq!(p, "/Partages/De_alice/photo.jpg");
        // Bob ouvre son dossier avec Alice : ce qu'elle envoie y arrive.
        let d = open(&db, B, A, "Alice").await.unwrap();
        let p = astro_dav::adopt::adopt_shared_file(&db, B, A, "alice", &file("cid2"), "friend-share").await.unwrap();
        assert_eq!(p, format!("{d}/photo.jpg"));
        // Une copie de médiathèque va sous /Media, à la même place que chez l'ami, même avec un dossier commun.
        let p = astro_dav::adopt::adopt_shared_file_into(&db, B, A, "alice", &file("cid3"), "friend-share", Some("/Vidéos/Films")).await.unwrap();
        assert!(p.starts_with("/Media/Films/"), "{p}");
        // Un film ou un morceau reçu par un partage ordinaire va aussi sous /Media, même avec un dossier commun ; une photo non.
        let media = |cid: &str, name: &str, mime: &str| astro_dav::adopt::SharedFile { cid: cid.into(), key_hex: "00".repeat(32), mime: mime.into(), size: 3, sha_plain: format!("{cid:0>64}"), name: name.into() };
        let p = astro_dav::adopt::adopt_shared_file(&db, B, A, "alice", &media("cid4", "film.mp4", "video/mp4"), "friend-share").await.unwrap();
        assert_eq!(p, "/Media/Videos/film.mp4");
        let p = astro_dav::adopt::adopt_shared_file(&db, B, A, "alice", &media("cid5", "a.mp3", "audio/mpeg"), "friend-share").await.unwrap();
        assert_eq!(p, "/Media/Music/a.mp3");
        // Migration : une ancienne copie rangée dans /Vidéos/Films passe sous /Media/Films, une seule fois.
        db.writer().execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, origin, data) VALUES (?1, '/Vidéos/Films/vieux.mp4', '/Vidéos/Films', 'file', 'cid6', 'video/mp4', 3, 1, 'friend-share', '{}')", vec![B.to_owned().into()]).await.unwrap();
        db.writer().execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, origin, data) VALUES (?1, '/Vidéos/Films/perso.mp4', '/Vidéos/Films', 'file', 'cid7', 'video/mp4', 3, 1, NULL, '{}')", vec![B.to_owned().into()]).await.unwrap();
        assert_eq!(astro_dav::adopt::migrate_media_copies(&db).await.unwrap(), vec![B.to_owned()]);
        assert!(astro_dav::adopt::migrate_media_copies(&db).await.unwrap().is_empty(), "rejouable");
        let paths: Vec<String> = db.readers().read(|c| Ok(c.prepare("SELECT path FROM ucloud_entries WHERE cid IN ('cid6','cid7') ORDER BY path")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)).await.unwrap();
        assert_eq!(paths, vec!["/Media/Films/vieux.mp4".to_owned(), "/Vidéos/Films/perso.mp4".to_owned()], "seule la copie d'ami bouge");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_file_dropped_in_the_shared_folder_goes_to_the_friend_and_facecloud_will_not_resend_it() {
        let (db, dir) = db("hook");
        let d = open(&db, A, B, "Bob").await.unwrap();
        let path = format!("{d}/photo.jpg");
        db.writer()
            .execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, data) VALUES (?1, ?2, ?3, 'file', 'cidx', 'image/jpeg', 3, 1, '{}')", vec![A.to_owned().into(), path.clone().into(), d.clone().into()])
            .await
            .unwrap();
        type Sent = Arc<Mutex<Vec<(String, Vec<String>, Vec<String>)>>>;
        let sent: Sent = Arc::default();
        let log = sent.clone();
        let cell: SharingCell = Arc::default();
        let _ = cell.set(Arc::new(move |o: String, p: Vec<String>, f: Vec<String>| {
            log.lock().unwrap().push((o, p, f));
            Box::pin(async { Ok(serde_json::json!({ "results": [] })) })
        }));
        let next_calls: Arc<Mutex<u32>> = Arc::default();
        let n = next_calls.clone();
        let hook = upload_hook(db.clone(), cell, ActivityBus::new(), Some(Arc::new(move |_: &str, _: &str, _: &str| *n.lock().unwrap() += 1)));
        hook(A, &path, "image/jpeg");
        hook(A, "/Photos/ailleurs.jpg", "image/jpeg");
        hook(A, "/EnsembleX/photo.jpg", "image/jpeg");
        for _ in 0..50 {
            if !sent.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(*sent.lock().unwrap(), vec![(A.to_owned(), vec![path.clone()], vec![B.to_owned()])], "un seul envoi, au bon proche");
        assert_eq!(*next_calls.lock().unwrap(), 3, "le reste de la chaîne voit chaque dépôt");
        let via: String = db.readers().read(|c| Ok(c.query_row("SELECT via FROM face_shares WHERE owner_hex = 'aa' AND cid = 'cidx' AND recipient_hex = 'bb'", [], |r| r.get(0))?)).await.unwrap();
        assert_eq!(via, "nip17", "Bob n'est pas hébergé ici : envoi par le maillage");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
