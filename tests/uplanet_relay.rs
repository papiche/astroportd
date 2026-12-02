//! Relai d'une UPlanet Ẑen offert sur le maillage d'ORIGIN : réservé à son cercle (`Policy::members_only`). Une station sœur
//! le lit avec la clé de la coopérative (dérivée du secret) ; une station d'ORIGIN qui s'authentifie avec la clé de son NODE ne
//! voit rien, pas même un profil ; un défi signé pour une autre station est refusé (`relay_url = p2p://<PeerID>`).

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use astro_db::Db;
use astro_nostr_proto::{Filter, UnsignedEvent};
use astro_relay::{DbCircle, Relay, RelayConfig};
use astro_sync::{Signer, WsClient};

const ME: &str = "p2p://12D3KooWCYpM55JnD2aJQ2ZUvkB8EyFSAkQRDJEt8SoMaGTpK4ta";
const OTHER: &str = "p2p://12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTf";

#[tokio::test(flavor = "multi_thread")]
async fn a_zen_relay_on_the_origin_mesh_only_serves_the_holders_of_the_secret() {
    let dir = std::env::temp_dir().join(format!("astroportd-uplanet-relay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
    let uplanet = "ab".repeat(32);
    let (coop_secret, coop_hex) = astroportd::coop_config::coop_keys(&uplanet).unwrap();
    // Un membre de l'UPlanet hébergé ici, avec son profil et son DID (ce qui ne doit jamais sortir du cercle).
    let member = [0x21; 32];
    let member_hex = astro_nostr_proto::pubkey_of(&member).unwrap();
    db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'lea@example.org', 1)", vec![member_hex.clone().into()]).await.unwrap();
    for kind in [0, 30_800] {
        let tags = if kind == 30_800 { vec![vec!["d".to_owned(), "did".to_owned()]] } else { Vec::new() };
        let e = UnsignedEvent { created_at: 1_800_000_000, kind, tags, content: "{\"email\":\"lea@example.org\"}".into() }.sign(&member).unwrap();
        db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.unwrap();
    }
    let circle = Arc::new(DbCircle::new());
    circle.refresh(&db).await.unwrap();
    circle.add_station_key(coop_hex);
    let policy = astroportd::station_admin::initial_policy(&dir.join("station.conf")).members_only();
    let relay = Relay::new(db.clone(), circle, RelayConfig { policy, relay_url: Some(ME.to_owned()), ..RelayConfig::default() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(astro_relay::serve(listener, relay));

    let wanted = Filter { kinds: Some(vec![0, 30_800]), authors: Some(vec![member_hex.clone()]), ..Filter::default() };
    let client = |secret: [u8; 32]| WsClient::new(Duration::from_secs(5)).with_signer(Signer::new(secret));

    // Station sœur : la clé de la coopérative, défi signé pour CETTE station.
    let got = client(coop_secret).fetch_as(&url, ME, &wanted).await.unwrap();
    assert_eq!(got.len(), 2, "la station sœur lit le profil et le DID du membre");

    // Station d'ORIGIN quelconque : la clé de son NODE n'est pas du cercle.
    let stranger = client([0x77; 32]).fetch_as(&url, ME, &wanted).await;
    assert!(stranger.as_ref().map_or(true, Vec::is_empty), "un étranger au cercle ne lit rien : {stranger:?}");
    let anonymous = WsClient::new(Duration::from_secs(5)).fetch_as(&url, ME, &wanted).await;
    assert!(anonymous.as_ref().map_or(true, Vec::is_empty), "sans authentification non plus : {anonymous:?}");

    // Un défi signé pour une autre station (rejoué par une station hostile) ne vaut rien ici.
    let replayed = client(coop_secret).fetch_as(&url, OTHER, &wanted).await;
    assert!(replayed.as_ref().map_or(true, Vec::is_empty), "un défi signé pour une autre station est refusé : {replayed:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
