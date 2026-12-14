//! Crawl N² clef par clef : contre un vrai relai `astro-relay` (authentification NIP-42 comprise) et contre un relai simulé.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use astro_db::Db;
use astro_nostr_proto::{Event, Filter};
use astro_relay::{DbCircle, Relay, RelayConfig, serve};
use astro_sync::{ClientError, CrawlConfig, Crawler, RelayClient, Signer, WsClient};
use common::*;

const STATION: [u8; 32] = [0x51; 32];
const STRANGER: [u8; 32] = [0x99; 32];

/// Relai source : une base remplie d'événements, servie par un vrai `astro-relay` dont la station est membre du cercle.
async fn source_relay(events: &[Event]) -> (String, TempDir, Arc<Db>) {
    let dir = TempDir::new("source");
    let db = open_db(&dir);
    host(&db, &STATION).await;
    for e in events {
        ingest(&db, e).await;
    }
    let circle = Arc::new(DbCircle::new());
    circle.refresh(&db).await.unwrap();
    let relay = Relay::new(db.clone(), circle, RelayConfig::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, relay));
    (url, dir, db)
}

fn did(secret: &[u8; 32], ts: u64, email: &str) -> Event {
    let h = hex(secret);
    let content = serde_json::json!({"id": format!("did:nostr:{h}"), "metadata": {"email": email}}).to_string();
    ev(secret, 30_800, ts, vec![t(&["d", "did"])], &content)
}

fn constellation() -> Vec<Event> {
    vec![
        follows(&ALICE, 100, &[&BOB]),
        ev(&ALICE, 0, 101, vec![], "{\"name\":\"alice\"}"),
        did(&ALICE, 102, "alice@example.org"),
        follows(&BOB, 200, &[&CAROL]),
        ev(&BOB, 1, 201, vec![], "note de bob"),
        ev(&BOB, 30_850, 202, vec![t(&["d", "economic-health"]), t(&["week", "2026-W43"]), t(&["health:status", "ok"])], ""),
        did(&CAROL, 300, "carol@example.org"),
        ev(&CAROL, 30_852, 301, vec![t(&["d", "n2-1-aaaaaaaa"]), t(&["p", &hex(&DAVE)]), t(&["amount", "7.5"]), t(&["prev", "genesis"]), t(&["t", "g1-n2"])], ""),
        ev(&CAROL, 1, 302, vec![], "note de carol"),
        // Hors cercle : ne doit jamais être répliqué.
        ev(&MALLORY, 1, 400, vec![], "spam"),
        // Privé : hors des kinds répliqués.
        ev(&BOB, 30_078, 203, vec![t(&["d", "prive"])], "secret"),
    ]
}

fn config(url: &str) -> CrawlConfig {
    CrawlConfig { relays: vec![url.to_owned()], fetch_timeout: Duration::from_secs(10), ..CrawlConfig::default() }
}

async fn count(db: &Db, sql: &'static str) -> i64 {
    db.readers().read(move |c| Ok(c.query_row(sql, [], |r| r.get(0))?)).await.unwrap()
}

#[tokio::test]
async fn crawl_discovers_n1_then_n2_and_projects_everything() {
    let (url, _src_dir, _src) = source_relay(&constellation()).await;
    let dir = TempDir::new("crawler");
    let db = open_db(&dir);
    host(&db, &ALICE).await;

    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    let crawler = Crawler::new(db.clone(), client, config(&url));
    let stats = crawler.run_until_stable(&[], 6).await.unwrap();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);

    // Alice (hébergée) → Bob (N1) → Carol (N2) : 8 événements répliqués (3 + 3 + 2 : d'un N2, ni notes ni articles) ; ni
    // Mallory, ni le privé.
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events").await, 8);
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events WHERE content = 'note de carol'").await, 0);
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events WHERE kind = 30078").await, 0);
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events WHERE content = 'spam'").await, 0);
    assert_eq!(stats.inserted, 8);

    assert_eq!(graph(&db).await, [row("alice", "bob", 1, None), row("alice", "carol", 2, Some("bob"))]);
    let did_rows: Vec<String> = db
        .readers()
        .read(|c| {
            let mut s = c.prepare("SELECT email||'|'||hosted FROM identities WHERE email IS NOT NULL ORDER BY email")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(did_rows, ["alice@example.org|1", "carol@example.org|0"]);
    assert_eq!(count(&db, "SELECT count(*) FROM ledger_n2 WHERE amount = '7.5'").await, 1, "ledger répliqué depuis un kind privé de la constellation (auth NIP-42)");
    assert_eq!(count(&db, "SELECT count(*) FROM kv WHERE scope = 'economic_health'").await, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM done WHERE key LIKE 'economic_health:%'").await, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM kv WHERE scope = 'crawl_cursor'").await, 3, "un curseur par clé et par relai");
}

