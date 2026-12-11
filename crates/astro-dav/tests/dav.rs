//! WebDAV de bout en bout : PUT en flux → PROPFIND → GET (partiel) → conteneur UENC v2 vérifié.

#![allow(clippy::unwrap_used)]

mod common;

use astro_crypto::{UencKey, uenc};
use axum::body::Body;
use common::*;
use sha2::{Digest, Sha256};

#[tokio::test]
async fn options_needs_no_auth_and_other_methods_demand_it() {
    let b = bench("auth").await;
    let r = call(&b.app, "OPTIONS", "/dav/", None, &[], Body::empty()).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["dav"], "1, 2, addressbook, calendar-access", "CardDAV et CalDAV annoncés");

    let r = call(&b.app, "PROPFIND", "/dav/", None, &[], Body::empty()).await;
    assert_eq!(r.status(), 401);
    let challenges: Vec<_> = r.headers().get_all("www-authenticate").iter().map(|v| v.to_str().unwrap().to_owned()).collect();
    assert!(challenges.iter().any(|c| c.starts_with("Basic")) && challenges.iter().any(|c| c.starts_with("Nostr")), "{challenges:?}");

    for bad in [basic("alice@example.org", "mauvais-compte"), "Basic !!!".to_owned(), basic("inconnu@example.org", &hex(&ALICE)), "Bearer x".to_owned()] {
        assert_eq!(call(&b.app, "PROPFIND", "/dav/", Some(&bad), &[], Body::empty()).await.status(), 401, "{bad}");
    }
    // Compte non hébergé : un jeton valide pour sa clé ne suffit pas.
    assert_eq!(call(&b.app, "PROPFIND", "/dav/", Some(&basic(&hex(&STRANGER), &hex(&STRANGER))), &[], Body::empty()).await.status(), 401);
    assert_eq!(call(&b.app, "PROPFIND", "/dav/", Some(&alice()), &[("depth", "0")], Body::empty()).await.status(), 207);
    // Hors du montage.
    assert_eq!(call(&b.app, "GET", "/autre/x", Some(&alice()), &[], Body::empty()).await.status(), 404);
}

