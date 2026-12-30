//! Envois entre stations au-delà du débit admis par le relai d'en face : rien ne se perd, la file repart après un redémarrage,
//! et un message n'attend pas derrière des fichiers.

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use astro_db::Db;
use astro_facecloud::Outbox;
use astro_nostr_proto::{Event, UnsignedEvent};
use astro_relay::{DbCircle, Relay, RelayConfig, serve};
use astroportd::mesh_outbox::MeshOutbox;
use astroportd::p2p_relay::P2pRelayClient;

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> TempDir {
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("astroportd-outbox-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&d).unwrap();
    TempDir(d)
}

/// Station d'en face : un vrai relai qui héberge `bob`, admet `burst` enveloppes d'un coup puis dix par seconde.
async fn station(at: &TempDir, bob: &str, burst: u32) -> (String, Arc<Db>) {
    let db = Arc::new(Db::open(&at.0.join("u.db"), 2).unwrap());
    db.writer().execute("INSERT INTO identities(hex, role, hosted) VALUES (?1, 'multipass', 1)", vec![bob.to_owned().into()]).await.unwrap();
    let circle = Arc::new(DbCircle::new());
    circle.refresh(&db).await.unwrap();
    let relay = Relay::new(db.clone(), circle, RelayConfig { gift_wrap_burst: burst, gift_wrap_per_minute: 600, ..RelayConfig::default() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, relay));
    (url, db)
}

fn wrap(to: &str, n: u64) -> Event {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - n;
    UnsignedEvent { created_at: at, kind: 1059, tags: vec![vec!["p".into(), to.to_owned()]], content: format!("scellé {n}") }.sign(&[9; 32]).unwrap()
}

async fn received(db: &Db) -> i64 {
    db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM nostr_events WHERE kind = 1059", [], |r| r.get(0))?)).await.unwrap()
}

fn outbox(db: &Arc<Db>, relays: Vec<String>) -> Arc<MeshOutbox> {
    let client = Arc::new(P2pRelayClient::new(astro_sync::WsClient::new(Duration::from_secs(2)), None));
    Arc::new(MeshOutbox::new(db.clone(), client, relays, None))
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_station_slows_down_leaves_later_even_after_a_restart() {
    let (here, there) = (dir("a"), dir("b"));
    let bob = astro_nostr_proto::pubkey_of(&[2; 32]).unwrap();
    let (url, theirs) = station(&there, &bob, 3).await;
    let db = Arc::new(Db::open(&here.0.join("u.db"), 2).unwrap());
    let out = outbox(&db, vec![url.clone()]);
    for n in 0..12 {
        out.send(&bob, wrap(&bob, n)).await.unwrap();
    }
    let (arrived, waiting) = (received(&theirs).await, out.queued(&url).await);
    assert!(arrived >= 3 && waiting > 0, "{arrived} arrivées, {waiting} en attente");
    assert_eq!(arrived + waiting, 12, "aucune perdue");
    // Un message part tout de suite, sans prendre place derrière les fichiers.
    tokio::time::sleep(Duration::from_millis(250)).await;
    out.send_now(&bob, wrap(&bob, 100)).await.unwrap();
    assert_eq!((received(&theirs).await, out.queued(&url).await), (arrived + 1, waiting));
    // Redémarrage : la file est dans la base.
    drop(out);
    let out = outbox(&db, vec![url.clone()]);
    for _ in 0..40 {
        if out.queued(&url).await == 0 {
            break;
        }
        out.clone().pump().await;
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    assert_eq!((received(&theirs).await, out.queued(&url).await), (13, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn files_stop_short_of_the_limit_so_that_messages_still_pass() {
    let (here, there) = (dir("a"), dir("b"));
    let bob = astro_nostr_proto::pubkey_of(&[2; 32]).unwrap();
    let (url, theirs) = station(&there, &bob, 10).await;
    let db = Arc::new(Db::open(&here.0.join("u.db"), 2).unwrap());
    let out = outbox(&db, vec![url.clone()]);
    for n in 0..20 {
        out.send(&bob, wrap(&bob, n)).await.unwrap();
    }
    assert_eq!((received(&theirs).await, out.queued(&url).await), (6, 14), "six d'un coup sur les dix admises");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_dropped_a_silent_station_is_retried_and_week_old_wraps_are_forgotten() {
    let (here, there) = (dir("a"), dir("b"));
    let (bob, eve) = (astro_nostr_proto::pubkey_of(&[2; 32]).unwrap(), astro_nostr_proto::pubkey_of(&[3; 32]).unwrap());
    let (url, theirs) = station(&there, &bob, 10).await;
    let db = Arc::new(Db::open(&here.0.join("u.db"), 2).unwrap());
    let now = i64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()).unwrap();
    let silent = "ws://127.0.0.1:9";
    for (target, to, n, at) in [(url.as_str(), &eve, 1, now), (silent, &bob, 2, now), (silent, &bob, 3, now - 8 * 86_400)] {
        let w = wrap(to, n);
        db.writer()
            .execute("INSERT INTO outbox_later(id, target, recipient, wrap, created_at) VALUES (?1, ?2, ?3, ?4, ?5)", vec![w.id.clone().into(), target.to_owned().into(), to.clone().into(), serde_json::to_string(&w).unwrap().into(), at.into()])
            .await
            .unwrap();
    }
    let out = outbox(&db, Vec::new());
    out.clone().pump().await;
    assert_eq!((out.queued(&url).await, received(&theirs).await), (0, 0), "eve n'est pas hébergée là : refusée, abandonnée");
    assert_eq!(out.queued(silent).await, 1, "gardée tant qu'elle n'a pas sept jours");
    // Sans station connue, l'échec est dit tout de suite : rien n'est mis en file.
    assert!(out.send(&bob, wrap(&bob, 4)).await.is_err());
}