#[tokio::test]
async fn a_second_crawl_is_idempotent_and_the_cursor_picks_up_new_events() {
    let (url, _src_dir, src) = source_relay(&constellation()).await;
    let dir = TempDir::new("crawler2");
    let db = open_db(&dir);
    host(&db, &ALICE).await;
    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    let crawler = Crawler::new(db.clone(), client, config(&url));
    crawler.run_until_stable(&[], 6).await.unwrap();

    let again = crawler.run_until_stable(&[], 6).await.unwrap();
    assert_eq!(again.inserted, 0, "rien de nouveau");
    // Le relai astroportd parle NIP-77 : la marge de relecture ne fait plus voyager un seul événement déjà connu.
    assert!(again.negentropy > 0, "lots réconciliés par Negentropy");
    assert_eq!((again.fetched, again.duplicates), (0, 0), "aucun événement retéléchargé");
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events").await, 8);

    // Un nouvel événement de Bob (N1) arrive sur le relai source.
    ingest(&src, &ev(&BOB, 1, 999, vec![], "nouvelle note")).await;
    let next = crawler.run_until_stable(&[], 6).await.unwrap();
    assert_eq!(next.inserted, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events").await, 9);
}

#[tokio::test]
async fn crawl_needs_a_station_key_inside_the_remote_circle() {
    let (url, _src_dir, _src) = source_relay(&constellation()).await;
    // Sans clé, le relai exige une authentification ; avec une clé étrangère, il la refuse (`restricted`).
    for (label, client) in [("sans clé", WsClient::new(Duration::from_secs(10))), ("clé étrangère", WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STRANGER)))] {
        let dir = TempDir::new("crawler3");
        let db = open_db(&dir);
        host(&db, &ALICE).await;
        let crawler = Crawler::new(db.clone(), client, config(&url));
        let stats = crawler.run_once(&[]).await.unwrap();
        // Le relai refuse le lot : il est relu en kinds publics seulement, et le refus est compté, pas tu.
        assert!(stats.errors.is_empty(), "{label} : {:?}", stats.errors);
        assert_eq!(stats.public_only, 1, "{label} : {stats:?}");
        assert!(stats.inserted > 0, "{label} : le public passe (profil, contacts, DID…)");
        let private = "SELECT count(*) FROM nostr_events WHERE kind NOT IN (0, 1, 3, 10002, 30023, 30800, 30850)";
        assert_eq!(count(&db, private).await, 0, "{label} : rien de privé sans clé dans le cercle distant");
        // Aucun curseur du lot complet : le jour où ce relai nous ouvre son cercle, le privé est rapatrié depuis le début. Le
        // lot public a le sien, distinct (`relai|clé|public`) : il ne relit pas tout l'historique public à chaque passage.
        assert_eq!(count(&db, "SELECT count(*) FROM kv WHERE scope = 'crawl_cursor' AND key NOT LIKE '%|public'").await, 0, "{label}");
        assert!(count(&db, "SELECT count(*) FROM kv WHERE scope = 'crawl_cursor' AND key LIKE '%|public'").await > 0, "{label}");
    }
}

