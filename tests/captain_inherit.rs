//! Un seul Capitaine pour toutes les UPlanet d'une station : une UPlanet Ẑen sans Capitaine le reçoit d'ORIGIN (même email,
//! même langue, PASS partagé par un lien : le changer sur ORIGIN le change partout). Fichier de test à part : les guichets
//! sont propres au processus.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use astro_db::Db;
use astroportd::hosting_payer::{Guichet, Inherit, inherit_captain, open_guichet};
use astroportd::register::{Limits, Registrar};

fn plane(root: &std::path::Path, name: &str, uplanet: String) -> (Arc<Db>, Arc<Registrar>) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("uplanet.db"), 2).unwrap());
    let reg = Arc::new(Registrar::new(db.clone(), dir.join("nostr"), uplanet, Arc::new(|hex| format!("jeton-{}", &hex[..8])), Limits::default()));
    (db, reg)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zen_uplanet_without_captain_inherits_the_origin_captain_with_the_same_pass() {
    let root = std::env::temp_dir().join(format!("astroportd-captain-inherit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (odb, oreg) = plane(&root, "origin", astroportd::init::ORIGIN_UPLANETNAME.to_owned());
    let (adb, areg) = plane(&root, "astro", "cd".repeat(32));

    // ORIGIN ne tourne pas encore dans ce processus : on attend.
    assert_eq!(inherit_captain(&adb, &areg).await.unwrap(), Inherit::Wait);
    open_guichet("origin", Arc::new(Guichet::new(oreg.clone(), odb.clone())));
    open_guichet("astro", Arc::new(Guichet::new(areg.clone(), adb.clone())));
    // ORIGIN sans Capitaine : on attend encore.
    assert_eq!(inherit_captain(&adb, &areg).await.unwrap(), Inherit::Wait);

    let cap = oreg.register_captain(None, "capitaine@exemple.org", "es").await.unwrap();
    let origin_pass = cap.account.dir.join(".pass");
    // ORIGIN n'hérite jamais de personne.
    assert_eq!(inherit_captain(&odb, &oreg).await.unwrap(), Inherit::Settled);

    // L'UPlanet Â prend le Capitaine d'ORIGIN : même email, même langue, PASS partagé.
    assert_eq!(inherit_captain(&adb, &areg).await.unwrap(), Inherit::Taken { email: "capitaine@exemple.org".into(), same_pass: true });
    let mine = areg.nostr_root().join("capitaine@exemple.org");
    assert_eq!(std::fs::read_to_string(mine.join("LANG")).unwrap().trim(), "es");
    let role: String = adb.readers().read(|c| Ok(c.query_row("SELECT role FROM identities WHERE hosted = 1 AND email = 'capitaine@exemple.org'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(role, "captain");
    assert!(std::fs::symlink_metadata(mine.join(".pass")).unwrap().file_type().is_symlink(), "un lien, pas une copie");
    assert_eq!(std::fs::read_to_string(mine.join(".pass")).unwrap(), std::fs::read_to_string(&origin_pass).unwrap());
    // Changer le PASS sur ORIGIN le change dans l'UPlanet Â.
    std::fs::write(&origin_pass, "654321\n").unwrap();
    assert_eq!(std::fs::read_to_string(mine.join(".pass")).unwrap().trim(), "654321");
    // Une fois fait, plus rien.
    assert_eq!(inherit_captain(&adb, &areg).await.unwrap(), Inherit::Settled);

    // Une autre UPlanet où l'adresse du Capitaine est déjà tenue par une autre station : sa variante `+…` est prise.
    let (zdb, zreg) = plane(&root, "zen2", "ef".repeat(32));
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'capitaine@exemple.org', 0)", vec![rusqlite::types::Value::Text("aa".repeat(32))]).await.unwrap();
    open_guichet("zen2", Arc::new(Guichet::new(zreg.clone(), zdb.clone())));
    let Inherit::Taken { email, same_pass } = inherit_captain(&zdb, &zreg).await.unwrap() else { panic!("le Capitaine aurait dû prendre la barre") };
    assert!(email.starts_with("capitaine+") && email.ends_with("@exemple.org") && same_pass, "{email}");
    let _ = std::fs::remove_dir_all(&root);
}
