//! Les amitiés de Capitaines se nouent dans ORIGIN et valent dans les UPlanet Ẑen de la même station : une station garde le
//! même PeerID dans tous les essaims. Une UPlanet Ẑen servie par le même processus qu'ORIGIN ouvre donc ses services « amis »
//! aux Capitaines amis réciproques d'ORIGIN, sans qu'il faille se suivre à nouveau avec ses clés de là-bas. Fichier de test à
//! part : les guichets sont propres au processus.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use astro_core::ActivityBus;
use astro_db::Db;
use astroportd::hosting_payer::{Guichet, open_guichet};
use astroportd::register::{Limits, Registrar};
use astroportd::tunnel_policy::TunnelPolicy;

const PEER: &str = "12D3KooWFriendStationPeerIdXXXXXXXXXXXXXXXXXXXXXXXXX";

fn plane(root: &std::path::Path, name: &str, uplanet: String) -> (Arc<Db>, Arc<Registrar>) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("uplanet.db"), 2).unwrap());
    let reg = Arc::new(Registrar::new(db.clone(), dir.join("nostr"), uplanet, Arc::new(|hex| format!("jeton-{}", &hex[..8])), Limits::default()));
    (db, reg)
}

/// Dans `db`, le Capitaine hébergé `cap` et le Capitaine `friend` (station `PEER`) se suivent mutuellement.
async fn befriend(db: &Db, cap: &str, friend_secret: [u8; 32]) {
    let friend = astro_nostr_proto::pubkey_of(&friend_secret).unwrap();
    for (hex, hosted, home) in [(cap.to_owned(), 1, None), (friend.clone(), 0, Some(format!("{PEER}:{}", "11".repeat(32))))] {
        db.writer()
            .execute("INSERT INTO identities(hex, role, hosted, home_station) VALUES (?1, 'captain', ?2, ?3)", vec![hex.into(), i64::from(hosted).into(), home.map_or(rusqlite::types::Value::Null, Into::into)])
            .await
            .unwrap();
    }
    db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 0)", vec![cap.to_owned().into(), friend.into()]).await.unwrap();
    let ev = astro_nostr_proto::UnsignedEvent { created_at: 100, kind: 3, tags: vec![vec!["p".into(), cap.to_owned()]], content: String::new() }.sign(&friend_secret).unwrap();
    db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &ev).map(|_| ())).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zen_uplanet_counts_the_origin_captain_friends_as_its_own() {
    let root = std::env::temp_dir().join(format!("astroportd-friends-mirror-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (odb, oreg) = plane(&root, "origin", astroportd::init::ORIGIN_UPLANETNAME.to_owned());
    let (zdb, zreg) = plane(&root, "zen1", "cd".repeat(32));
    let zen = TunnelPolicy::load(zdb.clone(), false, None, ActivityBus::new()).await;
    zen.force_astro(true); // station de l'UPlanet Â : le partage de services y est ouvert
    befriend(&odb, &"aa".repeat(32), [0x0B; 32]).await;

    // ORIGIN pas encore dans ce processus : la UPlanet Ẑen n'a pas d'amis à elle.
    assert!(zen.friends().await.is_empty());
    assert!(!zen.permits(PEER, "ollama", 0).await);

    open_guichet("origin", Arc::new(Guichet::new(oreg.clone(), odb.clone())));
    open_guichet("zen1", Arc::new(Guichet::new(zreg.clone(), zdb.clone())));
    let friends = zen.friends().await;
    assert_eq!(friends.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), [PEER], "l'ami d'ORIGIN, par son PeerID : {friends:?}");
    assert!(zen.permits(PEER, "ollama", 0).await, "son service « amis » s'ouvre à la station amie");
    assert!(!zen.permits(PEER, "ssh", 0).await, "SSH reste fermé en ẐEN : le défaut du service ne change pas");

    // Une amitié nouée aussi dans la UPlanet Ẑen ne fait pas de doublon.
    befriend(&zdb, &"bb".repeat(32), [0x0B; 32]).await;
    assert_eq!(zen.friends().await.len(), 1);

    // ORIGIN ne lit rien chez les autres.
    let origin = TunnelPolicy::load(odb.clone(), true, None, ActivityBus::new()).await;
    origin.force_astro(true); // station de l'UPlanet Â : le partage de services y est ouvert
    assert_eq!(origin.friends().await.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}