#[tokio::test]
async fn bootstrap_from_seed_keys_on_an_empty_database() {
    let (url, _src_dir, _src) = source_relay(&constellation()).await;
    let dir = TempDir::new("crawler4");
    let db = open_db(&dir);
    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    let crawler = Crawler::new(db.clone(), client, config(&url));
    // Aucune identité hébergée : seule la clé d'amorçage est interrogée, et rien ne s'étend.
    let stats = crawler.run_until_stable(&[hex(&ALICE)], 4).await.unwrap();
    assert_eq!(stats.inserted, 3);
    assert!(graph(&db).await.is_empty(), "sans identité hébergée, pas de cercle");
    // Une fois Alice déclarée hébergée, un replay local reconstruit le cercle, et le crawl suivant l'étend.
    host(&db, &ALICE).await;
    astro_sync::replay_local(&db, 100).await.unwrap();
    assert_eq!(graph(&db).await, [row("alice", "bob", 1, None)]);
    crawler.run_until_stable(&[], 4).await.unwrap();
    assert_eq!(graph(&db).await.len(), 2);
}

/// Relai simulé en mémoire : respecte auteurs, kinds, `since`, `until` et `limit` ; renvoie en plus les `extra` aberrants.
struct MemoryRelay {
    events: Vec<Event>,
    extra: Vec<Event>,
}

impl RelayClient for MemoryRelay {
    async fn fetch(&self, _relay: &str, filter: &Filter) -> Result<Vec<Event>, ClientError> {
        let mut found: Vec<Event> = self.events.iter().filter(|e| filter.matches(e)).cloned().collect();
        found.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        found.truncate(filter.limit.unwrap_or(usize::MAX));
        found.extend(self.extra.iter().cloned());
        Ok(found)
    }
}

#[tokio::test]
async fn paging_walks_back_in_time_until_everything_is_fetched() {
    let events: Vec<Event> = (0..25).map(|i| ev(&BOB, 1, 1000 + i, vec![], &format!("note {i}"))).collect();
    let dir = TempDir::new("paging");
    let db = open_db(&dir);
    host(&db, &BOB).await;
    let cfg = CrawlConfig { relays: vec!["mem".into()], page_size: 10, ..CrawlConfig::default() };
    let crawler = Crawler::new(db.clone(), MemoryRelay { events, extra: vec![] }, cfg);
    let stats = crawler.run_once(&[]).await.unwrap();
    assert_eq!(stats.inserted, 25, "{stats:?}");
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events").await, 25);
}

