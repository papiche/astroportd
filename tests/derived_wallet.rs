//! Une seule clé de secours : le compte d'une personne dans une UPlanet Ẑen de sa station est **dérivé** de son MULTIPASS
//! ORIGIN (mêmes SALT et PEPPER, formule isolée sur cette UPlanet). Ni nouveau PASS ni nouvelle clé de secours ; la carte
//! ORIGIN retrouve aussi ses portefeuilles Ẑen, sur n'importe quelle station. Fichier de test à part : les guichets sont propres
//! au processus.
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

/// Clé Nostr publique que donnent `(salt, pepper)` dans l'UPlanet `uplanet` (formule isolée).
fn hex_for(salt: &str, pepper: &str, uplanet: &str) -> String {
    let cred = KeyFormula::Isolated.credentials(&FormulaInput { salt, pepper, uplanet_name: uplanet, coop_suffix: None }).unwrap();
    cred.seed().unwrap().nostr_keys().unwrap().pubkey_hex()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zen_account_is_derived_from_the_origin_multipass_one_recovery_key_for_all() {
    let root = std::env::temp_dir().join(format!("astroportd-derived-wallet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let astro = "cd".repeat(32);
    let (odb, oreg) = plane(&root, "origin", astroportd::init::ORIGIN_UPLANETNAME.to_owned());
    let (adb, areg) = plane(&root, "astro", astro.clone());

    // Sans ORIGIN dans le processus : un compte Ẑen ordinaire (hasard, sa propre clé de secours).
    let alone = areg.register_for_captain("seul@exemple.org", "fr").await.unwrap();
    assert!(!alone.derived && alone.card.starts_with("astro-share:"));

    open_guichet("origin", Arc::new(Guichet::new(oreg.clone(), odb.clone())));
    open_guichet("astro", Arc::new(Guichet::new(areg.clone(), adb.clone())));
    let lea = oreg.register_for_captain("lea@exemple.org", "fr").await.unwrap();
    assert!(!lea.derived, "ORIGIN ne dérive de personne");
    let (salt, pepper) = (lea.account.salt.to_string(), lea.account.pepper.to_string());

    // Son compte Â : dérivé, même PASS (un lien), aucune clé de secours à remettre.
    let zen = areg.register_for_captain("lea@exemple.org", "fr").await.unwrap();
    assert!(zen.derived && zen.card.is_empty(), "rien de neuf à remettre");
    assert_eq!(zen.account.hex, hex_for(&salt, &pepper, &astro), "les clés Â viennent de la carte ORIGIN");
    assert_ne!(zen.account.hex, lea.account.hex, "une autre UPlanet, d'autres clés");
    let pass = zen.account.dir.join(".pass");
    assert!(std::fs::symlink_metadata(&pass).unwrap().file_type().is_symlink(), "le PASS est celui d'ORIGIN, par un lien");
    assert_eq!(std::fs::read_to_string(&pass).unwrap(), std::fs::read_to_string(lea.account.dir.join(".pass")).unwrap());

    // Sa station tombe : la même carte, sur une autre station, retrouve le même portefeuille Â (donc ses Ğ1).
    let other = root.join("ailleurs");
    let again = astro_lifecycle::multipass::create_with(&other, "lea@exemple.org", &astro, "fr", &salt, &pepper).unwrap();
    assert_eq!((again.hex, again.g1_ss58), (zen.account.hex.clone(), zen.account.g1_ss58.clone()));

    // L'adresse `lea+station@…` (prise quand `lea@…` est tenue ailleurs dans l'UPlanet) renvoie au même MULTIPASS ORIGIN.
    let (zdb, zreg) = plane(&root, "zen2", "ef".repeat(32));
    open_guichet("zen2", Arc::new(Guichet::new(zreg.clone(), zdb.clone())));
    let variant = zreg.register_for_captain("lea+maison@exemple.org", "fr").await.unwrap();
    assert!(variant.derived);
    assert_eq!(variant.account.hex, hex_for(&salt, &pepper, &"ef".repeat(32)));
    let _ = std::fs::remove_dir_all(&root);
}