#[tokio::test]
async fn streaming_put_then_propfind_range_get_and_container_check() {
    let b = bench("flow").await;
    let plain = sample(300_000, 7); // plus de 4 chunks de 64 Kio, livrés en morceaux de 70 000 octets
    let r = call(&b.app, "PUT", "/dav/rapport.bin", Some(&alice()), &[("content-type", "application/x-test")], streamed(plain.clone(), 70_000)).await;
    assert_eq!(r.status(), 201);

    // PROPFIND profondeur 1 et 0.
    let (status, xml) = text(call(&b.app, "PROPFIND", "/dav/", Some(&alice()), &[("depth", "1")], Body::empty()).await).await;
    assert_eq!(status, 207);
    for needle in ["<D:displayname>rapport.bin</D:displayname>", "<D:getcontentlength>300000</D:getcontentlength>", "<D:getcontenttype>application/x-test</D:getcontenttype>", "<D:collection/>", "<D:getlastmodified>"] {
        assert!(xml.contains(needle), "{needle} absent de {xml}");
    }
    let (_, one) = text(call(&b.app, "PROPFIND", "/dav/rapport.bin", Some(&alice()), &[("depth", "0")], Body::empty()).await).await;
    assert_eq!(one.matches("<D:response>").count(), 1);
    assert_eq!(call(&b.app, "PROPFIND", "/dav/absent", Some(&alice()), &[], Body::empty()).await.status(), 404);

    // GET complet, HEAD, ETag.
    let (status, headers, body) = bytes(call(&b.app, "GET", "/dav/rapport.bin", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!((status, body == plain), (200, true));
    assert_eq!(headers["content-length"], "300000");
    assert_eq!(headers["accept-ranges"], "bytes");
    let etag = headers["etag"].to_str().unwrap().to_owned();
    let head = call(&b.app, "HEAD", "/dav/rapport.bin", Some(&alice()), &[], Body::empty()).await;
    assert_eq!((head.status().as_u16(), head.headers()["content-length"].to_str().unwrap()), (200, "300000"));
    assert_eq!(call(&b.app, "GET", "/dav/rapport.bin", Some(&alice()), &[("if-none-match", &etag)], Body::empty()).await.status(), 304);

    // GET partiel : à cheval sur les chunks 1 et 2, début, fin, suffixe, hors bornes.
    for (range, lo, hi) in [("bytes=65530-65545", 65_530, 65_545), ("bytes=0-0", 0, 0), ("bytes=299990-", 299_990, 299_999), ("bytes=-5", 299_995, 299_999), ("bytes=131072-196607", 131_072, 196_607)] {
        let (status, headers, body) = bytes(call(&b.app, "GET", "/dav/rapport.bin", Some(&alice()), &[("range", range)], Body::empty()).await).await;
        assert_eq!(status, 206, "{range}");
        assert_eq!(body, plain[lo..=hi], "{range}");
        assert_eq!(headers["content-range"], format!("bytes {lo}-{hi}/300000"));
        assert_eq!(headers["content-length"], (hi - lo + 1).to_string());
    }
    let r = call(&b.app, "GET", "/dav/rapport.bin", Some(&alice()), &[("range", "bytes=300000-")], Body::empty()).await;
    assert_eq!(r.status(), 416);
    assert_eq!(r.headers()["content-range"], "bytes */300000");

    // Conteneur écrit : UENC v2, chunks de 64 Kio, ni clair lisible, taille exacte, clé du trousseau valide.
    let (cid, key_hex, sha): (String, String, String) = b
        .db
        .readers()
        .read(|c| {
            Ok(c.query_row(
                "SELECT e.cid, k.key_hex, e.sha_plain FROM ucloud_entries e JOIN ucloud_keyring k ON k.cid = e.cid AND k.owner_hex = e.owner_hex WHERE e.path = '/rapport.bin'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .await
        .unwrap();
    let blob = std::fs::read(b.blobs.root().join(&cid)).unwrap();
    assert_eq!(&blob[..4], b"UENC");
    assert_eq!(blob[4], 2, "version 2");
    assert!(matches!(blob[5], 1 | 2), "AES-GCM ou ChaCha20-Poly1305");
    assert_eq!(blob[6], 16, "chunks de 2^16 = 64 Kio");
    assert_eq!(blob.len(), 14 + 300_000 + 5 * 16, "5 chunks (4 pleins + 1 partiel), 16 octets de tag chacun");
    assert!(!blob.windows(64).any(|w| plain.windows(64).next() == Some(w) || w == &plain[1000..1064]), "le clair ne doit pas apparaître dans le blob");
    let key = UencKey::from_hex(&key_hex).unwrap();
    assert_eq!(uenc::decrypt_to_vec(&key, &blob).await.unwrap(), plain);
    assert_eq!(sha, hex::encode(Sha256::digest(&plain)));
    assert_eq!(uenc::v2_plaintext_len(blob.len() as u64, 16).unwrap(), 300_000);
    assert_eq!(astro_dav::blob::cid_raw_sha256(&Sha256::digest(&blob).into()), cid, "le CID est l'empreinte du blob chiffré");
}

#[tokio::test]
async fn each_file_gets_its_own_key_and_empty_files_work() {
    let b = bench("keys").await;
    for name in ["a.txt", "b.txt", "vide.txt"] {
        let body = if name == "vide.txt" { Vec::new() } else { format!("contenu de {name}").into_bytes() };
        assert_eq!(call(&b.app, "PUT", &format!("/dav/{name}"), Some(&alice()), &[], Body::from(body)).await.status(), 201);
    }
    let keys: Vec<String> = b.db.readers().read(|c| Ok(c.prepare("SELECT key_hex FROM ucloud_keyring")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)).await.unwrap();
    assert_eq!(keys.len(), 3);
    assert_eq!(keys.iter().collect::<std::collections::HashSet<_>>().len(), 3, "une clé distincte par fichier");
    let (status, _, body) = bytes(call(&b.app, "GET", "/dav/vide.txt", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!((status, body.len()), (200, 0));
    let (_, headers, _) = bytes(call(&b.app, "GET", "/dav/a.txt", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!(headers["content-type"], "text/plain; charset=utf-8", "type deviné d'après l'extension");
    // Remplacement : 204, ancienne clé et ancien blob disparaissent.
    let before = std::fs::read_dir(b.blobs.root()).unwrap().count();
    assert_eq!(call(&b.app, "PUT", "/dav/a.txt", Some(&alice()), &[], Body::from("nouveau")).await.status(), 204);
    assert_eq!(std::fs::read_dir(b.blobs.root()).unwrap().count(), before, "un blob remplacé, pas ajouté");
    let n: i64 = b.db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM ucloud_keyring", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(n, 3);
    let (_, _, body) = bytes(call(&b.app, "GET", "/dav/a.txt", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!(body, b"nouveau");
}

#[tokio::test]
async fn collections_mkcol_propfind_infinity_move_and_delete() {
    let b = bench("tree").await;
    let a = alice();
    let go = |m: &'static str, p: &'static str, extra: &'static [(&'static str, &'static str)], body: &'static str| {
        let (app, a) = (b.app.clone(), a.clone());
        async move { call(&app, m, p, Some(&a), extra, Body::from(body)).await.status().as_u16() }
    };
    assert_eq!(go("MKCOL", "/dav/Photos", &[], "").await, 201);
    assert_eq!(go("MKCOL", "/dav/Photos", &[], "").await, 405, "existe déjà");
    assert_eq!(go("MKCOL", "/dav/a/b", &[], "").await, 409, "parent absent");
    assert_eq!(go("MKCOL", "/dav/Autre", &[], "<x/>").await, 415);
    assert_eq!(go("MKCOL", "/dav/Photos/%C3%A9t%C3%A9%202026", &[], "").await, 201);
    assert_eq!(go("PUT", "/dav/Photos/%C3%A9t%C3%A9%202026/a.jpg", &[], "jpeg").await, 201);
    assert_eq!(go("PUT", "/dav/Photos/nouveau/b.jpg", &[], "x").await, 409, "dossier parent absent");
    assert_eq!(go("PUT", "/dav/Photos", &[], "x").await, 405, "PUT sur une collection");
    assert_eq!(go("PUT", "/dav/Photos/%C3%A9t%C3%A9%202026/a.jpg/sous", &[], "x").await, 409, "le parent est un fichier");

    let (status, xml) = text(call(&b.app, "PROPFIND", "/dav/", Some(&a), &[("depth", "infinity")], Body::empty()).await).await;
    assert_eq!(status, 207);
    assert_eq!(xml.matches("<D:response>").count(), 4, "racine, Photos, été 2026, a.jpg : {xml}");
    assert!(xml.contains("<D:href>/dav/Photos/%C3%A9t%C3%A9%202026/a.jpg</D:href>"), "{xml}");
    let (_, depth1) = text(call(&b.app, "PROPFIND", "/dav/Photos", Some(&a), &[("depth", "1")], Body::empty()).await).await;
    assert_eq!(depth1.matches("<D:response>").count(), 2, "Photos + son enfant direct");

    // MOVE : renommage de dossier, Overwrite et Destination absolue.
    assert_eq!(go("MOVE", "/dav/Photos", &[("destination", "http://localhost/dav/Images")], "").await, 201);
    assert_eq!(go("GET", "/dav/Images/%C3%A9t%C3%A9%202026/a.jpg", &[], "").await, 200);
    assert_eq!(go("GET", "/dav/Photos/%C3%A9t%C3%A9%202026/a.jpg", &[], "").await, 404);
    assert_eq!(go("PUT", "/dav/x.txt", &[], "x").await, 201);
    assert_eq!(go("MOVE", "/dav/x.txt", &[("destination", "/dav/Images"), ("overwrite", "F")], "").await, 412);
    assert_eq!(go("MOVE", "/dav/Images", &[("destination", "/dav/Images/dedans")], "").await, 403);
    assert_eq!(go("MOVE", "/dav/x.txt", &[("destination", "http://autre-hote/hors/montage")], "").await, 502);
    assert_eq!(go("MOVE", "/dav/x.txt", &[], "").await, 400, "Destination manquant");
    assert_eq!(go("MOVE", "/dav/x.txt", &[("destination", "/dav/Images/x.txt")], "").await, 201);
    assert_eq!(go("MOVE", "/dav/Images/x.txt", &[("destination", "/dav/Images/x.txt")], "").await, 403);

    // DELETE récursif : entrées, clés et blobs partent ensemble.
    assert!(std::fs::read_dir(b.blobs.root()).unwrap().count() > 1);
    assert_eq!(go("DELETE", "/dav/Images", &[], "").await, 204);
    assert_eq!(go("DELETE", "/dav/Images", &[], "").await, 404);
    assert_eq!(go("DELETE", "/dav/", &[], "").await, 403);
    let (entries, keys): (i64, i64) = b.db.readers().read(|c| Ok((c.query_row("SELECT count(*) FROM ucloud_entries", [], |r| r.get(0))?, c.query_row("SELECT count(*) FROM ucloud_keyring", [], |r| r.get(0))?))).await.unwrap();
    assert_eq!((entries, keys), (0, 0));
    assert_eq!(std::fs::read_dir(b.blobs.root()).unwrap().filter(|e| e.as_ref().unwrap().file_name() != ".tmp").count(), 0, "plus aucun blob");
    assert_eq!(go("LOCK", "/dav/x", &[], "").await, 412, "LOCK sans corps ni jeton : rien à prolonger");
    assert_eq!(go("PATCH", "/dav/x", &[], "").await, 405);
}

#[tokio::test]
async fn accounts_are_isolated_from_each_other() {
    let b = bench("iso").await;
    assert_eq!(call(&b.app, "PUT", "/dav/secret.txt", Some(&alice()), &[], Body::from("pour alice")).await.status(), 201);
    assert_eq!(call(&b.app, "GET", "/dav/secret.txt", Some(&bob()), &[], Body::empty()).await.status(), 404);
    assert_eq!(call(&b.app, "PUT", "/dav/secret.txt", Some(&bob()), &[], Body::from("pour bob")).await.status(), 201);
    let (_, _, a) = bytes(call(&b.app, "GET", "/dav/secret.txt", Some(&alice()), &[], Body::empty()).await).await;
    let (_, _, bo) = bytes(call(&b.app, "GET", "/dav/secret.txt", Some(&bob()), &[], Body::empty()).await).await;
    assert_eq!((a.as_slice(), bo.as_slice()), (b"pour alice".as_slice(), b"pour bob".as_slice()));
    assert_eq!(call(&b.app, "DELETE", "/dav/secret.txt", Some(&bob()), &[], Body::empty()).await.status(), 204);
    assert_eq!(call(&b.app, "GET", "/dav/secret.txt", Some(&alice()), &[], Body::empty()).await.status(), 200);
}

#[tokio::test]
async fn size_caps_and_quota_by_tier() {
    let b = bench_with("limits", |c| {
        c.max_file_multipass = 1000;
        c.max_file_zencard = 4000;
        c.quota_multipass = 1500;
        c.quota_zencard = 100_000;
    })
    .await;
    let (a, z) = (alice(), bob());
    // Plafond unitaire annoncé par Content-Length : refusé avant lecture du corps.
    let r = call(&b.app, "PUT", "/dav/gros.bin", Some(&a), &[("content-length", "2000")], Body::from(vec![0u8; 2000])).await;
    assert_eq!(r.status(), 413);
    // Sans longueur annoncée (flux), le plafond est imposé pendant le téléversement, sans rien laisser.
    let r = call(&b.app, "PUT", "/dav/gros.bin", Some(&a), &[], streamed(sample(2500, 1), 300)).await;
    assert_eq!(r.status(), 413);
    assert_eq!(std::fs::read_dir(b.blobs.root()).unwrap().filter(|e| e.as_ref().unwrap().file_name() != ".tmp").count(), 0);
    assert_eq!(std::fs::read_dir(b.blobs.root().join(".tmp")).unwrap().count(), 0, "aucun fichier temporaire résiduel");
    // La ZenCard a un plafond plus haut.
    assert_eq!(call(&b.app, "PUT", "/dav/gros.bin", Some(&z), &[], streamed(sample(2500, 1), 300)).await.status(), 201);
    // Quota total : 900 + 700 > 1500, mais remplacer le fichier de 900 par 1000 reste permis.
    assert_eq!(call(&b.app, "PUT", "/dav/a.bin", Some(&a), &[], Body::from(vec![1u8; 900])).await.status(), 201);
    assert_eq!(call(&b.app, "PUT", "/dav/b.bin", Some(&a), &[], Body::from(vec![2u8; 700])).await.status(), 507);
    assert_eq!(call(&b.app, "PUT", "/dav/b.bin", Some(&a), &[], streamed(sample(700, 2), 100)).await.status(), 507, "quota dépassé constaté après le flux : blob nettoyé");
    assert_eq!(call(&b.app, "PUT", "/dav/a.bin", Some(&a), &[], Body::from(vec![3u8; 1000])).await.status(), 204);
    let blobs = std::fs::read_dir(b.blobs.root()).unwrap().filter(|e| e.as_ref().unwrap().file_name() != ".tmp").count();
    assert_eq!(blobs, 2, "gros.bin (bob) + a.bin (alice) : pas de blob orphelin");
}

#[tokio::test]
async fn nip98_authentication_binding_payload_and_replay() {
    let b = bench("nip98").await;
    let body = b"contenu signe".to_vec();
    let sha = hex::encode(Sha256::digest(&body));
    let h = nip98(&ALICE, "PUT", "/dav/n.txt", Some(&sha));
    assert_eq!(call(&b.app, "PUT", "/dav/n.txt", Some(&h), &[], Body::from(body.clone())).await.status(), 201);
    // Rejeu du même en-tête : refusé.
    assert_eq!(call(&b.app, "PUT", "/dav/n.txt", Some(&h), &[], Body::from(body.clone())).await.status(), 401);
    // Mauvaise méthode / mauvais chemin : la liaison échoue.
    let h = nip98(&ALICE, "GET", "/dav/n.txt", None);
    assert_eq!(call(&b.app, "PUT", "/dav/n.txt", Some(&h), &[], Body::from("x")).await.status(), 401);
    let h = nip98(&ALICE, "PUT", "/dav/autre.txt", None);
    assert_eq!(call(&b.app, "PUT", "/dav/n.txt", Some(&h), &[], Body::from("x")).await.status(), 401);
    // Empreinte du corps différente du tag payload : le téléversement est refusé et rien n'est stocké.
    let h = nip98(&ALICE, "PUT", "/dav/faux.txt", Some(&sha));
    assert_eq!(call(&b.app, "PUT", "/dav/faux.txt", Some(&h), &[], Body::from("autre contenu")).await.status(), 401);
    assert_eq!(call(&b.app, "GET", "/dav/faux.txt", Some(&alice()), &[], Body::empty()).await.status(), 404);
    // Clé non hébergée : 403 ; lecture avec NIP-98 valide : 200.
    let h = nip98(&STRANGER, "GET", "/dav/n.txt", None);
    assert_eq!(call(&b.app, "GET", "/dav/n.txt", Some(&h), &[], Body::empty()).await.status(), 403);
    let h = nip98(&ALICE, "GET", "/dav/n.txt", None);
    let (status, _, got) = bytes(call(&b.app, "GET", "/dav/n.txt", Some(&h), &[], Body::empty()).await).await;
    assert_eq!((status, got), (200, body));
}

#[tokio::test]
async fn a_dropped_upload_leaves_no_trace() {
    let b = bench("abort").await;
    // Flux qui échoue au milieu.
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> = vec![Ok(sample(100_000, 3)), Err(std::io::Error::other("connexion coupée"))];
    let r = call(&b.app, "PUT", "/dav/coupe.bin", Some(&alice()), &[], Body::from_stream(futures_util::stream::iter(chunks))).await;
    assert_eq!(r.status(), 400);
    assert_eq!(call(&b.app, "GET", "/dav/coupe.bin", Some(&alice()), &[], Body::empty()).await.status(), 404);
    assert_eq!(std::fs::read_dir(b.blobs.root().join(".tmp")).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(b.blobs.root()).unwrap().count(), 1, "seul le dossier .tmp");
}

#[tokio::test]
async fn a_generic_content_type_falls_back_to_the_extension() {
    let b = bench("generic-mime").await;
    for (ct, expected) in [("application/x-www-form-urlencoded", "image/png"), ("application/octet-stream", "image/png"), ("image/webp; charset=x", "image/webp")] {
        let r = call(&b.app, "PUT", "/dav/p.png", Some(&alice()), &[("content-type", ct)], Body::from("x")).await;
        assert!(r.status().is_success(), "{ct} : {}", r.status());
        let owner = hex(&ALICE);
        let mime: String = b.db.readers().read(move |c| Ok(c.query_row("SELECT mime FROM ucloud_entries WHERE owner_hex = ?1 AND path = '/p.png'", [owner], |r| r.get(0))?)).await.unwrap();
        assert_eq!(mime, expected, "{ct}");
    }
}

/// Un `.kdbx` (KeePass) traverse le WebDAV sans altération : les applications (Keepass2Android, Strongbox, KeePassXC) écrasent
/// le fichier à chaque synchronisation. Le coffre n'est ni partageable ni listé dans un lien d'invité.
#[tokio::test]
async fn a_keepass_vault_round_trips_replaces_and_is_never_shared() {
    use astro_dav::share::create_guest_link;
    let b = bench("vault").await;
    assert_eq!(call(&b.app, "MKCOL", "/dav/_", Some(&alice()), &[], Body::empty()).await.status(), 201);
    assert_eq!(call(&b.app, "MKCOL", "/dav/_/Coffre", Some(&alice()), &[], Body::empty()).await.status(), 201);
    // En-tête réel d'un fichier KDBX 4 (signatures 0x9AA2D903 et 0xB54BFB67), suivi d'octets quelconques.
    let mut vault = vec![0x03, 0xD9, 0xA2, 0x9A, 0x67, 0xFB, 0x4B, 0xB5, 0x00, 0x00, 0x04, 0x00];
    vault.extend(sample(250_000, 11));
    let put = call(&b.app, "PUT", "/dav/_/Coffre/perso.kdbx", Some(&alice()), &[], streamed(vault.clone(), 40_000)).await;
    assert_eq!(put.status(), 201);
    let (status, headers, body) = bytes(call(&b.app, "GET", "/dav/_/Coffre/perso.kdbx", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!((status, body == vault), (200, true), "octets identiques");
    assert_eq!(headers["content-type"], "application/x-keepass2");

    // Synchronisation suivante : le client écrase (204) et relit la nouvelle version.
    let mut newer = vault.clone();
    newer.extend_from_slice(b"entree-ajoutee");
    assert_eq!(call(&b.app, "PUT", "/dav/_/Coffre/perso.kdbx", Some(&alice()), &[], Body::from(newer.clone())).await.status(), 204);
    let (_, _, body) = bytes(call(&b.app, "GET", "/dav/_/Coffre/perso.kdbx", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!(body, newer);
    assert_eq!(call(&b.app, "PUT", "/dav/_/Coffre/agents.kdbx", Some(&alice()), &[], Body::from(vault)).await.status(), 201);

    // Garde de partage : ni par le fichier, ni par le dossier, ni par la racine, quelle que soit la casse.
    let owner = hex(&ALICE);
    for path in ["/_/Coffre/perso.kdbx", "/_/Coffre", "/_/coffre/agents.kdbx"] {
        let r = create_guest_link(&b.db, b.blobs.as_ref(), &owner, &[path.to_owned()], "x", 3600, 1_000).await;
        assert!(r.is_err(), "{path} ne doit pas être partageable");
    }
    assert_eq!(call(&b.app, "PUT", "/dav/ordinaire.txt", Some(&alice()), &[], Body::from("ok")).await.status(), 201);
    let link = create_guest_link(&b.db, b.blobs.as_ref(), &owner, &["/".to_owned()], "tout", 3600, 1_000).await.unwrap();
    assert_eq!(link.items, 1, "la racine partagée omet le coffre");
}

#[test]
fn only_the_vault_folder_counts_as_the_vault() {
    use astro_dav::vfs::is_vault;
    assert!(is_vault("/_/Coffre") && is_vault("/_/Coffre/perso.kdbx") && is_vault("/_/coffre/x") && is_vault("/_/COFFRE/a/b"));
    assert!(!is_vault("/_/Coffres") && !is_vault("/_/Coffre.txt") && !is_vault("/Docs/_/Coffre/x") && !is_vault("/"));
    assert!(!is_vault("/Coffre/perso.kdbx"), "hors du tiroir système, un dossier « Coffre » est un dossier ordinaire");
}

/// Déplacer une photo (ou un dossier) par WebDAV garde le lien avec ses visages : l'écran Personnes en dépend.
#[tokio::test]
async fn moving_a_photo_or_a_folder_keeps_its_faces_attached() {
    let b = bench("move-faces").await;
    assert_eq!(call(&b.app, "MKCOL", "/dav/Vacances", Some(&alice()), &[], Body::empty()).await.status(), 201);
    for name in ["Vacances/a.jpg", "Vacances/b.jpg", "autre.jpg"] {
        assert_eq!(call(&b.app, "PUT", &format!("/dav/{name}"), Some(&alice()), &[], Body::from("x")).await.status(), 201);
    }
    let owner = hex(&ALICE);
    for (n, path) in ["/Vacances/a.jpg", "/Vacances/b.jpg", "/autre.jpg"].into_iter().enumerate() {
        b.db.writer()
            .execute("INSERT INTO faces(owner_hex, name, embed_hash, ts, ucloud_path, source_path) VALUES (?1, 'Marie', ?2, 1, ?3, ?3)", vec![owner.clone().into(), format!("h{n}").into(), path.to_owned().into()])
            .await
            .unwrap();
    }
    let faces = |db: &astro_db::Db| {
        let db = db.readers().clone();
        async move { db.read(|c| Ok(c.prepare("SELECT ucloud_path || '|' || source_path FROM faces ORDER BY embed_hash")?.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?)).await.unwrap() }
    };
    // Une analyse de visages en attente pour chaque photo : elle doit suivre son fichier, sinon la photo ne serait jamais analysée.
    for path in ["/Vacances/a.jpg", "/Vacances/b.jpg"] {
        b.db.writer().execute("INSERT INTO tasks(kind, payload, status, created_at) VALUES ('facecloud', json_object('owner', ?1, 'path', ?2), 'pending', 1)", vec![owner.clone().into(), path.to_owned().into()]).await.unwrap();
    }
    let pending = |db: &astro_db::Db| {
        let db = db.readers().clone();
        async move { db.read(|c| Ok(c.prepare("SELECT json_extract(payload, '$.path') FROM tasks WHERE kind = 'facecloud' ORDER BY id")?.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?)).await.unwrap() }
    };
    // Un fichier.
    let r = call(&b.app, "MOVE", "/dav/Vacances/a.jpg", Some(&alice()), &[("destination", "/dav/Images/a.jpg")], Body::empty()).await;
    assert_eq!(r.status(), 409, "le dossier parent doit exister");
    assert_eq!(call(&b.app, "MKCOL", "/dav/Images", Some(&alice()), &[], Body::empty()).await.status(), 201);
    assert_eq!(call(&b.app, "MOVE", "/dav/Vacances/a.jpg", Some(&alice()), &[("destination", "/dav/Images/a.jpg")], Body::empty()).await.status(), 201);
    assert_eq!(faces(&b.db).await, ["/Images/a.jpg|/Images/a.jpg", "/Vacances/b.jpg|/Vacances/b.jpg", "/autre.jpg|/autre.jpg"]);
    assert_eq!(pending(&b.db).await, ["/Images/a.jpg", "/Vacances/b.jpg"], "l'analyse en attente suit le fichier déplacé");
    // Un dossier entier.
    assert_eq!(call(&b.app, "MOVE", "/dav/Vacances", Some(&alice()), &[("destination", "/dav/Images/Vacances")], Body::empty()).await.status(), 201);
    assert_eq!(faces(&b.db).await, ["/Images/a.jpg|/Images/a.jpg", "/Images/Vacances/b.jpg|/Images/Vacances/b.jpg", "/autre.jpg|/autre.jpg"]);
    assert_eq!(pending(&b.db).await, ["/Images/a.jpg", "/Images/Vacances/b.jpg"], "et celle d'un fichier dont le dossier est déplacé");
}

/// Le Capitaine n'a pas de quota (le disque est sa seule limite) ; il peut fixer celui d'un compte hébergé, qui remplace celui de sa formule.
#[tokio::test]
async fn the_captain_has_no_quota_and_can_set_one_per_hosted_account() {
    let b = bench_with("captain-quota", |c| {
        c.max_file_multipass = 1000;
        c.max_file_zencard = 4000;
        c.quota_multipass = 1500;
        c.quota_zencard = 3000;
    })
    .await;
    let (alice_hex, bob_hex) = (hex(&ALICE), hex(&BOB));
    let (a, z) = (alice(), bob());
    // Alice (MULTIPASS) : 1500 octets de quota.
    assert_eq!(call(&b.app, "PUT", "/dav/a.bin", Some(&a), &[], Body::from(vec![1u8; 900])).await.status(), 201);
    assert_eq!(call(&b.app, "PUT", "/dav/b.bin", Some(&a), &[], Body::from(vec![2u8; 700])).await.status(), 507);
    // Le Capitaine fixe 5000 octets pour Alice : le dépôt passe.
    b.db.writer().execute("UPDATE identities SET quota_bytes = 5000 WHERE hex = ?1", vec![alice_hex.clone().into()]).await.unwrap();
    assert_eq!(call(&b.app, "PUT", "/dav/b.bin", Some(&a), &[], Body::from(vec![2u8; 700])).await.status(), 201, "le quota propre au compte remplace celui de la formule");
    // Il le retire : retour à la formule (1500) pour tout nouveau dépôt.
    b.db.writer().execute("UPDATE identities SET quota_bytes = NULL WHERE hex = ?1", vec![alice_hex.clone().into()]).await.unwrap();
    assert_eq!(call(&b.app, "PUT", "/dav/c.bin", Some(&a), &[], Body::from(vec![3u8; 900])).await.status(), 507);
    // Bob devient Capitaine : bien au-delà du quota d'une ZenCard (3000), seul le plafond par fichier demeure.
    b.db.writer().execute("UPDATE identities SET role = 'captain' WHERE hex = ?1", vec![bob_hex.clone()  .into()]).await.unwrap();
    for n in 0..3 {
        assert_eq!(call(&b.app, "PUT", &format!("/dav/gros{n}.bin"), Some(&z), &[], Body::from(vec![n as u8; 3500])).await.status(), 201, "{n}");
    }
    assert_eq!(call(&b.app, "PUT", "/dav/trop.bin", Some(&z), &[], Body::from(vec![0u8; 4500])).await.status(), 413, "le plafond par fichier reste");
    let acc = astro_dav::auth::lookup_by_hex(&b.db, &bob_hex).await.unwrap();
    assert_eq!(acc.tier, astro_dav::auth::Tier::Captain);
}

#[tokio::test]
async fn the_same_file_deposited_twice_takes_one_place_until_both_are_deleted() {
    let b = bench("dedup").await;
    let blobs = || std::fs::read_dir(b.blobs.root()).unwrap().filter_map(Result::ok).filter(|e| e.file_name() != ".tmp").count();
    let photo = sample(300_000, 7);
    for name in ["a.bin", "b.bin"] {
        assert_eq!(call(&b.app, "PUT", &format!("/dav/{name}"), Some(&alice()), &[], Body::from(photo.clone())).await.status(), 201);
    }
    assert_eq!(blobs(), 1, "le second dépôt ne crée aucun blob");
    let keys: i64 = b.db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM ucloud_keyring", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(keys, 1, "une seule clé pour un seul blob");
    for name in ["a.bin", "b.bin"] {
        let (status, _, body) = bytes(call(&b.app, "GET", &format!("/dav/{name}"), Some(&alice()), &[], Body::empty()).await).await;
        assert_eq!((status, body == photo), (200, true), "{name} se relit");
    }
    // Un contenu différent ne fusionne pas.
    assert_eq!(call(&b.app, "PUT", "/dav/c.bin", Some(&alice()), &[], Body::from(sample(300_000, 8))).await.status(), 201);
    assert_eq!(blobs(), 2);
    // Supprimé d'un côté : le blob reste ; des deux côtés : il disparaît.
    assert_eq!(call(&b.app, "DELETE", "/dav/a.bin", Some(&alice()), &[], Body::empty()).await.status(), 204);
    assert_eq!(blobs(), 2, "b.bin le référence encore");
    assert_eq!(call(&b.app, "DELETE", "/dav/b.bin", Some(&alice()), &[], Body::empty()).await.status(), 204);
    assert_eq!(blobs(), 1, "plus aucune entrée : le blob est libéré");
    // Remplacer un fichier par son propre contenu ne perd rien.
    assert_eq!(call(&b.app, "PUT", "/dav/c.bin", Some(&alice()), &[], Body::from(sample(300_000, 8))).await.status(), 204);
    let (_, _, body) = bytes(call(&b.app, "GET", "/dav/c.bin", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!(body, sample(300_000, 8));
    assert_eq!(blobs(), 1);
}

#[tokio::test]
async fn two_accounts_never_share_a_blob() {
    let b = bench("dedup2").await;
    let photo = sample(50_000, 9);
    for who in [alice(), bob()] {
        assert_eq!(call(&b.app, "PUT", "/dav/p.bin", Some(&who), &[], Body::from(photo.clone())).await.status(), 201);
    }
    let n = std::fs::read_dir(b.blobs.root()).unwrap().filter_map(Result::ok).filter(|e| e.file_name() != ".tmp").count();
    assert_eq!(n, 2, "deux comptes, deux clés, deux blobs : le partage entre comptes demande un accord explicite");
}

/// Le palier gratuit du Capitaine (`kv hosting/default_quota`) vaut pour les MULTIPASS sans quota propre, jamais pour le Capitaine.
#[tokio::test]
async fn the_captains_default_tier_applies_to_multipass_without_their_own_quota() {
    let b = bench_with("default-tier", |c| {
        c.max_file_multipass = 1000;
        c.quota_multipass = 1500;
    })
    .await;
    let (alice_hex, a) = (hex(&ALICE), alice());
    assert_eq!(call(&b.app, "PUT", "/dav/a.bin", Some(&a), &[], Body::from(vec![1u8; 900])).await.status(), 201);
    assert_eq!(call(&b.app, "PUT", "/dav/b.bin", Some(&a), &[], Body::from(vec![2u8; 700])).await.status(), 507, "quota de la formule");
    b.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES ('hosting', 'default_quota', '5000', 0)", vec![]).await.unwrap();
    assert_eq!(call(&b.app, "PUT", "/dav/b.bin", Some(&a), &[], Body::from(vec![2u8; 700])).await.status(), 201, "palier par défaut du Capitaine");
    // Un quota propre l'emporte sur le palier par défaut.
    b.db.writer().execute("UPDATE identities SET quota_bytes = 1000 WHERE hex = ?1", vec![alice_hex.into()]).await.unwrap();
    assert_eq!(call(&b.app, "PUT", "/dav/c.bin", Some(&a), &[], Body::from(vec![3u8; 500])).await.status(), 507);
}

/// Supprimer une photo (ou un dossier) emporte ses visages et son analyse en attente : la table de tri ne montre jamais un visage
/// dont la photo n'existe plus. Les visages de référence (contacts) ne sont pas touchés.
#[tokio::test]
async fn deleting_a_photo_or_a_folder_takes_its_faces_and_pending_analysis_with_it() {
    let b = bench("delete-faces").await;
    assert_eq!(call(&b.app, "MKCOL", "/dav/Vacances", Some(&alice()), &[], Body::empty()).await.status(), 201);
    for name in ["Vacances/a.jpg", "Vacances/b.jpg", "autre.jpg"] {
        assert_eq!(call(&b.app, "PUT", &format!("/dav/{name}"), Some(&alice()), &[], Body::from(format!("contenu {name}"))).await.status(), 201);
    }
    let owner = hex(&ALICE);
    for (n, path) in ["/Vacances/a.jpg", "/Vacances/b.jpg", "/autre.jpg"].into_iter().enumerate() {
        b.db.writer().execute("INSERT INTO faces(owner_hex, name, embed_hash, ts, ucloud_path, source_path) VALUES (?1, 'Marie', ?2, 1, ?3, ?3)", vec![owner.clone().into(), format!("h{n}").into(), path.to_owned().into()]).await.unwrap();
        b.db.writer().execute("INSERT INTO tasks(kind, payload, status, created_at) VALUES ('facecloud', json_object('owner', ?1, 'path', ?2), 'pending', 1)", vec![owner.clone().into(), path.to_owned().into()]).await.unwrap();
    }
    b.db.writer().execute("INSERT INTO faces(owner_hex, name, embed_hash, ts, ref, ucloud_path) VALUES (?1, 'Contact', 'ref', 1, 'contact', '/autre.jpg')", vec![owner.clone().into()]).await.unwrap();
    let left = |db: &astro_db::Db| {
        let db = db.readers().clone();
        async move { db.read(|c| Ok((c.prepare("SELECT embed_hash FROM faces ORDER BY embed_hash")?.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?, c.query_row("SELECT count(*) FROM tasks WHERE kind = 'facecloud'", [], |r| r.get::<_, i64>(0))?))).await.unwrap() }
    };
    assert_eq!(call(&b.app, "DELETE", "/dav/Vacances/a.jpg", Some(&alice()), &[], Body::empty()).await.status(), 204);
    assert_eq!(left(&b.db).await, (vec!["h1".to_owned(), "h2".to_owned(), "ref".to_owned()], 2), "le visage et l'analyse de la photo supprimée disparaissent");
    assert_eq!(call(&b.app, "DELETE", "/dav/Vacances", Some(&alice()), &[], Body::empty()).await.status(), 204);
    assert_eq!(left(&b.db).await, (vec!["h2".to_owned(), "ref".to_owned()], 1), "un dossier entier aussi");
    assert_eq!(call(&b.app, "DELETE", "/dav/autre.jpg", Some(&alice()), &[], Body::empty()).await.status(), 204);
    assert_eq!(left(&b.db).await, (vec!["ref".to_owned()], 0), "le visage de référence d'un contact n'est jamais emporté");
}

/// Un blob altéré sur le disque est signalé (atteinte à l'intégrité) ; un client qui part en cours de lecture ne l'est pas.
#[tokio::test]
async fn a_tampered_blob_is_reported_but_a_client_hanging_up_is_not() {
    let seen: std::sync::Arc<std::sync::Mutex<Vec<astro_dav::ReadFailure>>> = std::sync::Arc::default();
    let sink = seen.clone();
    let b = bench_with("tamper", move |c| c.on_read_failure = Some(std::sync::Arc::new(move |f: &astro_dav::ReadFailure| sink.lock().unwrap().push(f.clone())))).await;
    let plain = sample(300_000, 3);
    assert_eq!(call(&b.app, "PUT", "/dav/abime.bin", Some(&alice()), &[], Body::from(plain.clone())).await.status(), 201);
    let big = sample(4 << 20, 5);
    assert_eq!(call(&b.app, "PUT", "/dav/gros.bin", Some(&alice()), &[], Body::from(big)).await.status(), 201);

    // Client parti : la réponse est abandonnée après les en-têtes, le tuyau se ferme.
    let r = call(&b.app, "GET", "/dav/gros.bin", Some(&alice()), &[], Body::empty()).await;
    assert_eq!(r.status(), 200);
    drop(r);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(seen.lock().unwrap().is_empty(), "une déconnexion n'est pas une alerte : {:?}", seen.lock().unwrap());

    // Un octet du deuxième chunk est modifié : le tag AEAD ne passe plus.
    let r = call(&b.app, "GET", "/dav/abime.bin", Some(&alice()), &[], Body::empty()).await;
    let cid = r.headers()["etag"].to_str().unwrap().trim_matches('"').to_owned();
    drop(r);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    seen.lock().unwrap().clear();
    let path = b.blobs.root().join(&cid);
    let mut raw = std::fs::read(&path).unwrap();
    raw[100_000] ^= 0x55;
    std::fs::write(&path, raw).unwrap();
    let (status, _, body) = bytes(call(&b.app, "GET", "/dav/abime.bin", Some(&alice()), &[], Body::empty()).await).await;
    assert_eq!(status, 200);
    assert!(body.len() < plain.len(), "le client reçoit moins que Content-Length");
    let mut waited = 0;
    while seen.lock().unwrap().is_empty() && waited < 50 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        waited += 1;
    }
    let got = seen.lock().unwrap().clone();
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].integrity, "{got:?}");
    assert_eq!((got[0].path.as_str(), got[0].cid.as_str(), got[0].owner.clone()), ("/abime.bin", cid.as_str(), hex(&ALICE)));
}

fn blob_count(b: &Bench) -> usize {
    std::fs::read_dir(b.blobs.root()).unwrap().filter(|e| e.as_ref().unwrap().file_name() != ".tmp").count()
}

#[tokio::test]
async fn moving_or_copying_a_folder_onto_its_own_ancestor_is_refused_and_loses_nothing() {
    let b = bench("ancestor").await;
    let a = alice();
    for p in ["/dav/Photos", "/dav/Photos/2024"] {
        assert_eq!(call(&b.app, "MKCOL", p, Some(&a), &[], Body::empty()).await.status(), 201);
    }
    assert_eq!(call(&b.app, "PUT", "/dav/Photos/2024/a.jpg", Some(&a), &[], Body::from("photo a")).await.status(), 201);
    assert_eq!(call(&b.app, "PUT", "/dav/Photos/b.jpg", Some(&a), &[], Body::from("photo b")).await.status(), 201);
    let before = blob_count(&b);
    // Attaque : la destination est un ancêtre de la source, Overwrite T : l'écrasement emporterait la source.
    for m in ["MOVE", "COPY"] {
        for dst in ["/dav/Photos", "http://localhost/dav/Photos/", "/dav/"] {
            let r = call(&b.app, m, "/dav/Photos/2024", Some(&a), &[("destination", dst), ("overwrite", "T")], Body::empty()).await;
            assert_eq!(r.status(), 403, "{m} → {dst}");
        }
        let r = call(&b.app, m, "/dav/Photos/2024/a.jpg", Some(&a), &[("destination", "/dav/Photos"), ("overwrite", "T")], Body::empty()).await;
        assert_eq!(r.status(), 403, "{m} d'un fichier sur son dossier grand-parent");
    }
    for p in ["/dav/Photos/2024/a.jpg", "/dav/Photos/b.jpg"] {
        assert_eq!(call(&b.app, "GET", p, Some(&a), &[], Body::empty()).await.status(), 200, "{p}");
    }
    assert_eq!(blob_count(&b), before, "aucun blob supprimé");
}

#[tokio::test]
async fn two_puts_based_on_the_same_etag_only_one_wins() {
    let b = bench("ifmatch").await;
    let a = alice();
    let r = call(&b.app, "PUT", "/dav/notes.txt", Some(&a), &[], Body::from("v1")).await;
    assert_eq!(r.status(), 201);
    let etag = r.headers()["etag"].to_str().unwrap().to_owned();
    // Deux appareils modifient la même version en même temps : un seul l'emporte, l'autre reçoit 412.
    for round in 0..5 {
        let r = call(&b.app, "GET", "/dav/notes.txt", Some(&a), &[], Body::empty()).await;
        let current = r.headers()["etag"].to_str().unwrap().to_owned();
        let cond = [("if-match", current.as_str())];
        let (x, y) = tokio::join!(
            // Graines impaires toutes distinctes (`sample` force le bit de poids faible) : deux tours ne renvoient jamais un
            // contenu déjà enregistré, qui garderait son ETag (déduplication) et laisserait légitimement passer l'autre.
            call(&b.app, "PUT", "/dav/notes.txt", Some(&a), &cond, streamed(sample(50_000, 4 * round + 1), 7_000)),
            call(&b.app, "PUT", "/dav/notes.txt", Some(&a), &cond, streamed(sample(50_000, 4 * round + 3), 7_000)),
        );
        let mut got = [x.status().as_u16(), y.status().as_u16()];
        got.sort_unstable();
        assert_eq!(got, [204, 412], "tour {round}");
    }
    assert_eq!(blob_count(&b), 1, "le perdant ne laisse pas de blob");
    // Ancien ETag, ETag faible (comparaison forte), élément sans guillemets : refusés. Liste et `*` : acceptés.
    for bad in [etag.as_str(), "W/\"x\"", "pas-un-etag"] {
        assert_eq!(call(&b.app, "PUT", "/dav/notes.txt", Some(&a), &[("if-match", bad)], Body::from("x")).await.status(), 412, "{bad}");
    }
    let current = call(&b.app, "HEAD", "/dav/notes.txt", Some(&a), &[], Body::empty()).await.headers()["etag"].to_str().unwrap().to_owned();
    let r = call(&b.app, "PUT", "/dav/notes.txt", Some(&a), &[("if-match", &format!("\"autre\", {current}"))], Body::from("v3")).await;
    assert_eq!(r.status(), 204);
    assert_eq!(call(&b.app, "PUT", "/dav/notes.txt", Some(&a), &[("if-match", "*")], Body::from("v4")).await.status(), 204);
    assert_eq!(call(&b.app, "PUT", "/dav/absent.txt", Some(&a), &[("if-match", "*")], Body::from("x")).await.status(), 412);
    // Création concurrente sans écrasement (If-None-Match: *) : une seule.
    let cond = [("if-none-match", "*")];
    let (x, y) = tokio::join!(
        call(&b.app, "PUT", "/dav/nouveau.txt", Some(&a), &cond, streamed(sample(20_000, 9), 3_000)),
        call(&b.app, "PUT", "/dav/nouveau.txt", Some(&a), &cond, streamed(sample(20_000, 10), 3_000)),
    );
    let mut got = [x.status().as_u16(), y.status().as_u16()];
    got.sort_unstable();
    assert_eq!(got, [201, 412]);
}

#[tokio::test]
async fn the_propfind_cap_only_limits_infinite_depth() {
    let b = bench_with("cap", |c| c.propfind_infinity_cap = 3).await;
    let a = alice();
    assert_eq!(call(&b.app, "MKCOL", "/dav/D", Some(&a), &[], Body::empty()).await.status(), 201);
    for i in 0..6 {
        assert_eq!(call(&b.app, "PUT", &format!("/dav/D/{i}.txt"), Some(&a), &[], Body::from(format!("{i}"))).await.status(), 201);
    }
    let (status, xml) = text(call(&b.app, "PROPFIND", "/dav/D", Some(&a), &[("depth", "1")], Body::empty()).await).await;
    assert_eq!((status, xml.matches("<D:response>").count()), (207, 7), "un grand dossier reste listable en profondeur 1");
    let (status, xml) = text(call(&b.app, "PROPFIND", "/dav/", Some(&a), &[("depth", "infinity")], Body::empty()).await).await;
    assert_eq!(status, 403);
    assert!(xml.contains("propfind-finite-depth"), "{xml}");
}

#[tokio::test]
async fn a_stream_without_length_stops_as_soon_as_the_quota_is_reached() {
    let b = bench_with("quota-stream", |c| {
        c.max_file_multipass = 1000;
        c.quota_multipass = 1500;
    })
    .await;
    let a = alice();
    assert_eq!(call(&b.app, "PUT", "/dav/a.bin", Some(&a), &[], Body::from(vec![1u8; 900])).await.status(), 201);
    // 600 octets de place : un flux sans Content-Length de 5 000 octets est coupé au quota (507), pas au plafond par fichier.
    assert_eq!(call(&b.app, "PUT", "/dav/b.bin", Some(&a), &[], streamed(sample(5_000, 4), 100)).await.status(), 507);
    // Remplacer a.bin libère sa place : 1 000 octets passent.
    assert_eq!(call(&b.app, "PUT", "/dav/a.bin", Some(&a), &[], streamed(sample(1_000, 5), 100)).await.status(), 204);
    assert_eq!(call(&b.app, "PUT", "/dav/c.bin", Some(&a), &[], streamed(sample(500, 6), 100)).await.status(), 201);
    assert_eq!(blob_count(&b), 2);
}

#[tokio::test]
async fn if_match_and_if_range_follow_the_version_being_read() {
    let b = bench("ifrange").await;
    let a = alice();
    let plain = sample(10_000, 8);
    let r = call(&b.app, "PUT", "/dav/film.bin", Some(&a), &[], Body::from(plain.clone())).await;
    let etag = r.headers()["etag"].to_str().unwrap().to_owned();
    let (s, _, body) = bytes(call(&b.app, "GET", "/dav/film.bin", Some(&a), &[("range", "bytes=0-9"), ("if-range", &etag)], Body::empty()).await).await;
    assert_eq!((s, body.as_slice()), (206, &plain[..10]));
    // La version a changé (ou une date est donnée) : le fichier entier, jamais un morceau d'une autre version.
    for other in ["\"autre\"", "Wed, 21 Oct 2015 07:28:00 GMT"] {
        let (s, _, body) = bytes(call(&b.app, "GET", "/dav/film.bin", Some(&a), &[("range", "bytes=0-9"), ("if-range", other)], Body::empty()).await).await;
        assert_eq!((s, body.len()), (200, 10_000), "{other}");
    }
    assert_eq!(call(&b.app, "GET", "/dav/film.bin", Some(&a), &[("if-match", "\"autre\"")], Body::empty()).await.status(), 412);
    assert_eq!(call(&b.app, "GET", "/dav/film.bin", Some(&a), &[("if-match", &etag)], Body::empty()).await.status(), 200);
}

#[tokio::test]
async fn concurrent_deposits_under_the_same_name_never_overwrite_each_other() {
    let dir = TempDir::new("ingest-race");
    let blobs = std::sync::Arc::new(astro_dav::FsBlobStore::open(dir.0.join("blobs")).unwrap());
    let db = std::sync::Arc::new(astro_db::Db::open(&dir.0.join("uplanet.db"), 2).unwrap());
    db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'alice@example.org', 1)", vec![hex(&ALICE).into()]).await.unwrap();
    let st = std::sync::Arc::new(astro_dav::DavState {
        db: db.clone(),
        blobs,
        replay: std::sync::Arc::new(astro_db::SqliteReplayStore::in_memory().unwrap()),
        publisher: None,
        config: astro_dav::DavConfig::new(STATION_SECRET.to_vec()),
        on_upload: None,
    });
    let owner = hex(&ALICE);
    let jobs: Vec<_> = (0..6u64)
        .map(|i| {
            let (st, owner) = (st.clone(), owner.clone());
            tokio::spawn(async move { astro_dav::ingest::ingest(&st, &owner, "/Docs", "contrat.pdf", None, std::io::Cursor::new(sample(30_000, 20 + i))).await.unwrap().path })
        })
        .collect();
    let mut paths = Vec::new();
    for j in jobs {
        paths.push(j.await.unwrap());
    }
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 6, "six dépôts, six fichiers : {paths:?}");
    let n: i64 = db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM ucloud_entries WHERE type = 'file'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(n, 6);
}