#[tokio::test]
async fn hostile_relays_cannot_inject_other_authors_kinds_or_forgeries() {
    let good = ev(&BOB, 1, 100, vec![], "légitime");
    let other_author = ev(&MALLORY, 1, 101, vec![], "autre auteur");
    let other_kind = ev(&BOB, 30_078, 102, vec![], "kind non demandé");
    let mut forged = ev(&BOB, 1, 103, vec![], "falsifié");
    forged.content = "modifié après signature".into();
    let dir = TempDir::new("hostile");
    let db = open_db(&dir);
    host(&db, &BOB).await;
    let relay = MemoryRelay { events: vec![good], extra: vec![other_author, other_kind, forged] };
    let cfg = CrawlConfig { relays: vec!["mem".into()], ..CrawlConfig::default() };
    let stats = Crawler::new(db.clone(), relay, cfg).run_once(&[]).await.unwrap();
    assert_eq!((stats.fetched, stats.inserted, stats.rejected), (4, 1, 3), "{stats:?}");
    let contents: HashSet<String> = db
        .readers()
        .read(|c| {
            let mut s = c.prepare("SELECT content FROM nostr_events")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(contents, HashSet::from(["légitime".to_string()]));
}

#[tokio::test]
async fn replaceable_updates_and_late_older_versions_are_handled() {
    let dir = TempDir::new("replaceable");
    let db = open_db(&dir);
    host(&db, &ALICE).await;
    let v1 = follows(&ALICE, 100, &[&BOB]);
    let v2 = follows(&ALICE, 200, &[&CAROL]);
    let cfg = CrawlConfig { relays: vec!["mem".into()], ..CrawlConfig::default() };
    let relay = MemoryRelay { events: vec![v2.clone()], extra: vec![] };
    let crawler = Crawler::new(db.clone(), relay, cfg.clone());
    crawler.run_once(&[]).await.unwrap();
    assert_eq!(graph(&db).await, [row("alice", "carol", 1, None)]);
    // Un second relai, en retard, ne connaît que l'ancienne version : elle est écartée.
    let stale = Crawler::new(db.clone(), MemoryRelay { events: vec![v1], extra: vec![] }, CrawlConfig { relays: vec!["autre".into()], ..cfg });
    let stats = stale.run_once(&[]).await.unwrap();
    assert_eq!(stats.superseded, 1, "{stats:?}");
    assert_eq!(graph(&db).await, [row("alice", "carol", 1, None)]);
}

#[tokio::test]
async fn run_forever_stops_on_shutdown() {
    let dir = TempDir::new("forever");
    let db = open_db(&dir);
    let cfg = CrawlConfig { relays: vec![], ..CrawlConfig::default() };
    let crawler = Arc::new(Crawler::new(db, MemoryRelay { events: vec![], extra: vec![] }, cfg));
    let (stop, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crawler.run_forever(Duration::from_secs(3600), rx));
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.expect("arrêt attendu").unwrap();
}

/// Un relai qui refuse l'authentification : le crawl continu doit le DIRE, pas l'avaler.
struct Broken;

impl RelayClient for Broken {
    async fn fetch(&self, relay: &str, _filter: &Filter) -> Result<Vec<Event>, ClientError> {
        Err(ClientError::Connection(format!("{relay} injoignable")))
    }
}

#[tokio::test]
async fn the_continuous_loop_discovers_relays_each_pass_records_its_status_and_reports_failures() {
    let dir = TempDir::new("loop");
    let db = open_db(&dir);
    host(&db, &ALICE).await;
    let known = Arc::new(std::sync::Mutex::new(vec!["p2p://12D3A".to_owned()]));
    let reports = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (src, sink) = (known.clone(), reports.clone());
    let crawler = Arc::new(
        Crawler::new(db.clone(), Broken, CrawlConfig { relays: vec!["ws://fixe".into()], ..CrawlConfig::default() })
            .with_relay_source(Arc::new(move || src.lock().unwrap().clone()))
            .with_hook(Arc::new(move |r| sink.lock().unwrap().push((r.relays, r.result.as_ref().map(|s| s.errors.len()).map_err(Clone::clone))))),
    );
    assert_eq!(crawler.current_relays(), ["ws://fixe", "p2p://12D3A"]);
    let (stop, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crawler.clone().run_forever_after(Duration::from_millis(10), Duration::from_millis(30), rx));
    // Une station apparaît dans la constellation entre deux passages : elle est prise en compte au passage suivant.
    tokio::time::sleep(Duration::from_millis(150)).await;
    known.lock().unwrap().push("p2p://12D3B".to_owned());
    tokio::time::sleep(Duration::from_millis(250)).await;
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.expect("arrêt attendu").unwrap();
    let seen = reports.lock().unwrap().clone();
    assert!(seen.len() >= 3, "plusieurs passages : {seen:?}");
    assert_eq!(seen[0], (2, Ok(2)), "les deux relais sont en échec et le bilan le dit : {seen:?}");
    assert!(seen.iter().any(|(relays, _)| *relays == 3), "le nouveau relai est interrogé : {seen:?}");
    let status: String = db.readers().read(|c| Ok(c.query_row("SELECT value FROM kv WHERE scope = 'crawl_status' AND key = 'last'", [], |r| r.get(0))?)).await.unwrap();
    assert!(status.contains("\"errors\"") && status.contains("injoignable"), "{status}");
}

/// Mandataire TCP devant un relai : compte les connexions ouvertes (une par poignée de main WebSocket).
async fn counting_proxy(upstream: &str) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let target = upstream.trim_start_matches("ws://").to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = opened.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut inbound, _)) = listener.accept().await else { return };
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let target = target.clone();
            tokio::spawn(async move {
                let mut outbound = tokio::net::TcpStream::connect(target).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
            });
        }
    });
    (url, opened)
}

