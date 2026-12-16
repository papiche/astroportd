//! Un portefeuille Ẑen dérivé que seule la liste rétablie du membre connaît encore. Fichier de test à part : les guichets
//! sont propres au processus (voir `derived_wallet.rs`).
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

/// Cas du laboratoire `perte_totale` : l'ancienne station a brûlé et **aucune** station sœur ne connaît plus le compte Ẑen.
/// Seule la liste des portefeuilles, rétablie avec le MULTIPASS, sait qu'il existait : la réouverture n'est pas une naissance.
/// Une clé que la liste ne connaît pas (ou une liste vide) reste une naissance ordinaire.
#[tokio::test(flavor = "multi_thread")]
async fn a_wallet_known_by_the_restored_list_reopens_without_a_birth_even_when_no_sister_remembers_it() {
    let root = std::env::temp_dir().join(format!("astroportd-derived-known-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let zen = "cd".repeat(32);
    let (odb, oreg) = plane(&root, "origin", astroportd::init::ORIGIN_UPLANETNAME.to_owned());
    let (zdb, zreg) = plane(&root, "zen", zen.clone());
    open_guichet("origin", Arc::new(Guichet::new(oreg.clone(), odb.clone())));
    open_guichet("zen", Arc::new(Guichet::new(zreg.clone(), zdb.clone())));
    let count = |sql: &'static str, h: String| {
        let db = zdb.clone();
        async move { db.readers().read(move |c| Ok(c.query_row(sql, [h], |r| r.get::<_, i64>(0))?)).await.unwrap() }
    };

    let lea = oreg.register_for_captain("lea@exemple.org", "fr").await.unwrap();
    let mine = hex_for(&lea.account.salt, &lea.account.pepper, &zen);
    let back = zreg.reopen_for_captain("lea@exemple.org", "fr", std::slice::from_ref(&mine)).await.unwrap();
    assert_eq!(back.account.hex, mine);
    assert_eq!(count("SELECT COUNT(*) FROM nostr_events WHERE pubkey = ?1", mine.clone()).await, 0, "aucun événement de naissance");
    assert_eq!(count("SELECT COUNT(*) FROM kv WHERE scope = 'member_born' AND key = ?1", mine.clone()).await, 0, "pas de seconde primale");
    // Sans DID à projeter, la ligne d'identité est remplie depuis le compte : l'offre peut rendre son adresse Ğ1.
    assert_eq!(count("SELECT COUNT(*) FROM identities WHERE hex = ?1 AND hosted = 1 AND email = 'lea@exemple.org' AND g1pub_nostr IS NOT NULL AND npub IS NOT NULL", mine.clone()).await, 1);

    let paul = oreg.register_for_captain("paul@exemple.org", "fr").await.unwrap();
    let his = hex_for(&paul.account.salt, &paul.account.pepper, &zen);
    zreg.reopen_for_captain("paul@exemple.org", "fr", &["ee".repeat(32)]).await.unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM kv WHERE scope = 'member_born' AND key = ?1", his).await, 1, "clé inconnue de la liste : vraie naissance");
    let _ = std::fs::remove_dir_all(&root);
}
