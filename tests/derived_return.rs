//! Un compte Ẑen dérivé qui revient sur une station sœur après la destruction de la sienne. Fichier de test à part : les
//! guichets sont propres au processus (voir `derived_wallet.rs`).
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use astro_core::formula::{FormulaInput, KeyFormula};
use astro_db::Db;
use astroportd::hosting_payer::{Guichet, open_guichet};
use astroportd::register::{Limits, Registrar};

fn plane(root: &std::path::Path, name: &str, uplanet: String) -> (Arc<Db>, Arc<Registrar>) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("uplanet.db"), 2).unwrap());
    let reg = Arc::new(Registrar::new(db.clone(), dir.join("nostr"), uplanet, Arc::new(|hex| format!("jeton-{}", &hex[..8])), Limits::default()));
    (db, reg)
}

fn hex_for(salt: &str, pepper: &str, uplanet: &str) -> String {
    let cred = KeyFormula::Isolated.credentials(&FormulaInput { salt, pepper, uplanet_name: uplanet, coop_suffix: None }).unwrap();
    cred.seed().unwrap().nostr_keys().unwrap().pubkey_hex()
}

/// Sa station est détruite ; son MULTIPASS ORIGIN est rétabli ailleurs. Sur la nouvelle station, l'UPlanet Ẑen connaît encore
/// `lea@…` comme tenue par son ancienne station : c'est **le même compte** (mêmes clés) qui revient, pas un doublon. Il revient
/// sans naissance (ni profil par défaut publié par-dessus le sien, ni seconde transaction primale). Une AUTRE clé qui tient la
/// même adresse, elle, bloque toujours.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_restore_the_zen_account_comes_back_on_a_sister_station_instead_of_colliding_with_itself() {
    let root = std::env::temp_dir().join(format!("astroportd-derived-return-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let zen = "ab".repeat(32);
    let (odb, oreg) = plane(&root, "origin", astroportd::init::ORIGIN_UPLANETNAME.to_owned());
    let (zdb, zreg) = plane(&root, "zen", zen.clone());
    open_guichet("origin", Arc::new(Guichet::new(oreg.clone(), odb.clone())));
    open_guichet("zen", Arc::new(Guichet::new(zreg.clone(), zdb.clone())));
    let lea = oreg.register_for_captain("lea@exemple.org", "fr").await.unwrap();
    let mine = hex_for(&lea.account.salt, &lea.account.pepper, &zen);

    // Le crawl de l'UPlanet a rapporté son ancien compte Ẑen, tenu par la station détruite.
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'lea@exemple.org', 0)", vec![mine.clone().into()]).await.unwrap();
    let back = zreg.register_for_captain("lea@exemple.org", "fr").await.unwrap();
    assert!(back.derived && back.account.hex == mine && back.account.email == "lea@exemple.org", "le même portefeuille, à la même adresse");
    let count = |sql: &'static str, h: String| {
        let db = zdb.clone();
        async move { db.readers().read(move |c| Ok(c.query_row(sql, [h], |r| r.get::<_, i64>(0))?)).await.unwrap() }
    };
    assert_eq!(count("SELECT COUNT(*) FROM identities WHERE hex = ?1 AND hosted = 1", mine.clone()).await, 1);
    assert_eq!(count("SELECT COUNT(*) FROM nostr_events WHERE pubkey = ?1", mine.clone()).await, 0, "aucun événement de naissance");
    assert_eq!(count("SELECT COUNT(*) FROM kv WHERE scope = 'member_born' AND key = ?1", mine.clone()).await, 0, "pas de seconde transaction primale");

    // Une autre personne tient `paul@…` ailleurs : Paul, qui a son ORIGIN ici, ne la lui prend pas.
    oreg.register_for_captain("paul@exemple.org", "fr").await.unwrap();
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'paul@exemple.org', 0)", vec!["ee".repeat(32).into()]).await.unwrap();
    assert!(matches!(zreg.register_for_captain("paul@exemple.org", "fr").await, Err(astroportd::register::RegisterError::EmailElsewhere { .. })));
    let _ = std::fs::remove_dir_all(&root);
}