#[tokio::test]
async fn many_keys_on_one_relay_share_a_single_connection_per_pass() {
    // Huit auteurs : sept notes chacun, dont la moitié avant 1000 ; plus de quoi forcer plusieurs pages.
    let authors: Vec<[u8; 32]> = (1u8..=8).map(|i| [i; 32]).collect();
    let mut events = Vec::new();
    for (n, a) in authors.iter().enumerate() {
        for j in 0..7u64 {
            events.push(ev(a, 1, 900 + j * 50 + n as u64, vec![], &format!("note {n}-{j}")));
        }
    }
    let (relay_url, _src_dir, src) = source_relay(&events).await;
    let (url, opened) = counting_proxy(&relay_url).await;
    let dir = TempDir::new("one-conn");
    let db = open_db(&dir);
    let seeds: Vec<String> = authors.iter().map(hex).collect();
    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    // Pages de 10 : le lot de 8 clés (56 événements) remonte le temps sur plusieurs pages, sur la même connexion.
    let cfg = CrawlConfig { page_size: 10, ..config(&url) };
    let crawler = Crawler::new(db.clone(), client, cfg);
    let stats = crawler.run_once(&seeds).await.unwrap();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert_eq!(stats.inserted, 56, "aucun événement manqué : {stats:?}");
    assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 1, "8 clés vers un relai = 1 connexion");
    assert_eq!(count(&db, "SELECT count(*) FROM kv WHERE scope = 'crawl_cursor'").await, 8, "un curseur par clé et par relai");

    // Passage suivant : curseurs différents selon les clés, un nouvel événement pour l'une d'elles ; toujours une seule
    // connexion, et rien de manqué.
    ingest(&src, &ev(&authors[3], 1, 5000, vec![], "nouvelle")).await;
    let next = crawler.run_once(&seeds).await.unwrap();
    assert!(next.errors.is_empty(), "{:?}", next.errors);
    assert_eq!(next.inserted, 1, "{next:?}");
    assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn batches_are_bounded_and_each_cursor_only_follows_its_own_key() {
    // Lots de 2 clés au plus (borne `batch_keys`) : 5 clés → 3 lots, toujours une seule session.
    let authors: Vec<[u8; 32]> = (11u8..=15).map(|i| [i; 32]).collect();
    let events: Vec<Event> = authors.iter().enumerate().map(|(n, a)| ev(a, 1, 1000 + n as u64 * 100, vec![], "x")).collect();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    struct Spy {
        inner: MemoryRelay,
        seen: Arc<std::sync::Mutex<Vec<usize>>>,
    }
    impl RelayClient for Spy {
        async fn fetch(&self, relay: &str, filter: &Filter) -> Result<Vec<Event>, ClientError> {
            self.seen.lock().unwrap().push(filter.authors.as_ref().map_or(0, Vec::len));
            self.inner.fetch(relay, filter).await
        }
    }
    let dir = TempDir::new("lots");
    let db = open_db(&dir);
    let seeds: Vec<String> = authors.iter().map(hex).collect();
    let cfg = CrawlConfig { relays: vec!["mem".into()], batch_keys: 2, overlap_secs: 0, ..CrawlConfig::default() };
    let crawler = Crawler::new(db.clone(), Spy { inner: MemoryRelay { events, extra: vec![] }, seen: seen.clone() }, cfg);
    let stats = crawler.run_once(&seeds).await.unwrap();
    assert_eq!(stats.inserted, 5);
    let mut sizes = seen.lock().unwrap().clone();
    sizes.sort_unstable();
    assert_eq!(sizes, [1, 2, 2]);
    let cursors: Vec<String> = db
        .readers()
        .read(|c| {
            let mut s = c.prepare("SELECT value FROM kv WHERE scope = 'crawl_cursor' ORDER BY value")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(cursors, ["1000", "1100", "1200", "1300", "1400"], "chaque clé garde son propre curseur");
}

#[tokio::test]
async fn a_wanted_key_is_crawled_until_it_expires() {
    // Personne n'est hébergé ici : seules les clés demandées (`crawl_wanted`) sont synchronisées, celles non expirées.
    let (url, _src_dir, _src) = source_relay(&constellation()).await;
    let dir = TempDir::new("crawler-wanted");
    let db = open_db(&dir);
    let now = i64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()).unwrap();
    for (key, until) in [(hex(&ALICE), now + 3600), (hex(&CAROL), now - 1), ("pas-une-clé".to_owned(), now + 3600)] {
        db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, 0)", vec![astro_sync::WANTED_SCOPE.to_owned().into(), key.into(), until.to_string().into()]).await.unwrap();
    }
    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    let crawler = Crawler::new(db.clone(), client, config(&url));
    assert_eq!(crawler.targets().await.unwrap(), [hex(&ALICE)], "Carol a expiré, la clé mal formée est ignorée");
    crawler.run_once(&[]).await.unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events WHERE kind = 3").await, 1, "la liste de contacts d'Alice est rapatriée");
}

const COOP: [u8; 32] = [0xC0; 32];

/// Les témoins de Ğ1Billets (kind 31903 signé par la clé de la coopérative) doivent atteindre **toutes** les stations de la
/// constellation : c'est là que se lisent la date de fin, le retour automatique et le lieu exigé d'un billet « à destination ».
/// Une station qui ne les a pas laisserait encaisser n'importe où un billet ciblé.
#[tokio::test]
async fn billet_witnesses_of_the_coop_key_reach_the_other_stations() {
    let witness = ev(&COOP, 31_903, 500, vec![t(&["d", "billet:g1abc"]), t(&["p", &hex(&ALICE)]), t(&["a", "50"]), t(&["m", "require"])], "{\"n\":\"\",\"g\":\"chiffré\"}");
    let scan = ev(&COOP, 31_903, 501, vec![t(&["d", "billet-scan:g1abc"]), t(&["p", &hex(&ALICE)])], "chiffré pour l'émetteur");
    // Une autre clé du cercle qui publie du 31903 privé ne doit pas, elle, être rapatriée par ce chemin (chiffré pour son membre).
    let private = ev(&BOB, 31_903, 502, vec![t(&["d", "ai"])], "chiffré pour bob");
    let src_dir = TempDir::new("coop-source");
    let src = open_db(&src_dir);
    host(&src, &STATION).await;
    for e in [&witness, &scan, &private] {
        ingest(&src, e).await;
    }
    let circle = Arc::new(DbCircle::new());
    circle.refresh(&src).await.unwrap();
    circle.add_station_key(hex(&COOP)); // comme `serve` : la clé coopérative appartient au cercle du relai
    let relay = Relay::new(src.clone(), circle, RelayConfig::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, relay));

    let dir = TempDir::new("coop-dest");
    let db = open_db(&dir);
    host(&db, &ALICE).await;
    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    let stats = Crawler::new(db.clone(), client, config(&url)).run_once(&[hex(&COOP)]).await.unwrap();
    assert!(stats.errors.is_empty(), "{stats:?}");
    let q = |sql: String| -> &'static str { Box::leak(sql.into_boxed_str()) };
    assert_eq!(count(&db, q(format!("SELECT count(*) FROM nostr_events WHERE kind = 31903 AND pubkey = '{}'", hex(&COOP)))).await, 2, "témoin et position de scan répliqués : {stats:?}");
    assert_eq!(count(&db, q(format!("SELECT count(*) FROM nostr_events WHERE pubkey = '{}'", hex(&BOB)))).await, 0, "le 31903 d'un membre n'est pas rapatrié par ce chemin");
}

/// La récupération à la demande d'un scan : `sync_key` sur la clé de la coopérative ramène ses témoins (kind 31903), ce que ne fait
/// pas une clé quelconque suivie comme un ami.
#[tokio::test]
async fn syncing_the_coop_key_on_demand_brings_its_billet_witnesses() {
    let witness = ev(&COOP, 31_903, 700, vec![t(&["d", "billet:g1xyz"]), t(&["p", &hex(&ALICE)]), t(&["a", "50"]), t(&["m", "require"])], "{\"n\":\"\",\"g\":\"chiffré\"}");
    let src_dir = TempDir::new("pull-source");
    let src = open_db(&src_dir);
    host(&src, &STATION).await;
    ingest(&src, &witness).await;
    let circle = Arc::new(DbCircle::new());
    circle.refresh(&src).await.unwrap();
    circle.add_station_key(hex(&COOP));
    let relay = Relay::new(src.clone(), circle, RelayConfig::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, relay));
    let dir = TempDir::new("pull-dest");
    let db = open_db(&dir);
    host(&db, &ALICE).await;
    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    let crawler = Crawler::new(db.clone(), client, config(&url)).with_extra_keys(vec![hex(&COOP)]);
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events WHERE kind = 31903").await, 0, "rien d'ici avant le scan");
    let stats = crawler.sync_key(&url, &hex(&COOP)).await.unwrap();
    assert_eq!(stats.inserted, 1, "{stats:?}");
    assert_eq!(count(&db, "SELECT count(*) FROM nostr_events WHERE kind = 31903").await, 1);
}

/// Inscription : le DID d'un simple membre d'une station sœur, hors de tout cercle, est trouvé par son adresse exacte sur
/// un vrai relai (recherche plein texte du DID public). Une adresse qui n'en est que le début, un DID qui se dit d'un autre
/// auteur ou une adresse inconnue ne ramènent rien ; un relai injoignable est compté comme muet.
#[tokio::test]
async fn an_email_is_found_in_the_did_of_a_member_of_a_sister_station() {
    let fake = serde_json::json!({"id": format!("did:nostr:{}", hex(&DAVE)), "metadata": {"email": "frenault@linkeo.com"}}).to_string();
    let usurper = ev(&MALLORY, 30_800, 103, vec![t(&["d", "did"])], &fake);
    let events = vec![did(&BOB, 100, "Frenault@Linkeo.com"), did(&CAROL, 101, "frenault@linkeo.community"), did(&ERIN, 102, "autre@linkeo.com"), usurper];
    let (url, _src_dir, _src) = source_relay(&events).await;
    let dir = TempDir::new("email-did");
    let db = open_db(&dir);
    host(&db, &ALICE).await;
    let client = WsClient::new(Duration::from_secs(10)).with_signer(Signer::new(STATION));
    let cfg = CrawlConfig { relays: vec![url.clone(), "ws://127.0.0.1:9".into()], fetch_timeout: Duration::from_secs(10), ..CrawlConfig::default() };
    let crawler = Crawler::new(db.clone(), client, cfg);

    let probe = crawler.pull_email_dids(" FRENAULT@linkeo.com ", Duration::from_secs(5)).await;
    assert_eq!(probe, astro_sync::EmailProbe { asked: 2, answered: 1, found: 1, error: None });
    let rows: Vec<String> = db
        .readers()
        .read(|c| {
            let mut s = c.prepare("SELECT email||'|'||hosted FROM identities WHERE email IS NOT NULL ORDER BY email")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(rows, ["Frenault@Linkeo.com|0"], "seul le DID de Bob, projeté comme compte d'ailleurs");
    // Déjà connu : rien de neuf, mais toujours trouvé.
    assert_eq!(crawler.pull_email_dids("frenault@linkeo.com", Duration::from_secs(5)).await.found, 1);
    assert_eq!(crawler.pull_email_dids("personne@linkeo.com", Duration::from_secs(5)).await.found, 0);
    // Une adresse vide ou avec des espaces n'interroge personne.
    assert_eq!(crawler.pull_email_dids("a b@c.d", Duration::from_secs(5)).await.asked, 0);
}
