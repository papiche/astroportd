//! Interface web de bout en bout, sur une vraie base et un vrai WebDAV : négociation de `/`, API authentifiée,
//! album et pagination, partage par lien magique, visages, flux SSE, console de BRO (avec un faux Ollama HTTP).

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use astro_bro::{AnyEmbedder, MemoryStore, OllamaClient};
use astro_core::ActivityBus;
use astro_crypto::{KeySource, StaticKeySource};
use astro_dav::auth::derive_dav_token;
use astro_dav::{DavConfig, DavState, FsBlobStore, ManifestPublisher};
use astro_db::{Db, SqliteReplayStore};
use astro_p2p::routing::Hardware;
use astro_relay::{DbCircle, Relay, RelayConfig};
use astroportd::station::{StationDeps, StationInfo, StationServices};
use astroportd::ui_backend::StationUi;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use http_body_util::BodyExt;
use rusqlite::types::Value as V;
use serde_json::{Value, json};
use tower::ServiceExt;

const SECRET: &[u8] = b"secret-de-station-pour-les-tests";
const ALICE: [u8; 32] = [0xA1; 32];
const BOB: [u8; 32] = [0xB2; 32];

fn percent(seg: &str) -> String {
    seg.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn hex(s: &[u8; 32]) -> String {
    astro_nostr_proto::pubkey_of(s).unwrap()
}

fn basic(email: &str, secret: &[u8; 32]) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{email}:{}", derive_dav_token(SECRET, &hex(secret)))))
}

struct Bench {
    app: Router,
    db: Arc<Db>,
    bus: ActivityBus,
    dir: std::path::PathBuf,
    chat: Arc<astroportd::chat::Chat>,
    rooms: Arc<astroportd::plane_room::Rooms>,
}

impl Bench {
    /// `GET` d'une route de l'API avec un compte.
    async fn get(&self, uri: &str, auth: &str) -> (StatusCode, Value) {
        api(&self.app, Method::GET, uri, auth, None).await
    }

    /// `POST` JSON.
    async fn post(&self, uri: &str, auth: &str, body: Value) -> (StatusCode, Value) {
        api(&self.app, Method::POST, uri, auth, Some(body)).await
    }

    /// `POST` sans corps.
    async fn post_empty(&self, uri: &str, auth: &str) -> (StatusCode, Value) {
        api(&self.app, Method::POST, uri, auth, None).await
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn bench(tag: &str, ollama: Option<&str>) -> Bench {
    bench_with(tag, ollama, |_| {}, None).await
}

async fn bench_with(tag: &str, ollama: Option<&str>, tune: impl FnOnce(&mut DavConfig), swarm_dir: Option<std::path::PathBuf>) -> Bench {
    bench_planes(tag, ollama, tune, swarm_dir, Vec::new()).await
}

/// Comme [`bench_with`], la station servant aussi les plans `siblings` (plusieurs UPlanet).
async fn bench_planes(tag: &str, ollama: Option<&str>, tune: impl FnOnce(&mut DavConfig), swarm_dir: Option<std::path::PathBuf>, siblings: Vec<astroportd::person_keys::Sibling>) -> Bench {
    let dir = std::env::temp_dir().join(format!("astroportd-ui-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("uplanet.db"), 2).unwrap());
    for (secret, role, email) in [(&ALICE, "multipass", "alice@example.org"), (&BOB, "captain", "bob@example.org")] {
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, ?2, ?3, 1)", vec![V::Text(hex(secret)), V::Text(role.into()), V::Text(email.into())]).await.unwrap();
    }
    let blobs = Arc::new(FsBlobStore::open(dir.join("blobs")).unwrap());
    let keys: Arc<dyn KeySource> = Arc::new(StaticKeySource::new().with(ALICE).with(BOB));
    let publisher = ManifestPublisher::spawn(db.clone(), blobs.clone(), keys, Duration::from_secs(3600));
    let mut config = DavConfig::new(SECRET.to_vec());
    tune(&mut config);
    let dav = Arc::new(DavState { db: db.clone(), blobs, replay: Arc::new(SqliteReplayStore::in_memory().unwrap()), publisher: Some(publisher), config, on_upload: None });
    let bus = ActivityBus::new();
    let info = StationInfo { node_hex: hex(&[1; 32]), peer_id: Some("12D3KooWTest".into()), domain: Some("station.test".into()), started: Instant::now() };
    let services = Arc::new(StationServices::new(StationDeps { db: db.clone(), info, nostr_dir: None, chain: None, hardware: Hardware { vram_gb: 24.0, cpu_cores: 16, ram_gb: 64.0 }, p2p: None, weekly_rent_cents: 100, activity: bus.clone(), swarm_dir, origin: Some((45.76, 4.83)), exposed: vec!["comfyui".into(), "ssh".into()], weekly_costs_cents: 0, uplanet_name: "0".repeat(64) }));
    let client = ollama.map(|url| Arc::new(OllamaClient::new(url, "bge-m3", "llama3.2", Duration::from_secs(5))));
    let memory = client.as_ref().map(|o| Arc::new(MemoryStore::new(db.clone(), Arc::new(AnyEmbedder::Ollama(o.clone())), o.clone(), Some(bus.clone()))));
    let registrar = Arc::new(astroportd::register::Registrar::new(db.clone(), dir.join("nostr"), "0".repeat(64), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    let links = Arc::new(astroportd::identity_links::IdentityLinks::new(db.clone(), dav.clone(), None, None));
    // Les invitations signent avec la clé du compte : celle d'Alice est rangée comme le fait la station (`.secret.nostr`).
    std::fs::create_dir_all(dir.join("nostr/alice@example.org")).unwrap();
    let nsec = bech32::encode::<bech32::Bech32>(bech32::Hrp::parse("nsec").unwrap(), &ALICE).unwrap();
    std::fs::write(dir.join("nostr/alice@example.org/.secret.nostr"), format!("NSEC={nsec}; NPUB=x; HEX={}\n", hex(&ALICE))).unwrap();
    std::fs::write(dir.join("nostr/alice@example.org/.pass"), "123456\n").unwrap();
    std::fs::create_dir_all(dir.join("nostr/bob@example.org")).unwrap();
    let nsec = bech32::encode::<bech32::Bech32>(bech32::Hrp::parse("nsec").unwrap(), &BOB).unwrap();
    std::fs::write(dir.join("nostr/bob@example.org/.secret.nostr"), format!("NSEC={nsec}; NPUB=x; HEX={}\n", hex(&BOB))).unwrap();
    // Deux stations de test se parlent en local : adresses privées et http admis pour les appels de station à station.
    let mut local = astroportd::fetch::FetchLimits::new(256 * 1024);
    local.allow_private = true;
    let relay = Arc::new(astroportd::p2p_relay::P2pRelayClient::new(astro_sync::WsClient::new(Duration::from_secs(1)), None));
    let outbox = Arc::new(astroportd::mesh_outbox::MeshOutbox::new(db.clone(), relay, Vec::new(), None));
    let sharing = Arc::new(astroportd::sharing::Sharing::new(db.clone(), Arc::new(astro_crypto::FileKeySource::new(dir.join("nostr"))), outbox, None, Some("12D3KooWTest".into())));
    let invites = Arc::new(astroportd::invites::Invites::new(db.clone(), dav.blobs.clone(), Arc::new(astro_crypto::FileKeySource::new(dir.join("nostr"))), registrar.clone(), Arc::new(|_| Box::pin(async { Ok(()) }))).with_links(links.clone()).with_remote(sharing).with_fetch_limits(local));
    let circle = Arc::new(DbCircle::new());
    circle.refresh(&db).await.unwrap();
    let relay = Relay::new(db.clone(), circle, RelayConfig::default());
    // Le registre des agents passe par le vrai relai (stockage + projection), comme sur une station.
    let (agents, member_ai, relay_publish) = {
        let relay = relay.clone();
        let publish: astroportd::register::PublishFn = Arc::new(move |e| {
            let relay = relay.clone();
            Box::pin(async move {
                let (ok, why) = relay.publish_local(&e).await;
                if ok { Ok(()) } else { Err(why) }
            })
        });
        let keys = || Arc::new(StaticKeySource::new().with(ALICE).with(BOB));
        (Arc::new(astroportd::agents::Agents::new(db.clone(), keys(), publish.clone()).with_activity(bus.clone())), Arc::new(astroportd::member_ai::MemberAi::new(db.clone(), keys(), publish.clone())), publish)
    };
    let people = {
        let relay = relay.clone();
        let publish: astroportd::register::PublishFn = Arc::new(move |e| {
            let relay = relay.clone();
            Box::pin(async move {
                let (ok, why) = relay.publish_local(&e).await;
                if ok { Ok(()) } else { Err(why) }
            })
        });
        Arc::new(astroportd::person_keys::PersonKeys::new(db.clone(), "origin".into(), siblings.clone(), Arc::new(StaticKeySource::new().with(ALICE).with(BOB)), publish))
    };
    let (chat, floor_keys) = {
        // Relai local pour tous : Alice et Bob sont hébergés ici, les enveloppes entrent par le vrai relai.
        let relay = relay.clone();
        let local: astroportd::chat::DeliverFn = Arc::new(move |_to, e| {
            let relay = relay.clone();
            Box::pin(async move {
                let (ok, why) = relay.publish_local(&e).await;
                if ok { Ok(()) } else { Err(why) }
            })
        });
        let fk = Arc::new(astroportd::floor_keys::FloorKeys::new(db.clone(), Arc::new(StaticKeySource::new().with(ALICE).with(BOB)), local.clone()));
        (Arc::new(astroportd::chat::Chat::new(db.clone(), Arc::new(StaticKeySource::new().with(ALICE).with(BOB)), local.clone(), local, bus.clone()).with_people(people.clone()).with_floor_keys(fk.clone())), fk)
    };
    let wallet_publish = relay_publish.clone();
    let account_svc = Arc::new(astroportd::account::AccountService::new(db.clone(), dir.join("nostr"), Arc::new(StaticKeySource::new().with(ALICE).with(BOB)), SECRET.to_vec(), relay_publish, None).with_activity(bus.clone()));
    let address_book = Arc::new(astroportd::address_book::AddressBook::new(db.clone(), dav.clone(), links.clone(), Some(account_svc.clone())));
    let site = Arc::new(astroportd::public_site::Site::new(dav.clone(), "ConstellationDeTest".into()));
    let mut local_fetch = astroportd::fetch::FetchLimits::new(64 * 1024);
    local_fetch.allow_private = true;
    let wallets = Arc::new(astroportd::wallet_offer::WalletOffers::new(db.clone(), siblings, Arc::new(StaticKeySource::new().with(ALICE).with(BOB)), None).with_fetch_limits(local_fetch.clone()).with_publisher(wallet_publish).with_history(Arc::new(|wallet, after| Box::pin(async move { Ok(json!({ "items": [{ "id": "t1", "at": 1_790_000_000, "dir": "in", "zen_cents": 500, "other": wallet, "after": after }], "next": null, "indexer": true })) }))));
    let rooms = Arc::new(astroportd::plane_room::Rooms::new(db.clone(), Arc::new(StaticKeySource::new().with(ALICE).with(BOB)), wallets.clone(), None).with_fetch_limits(local_fetch).with_alerts(bus.clone(), None));
    let ui = StationUi::new(services, dav.clone(), memory, client, true).with_hello(Arc::new(astroportd::hello::Hello::new(db.clone(), bus.clone()))).with_stations(Arc::new(astroportd::beacon::Stations::new(db.clone(), "ConstellationDeTest".into(), Some("12D3KooWTest".into())))).with_feedback(Arc::new(astroportd::feedback::Feedback::new(db.clone(), "ConstellationDeTest".into(), bus.clone()))).with_oc(Arc::new(astroportd::oc_member::OcMember::new(db.clone(), "ConstellationDeTest".into()))).with_site(site.clone()).with_planes_home(dir.join("home")).with_unit_exe(std::path::PathBuf::from("/usr/bin/astroportd")).with_agents(agents).with_ai(member_ai).with_registrar(registrar).with_wallet_offers(wallets).with_rooms(rooms.clone()).with_invites(invites.clone()).with_floor_keys(floor_keys).with_welcome(Arc::new(astroportd::welcome::Welcome::new(db.clone(), invites, Some(bus.clone())))).with_account(account_svc).with_book(address_book).with_chat(chat.clone()).with_people(people).with_contacts(links).with_coop(
        Arc::new(|| Box::pin(async { Ok(json!({ "exists": false, "sections": [] })) })),
        Arc::new(|values| Box::pin(async move { Ok(json!({ "saved": values.keys().collect::<Vec<_>>() })) })),
    ).with_admin(Arc::new(|section, body| Box::pin(async move {
        match (section.as_str(), body) {
            ("face", None) => Ok(json!({ "mode": "off" })),
            ("face", Some(b)) if b["mode"] == "gpu" => Err("mode attendu : off, local ou remote".into()),
            ("face", Some(b)) => Ok(b),
            _ => Err(format!("section inconnue : {section}")),
        }
    })));
    let app = astro_dav::router(dav.clone())
        .merge(astroportd::media::router(dav))
        .merge(site.clone().router())
        .merge(relay.router())
        .merge(astro_ui::web::static_router())
        .merge(ui.into_router(bus.clone(), Some("https://station.test".into())))
        .layer(axum::middleware::from_fn(astro_ui::web::negotiate));
    Bench { app, db, bus, dir, chat, rooms }
}

async fn call(app: &Router, method: Method, uri: &str, auth: Option<&str>, headers: &[(&str, &str)], body: Vec<u8>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri).header(header::HOST, "station.test");
    if let Some(a) = auth {
        req = req.header(header::AUTHORIZATION, a);
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

async fn api(app: &Router, method: Method, uri: &str, auth: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (headers, bytes): (&[(&str, &str)], Vec<u8>) = match body {
        Some(v) => (&[("content-type", "application/json")], v.to_string().into_bytes()),
        None => (&[], Vec::new()),
    };
    let (s, _, b) = call(app, method, uri, Some(auth), headers, bytes).await;
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn put(app: &Router, auth: &str, path: &str, data: &[u8]) {
    // Les dossiers parents sont créés (MKCOL), comme le ferait un client WebDAV.
    let mut dir = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()).collect::<Vec<_>>().split_last().map_or(&[][..], |(_, init)| init) {
        dir = format!("{dir}/{part}");
        let url: String = format!("/dav{dir}").split('/').map(percent).collect::<Vec<_>>().join("/");
        let (s, ..) = call(app, Method::from_bytes(b"MKCOL").unwrap(), &url, Some(auth), &[], vec![]).await;
        assert!(s.is_success() || s == StatusCode::METHOD_NOT_ALLOWED, "MKCOL {dir} : {s}");
    }
    let url: String = format!("/dav{path}").split('/').map(percent).collect::<Vec<_>>().join("/");
    let (s, ..) = call(app, Method::PUT, &url, Some(auth), &[], data.to_vec()).await;
    assert!(s.is_success(), "PUT {path} : {s}");
}

#[tokio::test(flavor = "multi_thread")]
async fn root_serves_the_app_to_browsers_and_nip11_to_nostr_clients() {
    let b = bench("root", None).await;
    let (s, h, body) = call(&b.app, Method::GET, "/", None, &[("accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.8")], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("<title>MULTIPASS</title>"));
    assert!(h[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("default-src 'none'"));
    let (s, _, body) = call(&b.app, Method::GET, "/", None, &[("accept", "application/nostr+json")], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("\"software\":\"astroportd\""), "NIP-11 conservé : {}", String::from_utf8_lossy(&body));
    let (s, h, js) = call(&b.app, Method::GET, "/ui/app.js", None, &[], vec![]).await;
    assert_eq!((s, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "text/javascript; charset=utf-8"));
    assert!(js.len() < 40 * 1024);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_api_requires_a_hosted_account_and_isolates_owners() {
    let b = bench("auth", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    assert_eq!(b.get("/api/v1/me", "Basic bm9wZTpub3Bl").await.0, StatusCode::UNAUTHORIZED);
    let (s, me) = b.get("/api/v1/me", &alice).await;
    assert_eq!((s, me["email"].as_str(), me["captain"].as_bool()), (StatusCode::OK, Some("alice@example.org"), Some(false)));
    assert_eq!(b.get("/api/v1/me", &bob).await.1["captain"], true);

    put(&b.app, &alice, "/Photos/vacances.jpg", b"\xff\xd8\xff pas vraiment un jpeg").await;
    put(&b.app, &alice, "/Documents/contrat.pdf", b"%PDF-1.4 secret").await;
    let (s, list) = b.get("/api/v1/ucloud/list?path=/", &alice).await;
    assert_eq!(s, StatusCode::OK);
    let names: Vec<&str> = list["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Documents", "Photos"], "dossiers triés");
    assert_eq!(list["dav"], "/dav");
    let (_, photos) = b.get("/api/v1/ucloud/list?path=/Photos", &alice).await;
    assert_eq!((photos["entries"][0]["name"].as_str(), photos["entries"][0]["mime"].as_str()), (Some("vacances.jpg"), Some("image/jpeg")));
    // Bob ne voit rien d'Alice ; chemin piégé et dossier absent refusés proprement.
    assert_eq!(b.get("/api/v1/ucloud/list?path=/Photos", &bob).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.get("/api/v1/ucloud/list?path=/../etc", &alice).await.0, StatusCode::BAD_REQUEST);
    // Le fichier est déchiffré par la station au téléchargement.
    let (s, _, bytes) = call(&b.app, Method::GET, "/dav/Photos/vacances.jpg", Some(&alice), &[], vec![]).await;
    assert_eq!((s, bytes.as_slice()), (StatusCode::OK, &b"\xff\xd8\xff pas vraiment un jpeg"[..]));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_dashboard_reports_the_station_the_relay_and_the_sovereignty_widget() {
    let b = bench("dash", None).await;
    let alice = basic("alice@example.org", &ALICE);
    put(&b.app, &alice, "/a.txt", b"bonjour").await;
    put(&b.app, &alice, "/b.txt", b"le monde").await;
    let (s, d) = b.get("/api/v1/dashboard", &alice).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!((d["station"]["domain"].as_str(), d["station"]["peer_id"].as_str()), (Some("station.test"), Some("12D3KooWTest")));
    assert_eq!(d["p2p"]["enabled"], false);
    assert_eq!((d["p2p"]["score"].as_f64(), d["p2p"]["tier"].as_str()), (Some(160.0), Some("Brain")));
    assert_eq!(d["sovereignty"]["encrypted_files"], 2);
    assert_eq!(d["sovereignty"]["encrypted_bytes"], 7 + 8);
    assert!(d["balance"]["error"].as_str().unwrap().contains("Ğ1"), "solde indisponible dit clairement : {d}");
    assert!(d["energy"]["weeks"].is_null() && d["energy"]["max_weeks"] == 12.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_album_paginates_without_losing_photos_that_share_a_timestamp() {
    let b = bench("album", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    // 3 photos de la même seconde, 3 plus anciennes, 1 vidéo d'appareil photo (reste dans l'album), 1 vidéo rangée ailleurs (va à la Médiathèque), 1 document (exclu), 1 sans contenu (exclue).
    let rows: Vec<(String, &str, i64, Option<&str>)> = [("t1", "image/jpeg", 5000), ("t2", "image/jpeg", 5000), ("t3", "image/png", 5000), ("v", "video/mp4", 5000), ("o1", "image/jpeg", 4000), ("o2", "image/jpeg", 3000), ("o3", "image/jpeg", 2000), ("doc", "application/pdf", 6000)]
        .iter()
        .map(|(n, m, t)| (format!("/Album/{n}"), *m, *t, Some("QmCid")))
        .chain([("/Album/vide".to_owned(), "image/jpeg", 7000, None), ("/DCIM/Camera/t4".to_owned(), "video/mp4", 5000, Some("QmCid"))])
        .collect();
    for (path, mime, t, cid) in rows {
        db_insert(&b.db, &hex(&ALICE), &path, mime, t, cid).await;
    }
    let mut seen = Vec::new();
    let mut before: Option<i64> = None;
    for _ in 0..10 {
        let q = before.map_or("limit=2".to_owned(), |t| format!("limit=2&before={t}"));
        let (s, page) = b.get(&format!("/api/v1/ucloud/photos?{q}"), &alice).await;
        assert_eq!(s, StatusCode::OK);
        seen.extend(page["items"].as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap().to_owned()));
        match page["next"].as_i64() {
            Some(t) => before = Some(t),
            None => break,
        }
    }
    assert_eq!(seen, ["/Album/t1", "/Album/t2", "/Album/t3", "/DCIM/Camera/t4", "/Album/o1", "/Album/o2", "/Album/o3"], "ordre antéchronologique, ex æquo complets, rien en double");
    assert!(b.get("/api/v1/ucloud/photos", &bob).await.1["items"].as_array().unwrap().is_empty());
}

async fn db_insert(db: &Db, owner: &str, path: &str, mime: &str, t: i64, cid: Option<&str>) {
    let parent = path.rsplit_once('/').map_or("/", |(p, _)| p).to_owned();
    db.writer()
        .execute(
            "INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, data) VALUES (?1, ?2, ?3, 'file', ?4, ?5, 10, ?6, '{}')",
            vec![V::Text(owner.into()), V::Text(path.into()), V::Text(parent), cid.map_or(V::Null, |c| V::Text(c.into())), V::Text(mime.into()), V::Integer(t)],
        )
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_trash_keeps_files_thirty_days_and_gives_them_back() {
    let b = bench("trash", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    put(&b.app, &alice, "/Docs/contrat.pdf", b"%PDF-1.4 secret").await;
    put(&b.app, &alice, "/Docs/Sous/note.txt", b"une note").await;
    put(&b.app, &alice, "/Public/affiche.txt", b"tout le monde").await;
    // Un lien magique sur la note : elle est « vue » par un lien.
    assert_eq!(b.post("/api/v1/ucloud/share", &alice, json!({ "paths": ["/Docs/Sous/note.txt"] })).await.0, StatusCode::OK);

    // Liste enrichie : quota, corbeille, qui voit chaque fichier.
    let (_, root) = b.get("/api/v1/ucloud/list?path=/", &alice).await;
    assert_eq!((root["quota"]["used"].as_u64(), root["trash"].as_u64()), (Some(15 + 8 + 13), Some(0)), "{root}");
    assert!(root["quota"]["total"].as_u64().unwrap() > 0);
    let public = root["entries"].as_array().unwrap().iter().find(|e| e["name"] == "Public").unwrap();
    assert_eq!(public["seen"], json!(["public"]));
    let (_, sous) = b.get("/api/v1/ucloud/list?path=/Docs/Sous", &alice).await;
    assert_eq!((&sous["entries"][0]["seen"], &sous["entries"][0]["thumb"], &sous["entries"][0]["from"]), (&json!(["link"]), &json!(false), &Value::Null));
    let (s, who) = b.get("/api/v1/ucloud/audience?path=/Docs/Sous/note.txt", &alice).await;
    assert_eq!((s, who["public"].as_bool(), who["link"].is_i64(), who["invite"].is_null(), who["friends"].as_array().map(Vec::len)), (StatusCode::OK, Some(false), true, true, Some(0)), "{who}");
    assert_eq!(b.get("/api/v1/ucloud/audience?path=/Docs/Sous/note.txt", &bob).await.0, StatusCode::NOT_FOUND, "rien chez Bob");
    let (_, recent) = b.get("/api/v1/ucloud/recent?limit=2", &alice).await;
    assert_eq!(recent["items"].as_array().map(Vec::len), Some(2), "{recent}");

    // Mise à la corbeille : refus explicites pour la racine et les dossiers réservés, le reste part.
    let (s, v) = b.post("/api/v1/ucloud/trash", &alice, json!({ "paths": ["/Docs", "/", "/_", "/Absent"] })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let id = v["trashed"][0]["id"].as_i64().unwrap();
    assert_eq!(v["trashed"], json!([{ "id": id, "path": "/Docs" }]));
    assert_eq!(v["failed"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect::<Vec<_>>(), ["/", "/_", "/Absent"]);
    assert!(v["failed"].as_array().unwrap().iter().all(|f| f["error"].as_str().is_some_and(|e| !e.is_empty())));
    let (_, root) = b.get("/api/v1/ucloud/list?path=/", &alice).await;
    assert_eq!(root["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Public"]);
    assert_eq!((root["quota"]["used"].as_u64(), root["trash"].as_u64()), (Some(36), Some(1)), "la corbeille compte dans le quota");
    assert_eq!(call(&b.app, Method::GET, "/dav/Docs/contrat.pdf", Some(&alice), &[], vec![]).await.0, StatusCode::NOT_FOUND);
    let (_, recent) = b.get("/api/v1/ucloud/recent", &alice).await;
    assert_eq!(recent["items"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap()).collect::<Vec<_>>(), ["/Public/affiche.txt"]);
    let (_, bin) = b.get("/api/v1/ucloud/trash", &alice).await;
    assert_eq!(bin["retention_days"], 30);
    let item = &bin["items"][0];
    assert_eq!((item["id"].as_i64(), item["path"].as_str(), item["name"].as_str(), item["type"].as_str(), item["size"].as_u64()), (Some(id), Some("/Docs"), Some("Docs"), Some("dir"), Some(23)));
    assert_eq!(item["expires"].as_i64().unwrap() - item["at"].as_i64().unwrap(), 30 * 86_400);
    assert_eq!(b.get("/api/v1/ucloud/trash", &bob).await.1["items"], json!([]), "la corbeille d'Alice n'est pas à Bob");

    // Bob ne peut ni restaurer ni vider l'élément d'Alice.
    let (_, v) = b.post("/api/v1/ucloud/trash/restore", &bob, json!({ "ids": [id] })).await;
    assert_eq!((v["restored"].as_array().map(Vec::len), v["failed"][0]["id"].as_i64()), (Some(0), Some(id)));
    assert_eq!(b.post("/api/v1/ucloud/trash/empty", &bob, json!({ "ids": [id] })).await.1["removed"], 0);

    // Un nouveau /Docs a pris la place : la restauration choisit « Docs (2) », et les fichiers se relisent.
    put(&b.app, &alice, "/Docs/autre.txt", b"x").await;
    let (_, v) = b.post("/api/v1/ucloud/trash/restore", &alice, json!({ "ids": [id] })).await;
    assert_eq!(v["restored"], json!([{ "id": id, "path": "/Docs (2)" }]), "{v}");
    let (s, _, bytes) = call(&b.app, Method::GET, "/dav/Docs%20(2)/contrat.pdf", Some(&alice), &[], vec![]).await;
    assert_eq!((s, bytes.as_slice()), (StatusCode::OK, &b"%PDF-1.4 secret"[..]));
    assert_eq!(b.get("/api/v1/ucloud/list?path=/", &alice).await.1["trash"], 0);

    // Vider pour de bon : le fichier n'est plus lisible, la place est rendue.
    let (_, v) = b.post("/api/v1/ucloud/trash", &alice, json!({ "paths": ["/Docs (2)/contrat.pdf"] })).await;
    assert_eq!(v["trashed"][0]["path"], "/Docs (2)/contrat.pdf");
    let (s, v) = b.post("/api/v1/ucloud/trash/empty", &alice, json!({})).await;
    assert_eq!((s, v["removed"].as_u64(), v["freed"].as_u64()), (StatusCode::OK, Some(1), Some(15)), "{v}");
    assert_eq!(b.get("/api/v1/ucloud/list?path=/", &alice).await.1["quota"]["used"], 8 + 13 + 1);
    let left: i64 = b.db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex LIKE 'corbeille:%'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(left, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_magic_link_is_created_with_its_key_in_the_fragment_and_a_qr_code() {
    let b = bench("share", None).await;
    let alice = basic("alice@example.org", &ALICE);
    put(&b.app, &alice, "/Fêtes/anniversaire-de-lea.txt", b"gateau au chocolat").await;
    let (s, v) = b.post("/api/v1/ucloud/share", &alice, json!({ "paths": ["/Fêtes"], "ttl_hours": 24 })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let url = v["url"].as_str().unwrap();
    let (base, key) = url.split_once('#').unwrap();
    assert!(base.starts_with("https://station.test/s/") && key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit()), "{url}");
    assert_eq!(v["items"], 1);
    assert!(v["qr_svg"].as_str().unwrap().contains("<svg"));
    // La page invitée et le manifeste chiffré répondent, sans authentification, sans rien révéler en clair.
    let slug_path = base.strip_prefix("https://station.test").unwrap();
    assert_eq!(call(&b.app, Method::GET, slug_path, None, &[], vec![]).await.0, StatusCode::OK);
    let (s, _, manifest) = call(&b.app, Method::GET, &format!("{slug_path}/m"), None, &[], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&manifest);
    assert!(!text.contains("anniversaire") && !text.contains("chocolat"), "le manifeste du lien est chiffré");
    // Un dossier inexistant n'ouvre aucun lien.
    assert_eq!(b.post("/api/v1/ucloud/share", &alice, json!({ "paths": ["/Absent"] })).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn faces_group_by_person_and_the_grey_zone_is_validated_in_one_click() {
    let b = bench("faces", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let owner = hex(&ALICE);
    let face = |id: i64, name: &str, cid: &str, det: f64, sugg: Option<(&str, f64)>| {
        let (db, owner, name, cid) = (b.db.clone(), owner.clone(), name.to_owned(), cid.to_owned());
        let sugg = sugg.map(|(n, s)| (n.to_owned(), s));
        async move {
            db.writer()
                .execute(
                    "INSERT INTO faces(face_id, owner_hex, cid, source_path, name, det_score, bbox_x1, bbox_y1, bbox_x2, bbox_y2, embed_hash, ts, ucloud_path, suggest_name, suggest_score) \
                     VALUES (?1, ?2, ?3, '/p', ?4, ?5, 10, 20, 110, 140, ?6, 0, ?7, ?8, ?9)",
                    vec![V::Integer(id), V::Text(owner), V::Text(cid.clone()), V::Text(name), V::Real(det), V::Text(format!("h{id}")), V::Text(format!("/Photos/{cid}.jpg")), sugg.as_ref().map_or(V::Null, |s| V::Text(s.0.clone())), sugg.as_ref().map_or(V::Null, |s| V::Real(s.1))],
                )
                .await
                .unwrap();
        }
    };
    face(1, "Léa", "c1", 0.80, None).await;
    face(2, "Léa", "c2", 0.99, None).await;
    face(3, "Léa", "c3", 0.70, None).await;
    face(4, "Inconnu_aaaa1111", "c4", 0.9, None).await;
    face(5, "Inconnu_bbbb2222", "c5", 0.9, None).await;
    face(6, "Inconnu_cccc3333", "c6", 0.9, Some(("Paul", 0.71))).await;

    let (s, f) = b.get("/api/v1/faces", &alice).await;
    assert_eq!(s, StatusCode::OK, "{f}");
    assert_eq!((f["people"].as_array().unwrap().len(), f["people"][0]["name"].as_str(), f["people"][0]["count"].as_i64()), (1, Some("Léa"), Some(3)));
    assert_eq!(f["people"][0]["sample"]["face_id"], 2, "la détection la plus sûre représente la personne");
    assert_eq!(f["people"][0]["sample"]["bbox"], json!([10.0, 20.0, 110.0, 140.0]));
    assert_eq!(f["unknown"], 2, "les visages avec suggestion ne sont pas comptés comme simples inconnus");
    assert_eq!((f["suggestions"][0]["suggest_name"].as_str(), f["suggestions"][0]["face_id"].as_i64()), (Some("Paul"), Some(6)));

    // Un autre compte ne peut ni valider ni nommer.
    assert_eq!(b.post_empty("/api/v1/faces/6/accept", &bob).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.post("/api/v1/faces/4/name", &bob, json!({ "name": "Intrus" })).await.0, StatusCode::NOT_FOUND);
    // Un clic : « Oui, c'est Paul ».
    assert_eq!(b.post_empty("/api/v1/faces/6/accept", &alice).await.1["accepted"], true);
    assert_eq!(b.post_empty("/api/v1/faces/6/accept", &alice).await.0, StatusCode::NOT_FOUND, "déjà validée");
    assert_eq!(b.post("/api/v1/faces/4/name", &alice, json!({ "name": "Maman" })).await.0, StatusCode::OK);
    let (_, f) = b.get("/api/v1/faces", &alice).await;
    let names: Vec<&str> = f["people"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Léa", "Maman", "Paul"]);
    assert!(f["suggestions"].as_array().unwrap().is_empty() && f["unknown"] == 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_activity_stream_carries_station_events_live() {
    let b = bench("sse", None).await;
    let alice = basic("alice@example.org", &ALICE);
    b.bus.publish("system", "test", "avant la connexion", None);
    let resp = b.app.clone().oneshot(Request::builder().uri("/api/v1/activity").header(header::AUTHORIZATION, &alice).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/event-stream");
    let mut body = resp.into_body();
    let first = String::from_utf8(body.frame().await.unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
    assert!(first.contains("avant la connexion"), "{first}");
    // Une action de l'utilisateur (commande dans la console) apparaît en direct.
    let (_, r) = b.post("/api/v1/bro/say", &alice, json!({ "text": "#statut" })).await;
    assert!(r["reply"].as_str().unwrap().contains("Power-Score 160.0 (Brain)"), "{r}");
    b.bus.publish("economy", "test", "virement constaté", Some(json!({ "cents": 100 })));
    let live = String::from_utf8(body.frame().await.unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
    assert!(live.contains("event: economy") && live.contains("virement constaté") && live.contains("\"cents\":100"), "{live}");
}

#[tokio::test(flavor = "multi_thread")]
async fn health_lists_the_subsystems_without_authentication() {
    let b = bench("health", None).await;
    let (s, _, body) = call(&b.app, Method::GET, "/health", None, &[], vec![]).await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "ok");
    for (name, status) in [("db", "ok"), ("relay", "ok"), ("p2p", "disabled"), ("duniter", "disabled"), ("bro", "disabled"), ("facecloud", "ok")] {
        assert_eq!(v["subsystems"][name]["status"], status, "{name} : {v}");
    }
    assert_eq!(v["subsystems"]["db"]["detail"], "SQLite WAL");
    assert!(v.to_string().find("alice").is_none(), "aucune donnée personnelle sur un point public");
}

/// Faux Ollama : embeddings par hachage de mots (déterministes), résumé fixe, liste de modèles.
async fn fake_ollama() -> String {
    use astro_bro::{Embedder, HashingEmbedder};
    use axum::routing::{get, post};
    let app = Router::new()
        .route("/api/tags", get(|| async { axum::Json(json!({ "models": [] })) }))
        .route(
            "/api/embed",
            post(|axum::Json(v): axum::Json<Value>| async move {
                let v = HashingEmbedder.embed(v["input"].as_str().unwrap_or("")).await.unwrap();
                axum::Json(json!({ "embeddings": [v] }))
            }),
        )
        .route("/api/generate", post(|| async { axum::Json(json!({ "response": "résumé de test" })) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bro_console_remembers_recalls_and_refuses_secrets_through_ollama() {
    let url = fake_ollama().await;
    let b = bench("bro", Some(&url)).await;
    let alice = basic("alice@example.org", &ALICE);
    let say = |t: &str| b.post("/api/v1/bro/say", &alice, json!({ "text": t }));
    let (s, r) = say("J'aime le pain au levain du dimanche").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["reply"], "📝 Noté dans votre journal.");
    let (_, r) = say("Quel pain au levain ?").await;
    let reply = r["reply"].as_str().unwrap();
    assert!(reply.contains("Je me souviens que") && reply.contains("J'aime le pain au levain du dimanche"), "{reply}");
    let (_, r) = say("mon mot de passe est hunter2024").await;
    assert!(r["reply"].as_str().unwrap().starts_with("🔒"), "{r}");
    let (_, r) = say("J'aime le pain au levain du dimanche").await;
    assert_eq!(r["reply"].as_str().unwrap().lines().next(), Some("📝 Je le savais déjà."));
    // La mémoire est celle d'Alice seulement.
    let bob = basic("bob@example.org", &BOB);
    let (_, r) = b.post("/api/v1/bro/say", &bob, json!({ "text": "Parle-moi de pain au levain" })).await;
    assert!(!r["reply"].as_str().unwrap().contains("dimanche"), "{r}");
    // Ollama répond : BRO est en bonne santé.
    let (_, _, body) = call(&b.app, Method::GET, "/health", None, &[], vec![]).await;
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["subsystems"]["bro"]["status"], "ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_ollama_free_text_is_refused_but_commands_still_work() {
    let b = bench("bro-off", None).await;
    let alice = basic("alice@example.org", &ALICE);
    let (s, r) = b.post("/api/v1/bro/say", &alice, json!({ "text": "bonjour BRO" })).await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED);
    assert!(r["error"].as_str().unwrap().contains("Ollama"));
    let (_, r) = b.post("/api/v1/bro/say", &alice, json!({ "text": "#solde" })).await;
    assert!(r["reply"].as_str().unwrap().starts_with("⚠️ solde indisponible"), "{r}");
    let (_, r) = b.post("/api/v1/bro/say", &alice, json!({ "text": "#upload bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku contrat.pdf" })).await;
    assert!(r["reply"].as_str().unwrap().starts_with("Document « contrat.pdf » mis en file"), "{r}");
    let (_, r) = b.post("/api/v1/bro/say", &alice, json!({ "text": "#upload bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku contrat.pdf" })).await;
    assert!(r["reply"].as_str().unwrap().starts_with("Déjà en file"), "{r}");
    let (_, r) = b.post("/api/v1/bro/say", &alice, json!({ "text": "#upload pas-un-cid" })).await;
    assert!(r["reply"].as_str().unwrap().starts_with("⚠️ source invalide"), "{r}");
}

fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, 90]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

#[tokio::test(flavor = "multi_thread")]
async fn photos_and_faces_carry_their_thumbnail_so_the_grid_never_downloads_originals() {
    let b = bench("thumbs", None).await;
    let alice = basic("alice@example.org", &ALICE);
    put(&b.app, &alice, "/Photos/grande.jpg", &jpeg(1600, 1200)).await;
    put(&b.app, &alice, "/Photos/vide.txt", b"pas une image").await;
    let mut item = Value::Null;
    for _ in 0..100 {
        let (_, photos) = b.get("/api/v1/ucloud/photos", &alice).await;
        item = photos["items"][0].clone();
        if !item["thumb"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(item["path"], "/Photos/grande.jpg");
    assert_eq!(item["thumb"], json!({ "w": 320, "h": 240, "ow": 1600, "oh": 1200 }), "dimensions de la miniature et de l'original (rien du CID)");
    // La miniature est servie par la station, légère, en WebP.
    let (s, h, small) = call(&b.app, Method::GET, "/dav/Photos/grande.jpg?thumb", Some(&alice), &[], vec![]).await;
    assert_eq!((s, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "image/webp"));
    let (_, _, full) = call(&b.app, Method::GET, "/dav/Photos/grande.jpg", Some(&alice), &[], vec![]).await;
    assert!(small.len() * 5 < full.len(), "{} contre {}", small.len(), full.len());
    // Un visage cité sur cette photo reçoit les mêmes dimensions.
    let owner = hex(&ALICE);
    b.db
        .writer()
        .execute(
            "INSERT INTO faces(face_id, owner_hex, cid, source_path, name, det_score, bbox_x1, bbox_y1, bbox_x2, bbox_y2, embed_hash, ts, ucloud_path) VALUES (1, ?1, 'c', '/p', 'Léa', 0.9, 100, 100, 400, 450, 'h1', 0, '/Photos/grande.jpg')",
            vec![V::Text(owner)],
        )
        .await
        .unwrap();
    let (_, f) = b.get("/api/v1/faces", &alice).await;
    assert_eq!(f["people"][0]["sample"]["thumb"]["ow"], 1600);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_footprint_shows_disk_quota_and_the_opex_capex_accounts() {
    let b = bench_with("footprint", None, |c| c.quota_multipass = 5_000, None).await;
    let alice = basic("alice@example.org", &ALICE);
    put(&b.app, &alice, "/a.txt", &[b'x'; 3000]).await;
    let (s, f) = b.get("/api/v1/me/footprint", &alice).await;
    assert_eq!(s, StatusCode::OK, "{f}");
    assert_eq!((f["disk"]["used_bytes"].as_i64(), f["disk"]["quota_bytes"].as_i64()), (Some(3000), Some(5000)));

    // Plus de place : le dépôt de 3 000 octets de plus est refusé (507) : le quota est celui de la formule.
    let (s, ..) = call(&b.app, Method::PUT, "/dav/b.txt", Some(&alice), &[], vec![b'y'; 3000]).await;
    assert_eq!(s, StatusCode::INSUFFICIENT_STORAGE);
    let t = now();
    // Opex (redevances d'usage) et Capex (parts d'investissement) sont deux comptes distincts.
    b.db.writer().execute("INSERT INTO rent_payments(event_id, owner_hex, at, amount_cents, src_kind) VALUES ('rent-1', ?1, ?2, 100, 30852)", vec![V::Text(hex(&ALICE)), V::Integer(t as i64)]).await.unwrap();
    // Capex : les actifs viennent du DID du NODE (kind 30800, `.assets[]`), projetés dès son insertion.
    {
        use astro_nostr_proto::{UnsignedEvent, kind};
        let node = [0x44u8; 32];
        let doc = json!({
            "id": format!("did:nostr:{}", astro_nostr_proto::pubkey_of(&node).unwrap()),
            "assets": [{"id": "rig-1", "label": "Serveur (part)", "asset_type": "hardware", "email": "Alice@Example.org", "value_zen": 120.5, "amortized_zen": 20.25, "depreciable": true, "depreciation_weeks": 104, "status": "active"}],
        });
        let did = UnsignedEvent { created_at: t, kind: kind::DID, tags: vec![vec!["d".into(), "12D3KooWFSoxH5cZqhpcywX4P4ZKgaU1yTzcopYEvVhSQfHdhwwJ".into()]], content: doc.to_string() }.sign(&node).unwrap();
        b.db.writer()
            .transaction(move |tx| {
                astro_db::events::insert_event(tx, &did)?;
                astro_db::apply_statements(tx, &astro_sync::Projector::plan(&did).unwrap())?;
                Ok(())
            })
            .await
            .unwrap();
    }
    let (_, f) = b.get("/api/v1/me/footprint", &alice).await;
    let (ox, cx) = (&f["opex"], &f["capex"]);
    assert_eq!((ox["weekly_rent_cents"].as_i64(), ox["rent_28d_cents"].as_i64(), ox["total_28d_cents"].as_i64()), (Some(100), Some(100), Some(100)), "{ox}");
    assert_eq!((cx["zencard"].as_bool(), cx["value_cents"].as_i64(), cx["amortized_cents"].as_i64(), cx["net_cents"].as_i64()), (Some(false), Some(12_050), Some(2_025), Some(10_025)), "{cx}");
    assert_eq!(cx["assets"][0]["label"], "Serveur (part)");

    // Le Capex d'Alice n'est pas visible de Bob.
    let bob = basic("bob@example.org", &BOB);
    assert!(b.get("/api/v1/me/footprint", &bob).await.1["capex"]["assets"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_library_answers_have_search_timeline_and_duplicates_for_the_account_only() {
    let b = bench("lib", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let sha = "ab".repeat(32);
    for (owner, path, taken, phash) in [(hex(&ALICE), "/Vacances/mer.jpg", 1_715_947_200_i64, Some(0x0F0F_i64)), (hex(&ALICE), "/Vacances/copie.jpg", 1_715_947_300, Some(0x0F0F)), (hex(&BOB), "/Vacances/bob.jpg", 1_715_947_200, None)] {
        b.db.writer().execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, taken_at, sha_plain, phash, data) VALUES (?1, ?2, '/Vacances', 'file', ?3, 'image/jpeg', 100, 1, ?4, ?5, ?6, '{}')", vec![V::Text(owner), V::Text(path.into()), V::Text(format!("cid{path}")), V::Integer(taken), V::Text(sha.clone()), phash.map_or(V::Null, V::Integer)]).await.unwrap();
    }
    for uri in ["/api/v1/ucloud/search", "/api/v1/ucloud/timeline", "/api/v1/ucloud/memories", "/api/v1/ucloud/duplicates"] {
        assert_eq!(b.get(uri, "").await.0, StatusCode::UNAUTHORIZED, "{uri} sans compte");
    }
    let (s, r) = b.get("/api/v1/ucloud/search?q=vacances&kind=image", &alice).await;
    assert_eq!((s, r["items"].as_array().map(Vec::len)), (StatusCode::OK, Some(2)), "{r}");
    let (_, r) = b.get("/api/v1/ucloud/search?q=vacances&limit=1", &alice).await;
    assert!(r["next"]["path"].is_string(), "{r}");
    assert_eq!(b.get("/api/v1/ucloud/search?bbox=1,2,3", &alice).await.0, StatusCode::BAD_REQUEST);
    let (_, r) = b.get("/api/v1/ucloud/timeline", &alice).await;
    assert_eq!(r["months"][0], json!({ "ym": "2024-05", "count": 2 }));
    let (_, r) = b.get("/api/v1/ucloud/timeline?ym=2024-05", &alice).await;
    assert_eq!(r["items"].as_array().map(Vec::len), Some(2));
    assert_eq!(b.get("/api/v1/ucloud/timeline?ym=abc", &alice).await.0, StatusCode::BAD_REQUEST);
    let (_, r) = b.get("/api/v1/ucloud/memories?md=05-17&y=2026", &alice).await;
    assert_eq!(r["memories"][0]["year"], 2024, "souvenirs du jour donné par le navigateur : {r}");
    let (_, r) = b.post("/api/v1/ucloud/have", &alice, json!({ "shas": [sha, "cd".repeat(32)] })).await;
    assert_eq!(r["have"].as_array().map(Vec::len), Some(1));
    let (_, r) = b.post("/api/v1/ucloud/have", &bob, json!({ "shas": [sha] })).await;
    assert_eq!(r["have"][0]["path"], "/Vacances/bob.jpg", "chaque compte ne voit que le sien");
    assert_eq!(b.post("/api/v1/ucloud/have", &alice, json!({ "shas": vec!["a"; 501] })).await.0, StatusCode::BAD_REQUEST);
    let (_, r) = b.get("/api/v1/ucloud/duplicates", &alice).await;
    assert_eq!(r["exact"].as_array().map(Vec::len), Some(1), "{r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_captain_screens_show_the_constellation_the_regie_and_the_hosted_accounts() {
    let b = bench_with("captain", None, |_| {}, None).await;
    // L'annuaire : les balises (30850) des autres stations de l'UPlanet, avec Power-Score et position ; plus de `12345.json`.
    let swarm_id = astroportd::coop_wallets::uplanet_g1pub("ConstellationDeTest").unwrap();
    for (id, power, lat, lon) in [("12D3KooWnexus", "160", "43.30", "5.37"), ("12D3KooWrasp", "8", "48.85", "2.35")] {
        let summary = json!({ "tags": { "station": id, "swarm_id": swarm_id, "hw:power_score": power, "geo:lat": lat, "geo:lon": lon }, "created_at": 1 }).to_string();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        b.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('economic_health', ?1, ?2, ?3)", vec![V::Text(id.into()), V::Text(summary), V::Integer(i64::try_from(now).unwrap())]).await.unwrap();
    }
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB)); // bob = Capitaine
    // Un MULTIPASS n'entre pas.
    for uri in ["/api/v1/station/constellation", "/api/v1/station/economy", "/api/v1/station/accounts"] {
        assert_eq!(b.get(uri, &alice).await.0, StatusCode::FORBIDDEN, "{uri}");
    }
    assert_eq!(b.post_empty(&format!("/api/v1/station/accounts/{}/token", hex(&ALICE)), &alice).await.0, StatusCode::FORBIDDEN);

    // Constellation : triée par puissance, distance de Haversine depuis (45.76, 4.83).
    b.db.writer().execute("INSERT INTO identities(hex, role, peer_id, hosted) VALUES (?1, 'node', '12D3KooWnexus', 0)", vec![V::Text(hex(&[1; 32]))]).await.unwrap();
    let (s, c) = b.get("/api/v1/station/constellation", &bob).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let ids: Vec<&str> = c["nodes"].as_array().unwrap().iter().map(|n| n["node_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["12D3KooWTest", "12D3KooWnexus", "12D3KooWrasp"], "ce nœud d'abord, puis par Power-Score décroissant");
    let nexus = &c["nodes"][1];
    assert_eq!((nexus["tier"].as_str(), nexus["status"].as_str()), (Some("Brain"), Some("known")));
    assert!((nexus["distance_km"].as_f64().unwrap() - 277.0).abs() < 8.0, "Lyon → Marseille : {}", nexus["distance_km"]);
    assert_eq!(nexus["services"], json!([]), "sans maillage joint, on ne sait rien de ce qu'elle nous ouvre : jamais d'invention");
    assert_eq!(c["nodes"][0]["self"], true);
    assert_eq!(c["nodes"][0]["services"], json!(["comfyui", "ssh"]));

    // Régie : rien tant qu'aucune clôture ; puis une ventilation 3×1/3 et le Love Ledger.
    let (_, e) = b.get("/api/v1/station/economy", &bob).await;
    assert_eq!((e["kind"].as_str(), e["love"]["total_cents"].as_i64()), (Some("none"), Some(0)));
    let alloc = astro_economy::Allocation { week: "2026-W43".into(), surplus: astro_core::Amount(30_000), is_provision: astro_core::Amount(4_500), net: astro_core::Amount(25_500), captain_bonus: astro_core::Amount(255), cash: astro_core::Amount(8_415), rnd: astro_core::Amount(8_415), assets: astro_core::Amount(8_415) };
    b.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('economy.3x13', 1790000000, ?1)", vec![V::Text(alloc.to_json().to_string())]).await.unwrap();
    b.db.writer().execute("INSERT INTO love_ledger(at, kind, amount_cents, detail) VALUES (1790000100, 'captain_contribution', 1500, '{\"week\":\"2026-W42\"}')", vec![]).await.unwrap();
    let (_, e) = b.get("/api/v1/station/economy", &bob).await;
    assert_eq!((e["kind"].as_str(), e["week"].as_str()), (Some("split"), Some("2026-W43")));
    let shares: Vec<(&str, i64)> = e["shares"].as_array().unwrap().iter().map(|s| (s["name"].as_str().unwrap(), s["cents"].as_i64().unwrap())).collect();
    assert_eq!(shares, [("Trésorerie", 8415), ("R&D", 8415), ("Actifs", 8415)]);
    assert_eq!(e["shares"][0]["pct"], 33.3);
    assert_eq!((e["allocation"]["is_provision_cents"].as_i64(), e["allocation"]["captain_bonus_cents"].as_i64()), (Some(4500), Some(255)));
    assert_eq!((e["love"]["total_cents"].as_i64(), e["love"]["weeks"].as_i64(), e["love"]["recent"][0]["detail"]["week"].as_str()), (Some(1500), Some(1), Some("2026-W42")));

    // Comptes : cycle de vie (kv lifecycle), disque, quota ; jeton de secours tracé.
    put(&b.app, &alice, "/doc.txt", b"bonjour").await;
    b.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('lifecycle', ?1, ?2, 0)", vec![V::Text(hex(&ALICE)), V::Text(json!({ "status": "grace_period", "last_ok_at": 1, "status_since": 1_790_000_000 }).to_string())]).await.unwrap();
    let (_, a) = b.get("/api/v1/station/accounts", &bob).await;
    let alice_row = a["accounts"].as_array().unwrap().iter().find(|x| x["email"] == "alice@example.org").unwrap();
    assert_eq!((alice_row["status"].as_str(), alice_row["used_bytes"].as_i64(), alice_row["files"].as_i64()), (Some("grace_period"), Some(7), Some(1)));
    assert_eq!(alice_row["grace_ends_at"], 1_790_000_000 + 7 * 86_400);
    assert_eq!(alice_row["quota_bytes"], 10i64 << 30);
    let (s, t) = b.post_empty(&format!("/api/v1/station/accounts/{}/token", hex(&ALICE)), &bob).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!((t["login"].as_str(), t["token"].as_str()), (Some("alice@example.org"), Some(derive_dav_token(SECRET, &hex(&ALICE)).as_str())));
    // Le jeton remis fonctionne vraiment, et l'opération est tracée.
    let (s, ..) = call(&b.app, Method::GET, "/api/v1/me", Some(&basic("alice@example.org", &ALICE)), &[], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    let audits: i64 = b.db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM journal WHERE stream = 'audit.token'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(audits, 1);
    assert_eq!(b.post_empty(&format!("/api/v1/station/accounts/{}/token", hex(&[9; 32])), &bob).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn anyone_can_create_a_multipass_from_the_web_and_log_in_with_the_returned_token() {
    let b = bench("register", None).await;
    // Sans compte : la page, ses fichiers et l'état de l'inscription sont publics.
    let (s, h, body) = call(&b.app, Method::GET, "/register", None, &[], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Créer mon MULTIPASS") && h[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("script-src 'self'"));
    for f in ["register.js", "register.css"] {
        assert_eq!(call(&b.app, Method::GET, &format!("/ui/{f}"), None, &[], vec![]).await.0, StatusCode::OK, "{f}");
    }
    let (s, _, body) = call(&b.app, Method::GET, "/api/v1/register", None, &[], vec![]).await;
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((s, info["open"].as_bool(), info["constellation"].as_str()), (StatusCode::OK, Some(true), Some("ORIGIN")), "{info}");
    // La page dit où l'on est : l'UPlanet (ORIGIN range les fichiers), la station ; pas de renvoi vers ORIGIN depuis ORIGIN.
    assert_eq!((info["uplanet"]["name"].as_str(), info["uplanet"]["storage"].as_bool()), (Some("ORIGIN"), Some(true)), "{info}");
    assert!(info["station"].as_str().is_some_and(|s| !s.is_empty()) && info.get("origin_stations").is_none() && info["accounts_elsewhere"] == false, "{info}");

    let post = |email: &str| (&[("content-type", "application/json")][..], json!({ "email": email, "lang": "en" }).to_string().into_bytes());
    let (hdr, bytes) = post("Nouveau@Exemple.org");
    let (s, h, body) = call(&b.app, Method::POST, "/api/v1/register", None, hdr, bytes).await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(h[header::CACHE_CONTROL], "no-store", "les secrets ne se mettent pas en cache");
    assert_eq!((v["email"].as_str(), v["constellation"].as_str()), (Some("nouveau@exemple.org"), Some("ORIGIN")));
    for k in ["token", "pass", "nsec", "npub", "hex", "g1pub", "nostrns", "card"] {
        assert!(v[k].as_str().is_some_and(|x| !x.is_empty()), "{k} : {v}");
    }
    assert!(v.get("salt").is_none() && v.get("pepper").is_none(), "le secret de dérivation n'est plus montré : seule la part P1 l'est");
    assert!(v["nsec"].as_str().unwrap().starts_with("nsec1") && v["g1pub"].as_str().unwrap().starts_with('g'));

    // Le jeton rendu ouvre l'interface : le compte est connu de la base dès la réponse.
    let login = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("nouveau@exemple.org:{}", v["token"].as_str().unwrap())));
    let (s, me) = b.get("/api/v1/me", &login).await;
    assert_eq!((s, me["email"].as_str(), me["hex"].as_str()), (StatusCode::OK, Some("nouveau@exemple.org"), v["hex"].as_str()), "{me}");
    assert!(b.dir.join("nostr/nouveau@exemple.org/.secret.nostr").is_file());

    // Refus : doublon, adresse invalide, corps illisible.
    let (hdr, bytes) = post("NOUVEAU@exemple.org");
    assert_eq!(call(&b.app, Method::POST, "/api/v1/register", None, hdr, bytes).await.0, StatusCode::CONFLICT);
    let (hdr, bytes) = post("../../etc@x.y");
    assert_eq!(call(&b.app, Method::POST, "/api/v1/register", None, hdr, bytes).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&b.app, Method::POST, "/api/v1/register", None, &[("content-type", "application/json")], b"pas du json".to_vec()).await.0, StatusCode::BAD_REQUEST);
    // L'inscription n'ouvre aucune autre porte : le reste de l'API exige toujours un compte.
    assert_eq!(call(&b.app, Method::GET, "/api/v1/me", None, &[], vec![]).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn replication_shows_where_and_by_whom_and_only_for_the_account_itself() {
    let b = bench("replication", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let doc = json!({ "at": 1, "events": 30, "replicated": 28, "unreachable": 1, "peers": [{ "node_id": "12D3Ami", "name": "poppy", "captain": "ami@example.org", "level": 1, "have": 28, "error": null }], "media": null });
    b.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('replication', ?1, ?2, 0)", vec![V::Text(hex(&ALICE)), V::Text(doc.to_string())]).await.unwrap();
    b.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('crawl_status', 'last', '{\"at\":2,\"inserted\":5}', 0), ('crawl_status', 'routes', '[{\"target\":\"p2p://12D3Ami\",\"via\":\"p2p\"}]', 0)", vec![]).await.unwrap();

    let (status, mine) = b.get("/api/v1/replication", &alice).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((mine["mine"]["replicated"].as_u64(), mine["mine"]["peers"][0]["name"].as_str()), (Some(28), Some("poppy")), "{mine}");
    assert_eq!((mine["crawl"]["inserted"].as_u64(), mine["routes"][0]["via"].as_str()), (Some(5), Some("p2p")), "{mine}");
    // Bob n'a pas de bilan : il ne voit jamais celui d'Alice.
    let (_, theirs) = b.get("/api/v1/replication", &bob).await;
    assert!(theirs["mine"].is_null(), "{theirs}");
    assert_eq!(call(&b.app, Method::GET, "/api/v1/replication", None, &[], Vec::new()).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sorting_table_api_lists_groups_assigns_and_forgets_for_the_owner_only() {
    let b = bench("board", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let owner = hex(&ALICE);
    // Trois visages inconnus de la même personne, un autre inconnu, une personne nommée.
    let vec_of = |axis: usize, tilt: usize| {
        let mut v = vec![0f32; 512];
        v[axis] = 1.0;
        v[tilt] += 0.15;
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / n).collect::<Vec<f32>>()
    };
    for (id, name, axis, tilt) in [(1i64, "Inconnu_a", 0usize, 10usize), (2, "Inconnu_b", 0, 11), (3, "Inconnu_c", 0, 12), (4, "Inconnu_d", 5, 20), (5, "Léa", 7, 30)] {
        b.db.writer()
            .execute(
                "INSERT INTO faces(face_id, owner_hex, cid, source_path, name, det_score, bbox_x1, bbox_y1, bbox_x2, bbox_y2, embed_hash, ts, ucloud_path) VALUES (?1, ?2, ?3, '/p', ?4, 0.9, 10, 20, 110, 140, ?5, 0, ?6)",
                vec![V::Integer(id), V::Text(owner.clone()), V::Text(format!("c{id}")), V::Text(name.into()), V::Text(format!("h{id}")), V::Text(format!("/Photos/{id}.jpg"))],
            )
            .await
            .unwrap();
        b.db.writer().upsert_vector(astro_db::VectorTable::Face, id, &owner, &vec_of(axis, tilt)).await.unwrap();
    }
    let (s, board) = b.get("/api/v1/faces/board", &alice).await;
    assert_eq!(s, StatusCode::OK, "{board}");
    assert_eq!((board["faces"].as_array().unwrap().len(), board["unknown"].as_i64(), board["people"][0]["name"].as_str()), (5, Some(4), Some("Léa")), "{board}");
    let face = |id: i64| board["faces"].as_array().unwrap().iter().find(|f| f["id"] == id).unwrap().clone();
    assert!(face(1)["group_id"].is_string() && face(1)["group_id"] == face(2)["group_id"] && face(1)["group_size"] == 3, "{board}");
    assert!(face(4)["group_id"].is_null() && face(5)["group_id"].is_null());
    assert!(face(1)["x"].as_f64().unwrap().abs() <= 1.0 && face(1)["bbox"] == json!([10.0, 20.0, 110.0, 140.0]));
    // Bob ne voit rien d'Alice et ne peut ni ranger ni oublier ses visages.
    assert_eq!(b.get("/api/v1/faces/board", &bob).await.1["faces"].as_array().unwrap().len(), 0);
    assert_eq!(b.post("/api/v1/faces/assign", &bob, json!({ "ids": [1, 2, 3], "name": "Intrus" })).await.1["assigned"], 0);
    assert_eq!(b.post("/api/v1/faces/forget", &bob, json!({ "ids": [1] })).await.1["forgotten"], 0);
    // Ranger le groupe d'un seul geste.
    let (s, r) = b.post("/api/v1/faces/assign", &alice, json!({ "ids": [1, 2, 3], "name": " Maman " })).await;
    assert_eq!((s, r["assigned"].as_i64()), (StatusCode::OK, Some(3)), "{r}");
    let (_, after) = b.get("/api/v1/faces/board", &alice).await;
    assert_eq!(after["unknown"], 1);
    assert!(after["people"].as_array().unwrap().iter().any(|p| p["name"] == "Maman" && p["faces"] == 3), "{after}");
    assert_eq!(b.post("/api/v1/faces/forget", &alice, json!({ "ids": [4] })).await.1["forgotten"], 1);
    // Entrées invalides : refusées avant d'atteindre la base.
    for body in [json!({ "ids": [], "name": "x" }), json!({ "ids": [0], "name": "x" }), json!({ "ids": [-3], "name": "x" }), json!({ "ids": [1], "name": "  " }), json!({ "ids": [1], "name": "x", "pubkey": "pas-hex" })] {
        assert_eq!(b.post("/api/v1/faces/assign", &alice, body.clone()).await.0, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(b.post("/api/v1/faces/forget", &alice, json!({ "ids": [] })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/faces/thumbs", &alice, json!({ "ids": [1], "size": 8 })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/faces/thumbs", &alice, json!({ "ids": [1], "size": 96 })).await.0, StatusCode::NOT_IMPLEMENTED, "sans service FaceCloud câblé dans ce banc d'essai");
    // Envois en attente : lots par ami, isolés par titulaire ; la réponse exige une clé d'ami valide.
    let (s, pending) = b.get("/api/v1/faces/pending-shares", &alice).await;
    assert_eq!((s, pending["pending"].as_array().map(Vec::len)), (StatusCode::OK, Some(0)), "{pending}");
    assert_eq!(b.post("/api/v1/faces/pending-shares/confirm", &alice, json!({ "recipient_hex": "pas-hex", "accept": true })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&b.app, Method::GET, "/api/v1/faces/pending-shares", None, &[], Vec::new()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&b.app, Method::GET, "/api/v1/faces/board", None, &[], Vec::new()).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cooperative_config_is_for_the_captain_only() {
    let b = bench("coop", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    assert_eq!(b.get("/api/v1/station/coop", &alice).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/station/coop", &alice, json!({ "values": { "PAF": "50" } })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.get("/api/v1/station/coop", &bob).await.0, StatusCode::OK);
    let (s, v) = b.post("/api/v1/station/coop", &bob, json!({ "values": { "PAF": "50", "OCAPIKEY": null } })).await;
    assert_eq!((s, v["saved"].as_array().map(Vec::len)), (StatusCode::OK, Some(2)));
    for bad in [json!({ "values": {} }), json!({ "values": { "paf": "1" } }), json!({ "values": { "A B": "1" } })] {
        assert_eq!(b.post("/api/v1/station/coop", &bob, bad).await.0, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_sections_are_for_the_captain_and_report_errors_properly() {
    let b = bench("admin", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    assert_eq!(b.get("/api/v1/station/admin/face", &alice).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/station/admin/face", &alice, json!({ "mode": "off" })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.get("/api/v1/station/admin/face", &bob).await, (StatusCode::OK, json!({ "mode": "off" })));
    assert_eq!(b.post("/api/v1/station/admin/face", &bob, json!({ "mode": "local" })).await, (StatusCode::OK, json!({ "mode": "local" })));
    assert_eq!(b.post("/api/v1/station/admin/face", &bob, json!({ "mode": "gpu" })).await.0, StatusCode::BAD_REQUEST, "une erreur de validation est un 400");
    // Services ouverts par la constellation : réservés au Capitaine, en lecture comme en action.
    assert_eq!(b.get("/api/v1/station/admin/route", &alice).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/station/admin/route", &alice, json!({ "connect": { "service": "ssh" } })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.get("/api/v1/station/admin/inconnue", &bob).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.get("/api/v1/station/admin/Bad-Name", &bob).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_address_book_is_synced_listed_per_owner_and_linkable() {
    let b = bench("contacts", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:u1\r\nFN:Bob Ami\r\nEMAIL:bob@example.org\r\nEND:VCARD\r\n";
    // Dépôt par CardDAV (comme le ferait DAVx⁵), puis relecture du carnet.
    let (s, ..) = call(&b.app, Method::PUT, "/dav/addressbooks/alice%40example.org/contacts/bob.vcf", Some(&alice), &[("content-type", "text/vcard"), ("if-none-match", "*")], card.as_bytes().to_vec()).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, r) = b.post("/api/v1/contacts/sync", &alice, json!({})).await;
    assert_eq!((s, r["indexed"].as_u64()), (StatusCode::OK, Some(1)));
    let (s, v) = b.get("/api/v1/contacts", &alice).await;
    assert_eq!(s, StatusCode::OK);
    // L'email de Bob est celui d'un compte hébergé ici : la fiche est reliée sans clé explicite.
    assert_eq!((v["contacts"][0]["name"].as_str(), v["contacts"][0]["via"].as_str(), v["contacts"][0]["pubkey"].as_str()), (Some("Bob Ami"), Some("email"), Some(hex(&BOB).as_str())));
    assert_eq!(v["carddav"]["login"], "alice@example.org");
    // Chacun son carnet.
    assert_eq!(b.get("/api/v1/contacts", &bob).await.1["contacts"].as_array().unwrap().len(), 0);
    // Création depuis une personne, liaison manuelle, erreurs typées.
    let (s, c) = b.post("/api/v1/contacts/from-person", &alice, json!({ "name": "Nina" })).await;
    assert_eq!((s, c["path"].as_str()), (StatusCode::OK, Some("/_/Contacts/Nina.vcf")));
    assert_eq!(b.post("/api/v1/contacts/from-person", &alice, json!({ "name": "nina" })).await.0, StatusCode::CONFLICT);
    assert_eq!(b.post("/api/v1/contacts/link", &alice, json!({ "path": "/_/Contacts/Nina.vcf", "target": "bob@example.org" })).await.0, StatusCode::OK);
    assert_eq!(b.post("/api/v1/contacts/link", &alice, json!({ "path": "/_/Contacts/Nina.vcf", "target": "inconnu@example.org" })).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.post("/api/v1/contacts/link", &alice, json!({ "path": "/Photos/x.jpg" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.get("/api/v1/contacts", "Basic bm9wZTpub3Bl").await.0, StatusCode::UNAUTHORIZED);
}

fn png_bytes() -> Vec<u8> {
    let img = image::RgbaImage::from_fn(40, 30, |x, y| image::Rgba([(x * 6) as u8, (y * 8) as u8, 120, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[tokio::test]
async fn an_invitation_link_is_public_blurred_single_use_and_creates_the_account() {
    let b = bench("invite", None).await;
    let alice = basic("alice@example.org", &ALICE);
    put(&b.app, &alice, "/Photos/a.png", &png_bytes()).await;

    // Créer : authentification requise ; le lien est celui de la station, avec son QR.
    assert_eq!(b.post("/api/v1/invites", "Basic nope", json!({ "paths": ["/Photos"] })).await.0, StatusCode::UNAUTHORIZED);
    let (s, made) = b.post("/api/v1/invites", &alice, json!({ "paths": ["/Photos"], "label": "Léa" })).await;
    assert_eq!(s, StatusCode::OK, "{made}");
    let (token, url) = (made["token"].as_str().unwrap().to_owned(), made["url"].as_str().unwrap().to_owned());
    assert_eq!(url, format!("https://station.test/i/{token}"));
    assert!(made["qr_svg"].as_str().unwrap().contains("<svg"));

    // La page du lien : publique, jamais indexée, sans le jeton dans son contenu.
    let (s, h, body) = call(&b.app, Method::GET, &format!("/i/{token}"), None, &[("accept", "text/html")], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(h["x-robots-tag"].to_str().unwrap().contains("noindex") && String::from_utf8_lossy(&body).contains("invite.js") && !String::from_utf8_lossy(&body).contains(&token));
    // Son aperçu, sans compte : qui invite et combien.
    let (s, _, raw) = call(&b.app, Method::GET, &format!("/api/v1/invite/{token}"), None, &[], vec![]).await;
    let preview: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!((s, preview["from"].as_str(), preview["count"].as_u64()), (StatusCode::OK, Some("alice"), Some(1)), "{preview}");
    // La vignette (faite en tâche de fond) est un PNG de quelques pixels.
    let mut thumb = None;
    for _ in 0..100 {
        let (s, h, png) = call(&b.app, Method::GET, &format!("/api/v1/invite/{token}/thumb/0"), None, &[], vec![]).await;
        if s == StatusCode::OK {
            assert_eq!(h[header::CONTENT_TYPE], "image/png");
            thumb = Some(png);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let img = image::load_from_memory(&thumb.unwrap()).unwrap();
    assert!(img.width().max(img.height()) <= 16);

    // Réclamer : le compte naît, ses secrets sont remis une fois ; le lien ne sert plus.
    let (s, _, raw) = call(&b.app, Method::POST, &format!("/api/v1/invite/{token}/claim"), None, &[("content-type", "application/json")], json!({ "email": "lea@example.org", "lang": "fr" }).to_string().into_bytes()).await;
    let card: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!((s, card["email"].as_str(), card["shared"].as_u64(), card["from"].as_str()), (StatusCode::OK, Some("lea@example.org"), Some(1), Some("alice")), "{card}");
    assert!(card["nsec"].as_str().unwrap().starts_with("nsec1") && card["token"].as_str().is_some());
    let (s, ..) = call(&b.app, Method::POST, &format!("/api/v1/invite/{token}/claim"), None, &[("content-type", "application/json")], json!({ "email": "autre@example.org" }).to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::GONE);
    assert_eq!(call(&b.app, Method::GET, &format!("/api/v1/invite/{token}"), None, &[], vec![]).await.0, StatusCode::GONE);
    let (_, list) = b.get("/api/v1/invites", &alice).await;
    assert_eq!((list["invites"][0]["state"].as_str(), list["invites"][0]["url"].as_str()), (Some("claimed"), Some(url.as_str())));
    // Elle se connecte avec ses identifiants et voit les photos reçues.
    let lea = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("lea@example.org:{}", card["token"].as_str().unwrap())));
    let (s, v) = b.get("/api/v1/ucloud/list?path=/Partages/De_alice", &lea).await;
    assert_eq!((s, v["entries"].as_array().map(Vec::len)), (StatusCode::OK, Some(1)), "{v}");
    let _ = &b.bus;
}

#[tokio::test]
async fn the_pass_logs_in_locks_progressively_and_the_captain_can_unlock() {
    let b = bench("pass", None).await;
    let post = |uri: String, body: Value, auth: Option<String>| {
        let app = b.app.clone();
        async move {
            let (s, _, raw) = call(&app, Method::POST, &uri, auth.as_deref(), &[("content-type", "application/json")], body.to_string().into_bytes()).await;
            (s, serde_json::from_slice::<Value>(&raw).unwrap_or(Value::Null))
        }
    };
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    // Le bon PASS rend un jeton qui ouvre la session ; la signature est déléguée à la station (la clé ne sort pas).
    let (s, ok) = post("/api/v1/account/unlock".into(), json!({ "email": "Alice@Example.org", "pass": "123456" }), None).await;
    assert_eq!((s, ok["hex"].as_str()), (StatusCode::OK, Some(hex(&ALICE).as_str())), "{ok}");
    let session = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("alice@example.org:{}", ok["token"].as_str().unwrap())));
    assert_eq!(b.get("/api/v1/me", &session).await.0, StatusCode::OK);
    let (s, ev) = post("/api/v1/account/sign".into(), json!({ "kind": 1, "content": "bonjour", "tags": [] }), Some(session.clone())).await;
    assert_eq!((s, ev["pubkey"].as_str(), ev["content"].as_str()), (StatusCode::OK, Some(hex(&ALICE).as_str()), Some("bonjour")), "{ev}");
    assert_eq!(post("/api/v1/account/sign".into(), json!({ "kind": 1 }), None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(post("/api/v1/account/sign".into(), json!({ "kind": 30800, "content": "{}" }), Some(session)).await.0, StatusCode::BAD_REQUEST);

    // Une adresse inconnue et un compte sans fichier PASS (Bob) répondent exactement comme un PASS faux sur une adresse connue
    // d'un autre type : aucune réponse ne dit « cette adresse est inscrite » à qui ne connaît pas le PASS.
    let (s_unknown, unknown) = post("/api/v1/account/unlock".into(), json!({ "email": "inconnu@example.org", "pass": "123456" }), None).await;
    let (s_nopass, nopass) = post("/api/v1/account/unlock".into(), json!({ "email": "bob@example.org", "pass": "123456" }), None).await;
    assert_eq!((s_unknown, s_nopass), (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED));
    assert_eq!(unknown, nopass, "même message pour une adresse inconnue et pour un compte sans PASS");

    // Quatre échecs : 401 avec les essais restants ; le cinquième verrouille (429), même pour le bon code.
    for _ in 0..4 {
        assert_eq!(post("/api/v1/account/unlock".into(), json!({ "email": "alice@example.org", "pass": "000000" }), None).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(post("/api/v1/account/unlock".into(), json!({ "email": "alice@example.org", "pass": "000000" }), None).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(post("/api/v1/account/unlock".into(), json!({ "email": "alice@example.org", "pass": "123456" }), None).await.0, StatusCode::TOO_MANY_REQUESTS);
    // Le Capitaine voit le verrou et le lève ; un simple membre ne le peut pas.
    let (_, list) = b.get("/api/v1/station/accounts", &bob).await;
    let row = list["accounts"].as_array().unwrap().iter().find(|a| a["email"] == "alice@example.org").unwrap().clone();
    assert!(row["pass_locked_until"].as_u64().is_some(), "{row}");
    let url = format!("/api/v1/station/accounts/{}/unlock-pass", hex(&ALICE));
    assert_eq!(post(url.clone(), json!({}), Some(alice)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post(url, json!({}), Some(bob)).await.0, StatusCode::OK);
    assert_eq!(post("/api/v1/account/unlock".into(), json!({ "email": "alice@example.org", "pass": "123456" }), None).await.0, StatusCode::OK);
    // Mal formé : refusé avant tout essai.
    assert_eq!(post("/api/v1/account/unlock".into(), json!({ "email": "alice@example.org", "pass": "12" }), None).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_secret_card_given_at_registration_restores_the_account_on_another_station_through_the_web() {
    let (old, fresh) = (bench("card-old", None).await, bench("card-new", None).await);
    let json_post = &[("content-type", "application/json")][..];
    let (s, _, body) = call(&old.app, Method::POST, "/api/v1/register", None, json_post, json!({ "email": "Membre@Exemple.org", "lang": "fr" }).to_string().into_bytes()).await;
    let made: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(s, StatusCode::OK, "{made}");
    let p1 = made["card"].as_str().unwrap().to_owned();
    // P3 est gardée par la station d'accueil, qui la confie à ses amis hébergeurs : elle revient à voix haute ou en QR.
    let p3 = std::fs::read_to_string(old.dir.join("nostr/membre@exemple.org/.ssss/3")).unwrap();
    let card = format!("{p1}\n{p3}");
    let altered_input = |from: &str, to: &str| card.replacen(from, to, 1);
    assert!(p1.starts_with("astro-share:v1|membre@exemple.org|") && made.get("salt").is_none() && made.get("pepper").is_none() && made["card_svg"].as_str().is_some_and(|s| s.contains("<svg")), "{made}");

    // La page, son script et la route sont publics ; la page n'est jamais indexée.
    let (s, h, body) = call(&fresh.app, Method::GET, "/restore", None, &[], vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("carte de secours") && h["x-robots-tag"].to_str().unwrap().contains("noindex"));
    assert_eq!(call(&fresh.app, Method::GET, "/ui/restore.js", None, &[], vec![]).await.0, StatusCode::OK);

    // Le secours par les gardiens a fait rapatrier sa liste de contacts AVANT le rétablissement (crawl de sa clé) : stockée,
    // mais pas projetée, puisqu'il n'était pas encore hébergé ici.
    let h0 = made["hex"].as_str().unwrap().to_owned();
    let f = astro_nostr_proto::Filter { authors: Some(vec![h0.clone()]), kinds: Some(vec![3]), ..Default::default() };
    let at = now();
    let contacts = old.db.readers().read(move |c| astro_db::events::query_events(c, &f, at, 1)).await.unwrap();
    assert_eq!(contacts.len(), 1, "la naissance publie sa liste de contacts");
    let e = contacts[0].clone();
    fresh.db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.unwrap();
    let graph = |db: Arc<Db>, h: String| async move { db.readers().read(move |c| Ok(c.query_row("SELECT COUNT(*) FROM social_graph WHERE owner_hex = ?1 AND level = 1", [h], |r| r.get::<_, i64>(0))?)).await.unwrap() };
    assert_eq!(graph(fresh.db.clone(), h0.clone()).await, 0);

    // Autre station : même compte, nouveau PASS, aucune clé ni secret redonné.
    let ask = |card: &str| json!({ "card": card, "lang": "fr" }).to_string().into_bytes();
    let (s, h, body) = call(&fresh.app, Method::POST, "/api/v1/restore", None, json_post, ask(&card)).await;
    let r: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(h[header::CACHE_CONTROL], "no-store");
    assert_eq!((r["hex"].as_str(), r["email"].as_str(), r["restoring"].as_bool()), (made["hex"].as_str(), Some("membre@exemple.org"), Some(true)), "{r}");
    assert_ne!(r["pass"], made["pass"], "l'ancien PASS n'est pas récupérable");
    assert!(graph(fresh.db.clone(), h0.clone()).await > 0, "rétabli avec ses amis : la liste déjà là est reprojetée (sinon la restauration attend sans fin)");
    let login = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("membre@exemple.org:{}", r["token"].as_str().unwrap())));
    let (s, me) = fresh.get("/api/v1/me", &login).await;
    assert_eq!((s, me["hex"].as_str()), (StatusCode::OK, made["hex"].as_str()), "{me}");

    // Refus : déjà rétabli ici, carte altérée, corps illisible.
    assert_eq!(call(&fresh.app, Method::POST, "/api/v1/restore", None, json_post, ask(&card)).await.0, StatusCode::CONFLICT);
    let blank = bench("card-blank", None).await;
    assert_eq!(call(&blank.app, Method::POST, "/api/v1/restore", None, json_post, ask(&altered_input("membre@", "membre2@"))).await.0, StatusCode::BAD_REQUEST, "faute de frappe : somme de contrôle");
    assert_eq!(call(&blank.app, Method::POST, "/api/v1/restore", None, json_post, ask(&p1)).await.0, StatusCode::BAD_REQUEST, "une part seule ne suffit pas");
    assert_eq!(call(&blank.app, Method::POST, "/api/v1/restore", None, json_post, ask("n'importe quoi")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&blank.app, Method::POST, "/api/v1/restore", None, json_post, b"pas du json".to_vec()).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&blank.app, Method::GET, "/api/v1/me", None, &[], vec![]).await.0, StatusCode::UNAUTHORIZED, "la route n'ouvre aucune autre porte");
}

#[tokio::test]
async fn a_guest_registers_and_claims_an_invitation_without_an_email() {
    let b = bench("guest", None).await;
    let post = |uri: String, body: Value| {
        let app = b.app.clone();
        async move {
            let (s, _, raw) = call(&app, Method::POST, &uri, None, &[("content-type", "application/json")], body.to_string().into_bytes()).await;
            (s, serde_json::from_slice::<Value>(&raw).unwrap_or(Value::Null))
        }
    };
    let (s, card) = post("/api/v1/register".into(), json!({ "guest": true, "alias": "Léa", "lang": "fr" })).await;
    let email = card["email"].as_str().unwrap().to_owned();
    assert_eq!((s, card["guest"].as_bool(), card["pass"].as_str().map(str::len)), (StatusCode::OK, Some(true), Some(6)), "{card}");
    assert!(email.starts_with("lea-") && email.ends_with("@station.test") || email.ends_with("@uplanet.local"), "{email}");
    // Le PASS remis à la création ouvre la session de cet invité.
    let (s, ok) = post("/api/v1/account/unlock".into(), json!({ "email": email, "pass": card["pass"] })).await;
    assert_eq!((s, ok["guest"].as_bool()), (StatusCode::OK, Some(true)), "{ok}");

    // Une invitation se réclame aussi sans email.
    let alice = basic("alice@example.org", &ALICE);
    put(&b.app, &alice, "/Photos/a.png", &png_bytes()).await;
    let (_, made) = b.post("/api/v1/invites", &alice, json!({ "paths": ["/Photos"] })).await;
    let token = made["token"].as_str().unwrap();
    let (s, claimed) = post(format!("/api/v1/invite/{token}/claim"), json!({ "guest": true, "alias": "Max" })).await;
    assert_eq!((s, claimed["guest"].as_bool(), claimed["shared"].as_u64()), (StatusCode::OK, Some(true), Some(1)), "{claimed}");
    assert!(claimed["email"].as_str().unwrap().starts_with("max-"));
}

#[tokio::test]
async fn a_logged_in_member_accepts_an_invitation_and_errors_carry_stable_codes() {
    let b = bench("accept", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    put(&b.app, &alice, "/Photos/a.png", &png_bytes()).await;
    let (_, made) = b.post("/api/v1/invites", &alice, json!({ "paths": ["/Photos"] })).await;
    let token = made["token"].as_str().unwrap().to_owned();
    let uri = format!("/api/v1/invite/{token}/accept");
    // Il faut une session ; l'expéditeur ne peut pas accepter son propre lien.
    assert_eq!(b.post_empty(&uri, "Basic nope").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(b.post_empty(&uri, &alice).await.0, StatusCode::BAD_REQUEST);
    // Bob accepte : aucune création de compte, la photo arrive chez lui.
    let (s, ok) = b.post_empty(&uri, &bob).await;
    assert_eq!((s, ok["from"].as_str(), ok["shared"].as_u64()), (StatusCode::OK, Some("alice"), Some(1)), "{ok}");
    let (_, v) = b.get("/api/v1/ucloud/list?path=/Partages/De_alice", &bob).await;
    assert_eq!(v["entries"].as_array().map(Vec::len), Some(1), "{v}");
    // Lien consommé : 410 avec un code stable, que la page traduit ; un lien inconnu : 404.
    let (s, again) = b.post_empty(&uri, &bob).await;
    assert_eq!((s, again["code"].as_str()), (StatusCode::GONE, Some("invite_used")), "{again}");
    let (s, gone) = {
        let (s, _, raw) = call(&b.app, Method::GET, &format!("/api/v1/invite/{token}"), None, &[], vec![]).await;
        (s, serde_json::from_slice::<Value>(&raw).unwrap())
    };
    assert_eq!((s, gone["code"].as_str()), (StatusCode::GONE, Some("invite_used")));
    // Une adresse déjà inscrite ici : 409 « email_taken » sur une invitation neuve.
    let (_, made) = b.post("/api/v1/invites", &alice, json!({ "paths": ["/Photos"] })).await;
    let t2 = made["token"].as_str().unwrap();
    let (s, _, raw) = call(&b.app, Method::POST, &format!("/api/v1/invite/{t2}/claim"), None, &[("content-type", "application/json")], json!({ "email": "alice@example.org" }).to_string().into_bytes()).await;
    let taken: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!((s, taken["code"].as_str()), (StatusCode::CONFLICT, Some("email_taken")), "{taken}");
}

/// Sert le routeur d'une station de test sur un port local et rend son origine (`http://127.0.0.1:port`).
async fn serve_local(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    origin
}

#[tokio::test]
async fn an_invitation_from_another_station_is_accepted_with_a_signature_made_by_the_recipients_station() {
    // A : la station d'Alice (expéditrice). B : celle de Bob, qui n'y est pas hébergé.
    let a = bench("remote-a", None).await;
    let b = bench("remote-b", None).await;
    a.db.writer().execute("UPDATE identities SET hosted = 0 WHERE hex = ?1", vec![V::Text(hex(&BOB))]).await.unwrap();
    b.db.writer().execute("UPDATE identities SET hosted = 0 WHERE hex = ?1", vec![V::Text(hex(&ALICE))]).await.unwrap();
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    put(&a.app, &alice, "/Photos/a.png", &png_bytes()).await;
    let (_, made) = a.post("/api/v1/invites", &alice, json!({ "paths": ["/Photos"], "label": "Bob" })).await;
    let token = made["token"].as_str().unwrap().to_owned();
    // 130 photos en tout (entrées et clés, sans leurs blobs) : trois pages, la dernière en tâche de fond.
    a.db.writer().transaction(|tx| {
        for i in 0..129 {
            let cid = format!("bafkreib{}", format!("{i:03}").chars().map(|c| char::from(b'a' + c as u8 - b'0')).collect::<String>().repeat(17));
            tx.execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, sha_plain, data) SELECT owner_hex, '/Photos/' || ?1 || '.png', parent, type, ?1, mime, size, sha_plain, data FROM ucloud_entries WHERE path = '/Photos/a.png'", [&cid])?;
            tx.execute("INSERT INTO ucloud_keyring(owner_hex, cid, key_hex, enc) SELECT owner_hex, ?1, key_hex, enc FROM ucloud_keyring LIMIT 1", [&cid])?;
        }
        Ok(())
    }).await.unwrap();
    let origin = serve_local(a.app.clone()).await;

    // L'aperçu public ne donne pas la clé de l'expéditeur ; la station de Bob la reçoit, en signant sa demande.
    let (_, _, raw) = call(&a.app, Method::GET, &format!("/api/v1/invite/{token}"), None, &[], vec![]).await;
    assert!(!String::from_utf8_lossy(&raw).contains(&hex(&ALICE)));

    // Sans session sur sa propre station, rien ne part ; une adresse en clair ou un jeton inconnu sont refusés.
    let go = |body: Value| { let (app, bob) = (b.app.clone(), bob.clone()); async move { api(&app, Method::POST, "/api/v1/invites/remote-accept", &bob, Some(body)).await } };
    assert_eq!(b.post("/api/v1/invites/remote-accept", "Basic nope", json!({ "origin": origin, "token": token })).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(go(json!({ "origin": "ftp://x", "token": token })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(go(json!({ "origin": origin, "token": "f".repeat(32) })).await.0, StatusCode::GONE, "lien inconnu de la station d'origine");

    let (s, ok) = go(json!({ "origin": origin, "token": token })).await;
    assert_eq!((s, ok["from"].as_str()), (StatusCode::OK, Some("alice")), "{ok}");
    assert_eq!((ok["count"].as_u64(), ok["sent"].as_u64(), ok["later"].as_u64(), ok["warnings"].as_array().map(Vec::len)), (Some(130), Some(100), Some(30), Some(0)), "{ok}");
    // Toutes les enveloppes sont chez Bob, chacune une fois : le relai (dix enveloppes d'inconnu par minute) n'est pas sur le chemin.
    let wraps = || async { b.db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM nostr_events WHERE kind = 1059", [], |r| r.get::<_, i64>(0))?)).await.unwrap() };
    for _ in 0..100 {
        if wraps().await >= 130 { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(wraps().await, 130);

    // Station A : le lien est utilisé par Bob ; Alice le suit et détient sa liste de contacts signée.
    let (claimed_by, follows): (Option<String>, i64) = a.db.readers().read({ let (t, bob_hex) = (token.clone(), hex(&BOB)); move |c| Ok((
        c.query_row("SELECT claimed_by FROM invites WHERE token = ?1", [&t], |r| r.get(0))?,
        c.query_row("SELECT COUNT(*) FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level = 1", [hex(&ALICE), bob_hex], |r| r.get(0))?,
    )) }).await.unwrap();
    assert_eq!((claimed_by, follows), (Some(hex(&BOB)), 1));
    // Station B : Bob suit Alice, et la liste de contacts d'Alice (qui le suit) est rangée AVANT toute photo : sans elle, ShareInbox
    // écarterait l'enveloppe.
    let (bob_follows, alice_follows_bob): (i64, i64) = b.db.readers().read({ let bob_hex = hex(&BOB); move |c| Ok((
        c.query_row("SELECT COUNT(*) FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level = 1", [&bob_hex, &hex(&ALICE)], |r| r.get(0))?,
        c.query_row("SELECT COUNT(*) FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq WHERE e.kind = 3 AND e.pubkey = ?1 AND t.name = 'p' AND t.value = ?2", [hex(&ALICE), bob_hex], |r| r.get(0))?,
    )) }).await.unwrap();
    assert_eq!((bob_follows, alice_follows_bob), (1, 1));

    // Usage unique, même à distance.
    let (s, again) = go(json!({ "origin": origin, "token": token })).await;
    assert_eq!((s, again["code"].as_str()), (StatusCode::GONE, Some("invite_gone")), "{again}");

    // L'envoi est réservé à celui qui a accepté, pendant un temps limité ; la signature est liée à l'URL, au corps, et à usage unique.
    let url = format!("http://station.test/api/v1/invite/{token}/deliver");
    let sign = |secret: &[u8; 32], url: &str, body: &str| astro_crypto::nip98::authorization_header(secret, "POST", url, Some(body.as_bytes()), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()).unwrap();
    let post = |url: String, auth: String, body: String| { let app = a.app.clone(); async move {
        let path = url.strip_prefix("http://station.test").unwrap().to_owned();
        let (s, _, raw) = call(&app, Method::POST, &path, Some(&auth), &[("content-type", "application/json")], body.into_bytes()).await;
        (s, serde_json::from_slice::<Value>(&raw).unwrap_or(Value::Null))
    } };
    let h = sign(&ALICE, &url, "{}");
    assert_eq!(post(url.clone(), h, "{}".into()).await.0, StatusCode::BAD_REQUEST, "pas celui qui a accepté");
    let h = sign(&BOB, &url, "{}");
    let (s, _) = post(url.clone(), h.clone(), "{\"x\":1}".into()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "le corps ne correspond pas à la signature");
    // Signature valide de celui qui a accepté : autorisé (corps vide d'une station ancienne : la station pousse, ici sans relai joignable) ;
    // rejouée : refusée.
    let (s, old) = post(url.clone(), h.clone(), "{}".into()).await;
    assert_eq!((s, old["sent"].as_u64(), old["error"].is_string()), (StatusCode::OK, Some(0), true), "{old}");
    assert_eq!(post(url, h, "{}".into()).await.0, StatusCode::UNAUTHORIZED, "une signature ne sert qu'une fois");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_asks_over_mcp_and_the_member_decides_through_the_api() {
    let b = bench("agents", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    // Sans compte, pas de registre.
    assert_eq!(b.get("/api/v1/agents", "Basic !!!").await.0, StatusCode::UNAUTHORIZED);

    let (s, made) = b.post("/api/v1/agents", &alice, json!({ "name": "BRO", "group": "Agents", "max_secs": 300 })).await;
    assert_eq!(s, StatusCode::OK, "{made}");
    let token = made["token"].as_str().unwrap().to_owned();
    // Le registre est un 31903 `d = agents` stocké et projeté par le relai, chiffré pour Alice seule.
    let (n, content): (i64, String) = b.db.readers().read(|c| Ok((c.query_row("SELECT COUNT(*) FROM nostr_events WHERE kind = 31903", [], |r| r.get(0))?, c.query_row("SELECT value FROM kv WHERE scope = 'agents'", [], |r| r.get(0))?))).await.unwrap();
    assert_eq!(n, 1);
    assert!(!content.contains("BRO") && !content.contains(&token));
    let (_, list) = b.get("/api/v1/agents", &alice).await;
    assert_eq!(list["agents"][0]["name"], "BRO");
    assert!(!list.to_string().contains(&token));
    // Bob ne voit pas les agents d'Alice.
    assert_eq!(b.get("/api/v1/agents", &bob).await.1["agents"].as_array().map(Vec::len), Some(0));

    let rpc = |auth: Option<String>, body: Value| {
        let app = b.app.clone();
        async move {
            let hdrs: Vec<(&str, String)> = std::iter::once(("content-type", "application/json".to_owned())).chain(auth.map(|a| ("authorization", a))).collect();
            let refs: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let (s, h, bytes) = call(&app, Method::POST, "/mcp", None, &refs, body.to_string().into_bytes()).await;
            (s, h, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    // Un jeton absent ou faux : 401 annonçant Bearer, rien n'est traité ; un compte de la station n'ouvre pas /mcp.
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    for auth in [None, Some("Bearer ag1_faux".to_owned()), Some(alice.clone())] {
        let (s, h, _) = rpc(auth, ping.clone()).await;
        assert_eq!((s, h.get("www-authenticate").map(|v| v.to_str().unwrap())), (StatusCode::UNAUTHORIZED, Some("Bearer")));
    }
    let bearer = Some(format!("Bearer {token}"));
    let (s, _, tools) = rpc(bearer.clone(), json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    assert_eq!((s, tools["result"]["tools"].as_array().map(Vec::len)), (StatusCode::OK, Some(12)));
    let (s, _, none) = rpc(bearer.clone(), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
    assert_eq!((s, none), (StatusCode::ACCEPTED, Value::Null));

    let (_, _, asked) = rpc(bearer.clone(), json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "demander_acces", "arguments": { "site": "impots.gouv.fr", "raison": "télécharger mon avis" } } })).await;
    let id = serde_json::from_str::<Value>(asked["result"]["content"][0]["text"].as_str().unwrap()).unwrap()["id"].as_str().unwrap().to_owned();
    // Alice est prévenue sur son flux d'activité, et elle seule.
    let mine: Vec<_> = b.bus.recent(20).into_iter().filter(|a| a.kind == "agent").collect();
    assert!(mine.len() == 1 && mine[0].message.contains("impots.gouv.fr"), "{mine:?}");
    let (_, pending) = b.get("/api/v1/agents/requests", &alice).await;
    assert_eq!(pending["requests"][0]["state"], "pending");
    assert_eq!(b.get("/api/v1/agents/requests", &bob).await.1["requests"].as_array().map(Vec::len), Some(0));
    // Bob ne peut pas trancher la demande d'Alice.
    assert_eq!(b.post("/api/v1/agents/decide", &bob, json!({ "id": id, "approve": true })).await.0, StatusCode::NOT_FOUND);
    let (s, granted) = b.post("/api/v1/agents/decide", &alice, json!({ "id": id, "approve": true, "secs": 9999 })).await;
    assert_eq!((s, granted["state"].as_str()), (StatusCode::OK, Some("granted")));
    let (_, _, status) = rpc(bearer.clone(), json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "statut_acces", "arguments": { "id": id } } })).await;
    assert!(status["result"]["content"][0]["text"].as_str().unwrap().contains("\"granted\""));

    // Retrait : le jeton ne marche plus.
    let aid = list["agents"][0]["id"].as_str().unwrap();
    assert_eq!(b.post("/api/v1/agents/revoke", &alice, json!({ "id": aid })).await.0, StatusCode::OK);
    assert_eq!(rpc(bearer, ping).await.0, StatusCode::UNAUTHORIZED);
}

/// Un jeton d'appareil n'ouvre que le WebDAV de son dossier : jamais l'API de l'interface, ni les routes gardées du proxy.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_token_opens_webdav_only_never_the_api() {
    let b = bench("device-api", None).await;
    let (_, token) = astro_dav::devices::create(&b.db, &hex(&ALICE), "Téléphone", "/Photos/Téléphone", astro_dav::devices::Mode::ReadWrite).await.unwrap();
    let device = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("alice@example.org:{token}")));
    // Le jeton principal ouvre l'API ; celui de l'appareil, jamais.
    assert_eq!(b.get("/api/v1/me", &basic("alice@example.org", &ALICE)).await.0, StatusCode::OK);
    for uri in ["/api/v1/me", "/api/v1/dashboard", "/api/v1/account", "/api/v1/ucloud/list?path=%2F"] {
        assert_eq!(b.get(uri, &device).await.0, StatusCode::UNAUTHORIZED, "{uri}");
    }
    assert_eq!(b.post("/api/v1/account/token", &device, json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(b.post("/api/v1/account/token/show", &device, json!({})).await.0, StatusCode::UNAUTHORIZED, "un jeton d'appareil ne lit jamais le jeton principal");
    assert_eq!(b.post("/api/v1/devices", &device, json!({ "label": "pirate", "root": "/Photos/x", "mode": "readwrite" })).await.0, StatusCode::UNAUTHORIZED, "un appareil ne s'en crée pas d'autres");
    // Le WebDAV de son dossier, lui, répond.
    let (s, _, _) = call(&b.app, Method::from_bytes(b"PROPFIND").unwrap(), "/dav/", Some(&device), &[("depth", "0")], vec![]).await;
    assert_eq!(s.as_u16(), 207);
}

async fn payer_link(db: &Db, owner: &str) -> (String, i64) {
    let k = owner.to_owned();
    db.readers().read(move |c| Ok(c.query_row("SELECT value, updated_at FROM kv WHERE scope = 'hosting_payer' AND key = ?1", [k], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?)).await.unwrap()
}

/// Deux UPlanet sur la station : le Capitaine confie la facture d'Alice (ORIGIN) à son compte dans l'UPlanet Ẑen voisine, créé
/// pour l'occasion par le registre de CE plan (même email, codes rendus une fois). Le membre le voit ; rien d'autre ne bouge.
#[tokio::test(flavor = "multi_thread")]
async fn the_captain_entrusts_a_members_bill_to_her_account_in_a_zen_uplanet() {
    let zdir = std::env::temp_dir().join(format!("astroportd-ui-payer-zen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&zdir);
    std::fs::create_dir_all(&zdir).unwrap();
    let zdb = Arc::new(Db::open(&zdir.join("uplanet.db"), 2).unwrap());
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'bob@example.org', 1)", vec![V::Text("b3".repeat(32))]).await.unwrap();
    let zreg = Arc::new(astroportd::register::Registrar::new(zdb.clone(), zdir.join("nostr"), "ab".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    // Cette UPlanet d'essai tient lieu de Â : seules les UPlanet inscrites dans le code encaissent l'hébergement.
    astroportd::coop_config::admit_hosting_for_tests(&"ab".repeat(32));
    astroportd::hosting_payer::open_guichet("zenpayer", Arc::new(astroportd::hosting_payer::Guichet::new(zreg, zdb.clone())));
    let zen = astroportd::person_keys::Sibling { name: "zenpayer".into(), db: zdir.join("uplanet.db"), game: None, origin: false };
    let b = bench_planes("payer", None, |_| {}, None, vec![zen]).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let (a, url) = (hex(&ALICE), format!("/api/v1/station/accounts/{}/payer", hex(&ALICE)));

    let list = b.get("/api/v1/station/accounts", &bob).await.1;
    assert_eq!(list["payers"][0]["plane"], "zenpayer", "{list}");
    // Un membre ne choisit pas lui-même ; une UPlanet inconnue ou le Capitaine sont refusés.
    assert_eq!(b.post(&url, &alice, json!({ "plane": "zenpayer" })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post(&url, &bob, json!({ "plane": "zen-inconnue" })).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.post(&format!("/api/v1/station/accounts/{}/payer", hex(&BOB)), &bob, json!({ "plane": "zenpayer" })).await.0, StatusCode::NOT_FOUND);

    // Le Capitaine choisit : le compte Ẑen d'Alice est créé dans SA base, avec le même email.
    let (s, r) = b.post(&url, &bob, json!({ "plane": "zenpayer", "lang": "fr" })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["created"]["email"], "alice@example.org");
    let payer = r["payer"]["hex"].as_str().unwrap().to_owned();
    let p = payer.clone();
    let zemail: String = zdb.readers().read(move |c| Ok(c.query_row("SELECT email FROM identities WHERE hex = ?1 AND hosted = 1 AND role = 'multipass'", [p], |r| r.get(0))?)).await.unwrap();
    assert_eq!(zemail, "alice@example.org");
    assert_ne!(payer, a, "une clé par UPlanet : la formule reste isolée");
    let (value, first) = payer_link(&b.db, &a).await;
    assert_eq!(value, format!("zenpayer:{payer}"));

    // Le même choix encore : le compte existe déjà (aucun code rendu) et la première facture n'est pas repoussée.
    std::thread::sleep(Duration::from_millis(1100));
    let (s, r) = b.post(&url, &bob, json!({ "plane": "zenpayer" })).await;
    assert_eq!((s, r["created"].is_null(), r["payer"]["hex"].as_str()), (StatusCode::OK, true, Some(payer.as_str())));
    assert_eq!(payer_link(&b.db, &a).await.1, first);

    // Le Capitaine et le membre le voient.
    let list = b.get("/api/v1/station/accounts", &bob).await.1;
    let row = list["accounts"].as_array().unwrap().iter().find(|x| x["hex"] == a.as_str()).unwrap().clone();
    assert_eq!(row["payer"]["plane"], "zenpayer", "{row}");
    let fp = b.get("/api/v1/me/footprint", &alice).await.1;
    assert_eq!(fp["hosting"]["payer"]["plane"], "zenpayer", "{fp}");

    // Retour à ORIGIN.
    let (s, r) = b.post(&url, &bob, json!({ "plane": null })).await;
    assert_eq!((s, r["payer"].is_null()), (StatusCode::OK, true));
    assert!(b.get("/api/v1/me/footprint", &alice).await.1["hosting"]["payer"].is_null());

    // Le membre choisit lui-même, pour son seul compte : ses choix sont listés, son lien est posé, puis retiré.
    let wl = b.get("/api/v1/me/wallets", &alice).await.1;
    assert_eq!((wl["hosting"]["choices"][0]["plane"].as_str(), wl["hosting"]["payer"].is_null()), (Some("zenpayer"), true), "{wl}");
    let (s, r) = b.post("/api/v1/me/payer", &alice, json!({ "plane": "zenpayer" })).await;
    assert_eq!((s, r["payer"]["hex"].as_str(), r["created"].is_null()), (StatusCode::OK, Some(payer.as_str()), true), "{r}");
    assert_eq!(b.get("/api/v1/me/wallets", &alice).await.1["hosting"]["payer"], "zenpayer");
    assert_eq!(b.post("/api/v1/me/payer", &alice, json!({ "plane": "zen-inconnue" })).await.0, StatusCode::NOT_FOUND);
    let (s, r) = b.post("/api/v1/me/payer", &alice, json!({ "plane": null })).await;
    assert_eq!((s, r["payer"].is_null()), (StatusCode::OK, true));
    assert!(b.get("/api/v1/me/wallets", &bob).await.1["hosting"]["choices"].as_array().is_some_and(Vec::is_empty), "le Capitaine ne paie pas d'hébergement");

    // Seul le Capitaine de l'UPlanet Ẑen peut y créer un compte.
    zdb.writer().execute("DELETE FROM identities WHERE role = 'multipass'", vec![]).await.unwrap();
    zdb.writer().execute("UPDATE identities SET email = 'autre@example.org' WHERE role = 'captain'", vec![]).await.unwrap();
    assert_eq!(b.post(&url, &bob, json!({ "plane": "zenpayer" })).await.0, StatusCode::FORBIDDEN);
    let _ = std::fs::remove_dir_all(&zdir);
}

/// Un membre atteint SON compte dans une UPlanet Ẑen voisine (même email) : sa clé là-bas pour son QR « Recevoir », jamais celle
/// d'un autre ; sans compte dans ce plan, ou plan inconnu ou mal écrit, c'est refusé. Rien n'est créé par ces lectures.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_reaches_her_own_account_in_a_neighbour_uplanet() {
    let zdir = std::env::temp_dir().join(format!("astroportd-ui-member-plane-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&zdir);
    std::fs::create_dir_all(&zdir).unwrap();
    let zdb = Arc::new(Db::open(&zdir.join("uplanet.db"), 2).unwrap());
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'bob@example.org', 1)", vec![V::Text("b5".repeat(32))]).await.unwrap();
    let zreg = Arc::new(astroportd::register::Registrar::new(zdb.clone(), zdir.join("nostr"), "ac".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    astroportd::coop_config::admit_hosting_for_tests(&"ac".repeat(32));
    let zg = Arc::new(astroportd::hosting_payer::Guichet::new(zreg, zdb.clone()));
    astroportd::hosting_payer::open_guichet("zenmember", zg.clone());
    let zen = astroportd::person_keys::Sibling { name: "zenmember".into(), db: zdir.join("uplanet.db"), game: None, origin: false };
    let b = bench_planes("memberplane", None, |_| {}, None, vec![zen]).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));

    // Sans compte dans ce plan : refusé (404), et rien n'est créé par la lecture.
    let none = b.get("/api/v1/me/zen/receive?plane=zenmember", &alice).await;
    assert_eq!(none.0, StatusCode::NOT_FOUND, "{}", none.1);
    let n: i64 = zdb.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM identities WHERE role = 'multipass'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(n, 0, "une lecture ne crée jamais de compte");
    // Plan inconnu, nom mal écrit : refusés.
    assert_eq!(b.get("/api/v1/me/zen/receive?plane=zen-inconnue", &alice).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.get("/api/v1/me/zen/receive?plane=a%2Fb", &alice).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.get("/api/v1/me/zen/history?plane=zen-inconnue", &alice).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.post("/api/v1/me/zen/preview", &alice, json!({ "plane": "zen-inconnue", "to": "cash", "amount_zen": 1 })).await.0, StatusCode::NOT_FOUND);
    // Le plan d'ORIGIN lui-même n'est pas un « plan voisin ».
    assert_ne!(b.get("/api/v1/me/zen/receive?plane=origin", &alice).await.0, StatusCode::OK);

    // Le Capitaine lui ouvre un compte dans ce plan : sa clé là-bas sert au QR « Recevoir », avec le nom du plan.
    let (s, r) = b.post(&format!("/api/v1/station/accounts/{}/payer", hex(&ALICE)), &bob, json!({ "plane": "zenmember", "lang": "fr" })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let theirs = r["payer"]["hex"].as_str().unwrap().to_owned();
    let (s, rec) = b.get("/api/v1/me/zen/receive?plane=zenmember&amount=5", &alice).await;
    assert_eq!(s, StatusCode::OK, "{rec}");
    assert_eq!(rec["hex"], theirs.as_str());
    assert_ne!(rec["hex"], hex(&ALICE).as_str(), "une clé par UPlanet");
    let url = rec["url"].as_str().unwrap();
    assert!(url.contains(&format!("to={theirs}")) && url.contains("&p=zenmember") && url.ends_with("&a=5"), "{url}");
    // Sans plan, c'est toujours son compte ORIGIN.
    let own = b.get("/api/v1/me/zen/receive", &alice).await.1;
    assert_eq!(own["hex"], hex(&ALICE).as_str());
    assert!(own["plane"].is_null());
    // Bob (Capitaine d'ORIGIN et de ce plan) n'obtient que SA clé, jamais celle d'Alice.
    let (s, bobs) = b.get("/api/v1/me/zen/receive?plane=zenmember", &bob).await;
    assert!(s == StatusCode::OK && bobs["hex"] != theirs.as_str() || s == StatusCode::NOT_FOUND, "{bobs}");
    // Un compte non authentifié n'y a pas accès.
    assert_eq!(b.get("/api/v1/me/zen/receive?plane=zenmember", &basic("alice@example.org", &BOB)).await.0, StatusCode::UNAUTHORIZED);

    // Aperçu, destinataires et envoi depuis ce plan : la caisse de CE plan agit sous l'identité qu'Alice y a (jamais sa clé ORIGIN,
    // jamais une autre), sans clé `captain`, et le nom du plan ne lui est pas transmis.
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, serde_json::Value)>::new()));
    let log = seen.clone();
    zg.attach_member_credit(Arc::new(move |_ip, op, body| {
        let log = log.clone();
        Box::pin(async move {
            log.lock().unwrap().push((op.to_owned(), body.clone()));
            Ok(json!({ "op": op, "ok": true }))
        })
    }));
    for (uri, op) in [("/api/v1/me/zen/recipients", "recipients"), ("/api/v1/me/zen/preview", "preview"), ("/api/v1/me/zen/send", "send")] {
        // Les destinataires se demandent par `?plane=` (pas de corps) ; l'aperçu et l'envoi portent `plane` dans leur corps.
        let uri = if op == "recipients" { format!("{uri}?plane=zenmember") } else { uri.to_owned() };
        let (s, r) = b.post(&uri, &alice, json!({ "plane": "zenmember", "to": "cash", "amount_zen": 3, "credit_id": "x" })).await;
        assert_eq!((s, r["op"].as_str()), (StatusCode::OK, Some(op)), "{uri} {r}");
    }
    {
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 3);
        for (_, body) in calls.iter() {
            assert_eq!(body["_who"]["hex"], theirs.as_str(), "sous l'identité d'Alice dans ce plan");
            assert_eq!(body["_who"]["email"], "alice@example.org");
            assert_eq!(body["_who"]["captain"], false);
            assert!(body.get("plane").is_none(), "le nom du plan ne passe pas à la caisse");
            assert_ne!(body["_who"]["hex"], hex(&ALICE).as_str());
        }
    }
    // Sans `plane`, le geste reste dans ORIGIN : la caisse du plan n'est pas appelée.
    let before = seen.lock().unwrap().len();
    let _ = b.post("/api/v1/me/zen/preview", &alice, json!({ "to": "cash", "amount_zen": 3 })).await;
    assert_eq!(seen.lock().unwrap().len(), before, "pas de plan : pas d'appel à la caisse du plan");
    let _ = std::fs::remove_dir_all(&zdir);
}

/// Station M : ORIGIN + l'UPlanet Ẑen « zenbons » d'un commerçant. Son Capitaine (Bob) offre un portefeuille ; Alice, hébergée sur
/// une AUTRE station (H), l'accepte depuis chez elle : H signe la demande avec la clé d'Alice et donne l'email de son MULTIPASS.
/// Le compte est ouvert dans zenbons (gratuit, preuve d'usage notée : sa primale partira), le portefeuille s'ajoute à ses Ẑen.
#[tokio::test(flavor = "multi_thread")]
async fn a_captain_offers_a_wallet_to_a_friend_hosted_on_another_station() {
    let zdir = std::env::temp_dir().join(format!("astroportd-ui-wallet-zen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&zdir);
    std::fs::create_dir_all(&zdir).unwrap();
    let zdb = Arc::new(Db::open(&zdir.join("uplanet.db"), 2).unwrap());
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'bob@example.org', 1)", vec![V::Text("b4".repeat(32))]).await.unwrap();
    // Secret propre à ce guichet : les guichets sont communs au binaire d'essai, et l'empreinte d'une UPlanet désigne son salon.
    let zreg = Arc::new(astroportd::register::Registrar::new(zdb.clone(), zdir.join("nostr"), "c7".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    let zg = Arc::new(astroportd::hosting_payer::Guichet::new(zreg, zdb.clone()));
    astroportd::hosting_payer::open_guichet("zenbons", zg.clone());
    let zen = astroportd::person_keys::Sibling { name: "zenbons".into(), db: zdir.join("uplanet.db"), game: None, origin: false };
    let m = bench_planes("wallet-m", None, |_| {}, None, vec![zen]).await;
    let h = bench("wallet-h", None).await;
    m.db.writer().execute("UPDATE identities SET hosted = 0 WHERE hex = ?1", vec![V::Text(hex(&ALICE))]).await.unwrap(); // Alice vit sur H
    let origin = serve_local(m.app.clone()).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));

    // Le Capitaine de M offre ; un membre ne le peut pas, ni pour ORIGIN.
    assert_eq!(h.post("/api/v1/station/wallet-offers", &alice, json!({ "plane": "zenbons" })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(m.post("/api/v1/station/wallet-offers", &bob, json!({ "plane": "origin" })).await.0, StatusCode::NOT_FOUND);
    let (s, o) = m.post("/api/v1/station/wallet-offers", &bob, json!({ "plane": "zenbons", "label": "Bienvenue au marché" })).await;
    assert_eq!(s, StatusCode::OK, "{o}");
    let link = format!("{origin}{}", o["path"].as_str().unwrap());
    let token = o["token"].as_str().unwrap().to_owned();
    let (s, _, raw) = call(&m.app, Method::GET, &format!("/api/v1/wallet-offer/{token}"), None, &[], vec![]).await;
    let pv: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!((s, pv["plane"].as_str(), pv["label"].as_str()), (StatusCode::OK, Some("zenbons"), Some("Bienvenue au marché")), "{pv}");

    // Alice, chez elle : d'abord ce que c'est (et l'adresse qui sera donnée), puis l'accord.
    let (s, look) = h.post("/api/v1/me/wallets", &alice, json!({ "url": link, "confirm": false })).await;
    assert_eq!((s, look["plane"].as_str(), look["email"].as_str()), (StatusCode::OK, Some("zenbons"), Some("alice@example.org")), "{look}");
    let (s, got) = h.post("/api/v1/me/wallets", &alice, json!({ "url": link, "confirm": true })).await;
    assert_eq!(s, StatusCode::OK, "{got}");
    assert_eq!(got["created"]["email"], "alice@example.org");
    assert!(got["created"]["pass"].as_str().is_some_and(|p| !p.is_empty()), "codes rendus une fois");
    let zen_hex = got["wallet"]["hex"].as_str().unwrap().to_owned();
    assert_ne!(zen_hex, hex(&ALICE), "une clé par UPlanet");
    let zh = zen_hex.clone();
    let (email, price, proof): (String, String, i64) = zdb.readers().read(move |c| Ok(c.query_row(
        "SELECT i.email, (SELECT value FROM kv WHERE scope = 'hosting_price' AND key = i.hex), (SELECT COUNT(*) FROM kv WHERE scope = 'member_proof' AND key = i.hex) FROM identities i WHERE i.hex = ?1 AND i.hosted = 1",
        [zh], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?)).await.unwrap();
    assert_eq!((email.as_str(), price.as_str(), proof), ("alice@example.org", "0", 1), "même email, gratuit, preuve d'usage : la primale partira");
    let mine = h.get("/api/v1/me/wallets", &alice).await.1;
    assert_eq!(mine["wallets"][0]["plane"], "zenbons", "{mine}");
    assert_eq!(mine["wallets"][0]["label"], "Bienvenue au marché");
    // La liste n'existe que dans un événement chiffré pour Alice seule (rien en clair) ; une autre station qui le reçoit, comme
    // après la perte de la sienne (crawl), la retrouve.
    let f = astro_nostr_proto::Filter { authors: Some(vec![hex(&ALICE)]), kinds: Some(vec![30078]), tags: [('d', vec!["uplanet/wallets".to_owned()])].into_iter().collect(), ..Default::default() };
    let at = now();
    let evs = h.db.readers().read(move |c| astro_db::events::query_events(c, &f, at, 10)).await.unwrap();
    assert!(evs.len() == 1 && !evs[0].content.contains("zenbons") && !evs[0].content.contains("g1pub"), "liste chiffrée, publiée par Alice");
    let h2 = bench("wallet-h2", None).await;
    let e = evs[0].clone();
    h2.db.writer().transaction(move |tx| { astro_db::events::insert_event(tx, &e)?; Ok(()) }).await.unwrap();
    assert_eq!(h2.get("/api/v1/me/wallets", &alice).await.1["wallets"][0]["plane"], "zenbons", "retrouvée sur une autre station");

    // Usage unique ; la même personne revient avec une nouvelle offre : son portefeuille, sans nouveau compte ni codes.
    let (s, again) = h.post("/api/v1/me/wallets", &alice, json!({ "url": link, "confirm": true })).await;
    assert_eq!((s, again["code"].as_str()), (StatusCode::GONE, Some("invite_gone")), "{again}");
    let o2 = m.post("/api/v1/station/wallet-offers", &bob, json!({ "plane": "zenbons" })).await.1;
    let link2 = format!("{origin}{}", o2["path"].as_str().unwrap());
    let (s, back) = h.post("/api/v1/me/wallets", &alice, json!({ "url": link2, "confirm": true })).await;
    assert_eq!((s, back["created"].is_null(), back["wallet"]["hex"].as_str()), (StatusCode::OK, true, Some(zen_hex.as_str())), "{back}");
    // (On ne compte que les portefeuilles offerts : les comptes `here` viennent des guichets ouverts par d'autres tests du processus.)
    assert_eq!(h.get("/api/v1/me/wallets", &alice).await.1["wallets"].as_array().unwrap().iter().filter(|w| w["here"] != true).count(), 1, "pas de doublon dans la liste");


    // Une autre clé qui se réclame de l'adresse d'Alice, ou de celle d'un compte de M : refusé.
    let o3 = m.post("/api/v1/station/wallet-offers", &bob, json!({ "plane": "zenbons" })).await.1;
    let accept = format!("{origin}/api/v1/wallet-offer/{}/accept", o3["token"].as_str().unwrap());
    let forge = |who: &[u8; 32], email: &str| {
        let body = json!({ "email": email }).to_string();
        let auth = astro_crypto::nip98::authorization_header(who, "POST", &accept, Some(body.as_bytes()), now()).unwrap();
        (auth, body)
    };
    let mut lim = astroportd::fetch::FetchLimits::new(64 * 1024);
    lim.allow_private = true;
    let status = |r: Result<Vec<u8>, astroportd::fetch::FetchError>| match r { Err(astroportd::fetch::FetchError::Status(c)) => c, Ok(_) => 200, Err(_) => 0 }; // 0 : la station n'a pas répondu
    let (auth, body) = forge(&BOB, "alice@example.org");
    assert_eq!(status(astroportd::fetch::post_json_with(&accept, &body, &[("authorization", auth)], &lim).await), 409, "la clé de Bob ne prend pas le portefeuille d'Alice");
    let (auth, body) = forge(&ALICE, "bob@example.org");
    assert_eq!(status(astroportd::fetch::post_json_with(&accept, &body, &[("authorization", auth)], &lim).await), 409, "l'adresse d'un compte de M sous une autre clé");
    let path = accept.trim_start_matches(&origin).to_owned();
    let (s, _, _) = call(&m.app, Method::POST, &path, None, &[("content-type", "application/json")], b"{}".to_vec()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "sans signature");
    // L'offre refusée reste utilisable.
    assert_eq!(call(&m.app, Method::GET, &format!("/api/v1/wallet-offer/{}", o3["token"].as_str().unwrap()), None, &[], vec![]).await.0, StatusCode::OK);

    // Le détenteur agit depuis chez lui sur ce portefeuille tenu par M : sa station signe, M exécute sous SON compte de zenbons.
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
    let log = seen.clone();
    zg.attach_member_credit(Arc::new(move |_ip, op, body| {
        let log = log.clone();
        Box::pin(async move {
            log.lock().unwrap().push((op.to_owned(), body.clone()));
            if body["amount_zen"].as_u64().unwrap_or(0) > 100 {
                return Err(astroportd::billet::BilletError::Refused("zen_credit_poor", "solde insuffisant dans cette UPlanet".into()));
            }
            Ok(json!({ "op": op, "recipients": [{ "to": "cash", "label": "cash" }] }))
        })
    }));
    let g1w = mine["wallets"][0]["g1pub"].as_str().unwrap().to_owned();
    for op in ["recipients", "preview", "send"] {
        let (s, r) = h.post("/api/v1/me/wallets/remote", &alice, json!({ "g1pub": g1w, "op": op, "to": "cash", "amount_zen": 3, "credit_id": "x", "confirm": true })).await;
        assert_eq!((s, r["op"].as_str()), (StatusCode::OK, Some(op)), "{op} {r}");
    }
    {
        let calls = seen.lock().unwrap();
        assert_eq!(calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["recipients", "preview", "send"]);
        for (_, body) in calls.iter() {
            assert_eq!(body["_who"]["hex"], zen_hex.as_str(), "sous le compte d'Alice dans zenbons");
            assert_eq!((body["_who"]["email"].as_str(), body["_who"]["captain"].as_bool()), (Some("alice@example.org"), Some(false)));
            assert!(["plane", "hex", "g1pub", "op"].iter().all(|k| body.get(*k).is_none()), "rien de l'enveloppe ne passe à la caisse : {body}");
            assert_ne!(body["_who"]["hex"], hex(&ALICE).as_str());
        }
    }
    // L'historique du portefeuille se lit de la même façon (sur son adresse Ğ1, jamais une autre) ; le curseur passe, borné.
    let (s, r) = h.post("/api/v1/me/wallets/remote", &alice, json!({ "g1pub": g1w, "op": "history", "after": "abc123" })).await;
    assert_eq!((s, r["items"][0]["id"].as_str(), r["items"][0]["other"].as_str(), r["items"][0]["after"].as_str()), (StatusCode::OK, Some("t1"), Some(g1w.as_str()), Some("abc123")), "{r}");
    assert_ne!(h.post("/api/v1/me/wallets/remote", &alice, json!({ "g1pub": g1w, "op": "history", "after": "bad cursor\"; DROP" })).await.0, StatusCode::OK, "curseur hostile refusé");
    // Une erreur d'usage de la caisse (solde…) revient avec son message et son code, telle quelle.
    let (s, r) = h.post("/api/v1/me/wallets/remote", &alice, json!({ "g1pub": g1w, "op": "send", "to": "cash", "amount_zen": 500 })).await;
    assert_eq!((s, r["code"].as_str(), r["error"].as_str()), (StatusCode::BAD_REQUEST, Some("zen_credit_poor"), Some("solde insuffisant dans cette UPlanet")), "{r}");
    // Opération inconnue, portefeuille hors de sa liste : refusés chez elle, sans appel.
    let calls_before = seen.lock().unwrap().len();
    assert_ne!(h.post("/api/v1/me/wallets/remote", &alice, json!({ "g1pub": g1w, "op": "drain" })).await.0, StatusCode::OK);
    assert_ne!(h.post("/api/v1/me/wallets/remote", &alice, json!({ "g1pub": "g1Inconnu", "op": "send" })).await.0, StatusCode::OK);
    assert_eq!(seen.lock().unwrap().len(), calls_before);
    // Chez M, seule la clé qui a accepté l'offre agit : celle de Bob (Capitaine de M) ne dépense pas le portefeuille d'Alice, ni la
    // clé d'Alice un autre compte ; sans signature, rien.
    let target = format!("{origin}/api/v1/wallet-account/send");
    let signed = |who: &[u8; 32], hexa: &str| {
        let body = json!({ "plane": "zenbons", "hex": hexa, "to": "cash", "amount_zen": 1, "credit_id": "y" }).to_string();
        let auth = astro_crypto::nip98::authorization_header(who, "POST", &target, Some(body.as_bytes()), now()).unwrap();
        (auth, body)
    };
    let (auth, body) = signed(&BOB, &zen_hex);
    assert_eq!(status(astroportd::fetch::post_json_with(&target, &body, &[("authorization", auth)], &lim).await), 403, "Bob n'est pas le détenteur du portefeuille d'Alice");
    let (auth, body) = signed(&ALICE, &"b4".repeat(32));
    assert_eq!(status(astroportd::fetch::post_json_with(&target, &body, &[("authorization", auth)], &lim).await), 403, "Alice n'est pas détentrice du compte du Capitaine");
    let (s, _, _) = call(&m.app, Method::POST, "/api/v1/wallet-account/send", None, &[("content-type", "application/json")], b"{}".to_vec()).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "sans signature");
    assert_eq!(seen.lock().unwrap().len(), calls_before, "aucun de ces refus n'atteint la caisse");

    // Le Capitaine voit les offres en cours et les portefeuilles ouverts ; il retire une offre.
    let list = m.get("/api/v1/station/wallet-offers", &bob).await.1;
    assert_eq!(list["wallets"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["offers"].as_array().unwrap().len(), 1, "seule l'offre non prise reste");
    assert_eq!(m.post_empty(&format!("/api/v1/station/wallet-offers/{}/revoke", o3["token"].as_str().unwrap()), &bob).await.0, StatusCode::OK);
    assert_eq!(call(&m.app, Method::GET, &format!("/api/v1/wallet-offer/{}", o3["token"].as_str().unwrap()), None, &[], vec![]).await.0, StatusCode::GONE);

    // Alice retire le portefeuille de sa liste (le compte reste sur M).
    let g1 = mine["wallets"][0]["g1pub"].as_str().unwrap();
    assert_eq!(h.post("/api/v1/me/wallets/forget", &alice, json!({ "g1pub": g1 })).await.0, StatusCode::OK);
    // (Ses comptes des UPlanet servies par ce processus, ouvertes par d'autres tests, ne sont pas des portefeuilles offerts.)
    assert!(h.get("/api/v1/me/wallets", &alice).await.1["wallets"].as_array().unwrap().iter().all(|w| w["here"] == true));
    // Station sans adresse publique : l'offre n'a qu'un chemin (« le lien ne servira qu'ici »), et ce chemin seul suffit à un
    // membre de CETTE station pour accepter (avant : refusé, faute de https://).
    let (s, dora) = m.post("/api/v1/register", "", json!({ "email": "dora@example.org", "lang": "fr" })).await;
    assert_eq!(s, StatusCode::OK, "{dora}");
    let dora = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("dora@example.org:{}", dora["token"].as_str().unwrap())));
    let o4 = m.post("/api/v1/station/wallet-offers", &bob, json!({ "plane": "zenbons" })).await.1;
    let path = o4["path"].as_str().unwrap();
    let (s, mine3) = m.post("/api/v1/me/wallets", &dora, json!({ "url": path, "confirm": true })).await;
    assert_eq!(s, StatusCode::OK, "{mine3}");
    assert_eq!(mine3["wallet"]["plane"], "zenbons", "{mine3}");
    assert!(matches!(m.post("/api/v1/me/wallets", &dora, json!({ "url": "/wallet/pas-un-jeton", "confirm": true })).await.0, StatusCode::BAD_REQUEST), "un chemin sans jeton reste refusé");
    let _ = std::fs::remove_dir_all(&zdir);
}

/// Quota et prix hebdomadaire (ẑ) d'un MULTIPASS hébergé : fixés par le Capitaine seul, visibles du membre.
#[tokio::test(flavor = "multi_thread")]
async fn the_captain_sets_quota_and_weekly_price_and_the_member_sees_them() {
    let b = bench("hosting", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let a = hex(&ALICE);
    // Un membre ne règle rien, ni pour lui ni pour les autres.
    assert_eq!(b.post(&format!("/api/v1/station/accounts/{a}/hosting"), &alice, json!({ "quota_bytes": 1u64 << 40, "weekly_zen": 0 })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.get("/api/v1/station/hosting", &alice).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/station/hosting", &alice, json!({ "weekly_zen": 1 })).await.0, StatusCode::FORBIDDEN);
    // Le Capitaine : 128 Go à 3 ẑ la semaine pour Alice.
    let (s, r) = b.post(&format!("/api/v1/station/accounts/{a}/hosting"), &bob, json!({ "quota_bytes": 128u64 << 30, "weekly_zen": 3 })).await;
    assert_eq!((s, r["weekly_zen"].as_u64()), (StatusCode::OK, Some(3)), "{r}");
    let fp = b.get("/api/v1/me/footprint", &alice).await.1;
    assert_eq!((fp["disk"]["quota_bytes"].as_u64(), fp["hosting"]["weekly_zen"].as_u64()), (Some(128u64 << 30), Some(3)));
    let accounts = b.get("/api/v1/station/accounts", &bob).await.1;
    let row = accounts["accounts"].as_array().unwrap().iter().find(|x| x["hex"] == a.as_str()).unwrap().clone();
    assert_eq!((row["own_weekly_zen"].as_u64(), row["weekly_zen"].as_u64(), row["own_quota_bytes"].as_u64()), (Some(3), Some(3), Some(128u64 << 30)));
    // Garde-fous : prix absurde, Capitaine lui-même, clé invalide.
    assert_eq!(b.post(&format!("/api/v1/station/accounts/{a}/hosting"), &bob, json!({ "weekly_zen": 10_001 })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post(&format!("/api/v1/station/accounts/{}/hosting", hex(&BOB)), &bob, json!({ "weekly_zen": 1 })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/station/accounts/zz/hosting", &bob, json!({})).await.0, StatusCode::BAD_REQUEST);
    // Retrait des réglages propres : retour au palier par défaut.
    let (s, _) = b.post("/api/v1/station/hosting", &bob, json!({ "quota_bytes": 20u64 << 30, "weekly_zen": 2 })).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b.post(&format!("/api/v1/station/accounts/{a}/hosting"), &bob, json!({})).await.0, StatusCode::OK);
    let fp = b.get("/api/v1/me/footprint", &alice).await.1;
    assert_eq!((fp["disk"]["quota_bytes"].as_u64(), fp["hosting"]["weekly_zen"].as_u64()), (Some(20u64 << 30), Some(2)), "palier par défaut du Capitaine");
    let d = b.get("/api/v1/station/hosting", &bob).await.1;
    assert_eq!((d["default_quota_bytes"].as_u64(), d["default_weekly_zen"].as_u64()), (Some(20u64 << 30), Some(2)));
}

/// Étape 2 : une station ORIGIN se dit **candidate** (sa balise l'annoncera) ; le Capitaine d'une station qui sert une UPlanet Ẑen
/// prépare un **jeton de parrainage** pour ce plan ; la candidate le colle dans Constellations : le plan Ẑen est **ajouté** à
/// côté d'ORIGIN (clé reçue chiffrée, amorçage sur la marraine), rien n'est converti. Jeton déjà servi, ou d'ORIGIN : refusé.
#[tokio::test(flavor = "multi_thread")]
async fn an_origin_station_joins_a_zen_uplanet_with_a_sponsorship_token() {
    let m = bench("join-m", None).await; // marraine : ORIGIN + l'UPlanet « bons »
    let c = bench("join-c", None).await; // candidate : ORIGIN seul
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));

    // La candidature : Capitaine seulement ; elle part dans la balise.
    assert_eq!(c.post("/api/v1/station/candidate", &alice, json!({ "on": true })).await.0, StatusCode::FORBIDDEN);
    let (s, v) = c.post("/api/v1/station/candidate", &bob, json!({ "on": true, "note": "2 To libres, fibre" })).await;
    assert_eq!((s, v["on"].as_bool(), v["note"].as_str()), (StatusCode::OK, Some(true), Some("2 To libres, fibre")), "{v}");
    assert_eq!(astroportd::beacon::candidate(&c.db).await.map(|x| x.0).as_deref(), Some("2 To libres, fibre"));

    // La marraine fonde son UPlanet puis prépare un jeton pour elle (pas pour ORIGIN).
    assert_eq!(m.post("/api/v1/station/planes", &bob, json!({ "name": "bons" })).await.0, StatusCode::OK);
    assert_eq!(m.post("/api/v1/station/planes/sponsor", &alice, json!({ "name": "bons" })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(m.post("/api/v1/station/planes/sponsor", &bob, json!({ "name": "origin" })).await.0, StatusCode::BAD_REQUEST);
    let (s, sp) = m.post("/api/v1/station/planes/sponsor", &bob, json!({ "name": "bons" })).await;
    assert_eq!(s, StatusCode::OK, "{sp}");
    assert!(sp["token"].as_str().unwrap().starts_with("astro-join:v1|https://station.test|"));
    let boot = sp["bootstrap"][0].as_str().unwrap();
    assert!(boot.starts_with("/dns4/station.test/tcp/") && boot.ends_with("/p2p/12D3KooWTest"), "{boot}");
    assert!(sp["fingerprint"].as_str().is_some_and(|f| !f.is_empty()));

    // Le même genre d'offre, retirable ici (le banc n'a pas de vrai domaine) : la candidate colle le jeton.
    let origin = serve_local(m.app.clone()).await;
    let mhome = m.dir.join("home");
    let (file, _) = astroportd::plane::load(&astroportd::plane::default_path(&mhome), &mhome).unwrap();
    let planes = astroportd::plane::plan(&file, &mhome).unwrap();
    let offer = astroportd::sponsor::offer_for_plane(planes.iter().find(|p| p.name == "bons").unwrap(), &astroportd::plane::origin_p2p(&planes), Some("station.test"), "12D3KooWTest").unwrap();
    let token = astroportd::sponsor::create(&m.db, &origin, &offer, 1).await.unwrap();
    let (s, v) = c.post("/api/v1/station/planes", &bob, json!({ "name": "bons", "swarm_key": token })).await;
    assert_eq!((s, v["from"].as_str()), (StatusCode::OK, Some("station.test")), "{v}");
    let chome = c.dir.join("home");
    let (cfile, _) = astroportd::plane::load(&astroportd::plane::default_path(&chome), &chome).unwrap();
    let spec = cfile.planes.iter().find(|p| p.name == "bons").unwrap();
    assert_eq!(spec.args, ["--p2p-bootstrap", boot], "amorçage sur la marraine");
    assert_eq!(std::fs::read_to_string(v["swarm_key_path"].as_str().unwrap()).unwrap().trim(), offer.swarm_key.as_deref().unwrap().trim(), "même UPlanet");
    assert_eq!(cfile.planes.iter().filter(|p| p.name == "origin").count(), 1, "ORIGIN reste : rien n'est converti");
    // Un jeton ne sert qu'une fois ; un jeton d'ORIGIN n'ouvre pas d'UPlanet Ẑen.
    let (s, again) = c.post("/api/v1/station/planes", &bob, json!({ "name": "bons2", "swarm_key": token })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{again}");
    let origin_offer = astroportd::sponsor::Payload { from: "station.test".into(), swarm_key: None, bootstrap: vec![], relay: None };
    let t2 = astroportd::sponsor::create(&m.db, &origin, &origin_offer, 1).await.unwrap();
    let (s, refused) = c.post("/api/v1/station/planes", &bob, json!({ "name": "bons3", "swarm_key": t2 })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(refused["error"].as_str().unwrap_or_default().contains("ORIGIN"), "{refused}");

    // La candidature se retire.
    assert_eq!(c.post("/api/v1/station/candidate", &bob, json!({ "on": false })).await.1["on"], false);
    assert!(astroportd::beacon::candidate(&c.db).await.is_none());
}

/// Assistant web des plans : réservé au Capitaine ; fonder une UPlanet crée sa clé, rejoindre en demande une valide, ORIGIN n'est pas retiré.
#[tokio::test(flavor = "multi_thread")]
async fn the_captain_sets_up_planes_from_the_web_and_nobody_else_can() {
    let b = bench("planes-web", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    assert_eq!(b.get("/api/v1/station/planes", &alice).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/station/planes", &alice, json!({ "name": "zen1" })).await.0, StatusCode::FORBIDDEN);
    let (s, v) = b.get("/api/v1/station/planes", &bob).await;
    assert_eq!((s, v["configured"].as_bool(), v["planes"].as_array().unwrap().len(), v["planes"][0]["name"].as_str()), (StatusCode::OK, Some(false), 1, Some("origin")), "sans fichier : ORIGIN seul");
    // Fonder une UPlanet : une clé neuve est rendue (à copier), le plan attend un redémarrage.
    let (s, v) = b.post("/api/v1/station/planes", &bob, json!({ "name": "zen1" })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["created_key"].as_str().unwrap().contains("/key/swarm/psk/1.0.0/") && v.get("http").is_none() && v.get("p2p").is_none(), "une UPlanet Ẑen n'a ni port HTTP ni port libp2p : {v}");
    let (_, v) = b.get("/api/v1/station/planes", &bob).await;
    assert_eq!((v["configured"].as_bool(), v["planes"].as_array().unwrap().len(), v["restart_needed"].as_bool()), (Some(true), 2, Some(true)));
    // Démarrage automatique : `serve` sert aussi les UPlanet de planes.json. Une unité qui le lance n'est jamais en désaccord,
    // et ajouter une UPlanet ne la réécrit pas : un redémarrage suffit.
    assert_eq!((v["service"]["unit"].as_str(), v["service"]["mismatch"].as_bool()), (Some("absent"), Some(false)));
    let unit = b.dir.join("home/.config/systemd/user/astroportd.service");
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    let serve_unit = "[Service]\nExecStart=/usr/bin/astroportd serve --db /x/uplanet.db --lat 43.6\n";
    std::fs::write(&unit, serve_unit).unwrap();
    let (_, v) = b.get("/api/v1/station/planes", &bob).await;
    assert_eq!((v["service"]["unit"].as_str(), v["service"]["mismatch"].as_bool()), (Some("serve"), Some(false)));
    let (s, v) = b.post("/api/v1/station/planes", &bob, json!({ "name": "zen3" })).await;
    assert_eq!((s, v.get("service").is_none()), (StatusCode::OK, true), "{v}");
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), serve_unit, "l'unité qui lance `serve` n'est pas touchée");
    // Refus : doublon, clé illisible ; ORIGIN jamais retiré ; un plan privé l'est.
    assert_eq!(b.post("/api/v1/station/planes", &bob, json!({ "name": "zen1" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/station/planes", &bob, json!({ "name": "zen2", "swarm_key": "pas une clé" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/station/planes/remove", &bob, json!({ "name": "origin" })).await.0, StatusCode::BAD_REQUEST);
    // zen1 n'est pas servie par ce processus : ses comptes ne se lisent pas, le retrait demande une confirmation explicite.
    assert_eq!(b.post("/api/v1/station/planes/remove", &alice, json!({ "name": "zen1", "force": true })).await.0, StatusCode::FORBIDDEN);
    let (s, v) = b.post("/api/v1/station/planes/remove-check", &bob, json!({ "name": "zen1" })).await;
    assert_eq!((s, v["inspected"].as_bool(), v["safe"].as_bool()), (StatusCode::OK, Some(false), Some(false)), "{v}");
    assert_eq!(b.post("/api/v1/station/planes/remove", &bob, json!({ "name": "zen1" })).await.0, StatusCode::CONFLICT);
    let (s, v) = b.post("/api/v1/station/planes/remove", &bob, json!({ "name": "zen1", "force": true })).await;
    assert_eq!((s, v["restart_needed"].as_bool(), v["forced"].as_bool()), (StatusCode::OK, Some(true), Some(true)), "{v}");
    assert!(v["kept"]["db"].as_str().is_some_and(|d| d.ends_with("uplanet.db")) && v["kept"]["game"].as_str().is_some(), "où sont les restes : {v}");
    assert_eq!(b.get("/api/v1/station/planes", &bob).await.1["planes"].as_array().unwrap().len(), 2); // origin et zen3 (ajoutée plus haut)
}

/// Retirer une UPlanet servie : le rapport dit ce qu'elle laisserait derrière elle (comptes, soldes illisibles, liens d'hébergement),
/// refuse tant qu'il n'est pas au vert, et ne touche jamais aux données.
#[tokio::test(flavor = "multi_thread")]
async fn removing_a_served_uplanet_says_what_it_would_leave_behind() {
    let zdir = std::env::temp_dir().join(format!("astroportd-ui-retire-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&zdir);
    std::fs::create_dir_all(&zdir).unwrap();
    let zdb = Arc::new(Db::open(&zdir.join("uplanet.db"), 2).unwrap());
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'bob@example.org', 1)", vec![V::Text("b6".repeat(32))]).await.unwrap();
    let zreg = Arc::new(astroportd::register::Registrar::new(zdb.clone(), zdir.join("nostr"), "ad".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    astroportd::hosting_payer::open_guichet("zenretire", Arc::new(astroportd::hosting_payer::Guichet::new(zreg, zdb.clone())));
    let b = bench("plane-retire", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    assert_eq!(b.post("/api/v1/station/planes/remove-check", &alice, json!({ "name": "zenretire" })).await.0, StatusCode::FORBIDDEN, "Capitaine seulement");
    assert_eq!(b.post("/api/v1/station/planes", &bob, json!({ "name": "zenretire" })).await.0, StatusCode::OK);

    // Le Capitaine seul y a un compte, sans la chaîne pour le lire : illisible, donc jamais « sûr ».
    let (s, v) = b.post("/api/v1/station/planes/remove-check", &bob, json!({ "name": "zenretire" })).await;
    assert_eq!((s, v["inspected"].as_bool(), v["accounts"].as_u64(), v["unreadable"].as_u64(), v["safe"].as_bool()), (StatusCode::OK, Some(true), Some(1), Some(1), Some(false)), "{v}");
    assert_eq!(b.post("/api/v1/station/planes/remove", &bob, json!({ "name": "zenretire" })).await.0, StatusCode::CONFLICT);
    // Sans compte du tout et sans lien : au vert.
    zdb.writer().execute("DELETE FROM identities", vec![]).await.unwrap();
    let (_, v) = b.post("/api/v1/station/planes/remove-check", &bob, json!({ "name": "zenretire" })).await;
    assert_eq!((v["accounts"].as_u64(), v["safe"].as_bool()), (Some(0), Some(true)), "{v}");
    // Un membre d'ORIGIN dont l'hébergement est payé dans ce plan : bloquant, et compté.
    b.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES ('hosting_payer', ?1, ?2, 1)", vec![V::Text(hex(&ALICE)), V::Text(format!("zenretire:{}", "ee".repeat(32)))]).await.unwrap();
    let (_, v) = b.post("/api/v1/station/planes/remove-check", &bob, json!({ "name": "zenretire" })).await;
    assert_eq!((v["payers"].as_u64(), v["safe"].as_bool()), (Some(1), Some(false)), "{v}");
    assert_eq!(b.post("/api/v1/station/planes/remove", &bob, json!({ "name": "zenretire" })).await.0, StatusCode::CONFLICT);
    // Le lien levé, le retrait passe sans confirmation, et rien n'est effacé sur le disque.
    b.db.writer().execute("DELETE FROM kv WHERE scope = 'hosting_payer'", vec![]).await.unwrap();
    let (s, v) = b.post("/api/v1/station/planes/remove", &bob, json!({ "name": "zenretire" })).await;
    assert_eq!((s, v["restart_needed"].as_bool(), v["forced"].as_bool()), (StatusCode::OK, Some(true), Some(false)), "{v}");
    assert!(zdir.join("uplanet.db").exists(), "le retrait ne supprime aucune donnée");
    let _ = std::fs::remove_dir_all(&zdir);
}

/// BRO n'apparaît que si le MULTIPASS a déclaré une IA ; la clé d'API ne ressort jamais, et chacun ne voit que la sienne.
#[tokio::test(flavor = "multi_thread")]
async fn bro_shows_only_when_the_member_declared_an_ai_and_the_api_key_never_comes_back() {
    let b = bench("member-ai", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    assert_eq!(b.get("/api/v1/me", &alice).await.1["ai"], false, "sans IA déclarée : BRO masqué");
    let (s, v) = b.post("/api/v1/me/ai", &alice, json!({ "provider": "anthropic", "api_key": "sk-ant-TRESSECRET99" })).await;
    assert_eq!((s, v["has_key"].as_bool(), v["declared"].as_bool()), (StatusCode::OK, Some(true), Some(true)), "{v}");
    assert!(!v.to_string().contains("TRESSECRET"));
    assert_eq!(b.get("/api/v1/me", &alice).await.1["ai"], true, "IA déclarée : BRO apparaît");
    let (_, again) = b.get("/api/v1/me/ai", &alice).await;
    assert!(!again.to_string().contains("TRESSECRET") && again["provider"] == "anthropic");
    assert_eq!(b.get("/api/v1/me", &bob).await.1["ai"], false, "l'IA d'Alice n'est pas celle de Bob");
    assert_eq!(b.post("/api/v1/me/ai", &alice, json!({ "ollama_url": "http://h/x" })).await.0, StatusCode::BAD_REQUEST);
    let (_, cleared) = b.post("/api/v1/me/ai", &alice, json!({ "provider": null, "ollama_url": null })).await;
    assert_eq!((cleared["declared"].as_bool(), cleared["has_key"].as_bool()), (Some(false), Some(false)), "retirer le fournisseur retire aussi la clé");
    assert_eq!(b.get("/api/v1/me", &alice).await.1["ai"], false);
}

/// Carnet d'adresses par l'API : recherche, fiche, comparaison avec le profil, « Ma fiche » qui publie le profil Nostr ET écrit la fiche chiffrée.
#[tokio::test(flavor = "multi_thread")]
async fn the_address_book_api_searches_edits_and_keeps_my_own_card_and_nostr_profile_in_step() {
    let b = bench("book", None).await;
    let alice = basic("alice@example.org", &ALICE);
    let (s, v) = b.post("/api/v1/book/card", &alice, json!({ "fields": { "name": "Léa Martin", "phones": [{ "kind": "mobile", "value": "+33 6 12 34 56 78" }], "groups": ["Famille"] } })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let path = v["path"].as_str().unwrap().to_owned();
    let (_, found) = b.get("/api/v1/book?q=12%2034%2056", &alice).await;
    assert_eq!(found["contacts"][0]["name"], "Léa Martin", "recherche par fragment de téléphone : {found}");
    assert_eq!(b.get("/api/v1/book?q=zzz", &alice).await.1["total"], 0);
    assert_eq!(b.get(&format!("/api/v1/book/card?path={}", path.bytes().map(|c| if c.is_ascii_alphanumeric() || c == b'.' { (c as char).to_string() } else { format!("%{c:02X}") }).collect::<String>()), &alice).await.1["fields"]["phones"][0]["value"], "+33 6 12 34 56 78");
    assert_eq!(b.post("/api/v1/book/card", &alice, json!({ "fields": { "phones": "pas une liste" } })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.get("/api/v1/book/card?path=%2Fetc%2Fpasswd", &alice).await.0, StatusCode::BAD_REQUEST);
    // Un autre compte ne voit pas ce carnet.
    let bob = basic("bob@example.org", &BOB);
    assert_eq!(b.get("/api/v1/book", &bob).await.1["contacts"].as_array().map_or(0, Vec::len), 0);

    // « Ma fiche » : une saisie, deux endroits d'accord.
    let (_, me) = b.get("/api/v1/book/me", &alice).await;
    assert_eq!(me["me"], true);
    let (s, saved) = b.post("/api/v1/book/me", &alice, json!({ "name": "Alice Dupont", "about": "Capitaine", "nip05": "alice@alice.example", "urls": ["https://alice.example"], "phones": [{ "kind": "mobile", "value": "+33 6 00 00 00 01" }], "note": "privé" })).await;
    assert_eq!(s, StatusCode::OK, "{saved}");
    assert_eq!((saved["fields"]["name"].as_str(), saved["fields"]["about"].as_str()), (Some("Alice Dupont"), Some("Capitaine")), "{saved}");
    let kind0: serde_json::Value = serde_json::from_str(&b.db.readers().read(|c| Ok(c.query_row("SELECT content FROM nostr_events WHERE pubkey = ?1 AND kind = 0 ORDER BY created_at DESC LIMIT 1", [hex(&ALICE)], |r| r.get::<_, String>(0))?)).await.unwrap()).unwrap();
    assert_eq!((kind0["name"].as_str(), kind0["about"].as_str(), kind0["nip05"].as_str(), kind0["website"].as_str()), (Some("Alice Dupont"), Some("Capitaine"), Some("alice@alice.example"), Some("https://alice.example")), "les champs publics partent sur Nostr");
    assert!(!kind0.to_string().contains("+33 6 00 00 00 01") && !kind0.to_string().contains("privé"), "téléphone et notes ne quittent jamais la fiche chiffrée : {kind0}");
    let again = b.get("/api/v1/book/me", &alice).await.1;
    assert_eq!((again["fields"]["phones"][0]["value"].as_str(), again["fields"]["note"].as_str(), again["drift"].as_bool()), (Some("+33 6 00 00 00 01"), Some("privé"), Some(false)), "les champs privés sont relus de la fiche : {again}");
    assert_eq!(b.post("/api/v1/book/me", &alice, json!({ "name": "A", "nip05": "pas-un-nip05" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/book/delete", &alice, json!({ "path": again["path"] })).await.0, StatusCode::BAD_REQUEST, "ma fiche ne se supprime pas");
    // La personne reconnue sur les photos reçoit sa fiche d'office.
    let (_, listed) = b.get("/api/v1/book", &alice).await;
    assert_eq!(listed["contacts"][0]["me"], true, "ma fiche en tête");
}

/// Chat privé : Alice écrit à Bob par l'API, le message arrive chiffré, non lu, et l'historique se lit des deux côtés.
#[tokio::test(flavor = "multi_thread")]
async fn the_private_chat_api_delivers_a_sealed_message_and_counts_unread() {
    let b = bench("chat", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let (s, sent) = b.post("/api/v1/chat/send", &alice, json!({ "peer": hex(&BOB), "text": "Salut Bob" })).await;
    assert_eq!((s, sent["state"].as_str()), (StatusCode::OK, Some("ok")), "{sent}");
    // Sur le fil, l'enveloppe est un kind 1059 : le texte n'apparaît nulle part en clair.
    let leak: i64 = b.db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM nostr_events WHERE content LIKE '%Salut Bob%'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(leak, 0);
    b.chat.poll_once().await;
    let (_, list) = b.get("/api/v1/chat", &bob).await;
    assert_eq!((list["unread"].as_i64(), list["conversations"][0]["peer"].as_str()), (Some(1), Some(hex(&ALICE).as_str())), "{list}");
    let (_, msgs) = b.get(&format!("/api/v1/chat/messages?peer={}", hex(&ALICE)), &bob).await;
    assert_eq!(msgs["messages"][0]["text"], "Salut Bob");
    assert_eq!(b.post("/api/v1/chat/read", &bob, json!({ "peer": hex(&ALICE) })).await.0, StatusCode::OK);
    assert_eq!(b.get("/api/v1/chat", &bob).await.1["unread"], 0);
    assert_eq!(b.post("/api/v1/chat/send", &alice, json!({ "peer": "nimporte", "text": "x" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.get(&format!("/api/v1/chat/messages?peer={}", hex(&BOB)), &bob).await.1["messages"].as_array().map_or(9, Vec::len), 0, "chacun ne lit que ses conversations");
    assert_eq!(b.get("/api/v1/chat", "").await.0, StatusCode::UNAUTHORIZED);
}

/// Une fiche montre les clés de la personne dans chaque UPlanet, retrouvées par son email ; « mes liens » dit où j'ai des comptes.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_shows_the_person_keys_found_by_email_and_my_links_are_listed() {
    let b = bench("person-keys", None).await;
    let alice = basic("alice@example.org", &ALICE);
    let (s, saved) = b.post("/api/v1/book/card", &alice, json!({ "fields": { "name": "Bob Martin", "emails": [{ "kind": "home", "value": "BOB@example.org" }] } })).await;
    assert_eq!(s, StatusCode::OK, "{saved}");
    let path: String = saved["path"].as_str().unwrap().bytes().map(|c| if c.is_ascii_alphanumeric() || c == b'.' { (c as char).to_string() } else { format!("%{c:02X}") }).collect();
    let (_, card) = b.get(&format!("/api/v1/book/card?path={path}"), &alice).await;
    assert_eq!((card["keys"][0]["hex"].as_str(), card["keys"][0]["plane"].as_str(), card["keys"][0]["via"].as_str()), (Some(hex(&BOB).as_str()), Some("origin"), Some("station")), "{card}");
    let (s, mine) = b.get("/api/v1/me/links", &alice).await;
    assert_eq!((s, mine["plane"].as_str(), mine["keys"][0]["hex"].as_str()), (StatusCode::OK, Some("origin"), Some(hex(&ALICE).as_str())), "{mine}");
    // Rien à annoncer sans plan voisin : réponse vide, pas d'erreur ; sans authentification, refus.
    let (s, r) = b.post("/api/v1/me/links", &alice, json!({})).await;
    assert_eq!((s, r["linked"].as_array().map(Vec::len)), (StatusCode::OK, Some(0)), "{r}");
    assert_eq!(b.get("/api/v1/me/links", "").await.0, StatusCode::UNAUTHORIZED);
}

/// Nommer des visages inconnus relie la personne à sa fiche de Contacts, créée sur le champ si aucune ne porte ce nom.
#[tokio::test(flavor = "multi_thread")]
async fn naming_unknown_faces_creates_or_reuses_the_contact_card() {
    let b = bench("face-contact", None).await;
    let alice = basic("alice@example.org", &ALICE);
    for n in 1..=3 {
        b.db.writer().execute("INSERT INTO faces(face_id, owner_hex, name, embed_hash, ts, ucloud_path) VALUES (?1, ?2, 'Inconnu_deadbeef', ?3, 1, '/p.jpg')", vec![n.into(), hex(&ALICE).into(), format!("h{n}").into()]).await.unwrap();
    }
    let (s, v) = b.post("/api/v1/faces/assign", &alice, json!({ "ids": [1, 2], "name": "Marie Curie" })).await;
    assert_eq!((s, v["assigned"].as_i64(), v["contact"]["created"].as_bool()), (StatusCode::OK, Some(2), Some(true)), "{v}");
    let (_, book) = b.get("/api/v1/book?q=curie", &alice).await;
    assert_eq!(book["contacts"][0]["name"], "Marie Curie", "la fiche existe dans le carnet : {book}");
    let (_, again) = b.post("/api/v1/faces/assign", &alice, json!({ "ids": [3], "name": "marie  CURIE" })).await;
    assert_eq!((again["contact"]["created"].as_bool(), &again["contact"]["path"]), (Some(false), &v["contact"]["path"]), "même personne : la fiche existante, pas une seconde");
    assert_eq!(b.get("/api/v1/book", &alice).await.1["total"], 1);
}

#[tokio::test]
async fn a_new_station_opens_only_to_its_captain_with_the_setup_code_from_the_journal() {
    let dir = std::env::temp_dir().join(format!("astroportd-ui-welcome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("uplanet.db"), 2).unwrap());
    let blobs = Arc::new(FsBlobStore::open(dir.join("blobs")).unwrap());
    let dav = Arc::new(DavState { db: db.clone(), blobs, replay: Arc::new(SqliteReplayStore::in_memory().unwrap()), publisher: None, config: DavConfig::new(SECRET.to_vec()), on_upload: None });
    let bus = ActivityBus::new();
    let info = StationInfo { node_hex: hex(&[1; 32]), peer_id: None, domain: None, started: Instant::now() };
    let services = Arc::new(StationServices::new(StationDeps { db: db.clone(), info, nostr_dir: None, chain: None, hardware: Hardware { vram_gb: 0.0, cpu_cores: 2, ram_gb: 4.0 }, p2p: None, weekly_rent_cents: 100, activity: bus.clone(), swarm_dir: None, origin: None, exposed: vec![], weekly_costs_cents: 0, uplanet_name: "0".repeat(64) }));
    let player = dir.join("game/players/.current/.player");
    let registrar = Arc::new(astroportd::register::Registrar::new(db.clone(), dir.join("game/nostr"), "0".repeat(64), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()).require_captain().with_player_file(Some(player.clone())));
    // Le « journal » de la station : seul endroit où le code apparaît.
    let journal = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let j = journal.clone();
    let setup = Arc::new(astroportd::first_run::SetupCode::new(Box::new(move |c| j.lock().unwrap().push(c.to_owned()))).unwrap());
    let ui = StationUi::new(services, dav, None, None, false).with_registrar(registrar).with_setup(Some(setup)).with_conf_path(dir.join("station.conf"));
    let app = astro_ui::web::static_router().merge(ui.into_router(bus, None));
    let json_post = &[("content-type", "application/json")][..];
    let post = |v: Value| v.to_string().into_bytes();

    // La page /welcome existe ; l'inscription annonce qu'elle attend le Capitaine.
    assert_eq!(call(&app, Method::GET, "/welcome", None, &[], vec![]).await.0, StatusCode::OK);
    let (_, _, body) = call(&app, Method::GET, "/api/v1/register", None, &[], vec![]).await;
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((info["open"].as_bool(), info["captain_setup"].as_bool()), (Some(false), Some(true)), "{info}");
    // Un visiteur ne peut ni s'inscrire, ni deviner le code.
    let (s, _, _) = call(&app, Method::POST, "/api/v1/register", None, json_post, post(json!({ "email": "capitaine@exemple.org", "lang": "fr" }))).await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED, "l'email du Capitaine ne peut pas être pris (inscription fermée)");
    let (s, _, _) = call(&app, Method::POST, "/api/v1/register", None, json_post, post(json!({ "setup_code": "AAAA-AAAA", "email": "intrus@exemple.org", "lang": "fr" }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Le Capitaine recopie le code du journal (casse et tiret indifférents).
    let code = journal.lock().unwrap()[0].to_ascii_lowercase().replace('-', "");
    let (s, _, body) = call(&app, Method::POST, "/api/v1/register", None, json_post, post(json!({ "setup_code": code, "email": "Capitaine@Exemple.org", "lang": "fr" }))).await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["pass"].as_str().is_some_and(|p| p.len() == 6) && v["card"].as_str().is_some_and(|c| c.starts_with("astro-share:")), "{v}");
    let role: String = db.readers().read(|c| Ok(c.query_row("SELECT role FROM identities WHERE email = 'capitaine@exemple.org'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(role, "captain");
    assert_eq!(std::fs::read_to_string(&player).unwrap().trim(), "capitaine@exemple.org", "la découverte le retrouvera au prochain démarrage");
    // Le code a servi : plus de second Capitaine ; l'inscription des membres est ouverte.
    let (s, _, _) = call(&app, Method::POST, "/api/v1/register", None, json_post, post(json!({ "setup_code": code, "email": "autre@exemple.org", "lang": "fr" }))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (_, _, body) = call(&app, Method::GET, "/api/v1/register", None, &[], vec![]).await;
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["open"], true);
    let (s, _, body) = call(&app, Method::POST, "/api/v1/register", None, json_post, post(json!({ "email": "membre@exemple.org", "lang": "fr" }))).await;
    assert_eq!(s, StatusCode::OK);
    let member: Value = serde_json::from_slice(&body).unwrap();

    // Le Capitaine règle le domaine depuis le cockpit ; un membre, non.
    let basic = |email: &str, token: &Value| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{email}:{}", token.as_str().unwrap())));
    let (cap, mem) = (basic("capitaine@exemple.org", &v["token"]), basic("membre@exemple.org", &member["token"]));
    let (s, _, body) = call(&app, Method::GET, "/api/v1/station/domain", Some(&cap), &[], vec![]).await;
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((s, info["domain"].is_null(), info["restart"].as_bool()), (StatusCode::OK, true, Some(false)), "{info}");
    assert_eq!((info["mode"].as_str(), info["proxy"].as_bool(), info["steps"].as_array().map(Vec::len)), (Some("local"), Some(false), Some(0)), "essai local : rien à régler hors de la station");
    assert_eq!(call(&app, Method::GET, "/api/v1/station/domain", Some(&mem), &[], vec![]).await.0, StatusCode::FORBIDDEN);
    let (s, _, body) = call(&app, Method::POST, "/api/v1/station/domain", Some(&cap), json_post, post(json!({ "domain": "pas un domaine" }))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{}", String::from_utf8_lossy(&body));
    assert!(!dir.join("station.conf").exists(), "rien n'est écrit pour un nom refusé");
    // Hors systemd, pas de redémarrage : la station ne reviendrait pas seule.
    assert_eq!(call(&app, Method::POST, "/api/v1/station/restart", Some(&cap), &[], vec![]).await.0, StatusCode::NOT_IMPLEMENTED);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_welcome_link_lets_several_people_in_as_friends_of_the_captain_until_it_is_full_or_revoked() {
    let b = bench("welcome-link", None).await;
    let (bob, alice) = (basic("bob@example.org", &BOB), basic("alice@example.org", &ALICE));
    // Seul le Capitaine crée un lien d'accueil.
    assert_eq!(b.post("/api/v1/station/welcome", &alice, json!({ "label": "Hackerspace" })).await.0, StatusCode::FORBIDDEN);
    let (s, link) = b.post("/api/v1/station/welcome", &bob, json!({ "label": "Hackerspace", "max_uses": 2 })).await;
    assert_eq!(s, StatusCode::OK, "{link}");
    let token = link["token"].as_str().unwrap().to_owned();
    assert!(link["url"].as_str().unwrap().ends_with(&format!("/w/{token}")) && link["qr_svg"].as_str().unwrap().contains("<svg"), "{link}");
    assert_eq!(b.post("/api/v1/station/welcome", &bob, json!({ "label": "x", "max_uses": 0 })).await.0, StatusCode::BAD_REQUEST);

    // Un visiteur voit la page publique et qui l'accueille.
    assert_eq!(call(&b.app, Method::GET, &format!("/w/{token}"), None, &[], vec![]).await.0, StatusCode::OK);
    let (s, _, body) = call(&b.app, Method::GET, &format!("/api/v1/welcome/{token}"), None, &[], vec![]).await;
    let preview: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((s, preview["label"].as_str(), preview["left"].as_u64()), (StatusCode::OK, Some("Hackerspace"), Some(2)), "{preview}");

    // Deux arrivées (email, puis pseudo seul) : chacune devient amie réciproque du Capitaine et la discussion s'ouvre avec lui.
    let json_post = &[("content-type", "application/json")][..];
    let uri = format!("/api/v1/welcome/{token}");
    let arrive = |v: Value| call(&b.app, Method::POST, &uri, None, json_post, v.to_string().into_bytes());
    let mut newcomers = Vec::new();
    for body in [json!({ "email": "lea@exemple.org", "lang": "fr" }), json!({ "guest": true, "alias": "Tom", "lang": "fr" })] {
        let (s, h, out) = arrive(body).await;
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(h[header::CACHE_CONTROL], "no-store");
        assert_eq!(v["chat_peer"].as_str(), Some(hex(&BOB).as_str()));
        assert!(v.get("warnings").is_none(), "{v}");
        newcomers.push(v["hex"].as_str().unwrap().to_owned());
    }
    for n in &newcomers {
        let (n1, n2, captain) = (n.clone(), n.clone(), hex(&BOB));
        let c2 = captain.clone();
        let both: (i64, i64) = b.db.readers().read(move |c| Ok((
            c.query_row("SELECT COUNT(*) FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level = 1", [&n1, &captain], |r| r.get(0))?,
            c.query_row("SELECT COUNT(*) FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level = 1", [&c2, &n2], |r| r.get(0))?,
        ))).await.unwrap();
        assert_eq!(both, (1, 1), "amitié réciproque avec le Capitaine");
    }
    assert!(b.bus.recent(50).iter().any(|a| a.source == "welcome" && a.message.contains("lea@exemple.org")), "le Capitaine est prévenu");

    // Plein : la troisième personne est refusée, et une erreur d'inscription ne consomme pas de place.
    let (s, _, out) = arrive(json!({ "email": "trois@exemple.org", "lang": "fr" })).await;
    assert_eq!(s, StatusCode::GONE, "{}", String::from_utf8_lossy(&out));
    let (_, list) = b.get("/api/v1/station/welcome", &bob).await;
    let hs = list["links"].as_array().unwrap().iter().find(|l| l["label"] == "Hackerspace").unwrap().clone();
    assert!(hs.get("qr_svg").is_none(), "la liste ne porte pas les QR");
    assert_eq!((hs["uses"].as_u64(), hs["active"].as_bool()), (Some(2), Some(false)), "{hs}");

    // Un second lien, retiré : il ne sert plus.
    let (_, l2) = b.post("/api/v1/station/welcome", &bob, json!({ "label": "Salon" })).await;
    let t2 = l2["token"].as_str().unwrap().to_owned();
    let (s, _, _) = call(&b.app, Method::POST, &format!("/api/v1/welcome/{t2}"), None, json_post, json!({ "email": "../x@y.z", "lang": "fr" }).to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, list) = b.get(&format!("/api/v1/station/welcome?qr={t2}"), &bob).await;
    let salon = list["links"].as_array().unwrap().iter().find(|l| l["label"] == "Salon").unwrap().clone();
    assert_eq!(salon["uses"], 0, "une adresse refusée rend sa place : {salon}");
    assert!(salon["qr_svg"].as_str().is_some_and(|q| q.contains("<svg")), "QR à la demande");
    assert_eq!(b.post_empty(&format!("/api/v1/station/welcome/{t2}/revoke"), &bob).await.0, StatusCode::OK);
    assert_eq!(call(&b.app, Method::GET, &format!("/api/v1/welcome/{t2}"), None, &[], vec![]).await.0, StatusCode::GONE);
}

#[tokio::test]
async fn a_sponsor_offer_is_handed_once_without_an_account_and_only_as_ciphertext() {
    let b = bench("sponsor", None).await;
    let payload = astroportd::sponsor::Payload { from: "station.test".into(), swarm_key: Some("/key/swarm/psk/1.0.0/\n/base16/\nsecretdelaconstellation\n".into()), bootstrap: vec![], relay: None };
    let token = astroportd::sponsor::create(&b.db, "https://station.test", &payload, 24).await.unwrap();
    let t = astroportd::sponsor::parse_token(&token).unwrap();
    let (s, _, body) = call(&b.app, Method::GET, &format!("/api/v1/join/{}", t.id), None, &[], vec![]).await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(!body.windows(6).any(|w| w == b"secret"), "jamais la swarm.key en clair sur le réseau");
    assert_eq!(astroportd::sponsor::open(&t, v["sealed"].as_str().unwrap()).unwrap(), payload);
    assert_eq!(call(&b.app, Method::GET, &format!("/api/v1/join/{}", t.id), None, &[], vec![]).await.0, StatusCode::NOT_FOUND, "usage unique");
    assert_eq!(call(&b.app, Method::GET, "/api/v1/join/../../etc", None, &[], vec![]).await.0, StatusCode::NOT_FOUND);
}

/// Compatibilité des clients historiques (zelkova, coracle) : la carte de station, les clés de l'UPlanet et la sonde NIP-96,
/// sans compte, avec les noms d'Astroport.ONE — et rien de privé dedans.
#[tokio::test(flavor = "multi_thread")]
async fn legacy_clients_find_the_station_card_the_uplanet_keys_and_the_probe_without_any_account() {
    let b = bench("legacy-card", None).await;
    let raw = |uri: &'static str| {
        let app = b.app.clone();
        async move {
            let resp = app.oneshot(Request::builder().uri(uri).header(header::HOST, "station.test").header(header::ORIGIN, "https://coracle.example").body(Body::empty()).unwrap()).await.unwrap();
            let (status, cors) = (resp.status(), resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).and_then(|v| v.to_str().ok()).map(str::to_owned));
            let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
            (status, cors, String::from_utf8(body.to_vec()).unwrap())
        }
    };

    for uri in ["/12345", "/12345/"] {
        let (status, cors, body) = raw(uri).await;
        assert_eq!((status, cors.as_deref()), (StatusCode::OK, Some("*")), "{uri}");
        let card: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(card["_source"], "astroportd");
        assert_eq!((card["ipfsnodeid"].as_str(), card["NODEHEX"].as_str()), (Some("12D3KooWTest"), Some(hex(&[1; 32]).as_str())));
        assert_eq!((card["myRELAY"].as_str(), card["uSPOT"].as_str()), (Some("wss://station.test"), Some("https://station.test")));
        assert!(card.get("myIPFS").is_none(), "pas de passerelle /ipfs/ : pas d'adresse annoncée");
        assert_eq!((card["STATION_LAT"].as_str(), card["STATION_LON"].as_str()), (Some("45.76"), Some("4.83")), "arrondis à la case UMAP");
        assert_eq!(card["captainHEX"], hex(&BOB), "le Capitaine hébergé par le banc d'essai");
        let g1pub = astroportd::coop_wallets::uplanet_g1pub("ConstellationDeTest").unwrap();
        let name_g1 = astroportd::coop_wallets::uplanet_name_g1("ConstellationDeTest").unwrap();
        assert_eq!((card["UPLANETG1PUB"].as_str(), card["UPLANETNAME_G1"].as_str()), (Some(g1pub.as_str()), Some(name_g1.as_str())));
        assert_ne!(g1pub, name_g1, "deux portefeuilles distincts : jamais confondus");
        // Rien de privé : ni e-mail, ni jeton, ni solde.
        for secret in ["alice@example.org", "bob@example.org", "@"] {
            assert!(!body.contains(secret), "{uri} ne doit pas contenir {secret:?}");
        }
    }
    // Clés Nostr de l'UPlanet : 64 hex, la seconde est celle de la configuration coopérative.
    let (_, cors, h) = raw("/UPLANET/HEX").await;
    let (_, _, g1h) = raw("/UPLANET/G1HEX").await;
    assert_eq!(cors.as_deref(), Some("*"));
    assert!([&h, &g1h].iter().all(|k| k.len() == 64 && k.bytes().all(|c| c.is_ascii_hexdigit())) && h != g1h, "{h} {g1h}");
    assert_eq!(g1h, astroportd::coop_config::coop_keys("ConstellationDeTest").unwrap().1);
    // Sonde NIP-96 : 200, CORS, et l'adresse d'envoi d'images.
    let (status, cors, body) = raw("/.well-known/nostr/nip96.json").await;
    let probe: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((status, cors.as_deref(), probe["api_url"].as_str()), (StatusCode::OK, Some("*"), Some("https://station.test/api/upload/image")));
    // `/check_balance` : une adresse Ğ1, jamais un e-mail ; sans nœud Duniter relié (banc d'essai), indisponible mais pas inventé.
    let (status, cors, _) = raw("/check_balance?g1pub=alice@example.org").await;
    assert_eq!((status, cors.as_deref()), (StatusCode::BAD_REQUEST, Some("*")), "un e-mail ne donne jamais un portefeuille");
    assert_eq!(raw("/check_balance?g1pub=pas-une-adresse").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(raw("/check_balance").await.0, StatusCode::BAD_REQUEST, "g1pub manquant");
    let valid = astroportd::coop_wallets::uplanet_g1pub("ConstellationDeTest").unwrap();
    let uri: &'static str = Box::leak(format!("/check_balance?g1pub={valid}").into_boxed_str());
    let (status, cors, body) = raw(uri).await;
    assert_eq!((status, cors.as_deref()), (StatusCode::NOT_IMPLEMENTED, Some("*")), "{body}");
    // La passerelle /ipfs/ est coupée par défaut : même un CID bien formé n'ouvre rien.
    let (status, _, _) = raw("/ipfs/bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

fn multipart(parts: &[(&str, &[u8])]) -> (String, Vec<u8>) {
    let mut out = Vec::new();
    for (head, data) in parts {
        out.extend_from_slice(format!("--BND\r\n{head}\r\n\r\n").as_bytes());
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"--BND--\r\n");
    ("multipart/form-data; boundary=BND".into(), out)
}

/// « Mes images publiques » : la liste ne montre que les images du compte, la suppression libère le quota et la passerelle cesse de
/// servir l'image ; l'image de profil ne se supprime pas tant qu'elle sert ; un autre compte ne peut rien retirer.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_lists_and_removes_her_public_images_and_frees_her_quota() {
    let b = bench("public-images", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let png = |w: u32, shade: u8| {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, 40, |x, y| image::Rgb([(x % 251) as u8, shade, y as u8]))).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    };
    let upload = |data: Vec<u8>, who: String| {
        let app = b.app.clone();
        async move {
            let (ct, body) = multipart(&[("Content-Disposition: form-data; name=\"file\"; filename=\"p.png\"\r\nContent-Type: image/png", &data)]);
            let (status, _, bytes) = call(&app, Method::POST, "/api/upload/image", Some(&who), &[("content-type", &ct)], body).await;
            assert_eq!(status, StatusCode::OK);
            serde_json::from_slice::<Value>(&bytes).unwrap()["cid"].as_str().unwrap().to_owned()
        }
    };
    let (c1, c2, theirs) = (upload(png(300, 10), alice.clone()).await, upload(png(400, 20), alice.clone()).await, upload(png(500, 30), bob.clone()).await);
    let list = |who: &str| { let (app, who) = (b.app.clone(), who.to_owned()); async move { let (st, _, by) = call(&app, Method::GET, "/api/v1/account/images", Some(&who), &[], Vec::new()).await; assert_eq!(st, StatusCode::OK); serde_json::from_slice::<Value>(&by).unwrap() } };
    let l = list(&alice).await;
    let cids: Vec<&str> = l["images"].as_array().unwrap().iter().map(|i| i["cid"].as_str().unwrap()).collect();
    assert!(cids.len() == 2 && cids.contains(&c1.as_str()) && cids.contains(&c2.as_str()) && !cids.contains(&theirs.as_str()), "seulement les siennes : {l}");
    let used_before = l["used"].as_u64().unwrap();
    assert!(used_before > 0 && l["quota"].as_u64().unwrap() > used_before);

    // L'image de profil ne se supprime pas tant qu'elle sert.
    let (st, _, by) = call(&b.app, Method::POST, "/api/v1/account/profile", Some(&alice), &[("content-type", "application/json")], serde_json::to_vec(&json!({ "picture": format!("https://station.test/ipfs/{c1}") })).unwrap()).await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&by));
    let del = |cid: &str, who: &str| { let (app, uri, who) = (b.app.clone(), format!("/api/v1/account/images/{cid}"), who.to_owned()); async move { call(&app, Method::DELETE, &uri, Some(&who), &[], Vec::new()).await.0 } };
    assert_eq!(del(&c1, &alice).await, StatusCode::BAD_REQUEST, "photo de profil en service");
    assert_eq!(list(&alice).await["images"].as_array().unwrap().iter().find(|i| i["cid"] == c1.as_str()).unwrap()["in_use"], "picture");
    // Un autre compte ne retire rien ; un CID quelconque n'existe pas.
    assert_eq!(del(&c2, &bob).await, StatusCode::NOT_FOUND, "pas son image");
    assert_eq!(del("pas-un-cid", &alice).await, StatusCode::BAD_REQUEST);
    // Suppression : plus servie, quota libéré, l'image des autres intacte.
    assert_eq!(get_status(&b, &format!("/ipfs/{c2}")).await, StatusCode::OK);
    assert_eq!(del(&c2, &alice).await, StatusCode::OK);
    assert_eq!(get_status(&b, &format!("/ipfs/{c2}")).await, StatusCode::NOT_FOUND, "la passerelle ne la sert plus");
    assert_eq!(get_status(&b, &format!("/ipfs/{theirs}")).await, StatusCode::OK);
    // Sa copie dans `/Public/Blog` reste un fichier d'Alice : elle compte encore, une fois ; supprimée à son tour, la place est libre.
    let l = list(&alice).await;
    assert!(l["used"].as_u64().unwrap() == used_before && l["images"].as_array().unwrap().len() == 1, "{l}");
    let (p, o) = (format!("/Public/Blog/%{}%", "photo-"), hex(&ALICE));
    let twins: Vec<(String, String)> = b.db.readers().read({ let o = o.clone(); move |c| Ok(c.prepare("SELECT path, sha_plain FROM ucloud_entries WHERE owner_hex = ?1 AND path LIKE ?2")?.query_map([o, p], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?) }).await.unwrap();
    let kept: Vec<String> = b.db.readers().read({ let o = o.clone(); move |c| Ok(c.prepare("SELECT sha FROM public_blobs WHERE owner = ?1")?.query_map([o], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?) }).await.unwrap();
    for (path, _) in twins.iter().filter(|(_, sha)| !kept.contains(sha)) {
        b.db.writer().execute("DELETE FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2", vec![o.clone().into(), path.clone().into()]).await.unwrap();
    }
    assert!(list(&alice).await["used"].as_u64().unwrap() < used_before, "plus de copie : la place est libre");
    assert_eq!(del(&c2, &alice).await, StatusCode::NOT_FOUND, "déjà retirée");
}

async fn get_status(b: &Bench, uri: &str) -> StatusCode {
    call(&b.app, Method::GET, uri, None, &[], Vec::new()).await.0
}

/// Envoi d'une image (NIP-96) : authentifié, réencodé, rangé dans `/Public/uploads` du membre ; refus nets pour tout le reste ;
/// CORS pour un client servi ailleurs ; la sonde annonce l'adresse d'envoi.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_uploads_an_image_to_her_public_folder_and_nothing_else_gets_in() {
    let b = bench("upload-image", None).await;
    let alice = basic("alice@example.org", &ALICE);
    let png = {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(3000, 40, image::Rgb([9, 99, 199]))).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    };
    let file_part = |data: &[u8]| multipart(&[("Content-Disposition: form-data; name=\"npub\"", b"npub1x"), ("Content-Disposition: form-data; name=\"file\"; filename=\"photo.png\"\r\nContent-Type: image/png", data)]);

    // Anonyme : refusé, jamais d'écriture dans le dossier de quelqu'un d'après un npub du formulaire.
    let (ct, body) = file_part(&png);
    let (status, _, _) = call(&b.app, Method::POST, "/api/upload/image", None, &[("content-type", &ct)], body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Authentifié : réponse NIP-96 avec `url` à la racine, image réduite à 2 048 px, rangée chez Alice.
    let (status, headers, bytes) = call(&b.app, Method::POST, "/api/upload/image", Some(&alice), &[("content-type", &ct)], body).await;
    let r: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!((status, r["status"].as_str(), headers.get("access-control-allow-origin").and_then(|v| v.to_str().ok())), (StatusCode::OK, Some("success"), Some("*")), "{r}");
    let url = r["url"].as_str().unwrap();
    // Adresse d'un contenu (CID brut), pas d'une station : toute station amie la sert ou la rapatrie.
    let cid = r["cid"].as_str().unwrap();
    assert_eq!(url, format!("https://station.test/ipfs/{cid}"));
    let tags = r["nip94_event"]["tags"].as_array().unwrap();
    let tag = |k: &str| tags.iter().find(|t| t[0] == k).map(|t| t[1].as_str().unwrap().to_owned());
    assert_eq!((tag("url").as_deref(), tag("m").as_deref()), (Some(url), Some("image/jpeg")));
    // Une seule copie, publique : ses octets entament le quota du membre (aucun volume caché).
    let used = b.db.readers().read({ let h = hex(&ALICE); move |c| astro_dav::vfs::used_bytes(c, &h).map_err(|_| astro_db::DbError::Aborted) }).await.unwrap();
    assert_eq!(used, tag("size").unwrap().parse::<u64>().unwrap(), "l'image compte dans le quota du compte");
    assert_eq!(astro_dav::public::mime_of(&b.db, cid).await.as_deref(), Some("image/jpeg"), "copie publique en clair inscrite");
    // Supprimer la copie en fichier ne fait pas un volume caché : l'image publiée compte toujours, une fois.
    b.db.writer().execute("DELETE FROM ucloud_entries WHERE owner_hex = ?1 AND type = 'file'", vec![hex(&ALICE).into()]).await.unwrap();
    let after = b.db.readers().read({ let h = hex(&ALICE); move |c| astro_dav::vfs::used_bytes(c, &h).map_err(|_| astro_db::DbError::Aborted) }).await.unwrap();
    assert_eq!(after, used, "sans la copie, l'image compte encore");
    // L'adresse rendue sert bien l'image, sans mot de passe, même passerelle chiffrée coupée.
    let (status, h, served) = call(&b.app, Method::GET, url.strip_prefix("https://station.test").unwrap(), None, &[], Vec::new()).await;
    assert_eq!((status, h["content-type"].to_str().unwrap()), (StatusCode::OK, "image/jpeg"), "{}", String::from_utf8_lossy(&served[..served.len().min(120)]));
    assert_eq!(image::load_from_memory(&served).unwrap().width(), 2048);
    // Même image renvoyée : même adresse, pas de doublon.
    let (ct, body) = file_part(&png);
    let (_, _, again) = call(&b.app, Method::POST, "/api/upload/image", Some(&alice), &[("content-type", &ct)], body).await;
    assert_eq!(serde_json::from_slice::<Value>(&again).unwrap()["url"], url);

    // NIP-98 (ce que font coracle et zelkova) : événement kind 27235 lié à l'URL, SANS tag `payload` (le navigateur construit le
    // multipart) ; accepté une fois, puis refusé s'il est rejoué ; et lié à l'URL signée.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let nip98 = astro_crypto::nip98::authorization_header(&ALICE, "POST", "http://station.test/api/upload/image", None, now).unwrap();
    let (ct, body) = file_part(&png);
    let (status, _, _) = call(&b.app, Method::POST, "/api/upload/image", Some(&nip98), &[("content-type", &ct)], body.clone()).await;
    assert_eq!(status, StatusCode::OK, "NIP-98 sans payload");
    let (status, _, _) = call(&b.app, Method::POST, "/api/upload/image", Some(&nip98), &[("content-type", &ct)], body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "le même événement rejoué");
    let elsewhere = astro_crypto::nip98::authorization_header(&ALICE, "POST", "http://station.test/api/v1/account/image", None, now).unwrap();
    let (status, _, _) = call(&b.app, Method::POST, "/api/upload/image", Some(&elsewhere), &[("content-type", &ct)], body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "signature faite pour une autre URL");

    // Refus : pas une image, GIF, HTML déguisé en PNG, champ `file` absent, corps non multipart.
    for (what, ct, body) in [
        ("html", file_part(b"<html><script>alert(1)</script>").0, file_part(b"<html><script>alert(1)</script>").1),
        ("gif", file_part(b"GIF89a\x01\x00").0, file_part(b"GIF89a\x01\x00").1),
        ("sans fichier", multipart(&[("Content-Disposition: form-data; name=\"npub\"", b"x")]).0, multipart(&[("Content-Disposition: form-data; name=\"npub\"", b"x")]).1),
        ("json", "application/json".to_owned(), b"{}".to_vec()),
    ] {
        let (status, _, _) = call(&b.app, Method::POST, "/api/upload/image", Some(&alice), &[("content-type", &ct)], body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}");
    }
    // Trop gros : refusé avant d'être lu en entier.
    let (ct, huge) = file_part(&vec![0u8; 9 * 1024 * 1024]);
    let (status, _, _) = call(&b.app, Method::POST, "/api/upload/image", Some(&alice), &[("content-type", &ct)], huge).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // Pré-vérification CORS d'un client servi ailleurs (envoi, récupération par PASS) ; la sonde annonce l'adresse d'envoi.
    for uri in ["/api/upload/image", "/api/v1/account/unlock", "/api/v1/account/keys"] {
        let (status, h, _) = call(&b.app, Method::OPTIONS, uri, None, &[("origin", "https://coracle.example"), ("access-control-request-method", "POST"), ("access-control-request-headers", "authorization")], Vec::new()).await;
        assert_eq!((status, h["access-control-allow-origin"].to_str().unwrap(), h["access-control-allow-headers"].to_str().unwrap()), (StatusCode::NO_CONTENT, "*", "Authorization, Content-Type"), "{uri}");
    }
    let (_, _, probe) = call(&b.app, Method::GET, "/.well-known/nostr/nip96.json", None, &[], Vec::new()).await;
    let probe: Value = serde_json::from_slice(&probe).unwrap();
    assert_eq!(probe["api_url"], "https://station.test/api/upload/image");
    assert_eq!(probe["plans"]["free"]["is_nip98_required"], true);
}

/// Retours des utilisateurs et vérification OpenCollective : authentifiés, bornés, jamais d'invention.
#[tokio::test(flavor = "multi_thread")]
async fn feedback_is_authenticated_bounded_and_kept_on_the_station_without_a_forge() {
    let b = bench("feedback", None).await;
    let alice = basic("alice@example.org", &ALICE);
    let report = json!({ "title": "Le bouton ne répond pas", "description": "Je clique et rien ne se passe.", "source": "coracle", "category": "bug" });
    // Anonyme : refusé (le jeton Git de la coopérative n'est jamais offert à un anonyme).
    let (status, _, _) = call(&b.app, Method::POST, "/api/v1/feedback", None, &[("content-type", "application/json")], report.to_string().into_bytes()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Saisies refusées : source qui viserait un autre dépôt, titre trop court, JSON absent.
    for bad in [json!({ "title": "ab", "description": "xxx", "source": "coracle" }), json!({ "title": "abc", "description": "xxx", "source": "../x" }), json!({ "title": "abc", "description": "xxx" })] {
        assert_eq!(b.post("/api/v1/feedback", &alice, bad).await.0, StatusCode::BAD_REQUEST);
    }
    // Sans forge réglée (ni GIT_TOKEN ni GIT_OWNER) : gardé sur la station, le Capitaine est prévenu, l'utilisateur n'a pas d'erreur.
    let (status, r) = b.post("/api/v1/feedback", &alice, report.clone()).await;
    assert_eq!((status, r["ok"].as_bool(), r["stored"].as_str()), (StatusCode::OK, Some(true), Some("local")), "{r}");
    let kept: i64 = b.db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM journal WHERE stream = 'feedback'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(kept, 1);
    // 5 par heure et par compte : la limite est dite avec un code stable.
    for _ in 0..4 {
        assert_eq!(b.post("/api/v1/feedback", &alice, report.clone()).await.0, StatusCode::OK);
    }
    let (status, h, body) = call(&b.app, Method::POST, "/api/v1/feedback", Some(&alice), &[("content-type", "application/json")], report.to_string().into_bytes()).await;
    assert_eq!((status, h.get("access-control-allow-origin").and_then(|v| v.to_str().ok())), (StatusCode::TOO_MANY_REQUESTS, Some("*")));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["code"], "rate_limited");
    // OpenCollective : sans clé réglée, « non configurée » (jamais « pas membre ») ; anonyme refusé ; préflight CORS.
    let (status, v) = b.get("/api/v1/account/oc", &alice).await;
    assert_eq!((status, v["configured"].as_bool(), v["is_member"].is_null()), (StatusCode::OK, Some(false), true), "{v}");
    assert_eq!(call(&b.app, Method::GET, "/api/v1/account/oc", None, &[], Vec::new()).await.0, StatusCode::UNAUTHORIZED);
    for uri in ["/api/v1/feedback", "/api/v1/account/oc"] {
        let (status, h, _) = call(&b.app, Method::OPTIONS, uri, None, &[("origin", "https://zelkova.example"), ("access-control-request-method", "POST")], Vec::new()).await;
        assert_eq!((status, h["access-control-allow-origin"].to_str().unwrap()), (StatusCode::NO_CONTENT, "*"), "{uri}");
    }
}

/// Pièces jointes de messages : octets déjà chiffrés par l'expéditeur, jamais de clair, servis par `/ipfs/<cid>` à qui connaît
/// l'adresse (CORS), un seul enregistrement par contenu (l'échéance d'un tiers ne supprime pas le blob d'un autre).
#[tokio::test]
async fn message_attachments_are_stored_encrypted_served_by_cid_and_cannot_be_deleted_by_a_replay() {
    let b = bench_with("attachments", None, |c| c.ipfs_gateway = true, None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    // Format UENC v2 : MAGIC + version 2 + AES-256-GCM + chunk_log2 + préfixe(7) + chiffré + étiquette(16).
    let uenc = |fill: u8| {
        let mut v = b"UENC\x02\x01\x10".to_vec();
        v.extend([fill; 7 + 40 + 16]);
        v
    };
    let octets = ("content-type", "application/octet-stream");
    let (ok, plain) = (uenc(7), b"\x89PNG\r\n\x1a\n pas chiffre, 100 octets au moins ........................................".to_vec());

    let (status, _, _) = call(&b.app, Method::POST, "/api/v1/attachments", None, &[octets], ok.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "jamais anonyme");
    let (status, _, body) = call(&b.app, Method::POST, "/api/v1/attachments", Some(&alice), &[octets], plain).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "du clair n'est pas hébergé : {}", String::from_utf8_lossy(&body));
    for uri in ["/api/v1/attachments?days=0", "/api/v1/attachments?days=91", "/api/v1/attachments?days=x"] {
        assert_eq!(call(&b.app, Method::POST, uri, Some(&alice), &[octets], ok.clone()).await.0, StatusCode::BAD_REQUEST, "{uri}");
    }
    assert_eq!(call(&b.app, Method::POST, "/api/v1/attachments", Some(&alice), &[octets], b"UENC\x02\x01".to_vec()).await.0, StatusCode::BAD_REQUEST, "tronqué");

    let mut huge = uenc(1);
    huge.resize(20 * 1024 * 1024 + 4096, 1);
    assert_eq!(call(&b.app, Method::POST, "/api/v1/attachments", Some(&alice), &[octets], huge).await.0, StatusCode::PAYLOAD_TOO_LARGE, "20 Mo au plus");

    let (status, headers, body) = call(&b.app, Method::POST, "/api/v1/attachments?days=7", Some(&alice), &[octets], ok.clone()).await;
    let r: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((status, headers.get("access-control-allow-origin").and_then(|v| v.to_str().ok())), (StatusCode::OK, Some("*")), "{r}");
    let cid = r["cid"].as_str().unwrap().to_owned();
    assert!(cid.starts_with("bafkrei"), "CID v1 raw : {cid}");
    assert_eq!((r["size"].as_u64(), r["gateway"].as_str(), r["url"].as_str()), (Some(ok.len() as u64), Some("https://station.test"), Some(format!("https://station.test/ipfs/{cid}").as_str())));

    // La passerelle rend exactement les octets, lisibles depuis un autre site, sans pouvoir être interprétés.
    let (status, h, served) = call(&b.app, Method::GET, &format!("/ipfs/{cid}"), None, &[], Vec::new()).await;
    assert_eq!((status, served), (StatusCode::OK, ok.clone()));
    assert_eq!(h["access-control-allow-origin"], "*");
    assert!(h["content-security-policy"].to_str().unwrap().contains("sandbox"));

    // Même contenu envoyé par un tiers : même réponse, aucun second enregistrement, donc rien à supprimer plus tôt.
    let (status, _, again) = call(&b.app, Method::POST, "/api/v1/attachments?days=1", Some(&bob), &[octets], ok.clone()).await;
    let again: Value = serde_json::from_slice(&again).unwrap();
    assert_eq!((status, again["cid"].as_str(), again["expires_at"] == r["expires_at"]), (StatusCode::OK, Some(cid.as_str()), true), "{again}");
    let records: i64 = b.db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM kv WHERE scope = 'guest_share'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(records, 1);

    // Échéance dépassée : la passerelle ferme, puis la purge supprime le blob.
    b.db.writer().execute("UPDATE kv SET value = json_set(value, '$.expires_at', 1) WHERE scope = 'guest_share'", vec![]).await.unwrap();
    assert_eq!(call(&b.app, Method::GET, &format!("/ipfs/{cid}"), None, &[], Vec::new()).await.0, StatusCode::NOT_FOUND);
    // Hors des octets : le préambule CORS est présent pour un client servi d'ailleurs.
    let (status, h, _) = call(&b.app, Method::OPTIONS, "/api/v1/attachments", None, &[], Vec::new()).await;
    assert_eq!((status, h["access-control-allow-origin"].to_str().unwrap()), (StatusCode::NO_CONTENT, "*"));
}

// ── Filet de sécurité du découpage de l'API : qui peut appeler quelle route ──

/// Les routes déclarées dans le code de l'API (`.route("chemin", get(…).post(…))`), dans tous les fichiers de `astro-ui/src` :
/// `(méthode, chemin)`. Lue dans les sources pour que ce test survive à un découpage de `api.rs` en modules.
fn declared_routes() -> Vec<(String, String)> {
    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                sources(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/astro-ui/src"), &mut files);
    let mut routes = std::collections::BTreeSet::new();
    for f in files {
        for line in std::fs::read_to_string(f).unwrap().lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix(".route(\"") else { continue };
            let Some((path, expr)) = rest.split_once("\",") else { continue };
            for (name, method) in [("get(", "GET"), ("post(", "POST"), ("delete(", "DELETE"), ("put(", "PUT")] {
                let hit = expr.match_indices(name).any(|(i, _)| !expr[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
                if hit {
                    routes.insert((method.to_owned(), path.to_owned()));
                }
            }
        }
    }
    routes.into_iter().collect()
}

/// Seulement l'état de la réponse : le corps n'est pas lu (un flux SSE ou une console ne se termine jamais), et un appel qui ne
/// répond pas en 5 s est noté `0`.
async fn status_only(app: &Router, method: Method, uri: &str, auth: Option<&str>) -> u16 {
    let method_is_post = method == Method::POST;
    let mut req = Request::builder().method(method).uri(uri).header(header::HOST, "station.test");
    if let Some(a) = auth {
        req = req.header(header::AUTHORIZATION, a);
    }
    // Un corps JSON minimal : sans lui, une route à `Json<…>` répondrait 415 avant même de vérifier le compte.
    let body = if method_is_post { req = req.header(header::CONTENT_TYPE, "application/json"); Body::from(r#"{"name":"x"}"#) } else { Body::empty() };
    match tokio::time::timeout(Duration::from_secs(5), app.clone().oneshot(req.body(body).unwrap())).await {
        Ok(Ok(resp)) => resp.status().as_u16(),
        _ => 0,
    }
}

/// Pour chaque route : l'état rendu à un appel **anonyme** et à un **membre** (pas de Capitaine : aucun effet de bord sur la
/// station). `401` pour l'anonyme = authentification requise ; `403` pour le membre = réservé au Capitaine. Un banc neuf par appel,
/// car certaines routes ont un effet (rotation de jeton…). L'instantané est dans `tests/fixtures/route_access.txt` ; le régénérer
/// (`UPDATE_ROUTE_SNAPSHOT=1`) est une décision de sécurité, à relire ligne à ligne.
#[tokio::test(flavor = "multi_thread")]
async fn every_route_keeps_its_access_level() {
    let routes = declared_routes();
    assert!(routes.len() > 100, "routes trouvées : {}", routes.len());
    let member = basic("alice@example.org", &ALICE);
    let mut lines = Vec::new();
    // Un banc pour les appels anonymes (refusés avant toute action) ; un pour le membre, recréé si un appel lui retire son accès
    // (rotation de jeton…) : on le détecte en relisant `/api/v1/me` après chaque appel.
    let anon_bench = bench("access-anon", None).await;
    let mut member_bench = bench("access-member-0", None).await;
    let mut generation = 0;
    for (method, path) in &routes {
        let uri = path.replace("{token}", "00000000000000000000000000000000").replace("{hex}", &hex(&ALICE)).replace("{index}", "0").replace("{id}", "1").replace("{section}", "admin").replace("{file}", "x.jpg");
        let m = Method::from_bytes(method.as_bytes()).unwrap();
        let anon = status_only(&anon_bench.app, m.clone(), &uri, None).await;
        let mem = status_only(&member_bench.app, m, &uri, Some(&member)).await;
        if call(&member_bench.app, Method::GET, "/api/v1/me", Some(&member), &[], vec![]).await.0 != StatusCode::OK {
            generation += 1;
            member_bench = bench(&format!("access-member-{generation}"), None).await;
        }
        lines.push(format!("{method} {path} anon={anon} member={mem}"));
    }
    let got = lines.join("\n") + "\n";
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/route_access.txt");
    if std::env::var_os("UPDATE_ROUTE_SNAPSHOT").is_some() {
        std::fs::write(&file, &got).unwrap();
        return;
    }
    // Un instantané illisible fait échouer le test, avec la commande qui le régénère.
    let want = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(!want.is_empty(), "instantané {} absent : UPDATE_ROUTE_SNAPSHOT=1 cargo test -p astroportd --test ui_e2e every_route_keeps_its_access_level", file.display());
    let (g, w): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    let diff: Vec<String> = g.iter().filter(|l| !w.contains(l)).map(|l| format!("+ {l}")).chain(w.iter().filter(|l| !g.contains(l)).map(|l| format!("- {l}"))).collect();
    assert!(diff.is_empty(), "une route a changé de niveau d'accès, a disparu ou est apparue :\n{}", diff.join("\n"));
    // Garde-fou explicite, indépendant de l'instantané : toute route d'administration de la station est fermée au membre.
    for l in &lines {
        // Plus de console SSH dans le navigateur : toute route `/api/v1/station/*` est fermée au membre.
        if l.contains(" /api/v1/station/") {
            assert!(l.contains("member=403") || l.contains("member=401"), "route Capitaine ouverte à un membre : {l}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_media_library_indexes_fiches_streams_with_range_and_lets_the_owner_correct_them() {
    let b = bench("media", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let film: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    put(&b.app, &alice, "/Vidéos/Films/Chihiro (2001).mp4", &film).await;
    put(&b.app, &alice, "/Vidéos/Films/Chihiro (2001).poster.jpg", b"\xff\xd8\xff affiche").await;
    put(&b.app, &alice, "/Vidéos/Films/Chihiro (2001).fr.vtt", b"WEBVTT\n\n00:00.000 --> 00:01.000\nBonjour\n").await;
    let fiche = json!({ "schema": "media/v1", "generated_at": 1, "type": "film", "file": "Chihiro (2001).mp4", "title": "Chihiro", "year": 2001,
        "artwork": { "poster": "Chihiro (2001).poster.jpg" }, "subtitles": [{ "file": "Chihiro (2001).fr.vtt", "lang": "fr", "origin": "embedded" }],
        "people": { "cast": [{ "name": "Rumi Hiiragi", "character": "Chihiro", "order": 0 }], "crew": [{ "name": "Hayao Miyazaki", "job": "Director" }] },
        "technical": { "duration_s": 7500.0, "size": 200000, "mime": "video/mp4", "sha256": "a", "video": { "codec": "h264", "width": 1280, "height": 720 } },
        "source": { "kind": "disc", "rights": "private_copy" }, "sharing": { "level": "private" } });
    put(&b.app, &alice, "/Vidéos/Films/Chihiro (2001).media.json", fiche.to_string().as_bytes()).await;
    put(&b.app, &alice, "/Vidéos/Films/Vacances.jpg", b"\xff\xd8\xff souvenir").await;
    // Vidéos déposées sans fiche : dans la Médiathèque (titre tiré du nom), pas dans Photos, sauf si elles viennent d'un appareil photo.
    put(&b.app, &alice, "/Vidéos/Mariage_Léa.mp4", &film).await;
    put(&b.app, &alice, "/DCIM/Camera/clip.mp4", &film).await;

    // Index : la fiche résumée, ses images et sous-titres à côté ; Bob ne voit rien.
    let (s, lib) = b.get("/api/v1/ucloud/media", &alice).await;
    assert_eq!(s, StatusCode::OK, "{lib}");
    let item = &lib["items"][0];
    assert_eq!((item["path"].as_str(), item["title"].as_str(), item["year"].as_i64()), (Some("/Vidéos/Films/Chihiro (2001).mp4"), Some("Chihiro"), Some(2001)));
    assert_eq!((item["art"]["poster"].as_str(), item["subtitles"][0]["lang"].as_str(), item["directors"][0].as_str()), (Some("/Vidéos/Films/Chihiro (2001).poster.jpg"), Some("fr"), Some("Hayao Miyazaki")));
    assert!(b.get("/api/v1/ucloud/media", &bob).await.1["items"].as_array().unwrap().is_empty());

    // Rangement : ni la fiche ni ses compagnons dans la liste ni dans Photos ; le souvenir, si.
    let (_, list) = b.get("/api/v1/ucloud/list?path=/Vidéos/Films", &alice).await;
    let names: Vec<&str> = list["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Chihiro (2001).mp4", "Vacances.jpg"]);
    let (_, photos) = b.get("/api/v1/ucloud/photos", &alice).await;
    let shown: Vec<&str> = photos["items"].as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap()).collect();
    assert!(shown.contains(&"/Vidéos/Films/Vacances.jpg") && !shown.iter().any(|p| p.contains("poster")), "{shown:?}");
    assert!(shown.contains(&"/DCIM/Camera/clip.mp4") && !shown.contains(&"/Vidéos/Mariage_Léa.mp4"), "la vidéo d'appareil reste dans Photos, l'autre non : {shown:?}");
    let titles: Vec<(&str, &str)> = lib["items"].as_array().unwrap().iter().map(|i| (i["path"].as_str().unwrap(), i["title"].as_str().unwrap())).collect();
    assert!(titles.contains(&("/Vidéos/Mariage_Léa.mp4", "Mariage Léa")), "vidéo sans fiche dans la médiathèque : {titles:?}");
    // Créer la fiche d'une vidéo à soi : elle devient un élément à fiche (corrigeable, partageable), une seule fois ; une image est refusée.
    let (s, made) = b.post("/api/v1/ucloud/media/make", &alice, json!({ "path": "/Vidéos/Mariage_Léa.mp4", "licence": "CC-BY-SA-4.0" })).await;
    assert_eq!((s, made["item"]["fiche"].as_str(), made["item"]["title"].as_str()), (StatusCode::OK, Some("/Vidéos/Mariage_Léa.media.json"), Some("Mariage Léa")), "{made}");
    assert_eq!(b.post("/api/v1/ucloud/media/make", &alice, json!({ "path": "/Vidéos/Mariage_Léa.mp4" })).await.0, StatusCode::BAD_REQUEST, "une seule fiche par vidéo");
    assert_eq!(b.post("/api/v1/ucloud/media/make", &alice, json!({ "path": "/DCIM/Camera/clip.mp4", "licence": "tous-droits-que-je-veux" })).await.0, StatusCode::BAD_REQUEST, "licence hors liste");
    assert_eq!(b.post("/api/v1/ucloud/media/make", &alice, json!({ "path": "/Vidéos/Films/Vacances.jpg" })).await.0, StatusCode::BAD_REQUEST, "pas une vidéo");
    let (_, lib2) = b.get("/api/v1/ucloud/media", &alice).await;
    let mine = lib2["items"].as_array().unwrap().iter().filter(|i| i["path"] == "/Vidéos/Mariage_Léa.mp4").collect::<Vec<_>>();
    assert!(mine.len() == 1 && mine[0]["fiche"] == "/Vidéos/Mariage_Léa.media.json", "une seule entrée, avec sa fiche : {mine:?}");

    // Lecture en flux : une adresse par fichier lisible (pas l'affiche), Range servi en clair sans autre authentification.
    let (s, play) = b.post("/api/v1/ucloud/media/play", &alice, json!({ "paths": ["/Vidéos/Films/Chihiro (2001).mp4", "/Vidéos/Films/Chihiro (2001).fr.vtt", "/Vidéos/Films/Chihiro (2001).poster.jpg"] })).await;
    assert_eq!(s, StatusCode::OK, "{play}");
    let urls = play["urls"].as_object().unwrap();
    assert_eq!(urls.len(), 2, "l'affiche n'est pas un média : {urls:?}");
    let url = urls["/Vidéos/Films/Chihiro (2001).mp4"].as_str().unwrap();
    let (s, h, part) = call(&b.app, Method::GET, url, None, &[("range", "bytes=1000-1999")], vec![]).await;
    assert_eq!((s, part.as_slice()), (StatusCode::PARTIAL_CONTENT, &film[1000..2000]));
    assert_eq!(h[header::CACHE_CONTROL], "private, no-store");
    let (s, h, vtt) = call(&b.app, Method::GET, urls["/Vidéos/Films/Chihiro (2001).fr.vtt"].as_str().unwrap(), None, &[], vec![]).await;
    assert!(s.is_success() && h[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/vtt") && vtt.starts_with(b"WEBVTT"));
    assert_eq!(call(&b.app, Method::GET, &format!("{url}x"), None, &[], vec![]).await.0, StatusCode::FORBIDDEN, "jeton altéré");
    assert!(b.post("/api/v1/ucloud/media/play", &bob, json!({ "paths": ["/Vidéos/Films/Chihiro (2001).mp4"] })).await.1["urls"].as_object().unwrap().is_empty(), "Bob n'obtient rien chez Alice");

    // Correction : les champs du formulaire, réécrits dans la fiche ; l'index suit.
    let fpath = "/Vidéos/Films/Chihiro (2001).media.json";
    let (s, form) = b.get(&format!("/api/v1/ucloud/media/fiche?path={}", percent_query(fpath)), &alice).await;
    assert_eq!((s, form["cast"][0].as_str()), (StatusCode::OK, Some("Rumi Hiiragi")), "{form}");
    let (s, r) = b.post("/api/v1/ucloud/media/edit", &alice, json!({ "path": fpath, "set": { "title": "Le Voyage de Chihiro", "keywords": ["esprits", "bains"], "genres": ["Animation", "Fantastique"] } })).await;
    assert_eq!((s, r["item"]["title"].as_str()), (StatusCode::OK, Some("Le Voyage de Chihiro")), "{r}");
    let (_, lib) = b.get("/api/v1/ucloud/media", &alice).await;
    assert_eq!((lib["items"][0]["title"].as_str(), lib["items"][0]["keywords"][1].as_str()), (Some("Le Voyage de Chihiro"), Some("bains")));
    let (_, _, raw) = call(&b.app, Method::GET, "/dav/Vid%C3%A9os/Films/Chihiro%20(2001).media.json", Some(&alice), &[], vec![]).await;
    let written: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!((written["people"]["cast"][0]["character"].as_str(), written["schema"].as_str()), (Some("Chihiro"), Some("media/v1")), "le reste de la fiche est intact");
    assert_eq!(b.post("/api/v1/ucloud/media/edit", &alice, json!({ "path": fpath, "set": { "technical": {} } })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/ucloud/media/edit", &bob, json!({ "path": fpath, "set": { "title": "pirate" } })).await.0, StatusCode::BAD_REQUEST, "Bob ne corrige pas la fiche d'Alice");
    assert_eq!(b.get("/api/v1/ucloud/media", &alice).await.1["items"][0]["title"], "Le Voyage de Chihiro");
}

fn percent_query(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"/-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Mon blog : la station signe et publie notes et articles du membre ; un article daté du futur attend sa date ; elle refuse ce qui
/// engage l'identité coopérative et le retrait de l'article d'un autre ; l'aperçu neutralise le HTML.
#[tokio::test(flavor = "multi_thread")]
async fn the_member_writes_his_blog_and_the_station_signs_only_what_it_should() {
    let b = bench("blog", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let art = |d: &str, at: u64| json!({ "kind": 30023, "content": "# T\n\nTexte **fort**.", "tags": [["d", d], ["title", d], ["published_at", at.to_string()]] });
    let (s, r) = b.post("/api/v1/me/blog/publish", &alice, art("premier", now - 10)).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["event"]["pubkey"], hex(&ALICE), "signé par la clé du membre");
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, art("plus-tard", now + 86_400)).await.0, StatusCode::OK);
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, json!({ "kind": 1, "content": "Bonjour" })).await.0, StatusCode::OK);
    let (_, list) = b.get("/api/v1/me/blog", &alice).await;
    let posts = list["posts"].as_array().unwrap();
    assert!(posts.iter().any(|p| p["d"] == "premier" && p["scheduled"] == false) && posts.iter().any(|p| p["d"] == "plus-tard" && p["scheduled"] == true));
    // Le site ne montre que ce qui est daté du passé.
    let arts = astroportd::public_blog::articles(&b.db, &hex(&ALICE)).await;
    assert_eq!(arts.iter().map(|a| a.slug.as_str()).collect::<Vec<_>>(), ["premier"], "un article programmé attend sa date");
    // Refus : un kind qui engage l'identité, un article sans identifiant, le retrait de l'article d'un autre.
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, json!({ "kind": 30800, "content": "" })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, json!({ "kind": 30023, "content": "x", "tags": [["title", "x"]] })).await.0, StatusCode::BAD_REQUEST);
    let theirs = format!("30023:{}:premier", hex(&ALICE));
    assert_eq!(b.post("/api/v1/me/blog/publish", &bob, json!({ "kind": 5, "content": "", "tags": [["a", theirs]] })).await.0, StatusCode::BAD_REQUEST);
    // Alice, elle, retire le sien.
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, json!({ "kind": 5, "content": "", "tags": [["a", theirs]] })).await.0, StatusCode::OK);
    assert!(astroportd::public_blog::articles(&b.db, &hex(&ALICE)).await.is_empty(), "retiré du site");
    // Aperçu : Markdown rendu, HTML brut neutralisé.
    let (_, p) = b.post("/api/v1/me/blog/preview", &alice, json!({ "markdown": "**a** <script>x</script>" })).await;
    assert!(p["html"].as_str().unwrap().contains("<strong>a</strong>") && !p["html"].as_str().unwrap().contains("<script>"));
    // Article réservé à un groupe du chat : NIP-70 et un `p` par membre ; jamais sur le site public ; lu par l'ami dans « Chez mes amis ».
    let (ah, bh) = (hex(&ALICE), hex(&BOB));
    b.db.writer().execute("INSERT INTO chat_groups(owner_hex, id, name, members) VALUES (?1, ?2, 'Famille', ?3)", vec![ah.clone().into(), "ab".repeat(32).into(), json!([ah, bh]).to_string().into()]).await.unwrap();
    let mut reserved = art("en-famille", now - 5);
    reserved["audience"] = json!(format!("group:{}", "ab".repeat(32)));
    let (s, r) = b.post("/api/v1/me/blog/publish", &alice, reserved).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let tags = r["event"]["tags"].as_array().unwrap();
    assert!(tags.contains(&json!(["-"])) && tags.contains(&json!(["p", bh])) && !tags.contains(&json!(["p", ah])), "protégé, adressé aux membres sauf l'auteur : {tags:?}");
    assert!(astroportd::public_blog::articles(&b.db, &ah).await.iter().all(|a| a.slug != "en-famille"), "jamais sur le site public");
    // Bob et Alice amis réciproques : Bob lit l'article réservé chez ses amis.
    let follow = |from: &[u8; 32], to: &str| astro_nostr_proto::UnsignedEvent { created_at: now, kind: 3, tags: vec![vec!["p".into(), to.into()]], content: String::new() }.sign(from).unwrap();
    for e in [follow(&ALICE, &bh), follow(&BOB, &ah)] {
        b.db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.unwrap();
    }
    b.db.writer().execute("INSERT OR REPLACE INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 1)", vec![bh.clone().into(), ah.clone().into()]).await.unwrap();
    let (_, fr) = b.get("/api/v1/me/blog/friends", &bob).await;
    assert!(fr["posts"].as_array().unwrap().iter().any(|p| p["d"] == "en-famille" && p["reserved"] == true), "{fr}");
    // « À la carte » : étages cochés de la tour, noms, exceptions. Alice suit Bob (qui la suit) : il est « Ami » par défaut.
    b.db.writer().execute("INSERT OR REPLACE INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 1)", vec![ah.clone().into(), bh.clone().into()]).await.unwrap();
    let mut custom = art("a-la-carte", now - 4);
    custom["audience"] = json!("custom");
    custom["audience_spec"] = json!({ "circles": [] });
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, custom.clone()).await.0, StatusCode::BAD_REQUEST, "rien de coché : refusé");
    custom["audience_spec"] = json!({ "circles": [5] });
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, custom.clone()).await.0, StatusCode::BAD_REQUEST, "l'étage Famille est vide : personne ne lirait");
    custom["audience_spec"] = json!({ "circles": [3, 4] });
    let (s, r) = b.post("/api/v1/me/blog/publish", &alice, custom.clone()).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let tags = r["event"]["tags"].as_array().unwrap();
    assert!(tags.contains(&json!(["-"])) && tags.contains(&json!(["audience", "custom"])) && tags.iter().any(|t| t[0] == "wrap") && tags.iter().any(|t| t[0] == "encrypted"), "scellé sous la clé de l'étage Ami : {tags:?}");
    assert!(tags.iter().all(|t| t[0] != "p"), "aucun tag `p` : rien ne dit qui lit : {tags:?}");
    assert!(!r["event"]["content"].as_str().unwrap().contains("Texte"), "le texte est chiffré");
    assert!(!tags.iter().any(|t| t[0] == "title" && t[1] == "a-la-carte"), "le titre aussi");
    custom["audience_spec"] = json!({ "circles": [3], "except": [bh.clone()] });
    assert_eq!(b.post("/api/v1/me/blog/publish", &alice, custom.clone()).await.0, StatusCode::BAD_REQUEST, "Bob écarté : plus personne");
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await; // un article remplacé dans la même seconde perdrait l'égalité d'horodatage
    custom["audience_spec"] = json!({ "circles": [3], "people": ["77".repeat(32)] });
    let (_, r) = b.post("/api/v1/me/blog/publish", &alice, custom).await;
    assert!(r["event"].is_object(), "publication : {r}");
    assert!(!r["event"]["tags"].as_array().unwrap().contains(&json!(["p", "77".repeat(32)])), "un nom hors de son N¹/N² est ignoré");
    let (_, list) = b.get("/api/v1/me/blog", &alice).await;
    let mine = list["posts"].as_array().unwrap().iter().find(|p| p["d"] == "a-la-carte").unwrap();
    assert_eq!(mine["audience"], "custom");
    assert_eq!(mine["audience_spec"]["circles"], json!([3]), "ce qui a été coché est gardé pour rouvrir l'article : {mine}");
    assert!(mine["content"].as_str().unwrap().contains("Texte **fort**") && mine["title"] == "a-la-carte", "l'auteur relit son texte scellé : {mine}");
    // Bob (étage Ami d'Alice) reçoit la clé de l'étage, puis lit ; Alice n'a rien envoyé d'autre que cette clé.
    assert!(b.chat.poll_once().await == 0, "la clé n'entre pas dans une conversation");
    let (_, fr) = b.get("/api/v1/me/blog/friends", &bob).await;
    let read = fr["posts"].as_array().unwrap().iter().find(|p| p["d"] == "a-la-carte").unwrap_or(&Value::Null).clone();
    assert!(read["html"].as_str().is_some_and(|h| h.contains("Texte")) && read["reserved"] == true && read["title"] == "a-la-carte", "Bob lit avec la clé de son étage : {fr}");
    // Une note réservée aux mêmes étages : protégée ; une réponse (tag `e`) reste publique.
    let (_, r) = b.post("/api/v1/me/blog/publish", &alice, json!({ "kind": 1, "content": "Entre nous", "audience": "custom", "audience_spec": { "circles": [3] } })).await;
    assert!(r["event"]["tags"].as_array().unwrap().contains(&json!(["-"])), "note réservée : {r}");
    let (_, r) = b.post("/api/v1/me/blog/publish", &alice, json!({ "kind": 1, "content": "Merci", "tags": [["e", "ab".repeat(32), "", "root"]], "audience": "custom", "audience_spec": { "circles": [3] } })).await;
    assert!(!r["event"]["tags"].as_array().unwrap().contains(&json!(["-"])), "une réponse reste publique : {r}");
    // Thème : seulement l'un des trois.
    assert_eq!(b.post("/api/v1/me/blog/settings", &alice, json!({ "theme": "kraft" })).await.0, StatusCode::OK);
    assert_eq!(b.post("/api/v1/me/blog/settings", &alice, json!({ "theme": "<x>" })).await.0, StatusCode::BAD_REQUEST);
}

/// Déménagement : la date, le lieu et la description lus dans une archive (Google Takeout, iCloud) complètent les fichiers envoyés,
/// sans jamais écraser une valeur déjà notée ni toucher aux fichiers d'un autre compte ; une valeur absurde est ignorée.
#[tokio::test(flavor = "multi_thread")]
async fn moving_in_completes_dates_places_and_descriptions_without_overwriting() {
    let b = bench("move", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let (a, o) = (hex(&ALICE), hex(&BOB));
    db_insert(&b.db, &a, "/Photos/Google/Vacances/IMG_1.jpg", "image/jpeg", 1, None).await;
    db_insert(&b.db, &a, "/Photos/Google/2023/IMG_2.jpg", "image/jpeg", 1, None).await;
    db_insert(&b.db, &o, "/Photos/Google/Vacances/IMG_1.jpg", "image/jpeg", 1, None).await;
    b.db.writer().execute("UPDATE ucloud_entries SET taken_at = 42 WHERE owner_hex = ?1 AND path LIKE '%IMG_2.jpg'", vec![V::Text(a.clone())]).await.unwrap();
    let items = json!({ "items": [
        { "path": "/Photos/Google/Vacances/IMG_1.jpg", "taken_at": 1_690_007_200, "lat": 42.52, "lon": 3.08, "desc": "Plage de Collioure" },
        { "path": "/Photos/Google/2023/IMG_2.jpg", "taken_at": 1_691_000_000, "lat": 0.0, "lon": 0.0 },
        { "path": "/Photos/Google/2023/IMG_2.jpg", "taken_at": 99_999_999_999_i64 },
        { "path": "/../etc/passwd", "desc": "x" },
    ] });
    let (s, r) = b.post("/api/v1/ucloud/import-meta", &alice, items.clone()).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let row = |owner: String, path: &'static str| {
        let db = b.db.clone();
        async move { db.readers().read(move |c| Ok(c.query_row("SELECT taken_at, lat, lon, desc_text FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2", [&owner, path], |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<f64>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<String>>(3)?)))?)).await.unwrap() }
    };
    assert_eq!(row(a.clone(), "/Photos/Google/Vacances/IMG_1.jpg").await, (Some(1_690_007_200), Some(42.52), Some(3.08), Some("Plage de Collioure".into())));
    assert_eq!(row(a.clone(), "/Photos/Google/2023/IMG_2.jpg").await, (Some(42), None, None, None), "date déjà notée gardée ; lieu 0,0 et date absurde ignorés");
    assert_eq!(row(o.clone(), "/Photos/Google/Vacances/IMG_1.jpg").await, (None, None, None, None), "le fichier d'un autre compte n'est jamais touché");
    // Bob n'atteint pas les fichiers d'Alice, et un lot trop gros est refusé.
    let _ = b.post("/api/v1/ucloud/import-meta", &bob, items).await;
    assert_eq!(row(a, "/Photos/Google/Vacances/IMG_1.jpg").await.3.as_deref(), Some("Plage de Collioure"));
    let big = json!({ "items": vec![json!({ "path": "/x.jpg" }); 501] });
    assert_eq!(b.post("/api/v1/ucloud/import-meta", &alice, big).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn meeting_needs_both_gestures_and_never_exposes_an_email() {
    let b = bench("meet", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let (ha, hb) = (hex(&ALICE), hex(&BOB));
    // Chercher dans la constellation : le nom, jamais l'email entier.
    let (s, v) = b.get("/api/v1/me/meet?q=BO", &alice).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let found = v["people"].as_array().unwrap();
    assert!(found.iter().any(|p| p["hex"] == hb.as_str() && p["label"] == "bob" && p["friends"] == false), "{v}");
    assert!(!v.to_string().contains("@example.org"), "aucun email dans la recherche : {v}");
    assert!(found.iter().all(|p| p["hex"] != ha.as_str()), "on ne se trouve pas soi-même");
    // Alice ajoute Bob : une demande, pas encore une amitié.
    let (s, v) = b.post_empty(&format!("/api/v1/me/meet/{hb}"), &alice).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["i_follow"].as_bool(), v["follows_me"].as_bool(), v["friends"].as_bool()), (Some(true), Some(false), Some(false)), "{v}");
    // Se rencontrer, c'est devenir amis : « Ami » d'office (pas « Contact » en attendant son geste), et Bob entre dans le carnet d'Alice.
    assert_eq!(v["level"], 3, "Ami dès le premier geste : {v}");
    let card = v["card"].as_str().unwrap_or_default().to_owned();
    assert!(!card.is_empty(), "fiche du carnet reliée à Bob : {v}");
    let (_, book) = b.get("/api/v1/contacts", &alice).await;
    assert!(book["contacts"].as_array().unwrap().iter().any(|c| c["path"] == card.as_str() && c["pubkey"] == hb.as_str() && c["name"] == "bob"), "{book}");
    // Pas encore réciproques : pas de dossier commun.
    assert_eq!(b.post_empty(&format!("/api/v1/me/meet/{hb}/together"), &alice).await.0, StatusCode::BAD_REQUEST);
    // Bob voit la demande sur son téléphone, et l'accepte d'un geste.
    let (_, v) = b.get("/api/v1/me/meet", &bob).await;
    assert!(v["requests"].as_array().unwrap().iter().any(|r| r["hex"] == ha.as_str() && r["label"] == "alice"), "{v}");
    let (_, v) = b.post_empty(&format!("/api/v1/me/meet/{ha}"), &bob).await;
    assert_eq!(v["friends"], true, "{v}");
    let (_, v) = b.get(&format!("/api/v1/me/meet/{hb}"), &alice).await;
    assert_eq!(v["friends"], true, "Alice le voit aussi : {v}");
    let (_, v) = b.get("/api/v1/me/meet", &bob).await;
    assert_eq!(v["requests"].as_array().unwrap().len(), 0, "demande acceptée, plus montrée : {v}");
    let (_, v) = b.get(&format!("/api/v1/me/meet/{ha}"), &bob).await;
    assert_eq!((v["level"].as_u64(), v["card"].is_string()), (Some(3), true), "Bob la range aussi en Ami, avec sa fiche : {v}");
    assert_eq!((v["here"].as_bool(), v["together"].as_str()), (Some(true), None), "même station, pas encore de dossier commun : {v}");
    // Ensemble : le dossier commun, nommé d'après l'autre, retrouvé au second appel.
    let (s, v) = b.post_empty(&format!("/api/v1/me/meet/{hb}/together"), &alice).await;
    assert_eq!((s, v["together"].as_str()), (StatusCode::OK, Some("/Ensemble/bob")), "{v}");
    assert_eq!(b.post_empty(&format!("/api/v1/me/meet/{hb}/together"), &alice).await.1["together"], "/Ensemble/bob");
    assert!(b.get(&format!("/api/v1/me/meet/{hb}"), &alice).await.1["card_uid"].is_string());
    // Rejouer l'ajout ne change rien (pas de doublon dans la liste de contacts, ni dans le carnet).
    let again = b.post_empty(&format!("/api/v1/me/meet/{hb}"), &alice).await.1;
    assert_eq!((again["friends"].as_bool(), again["card"].as_str()), (Some(true), Some(card.as_str())), "{again}");
    let (_, book) = b.get("/api/v1/contacts", &alice).await;
    assert_eq!(book["contacts"].as_array().unwrap().iter().filter(|c| c["pubkey"] == hb.as_str()).count(), 1, "une seule fiche : {book}");
    // Entrées hostiles.
    assert_eq!(b.post_empty(&format!("/api/v1/me/meet/{ha}"), &alice).await.0, StatusCode::BAD_REQUEST, "soi-même");
    assert_eq!(b.post_empty("/api/v1/me/meet/abc", &alice).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.get("/api/v1/me/meet?q=a", &alice).await.0, StatusCode::BAD_REQUEST, "recherche trop courte");
    assert_eq!(b.get(&format!("/api/v1/me/meet?q={}", "x".repeat(65)), &alice).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&b.app, Method::POST, &format!("/api/v1/me/meet/{hb}"), None, &[], Vec::new()).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_scanned_meeting_code_is_proven_while_a_pick_from_the_list_is_only_named() {
    let b = bench("meet-proof", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let (ha, hb) = (hex(&ALICE), hex(&BOB));
    // Bob montre son code « rencontre » : adresse, QR et preuve fraîche signée par sa clé.
    let (s, code) = b.get("/api/v1/me/meet/code", &bob).await;
    assert_eq!(s, StatusCode::OK, "{code}");
    let url = code["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("https://station.test/#/rencontre?to={hb}&m=")) && code["qr_svg"].as_str().unwrap().contains("<svg"), "{url}");
    let proof = url.split("&m=").nth(1).unwrap();
    // Une preuve d'autrui (le code d'Alice présenté comme celui de Bob) est refusée, et rien n'est ajouté.
    let (_, other) = b.get("/api/v1/me/meet/code", &alice).await;
    let forged = other["url"].as_str().unwrap().split("&m=").nth(1).unwrap().to_owned();
    assert_eq!(b.post(&format!("/api/v1/me/meet/{hb}"), &alice, json!({ "proof": forged })).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(b.get(&format!("/api/v1/me/meet/{hb}"), &alice).await.1["i_follow"], false);
    // Alice scanne le vrai code : rencontre prouvée.
    let (s, v) = b.post(&format!("/api/v1/me/meet/{hb}"), &alice, json!({ "proof": proof })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["met"], json!({ "how": "qr", "verified": true }), "{v}");
    // Bob, lui, choisit Alice dans la liste : simple nomination, jamais vérifiée.
    let (_, v) = b.post_empty(&format!("/api/v1/me/meet/{ha}"), &bob).await;
    assert_eq!((v["friends"].as_bool(), v["met"].clone(), v["met_back"].clone()), (Some(true), json!({ "how": "named", "verified": false }), json!({ "how": "qr", "verified": true })), "{v}");
    // Rajouter Bob par la liste ne dégrade pas la rencontre prouvée d'Alice.
    assert_eq!(b.post_empty(&format!("/api/v1/me/meet/{hb}"), &alice).await.1["met"], json!({ "how": "qr", "verified": true }));
    // La projection est rejouable : l'attestation signée suffit à retrouver « vérifiée ».
    let rows: Vec<(String, i64)> = b.db.readers().read(|c| { let mut st = c.prepare("SELECT how, verified FROM meetings ORDER BY how")?; let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?; Ok(r) }).await.unwrap();
    assert_eq!(rows, vec![("named".to_owned(), 0), ("qr".to_owned(), 1)]);
    assert_eq!(b.post(&format!("/api/v1/me/meet/{hb}"), &alice, json!({ "proof": "x".repeat(161) })).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn proximity_levels_are_private_encrypted_and_default_to_friend_or_contact() {
    let b = bench("circles", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let (ha, hb) = (hex(&ALICE), hex(&BOB));
    // Avant d'être proches : rien à ranger, et ranger un inconnu est refusé.
    assert_eq!(b.get("/api/v1/me/circles", &alice).await.1["people"].as_array().unwrap().len(), 0);
    assert_eq!(b.post("/api/v1/me/circles", &alice, json!({ "hex": hb, "level": 5 })).await.0, StatusCode::BAD_REQUEST);
    b.post_empty(&format!("/api/v1/me/meet/{hb}"), &alice).await;
    let (_, v) = b.get("/api/v1/me/circles", &alice).await;
    assert_eq!((v["people"][0]["level"].as_u64(), v["people"][0]["ranked"].as_bool()), (Some(3), Some(true)), "se rencontrer range en Ami d'office, même avant son geste ; {v}");
    b.post_empty(&format!("/api/v1/me/meet/{ha}"), &bob).await;
    assert_eq!(b.get("/api/v1/me/circles", &alice).await.1["people"][0]["level"], 3, "ami réciproque : Ami par défaut");
    // Alice range Bob en Famille : la fiche et la liste le disent, Bob n'en sait rien.
    let (s, v) = b.post("/api/v1/me/circles", &alice, json!({ "hex": hb, "level": 5 })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["people"][0]["level"].as_u64(), v["people"][0]["ranked"].as_bool(), v["levels"][0]["name"].as_str()), (Some(5), Some(true), Some("Famille")));
    assert_eq!(b.get(&format!("/api/v1/me/meet/{hb}"), &alice).await.1["level"], 5);
    assert_eq!(b.get(&format!("/api/v1/me/meet/{ha}"), &bob).await.1["level"], 3, "Bob ne voit que son propre classement");
    // Un seul événement privé, chiffré : ni la clé de Bob ni le niveau n'y paraissent en clair.
    let (content, tags): (String, String) = b.db.readers().read(|c| Ok(c.query_row("SELECT content, tags FROM nostr_events WHERE kind = 30078", [], |r| Ok((r.get(0)?, r.get(1)?)))?)).await.unwrap();
    assert!(!content.contains(&hb) && !tags.contains(&hb) && tags.contains("uplanet/proximity"), "{tags}");
    // Retour au défaut, et entrées hostiles.
    assert_eq!(b.post("/api/v1/me/circles", &alice, json!({ "hex": hb, "level": null })).await.1["people"][0]["ranked"], false);
    for bad in [json!({ "hex": hb, "level": 6 }), json!({ "hex": hb, "level": 0 }), json!({ "hex": "abc", "level": 3 }), json!({ "hex": ha, "level": 3 })] {
        assert_eq!(b.post("/api/v1/me/circles", &alice, bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
}

/// Toile de confiance N² : seules les rencontres prouvées certifient ; les Capitaines sont les racines ; il en faut 5.
#[tokio::test]
async fn the_web_of_trust_counts_only_proven_meetings_from_members_and_needs_five() {
    let b = bench("wot", None).await;
    let alice = basic("alice@example.org", &ALICE);
    let ha = hex(&ALICE);
    let captains: Vec<String> = (1..=6u8).map(|i| format!("{:02x}", 0xc0 + i).repeat(32)).collect();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    for c in &captains {
        b.db.writer().execute("INSERT INTO identities(hex, role) VALUES (?1, 'captain')", vec![c.clone().into()]).await.unwrap();
        for d in captains.iter().filter(|d| *d != c) {
            b.db.writer().execute("INSERT INTO meetings(owner_hex, target_hex, how, verified, at, src_event) VALUES (?1, ?2, 'qr', 1, ?3, 'x')", vec![c.clone().into(), d.clone().into(), now.into()]).await.unwrap();
        }
    }
    let meet = |from: &str, how: &str, ok: i64| {
        let (f, h, t) = (from.to_owned(), how.to_owned(), ha.clone());
        let db = b.db.clone();
        async move { db.writer().execute("INSERT OR REPLACE INTO meetings(owner_hex, target_hex, how, verified, at, src_event) VALUES (?1, ?2, ?3, ?4, ?5, 'x')", vec![f.into(), t.into(), h.into(), ok.into(), now.into()]).await.unwrap() }
    };
    // Quatre Capitaines ont scanné le code d'Alice, un cinquième l'a seulement choisie dans une liste.
    for c in &captains[..4] {
        meet(c, "qr", 1).await;
    }
    meet(&captains[4], "named", 0).await;
    let (s, v) = b.get("/api/v1/me/wot", &alice).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let roots = v["web"]["roots"].as_u64().unwrap(); // les 6 + le Capitaine de la station de test
    assert_eq!((v["member"].as_bool(), v["certs"].as_u64(), v["needed"].as_u64(), v["web"]["members"].as_u64(), roots), (Some(false), Some(4), Some(5), Some(7), 7), "{v}");
    // Le cinquième la rencontre vraiment : elle entre dans la toile.
    meet(&captains[4], "qr", 1).await;
    let v = b.get("/api/v1/me/wot", &alice).await.1;
    assert_eq!((v["member"].as_bool(), v["certs"].as_u64(), v["reached_pct"].as_u64(), v["web"]["members"].as_u64()), (Some(true), Some(5), Some(100), Some(roots + 1)), "{v}");
    assert_eq!(v["certifiers"].as_array().map(Vec::len), Some(5));
    assert!(!v.to_string().contains('@'), "jamais d'email : {v}");
}

/// Fiche plante : sans clé Pl@ntNet, le membre écrit lui-même l'espèce et ses notes ; la fiche est un fichier de son uCloud
/// (`/_/Plantes/<empreinte>.json`), relu après perte du cache, et la photo se retrouve par la recherche (« plante », le nom,
/// « comestible »). Un texte démesuré est borné ; un autre compte ne voit rien.
#[tokio::test(flavor = "multi_thread")]
async fn a_plant_sheet_is_written_by_the_member_kept_in_the_ucloud_and_searchable() {
    let b = bench("plante", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let mut jpeg = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 48, image::Rgb([40, 150, 60]))).write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).unwrap();
    put(&b.app, &alice, "/Photos/ail.jpg", &jpeg).await;
    let (s, r) = b.get("/api/v1/ucloud/plant?path=/Photos/ail.jpg", &alice).await;
    assert_eq!((s, r["available"].as_bool(), r["exists"].as_bool()), (StatusCode::OK, Some(false), Some(false)), "{r}");
    // Pas de clé de la coopérative : la reconnaissance automatique est refusée, sans rien appeler.
    let (s, r) = b.post("/api/v1/ucloud/plant", &alice, json!({ "path": "/Photos/ail.jpg" })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    let fiche = json!({ "species": { "scientific": "Allium ursinum", "common": ["Ail des ours"], "family": "Amaryllidaceae" }, "edible": "Feuilles crues au printemps", "notes": "x".repeat(10_000) });
    let (s, r) = b.post("/api/v1/ucloud/plant/fiche", &alice, json!({ "path": "/Photos/ail.jpg", "fiche": fiche })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert!(r["fiche"]["notes"].as_str().unwrap().chars().count() <= 4000, "texte borné");
    let sha = r["fiche"]["sha"].as_str().unwrap().to_owned();
    let file = format!("/_/Plantes/{sha}.json");
    let n: i64 = b.db.readers().read(move |c| Ok(c.query_row("SELECT count(*) FROM ucloud_entries WHERE path = ?1 AND type = 'file'", [&file], |r| r.get(0))?)).await.unwrap();
    assert_eq!(n, 1, "la fiche est un fichier de l'uCloud");
    for q in ["plante", "ursinum", "ours", "comestible"] {
        let (_, r) = b.get(&format!("/api/v1/ucloud/search?q={q}"), &alice).await;
        assert!(r["items"].as_array().unwrap().iter().any(|i| i["path"] == "/Photos/ail.jpg"), "{q} : {r}");
    }
    let (_, r) = b.get("/api/v1/ucloud/search?q=ursinum", &bob).await;
    assert!(r["items"].as_array().unwrap().is_empty(), "Bob ne voit pas la fiche d'Alice");
    assert_eq!(b.get("/api/v1/ucloud/plant?path=/Photos/ail.jpg", &bob).await.0, StatusCode::BAD_REQUEST, "pas sa photo");
    // Cache perdu (base rejouée) : la fiche revient de l'uCloud.
    b.db.writer().execute("DELETE FROM plant_fiches", vec![]).await.unwrap();
    b.db.writer().execute("DELETE FROM search_text WHERE src = 'plant'", vec![]).await.unwrap();
    let (_, r) = b.get("/api/v1/ucloud/plant?path=/Photos/ail.jpg", &alice).await;
    assert_eq!((r["exists"].as_bool(), r["fiche"]["species"]["common"][0].as_str(), r["fiche"]["edible"].as_str()), (Some(true), Some("Ail des ours"), Some("Feuilles crues au printemps")), "{r}");
    let (_, r) = b.get("/api/v1/ucloud/search?q=ours", &alice).await;
    assert!(!r["items"].as_array().unwrap().is_empty(), "de nouveau cherchable : {r}");
    // Espèce de la liste des plantes très toxiques : l'avertissement s'ajoute aux dangers.
    let (_, r) = b.post("/api/v1/ucloud/plant/fiche", &alice, json!({ "path": "/Photos/ail.jpg", "fiche": { "species": { "scientific": "Colchicum autumnale" } } })).await;
    assert!(r["fiche"]["dangers"].as_str().unwrap().contains("Colchique"), "{r}");
    assert_eq!(b.post("/api/v1/ucloud/plant/fiche", &alice, json!({ "path": "/Photos/ail.jpg", "fiche": "texte" })).await.0, StatusCode::BAD_REQUEST);
    // La zone entourée est gardée dans la fiche (uPl@ntNet en apprendra) ; une zone hors de la photo est refusée.
    let (s, r) = b.post("/api/v1/ucloud/plant/fiche", &alice, json!({ "path": "/Photos/ail.jpg", "fiche": { "species": { "scientific": "Allium ursinum" }, "crop": { "x": 100, "y": 200, "w": 500, "h": 400 } } })).await;
    assert_eq!((s, r["fiche"]["crop"].clone()), (StatusCode::OK, json!({ "x": 100, "y": 200, "w": 500, "h": 400 })), "{r}");
    let bad = json!({ "path": "/Photos/ail.jpg", "fiche": { "species": null, "crop": { "x": 900, "y": 0, "w": 500, "h": 500 } } });
    assert_eq!(b.post("/api/v1/ucloud/plant/fiche", &alice, bad).await.0, StatusCode::BAD_REQUEST, "zone hors de la photo");
    // uPl@ntNet sans modèle de vision : il le dit, ne prétend rien reconnaître, et l'écran ne le propose pas.
    let (s, r) = b.get("/api/v1/ucloud/plant/learn", &alice).await;
    assert_eq!((s, r["available"].as_bool(), r["mine"].as_i64()), (StatusCode::OK, Some(false), Some(0)), "{r}");
    let (s, r) = b.post("/api/v1/ucloud/plant/local", &alice, json!({ "path": "/Photos/ail.jpg" })).await;
    assert!(s == StatusCode::BAD_REQUEST && r.to_string().contains("modèle de vision"), "{s} {r}");
    assert_eq!(b.post("/api/v1/ucloud/plant/local", &alice, json!({ "path": "/Photos/ail.jpg", "crop": [900, 0, 500, 500] })).await.0, StatusCode::BAD_REQUEST, "zone hors de la photo");
    assert_eq!(b.post("/api/v1/ucloud/plant/local", &alice, json!({ "path": "photo" })).await.0, StatusCode::BAD_REQUEST, "chemin relatif");
}

/// Le Capitaine d'ORIGIN prend la barre d'une UPlanet Ẑen ajoutée à sa station (sans code d'installation), puis y émet des
/// Ğ1Billets depuis ORIGIN : la demande part au guichet de ce plan, au nom de **son** compte là-bas ; la page `/scan?plane=` d'ORIGIN
/// y transmet les lectures publiques. Un membre ne fait ni l'un ni l'autre.
#[tokio::test(flavor = "multi_thread")]
async fn a_captain_takes_the_helm_of_an_added_plane_and_issues_its_billets_from_origin() {
    let zdir = std::env::temp_dir().join(format!("astroportd-ui-helm-zen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&zdir);
    std::fs::create_dir_all(&zdir).unwrap();
    let zdb = Arc::new(Db::open(&zdir.join("uplanet.db"), 2).unwrap());
    let zreg = Arc::new(astroportd::register::Registrar::new(zdb.clone(), zdir.join("nostr"), "ce".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    // Les billets du plan : on regarde ce qui leur arrive (opération, compte, plan de la page /scan).
    let seen: astroportd::ui_backend::BilletFn = Arc::new(|_, op, body| Box::pin(async move { Ok(json!({ "op": op, "who": body["_who"], "scan_plane": body["scan_plane"] })) }));
    astroportd::hosting_payer::open_guichet("zenhelm", Arc::new(astroportd::hosting_payer::Guichet::new(zreg, zdb.clone()).with_billets(Some(seen))));
    let zen = astroportd::person_keys::Sibling { name: "zenhelm".into(), db: zdir.join("uplanet.db"), game: None, origin: false };
    let m = bench_planes("helm", None, |_| {}, None, vec![zen]).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));

    // Sans Capitaine là-bas, rien ne s'y émet ; un membre ne prend pas la barre.
    let (s, e) = m.get("/api/v1/billet/issued?plane=zenhelm", &bob).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(m.post("/api/v1/station/planes/captain", &alice, json!({ "name": "zenhelm" })).await.0, StatusCode::FORBIDDEN);
    let (s, r) = m.post("/api/v1/station/planes/captain", &bob, json!({ "name": "zenhelm", "lang": "fr" })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["created"]["email"], "bob@example.org", "même adresse que le Capitaine d'ORIGIN");
    assert!(r["created"]["pass"].as_str().is_some_and(|p| !p.is_empty()), "codes rendus une fois");
    let zhex = r["created"]["hex"].as_str().unwrap().to_owned();
    assert_ne!(zhex, hex(&BOB), "une clé par UPlanet");
    let role: String = zdb.readers().read({ let h = zhex.clone(); move |c| Ok(c.query_row("SELECT role FROM identities WHERE hex = ?1 AND hosted = 1", [h], |r| r.get(0))?) }).await.unwrap();
    assert_eq!(role, "captain");
    assert_eq!(m.post("/api/v1/station/planes/captain", &bob, json!({ "name": "zenhelm" })).await.0, StatusCode::CONFLICT, "une seule barre");
    assert_eq!(m.post("/api/v1/station/planes/captain", &bob, json!({ "name": "inconnu" })).await.0, StatusCode::NOT_FOUND);

    // Émettre depuis ORIGIN : au nom du compte de Bob là-bas, avec le plan à rappeler sur la page /scan d'ORIGIN.
    let (s, got) = m.post("/api/v1/billet/issue", &bob, json!({ "plane": "zenhelm", "count": 1, "amount_zen": 10, "_who": { "hex": hex(&ALICE), "captain": true } })).await;
    assert_eq!(s, StatusCode::OK, "{got}");
    assert_eq!((got["op"].as_str(), got["who"]["hex"].as_str(), got["who"]["captain"].as_bool(), got["scan_plane"].as_str()), (Some("issue"), Some(zhex.as_str()), Some(true), Some("zenhelm")), "{got}");
    let (s, got) = m.get("/api/v1/billet/issued?plane=zenhelm", &bob).await;
    assert_eq!((s, got["who"]["hex"].as_str()), (StatusCode::OK, Some(zhex.as_str())), "{got}");
    assert_eq!(m.post("/api/v1/billet/issue", &alice, json!({ "plane": "zenhelm", "count": 1 })).await.0, StatusCode::FORBIDDEN, "un membre n'émet pas ailleurs");
    assert_eq!(m.post("/api/v1/billet/issue", &bob, json!({ "plane": "inconnu" })).await.0, StatusCode::NOT_FOUND);

    // Page /scan d'ORIGIN pour un billet de ce plan : lecture publique transmise, sans compte.
    let (s, _, raw) = call(&m.app, Method::GET, "/api/v1/billet/check?g1pub=g1x&plane=zenhelm", None, &[], vec![]).await;
    let v: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!((s, v["op"].as_str(), v["who"].is_null()), (StatusCode::OK, Some("check"), true), "{v}");
    let _ = std::fs::remove_dir_all(&zdir);
}

/// Publieur qui range l'événement dans la base, comme le fait le relai local d'un plan.
struct DbStore(Arc<Db>);

impl astro_bro::publisher::Publisher for DbStore {
    async fn publish(&self, event: astro_nostr_proto::Event) -> Result<(), String> {
        self.0.writer().transaction(move |tx| astro_db::events::insert_event(tx, &event).map(|_| ())).await.map_err(|e| e.to_string())
    }
}

/// Une UPlanet voisine (Âstro, caisse) vue depuis ORIGIN : le même Capitaine en ouvre la caisse (comptes, solde, qui paie
/// un hébergement d'ici, bilan) ; un autre Capitaine, ou un membre, n'y voit rien. Le membre retrouve son compte de là-bas
/// dans *Mes Ẑen*, marqué « paie votre hébergement ».
#[tokio::test(flavor = "multi_thread")]
async fn the_captain_opens_the_till_of_a_neighbour_uplanet_and_the_member_sees_her_account_there() {
    let zdir = std::env::temp_dir().join(format!("astroportd-ui-desk-zen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&zdir);
    std::fs::create_dir_all(&zdir).unwrap();
    let zdb = Arc::new(Db::open(&zdir.join("uplanet.db"), 2).unwrap());
    let (zbob, zalice) = ("b4".repeat(32), "a4".repeat(32));
    for (h, role, email) in [(&zbob, "captain", "bob@example.org"), (&zalice, "multipass", "alice@example.org")] {
        zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, ?2, ?3, 1)", vec![V::Text(h.clone()), V::Text(role.into()), V::Text(email.into())]).await.unwrap();
    }
    let zreg = Arc::new(astroportd::register::Registrar::new(zdb.clone(), zdir.join("nostr"), "cd".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    let zg = Arc::new(astroportd::hosting_payer::Guichet::new(zreg, zdb.clone()));
    astroportd::hosting_payer::open_guichet("zendesk", zg.clone());
    // Une autre UPlanet tenue par quelqu'un d'autre.
    let odir = zdir.join("autre");
    std::fs::create_dir_all(&odir).unwrap();
    let odb = Arc::new(Db::open(&odir.join("uplanet.db"), 2).unwrap());
    odb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'carol@example.org', 1)", vec![V::Text("c4".repeat(32))]).await.unwrap();
    let oreg = Arc::new(astroportd::register::Registrar::new(odb.clone(), odir.join("nostr"), "ce".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    astroportd::hosting_payer::open_guichet("zencarol", Arc::new(astroportd::hosting_payer::Guichet::new(oreg, odb.clone())));

    let b = bench_planes("desk", None, |_| {}, None, vec![]).await;
    // Alice confie la facture de son hébergement d'ORIGIN à son compte de « zendesk ».
    b.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('hosting_payer', ?1, ?2, 1)", vec![V::Text(hex(&ALICE)), V::Text(format!("zendesk:{zalice}"))]).await.unwrap();
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));

    // Bureau pas encore attaché : la caisse le dit, les réglages ne passent pas.
    let (s, r) = b.get("/api/v1/station/uplanet/zendesk", &bob).await;
    assert_eq!((s, r["configurable"].as_bool()), (StatusCode::OK, Some(false)), "{r}");
    assert_eq!(b.get("/api/v1/station/uplanet/zendesk/coop", &bob).await.0, StatusCode::NOT_IMPLEMENTED);
    // Le bureau de « zendesk », comme le câble sa propre interface : sa configuration dans SA base, sa charte signée par SA clé.
    let signed: Arc<std::sync::Mutex<Vec<(String, String)>>> = Arc::default();
    let (zget, zset, zsigned) = (zdb.clone(), zdb.clone(), signed.clone());
    let zname = "cd".repeat(32);
    let (n1, n2) = (zname.clone(), zname.clone());
    let zexp: astroportd::expenses::ExpensesSlot = Arc::default();
    zg.attach_desk(astroportd::hosting_payer::Desk {
        coop_get: Arc::new(move || {
            let (db, name) = (zget.clone(), n1.clone());
            Box::pin(async move {
                let (_, hex) = astroportd::coop_config::coop_keys(&name)?;
                Ok(astroportd::coop_config::view(astroportd::coop_config::load(&db, &hex).await.as_ref(), &name, &hex, &astroportd::coop_config::local_keys(&db).await))
            })
        }),
        coop_set: Arc::new(move |patch| {
            let (db, name) = (zset.clone(), n2.clone());
            Box::pin(async move { astroportd::coop_config::save(&db, &Arc::new(DbStore(db.clone())), &name, &patch).await })
        }),
        charter: Arc::new(move |captain, sha| {
            zsigned.lock().unwrap().push((captain, sha.clone()));
            Box::pin(async move { Ok(json!({ "version": "1.0", "sha256": sha })) })
        }),
        expenses: zexp.clone(),
        // Sa constellation, vue par une de ses clés : l'écran Caisse est le même que celui d'ORIGIN.
        constellation: Arc::new(move |viewer, ledger| Box::pin(async move { Ok(json!({ "plane": "zendesk", "viewer": viewer, "ledger": ledger.is_some() })) })),
    });
    // La vision de sa constellation passe par son guichet, vue par la clé du Capitaine LÀ-BAS ; refusée à qui n'en tient pas la barre.
    let (s, v) = b.get("/api/v1/constellation?plane=zendesk", &bob).await;
    assert_eq!((s, v["plane"].as_str(), v["ledger"].as_bool()), (StatusCode::OK, Some("zendesk"), Some(false)), "{v}");
    assert_ne!(v["viewer"].as_str(), Some(hex(&BOB).as_str()), "vue par la clé du Capitaine dans « zendesk », pas celle d'ORIGIN : {v}");
    assert_eq!(b.get("/api/v1/constellation/ledger?plane=zendesk&since=0", &bob).await.1["ledger"], true);
    assert_eq!(b.get("/api/v1/constellation?plane=zendesk", &basic("alice@example.org", &ALICE)).await.0, StatusCode::FORBIDDEN);
    // La liste des plans de la station rejoint « zendesk » à son guichet : rôle, comptes, ce qu'il reste à faire.
    assert_eq!(b.post("/api/v1/station/planes", &bob, json!({ "name": "zendesk" })).await.0, StatusCode::OK);
    let (_, pl) = b.get("/api/v1/station/planes", &bob).await;
    let row = pl["planes"].as_array().unwrap().iter().find(|p| p["name"] == "zendesk").unwrap().clone();
    assert_eq!((row["role"].as_str(), row["mine"].as_bool(), row["accounts"].as_i64(), row["configurable"].as_bool()), (Some("till"), Some(true), Some(2), Some(true)), "{row}");
    assert_eq!(row["todo"], json!(["charter", "oc"]), "charte à signer, OpenCollective à brancher : {row}");

    let (s, r) = b.get("/api/v1/station/uplanet/zendesk", &bob).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!((r["plane"].as_str(), r["captain"].as_str(), r["economy"]["kind"].as_str()), (Some("zendesk"), Some("bob@example.org"), Some("none")), "{r}");
    assert_eq!((r["configurable"].as_bool(), r["oc_ready"].as_bool(), r["charter"]["signed"].as_bool()), (Some(true), Some(false), Some(false)), "{r}");
    let accounts = r["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2, "{r}");
    assert_eq!((accounts[0]["email"].as_str(), accounts[0]["captain"].as_bool()), (Some("bob@example.org"), Some(true)), "le Capitaine d'abord : {r}");
    let a = accounts.iter().find(|a| a["email"] == "alice@example.org").unwrap();
    assert_eq!(a["pays_hosting"], true, "{r}");
    // Sa charte (texte type tant que rien n'est publié) et ses liens OpenCollective (aucun ici).
    assert!(r["charter"]["text"].as_str().is_some_and(|t| !t.is_empty()) && r["charter"]["custom"] == false, "{r}");
    assert!(r["contribute"]["collective"].is_null(), "{r}");
    // Régler sa coopérative depuis ORIGIN : la vue, puis la publication, rangée dans la base de « zendesk », pas ici.
    let (s, c) = b.get("/api/v1/station/uplanet/zendesk/coop", &bob).await;
    assert_eq!((s, c["look"]["origin"].as_bool()), (StatusCode::OK, Some(false)), "{c}");
    assert!(c["sections"].as_array().is_some_and(|x| !x.is_empty()), "{c}");
    let (s, c) = b.post("/api/v1/station/uplanet/zendesk/coop", &bob, json!({ "values": { "OCSLUG": "zen-desk", "OCAPIKEY": "sk_live_desk", "OC_URL_MEMBRE": "https://opencollective.com/zen-desk/contribute/m-1" } })).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert!(!c.to_string().contains("sk_live_desk"), "le secret ne revient jamais : {c}");
    let (_, r) = b.get("/api/v1/station/uplanet/zendesk", &bob).await;
    assert_eq!((r["oc_ready"].as_bool(), r["contribute"]["collective"].as_str()), (Some(true), Some("https://opencollective.com/zen-desk")), "{r}");
    let (_, pl) = b.get("/api/v1/station/planes", &bob).await;
    assert_eq!(pl["planes"].as_array().unwrap().iter().find(|p| p["name"] == "zendesk").unwrap()["todo"], json!(["charter"]));
    // Signer sa charte : avec la clé du Capitaine LÀ-BAS, sur l'empreinte affichée.
    let sha = r["charter"]["sha256"].as_str().unwrap().to_owned();
    let (s, out) = b.post("/api/v1/station/uplanet/zendesk/charter/accept", &bob, json!({ "sha256": sha })).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    assert_eq!(signed.lock().unwrap().clone(), vec![(zbob.clone(), sha.clone())]);
    assert_eq!(b.post("/api/v1/station/uplanet/zendesk/charter/accept", &bob, json!({ "sha256": "pas-une-empreinte" })).await.0, StatusCode::BAD_REQUEST);
    // Son île Ğ1 : pas encore attachée = 501 ; attachée, chaque geste du Capitaine s'exécute chez elle, avec sa clé LÀ-BAS.
    assert_eq!(b.get("/api/v1/station/uplanet/zendesk/island", &bob).await.0, StatusCode::NOT_IMPLEMENTED);
    let isl_calls: Arc<std::sync::Mutex<Vec<(String, String, Value)>>> = Arc::default();
    let isl_log = isl_calls.clone();
    zg.attach_island(Arc::new(move |op, hex, body| {
        isl_log.lock().unwrap().push((op.to_owned(), hex, body));
        Box::pin(async move { Ok(json!({ "op": op, "open": op == "open" })) })
    }));
    let (s, st) = b.get("/api/v1/station/uplanet/zendesk/island", &bob).await;
    assert_eq!((s, st["op"].as_str()), (StatusCode::OK, Some("status")), "{st}");
    assert_eq!(b.post("/api/v1/station/uplanet/zendesk/island/open", &bob, json!({})).await.1["open"], true);
    b.post("/api/v1/station/uplanet/zendesk/island/auto", &bob, json!({ "minutes": 30 })).await;
    assert_eq!(b.post("/api/v1/station/uplanet/zendesk/island/pay", &bob, json!({})).await.0, StatusCode::NOT_FOUND, "pas de geste de membre par ce chemin");
    assert_eq!(b.get("/api/v1/station/uplanet/zencarol/island", &bob).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        isl_calls.lock().unwrap().clone(),
        vec![("status".into(), zbob.clone(), Value::Null), ("open".into(), zbob.clone(), Value::Null), ("auto".into(), zbob.clone(), json!({ "minutes": 30 }))]
    );
    // Ses dépenses : pas encore câblées = 501 ; câblées, la lecture est publique (la clé du Capitaine LÀ-BAS voit les boutons de vote),
    // la demande se signe de la clé du membre là-bas, le vote de celle du Capitaine là-bas, jamais d'un membre.
    assert_eq!(b.get("/api/v1/expenses?plane=zendesk", &bob).await.0, StatusCode::NOT_IMPLEMENTED);
    let exp_calls: Arc<std::sync::Mutex<Vec<(String, String, Value)>>> = Arc::default();
    let exp_log = exp_calls.clone();
    let _ = zexp.set(Arc::new(move |hex, op, body| {
        exp_log.lock().unwrap().push((hex, op.to_owned(), body));
        Box::pin(async move { Ok(json!({ "op": op })) })
    }));
    assert_eq!(b.get("/api/v1/expenses?plane=zendesk", &bob).await.1["op"], "list");
    assert_eq!(b.get("/api/v1/expenses?plane=zendesk", &alice).await.1["op"], "list", "la liste est publique");
    assert_eq!(b.post("/api/v1/expenses?plane=zendesk", &alice, json!({ "wallet": "RND", "zen_cents": 1000, "motive": "x", "link": "https://exemple.org/f" })).await.1["op"], "submit");
    assert_eq!(b.post("/api/v1/expenses/abcdef0123456789/vote?plane=zendesk", &bob, json!({ "approve": true })).await.1["op"], "vote");
    assert_eq!(b.post("/api/v1/expenses/abcdef0123456789/vote?plane=zendesk", &alice, json!({ "approve": true })).await.0, StatusCode::FORBIDDEN, "un membre ne vote pas");
    let calls = exp_calls.lock().unwrap().clone();
    assert_eq!(calls.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["list", "list", "submit", "vote"]);
    assert_eq!((calls[0].0.as_str(), calls[3].0.as_str()), (zbob.as_str(), zbob.as_str()), "le Capitaine est lu et vote avec sa clé dans « zendesk »");
    assert_ne!(calls[2].0, hex(&ALICE), "la demande de la membre est signée de sa clé dans « zendesk », pas de celle d'ORIGIN");
    assert_eq!(calls[3].2, json!({ "id": "abcdef0123456789", "approve": true }));
    // Les personnes de ses caisses : Alice a son uCloud ici ; Dan n'a qu'un portefeuille, son MULTIPASS est sur sa station.
    let zdan = "d4".repeat(32);
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'dan@example.net', 1)", vec![V::Text(zdan.clone())]).await.unwrap();
    let dan = astro_nostr_proto::pubkey_of(&[0x0D; 32]).unwrap();
    let held = json!({ "holder": dan, "home": "https://station.dan.example", "name": "Dan", "at": 1 }).to_string();
    b.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('wallet_holder', ?1, ?2, 1)", vec![V::Text(format!("zendesk:{zdan}")), V::Text(held)]).await.unwrap();
    let (s, pp) = b.get("/api/v1/station/people", &bob).await;
    assert_eq!(s, StatusCode::OK, "{pp}");
    // Les guichets sont communs au binaire d'essai : d'autres essais y ouvrent leurs UPlanet ; celle de Carol n'y est jamais.
    let names: Vec<&str> = pp["planes"].as_array().unwrap().iter().map(|p| p["plane"].as_str().unwrap()).collect();
    assert!(names.contains(&"zendesk") && !names.contains(&"zencarol"), "pas la caisse de Carol : {names:?}");
    let who = |e: &str| pp["people"].as_array().unwrap().iter().find(|p| p["email"] == e).cloned().unwrap();
    let (a, d) = (who("alice@example.org"), who("dan@example.net"));
    assert_eq!((a["here"].as_bool(), a["hex"].as_str()), (Some(true), Some(hex(&ALICE).as_str())), "{a}");
    assert!(a["wallets"].as_array().unwrap().iter().any(|w| w["plane"] == "zendesk" && w["hex"] == zalice.as_str()), "{a}");
    assert_eq!((d["here"].as_bool(), d["home"].as_str(), d["name"].as_str(), d["hex"].as_str()), (Some(false), Some("https://station.dan.example"), Some("Dan"), Some(dan.as_str())), "{d}");
    assert!(who("bob@example.org")["wallets"].as_array().unwrap().iter().any(|w| w["plane"] == "zendesk" && w["captain"] == true));
    assert_ne!(b.get("/api/v1/station/people", &alice).await.0, StatusCode::OK, "Capitaine seulement");
    // Le salon de « zendesk » : Bob (Capitaine), Alice (uCloud ici) et Dan (portefeuille seul), sur leurs clés d'ORIGIN. Chaque
    // message est rangé une fois, ici ; Dan y vient par sa station, qui signe pour lui.
    let (s, rooms) = b.get("/api/v1/me/rooms", &bob).await;
    assert_eq!(s, StatusCode::OK, "{rooms}");
    assert!(rooms["rooms"].as_array().unwrap().iter().any(|r| r["plane"] == "zendesk" && r["origin"] == ""), "{rooms}");
    assert!(!rooms["rooms"].as_array().unwrap().iter().any(|r| r["plane"] == "zencarol"), "pas de portefeuille chez Carol : {rooms}");
    let woken = |who: &str| b.bus.recent(200).iter().filter(|a| a.source == "room:msg" && a.audience.admits(who, false) && !a.audience.admits("00", true)).count();
    let (s, m) = b.post("/api/v1/me/rooms/send", &bob, json!({ "plane": "zendesk", "text": "  Bienvenue à tous  " })).await;
    assert_eq!((s, m["text"].as_str()), (StatusCode::OK, Some("Bienvenue à tous")), "{m}");
    // Alice, hébergée ici, est prévenue tout de suite ; pas l'auteur. Un non lu pour elle, aucun pour Bob.
    assert_eq!((woken(&hex(&ALICE)), woken(&hex(&BOB))), (1, 0));
    let unread = |r: &Value| r["rooms"].as_array().unwrap().iter().find(|x| x["plane"] == "zendesk" && x["origin"] == "").unwrap()["unread"].as_i64().unwrap();
    assert_eq!(unread(&b.get("/api/v1/me/rooms", &alice).await.1), 1);
    assert_eq!(unread(&b.get("/api/v1/me/rooms", &bob).await.1), 0, "ses propres messages ne comptent pas");
    let (s, r) = b.get("/api/v1/me/rooms/messages?plane=zendesk", &alice).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!((r["messages"][0]["author"].as_str(), r["messages"][0]["text"].as_str()), (Some(hex(&BOB).as_str()), Some("Bienvenue à tous")), "{r}");
    assert_eq!(unread(&b.get("/api/v1/me/rooms", &alice).await.1), 0, "lu en ouvrant le salon");
    let names: Vec<&str> = r["members"].as_array().unwrap().iter().map(|m| m["hex"].as_str().unwrap()).collect();
    assert!(names.contains(&dan.as_str()) && names.contains(&hex(&ALICE).as_str()) && names[0] == hex(&BOB), "le Capitaine d'abord : {r}");
    // Dan écrit depuis sa station : un kind 9 signé de sa clé, balise h ; un inconnu ou une autre balise sont refusés.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let note = |secret: &[u8; 32], h: &str, text: &str| serde_json::to_vec(&astro_nostr_proto::UnsignedEvent { created_at: now, kind: 9, tags: vec![vec!["h".into(), h.into()]], content: text.into() }.sign(secret).unwrap()).unwrap();
    let (s, _, raw) = call(&b.app, Method::POST, "/api/v1/room/zendesk", None, &[("content-type", "application/json")], note(&[0x0D; 32], "zendesk", "Bonjour de chez moi")).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(call(&b.app, Method::POST, "/api/v1/room/zendesk", None, &[("content-type", "application/json")], note(&[0x0E; 32], "zendesk", "intrus")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&b.app, Method::POST, "/api/v1/room/zendesk", None, &[("content-type", "application/json")], note(&[0x0D; 32], "zencarol", "ailleurs")).await.0, StatusCode::BAD_REQUEST);
    // Et lit par une signature NIP-98 de sa clé : sans elle, rien.
    let url = "http://station.test/api/v1/room/zendesk?after=0";
    let auth = astro_crypto::nip98::authorization_header(&[0x0D; 32], "GET", url, None, now).unwrap();
    let (s, _, raw) = call(&b.app, Method::GET, "/api/v1/room/zendesk?after=0", Some(&auth), &[], Vec::new()).await;
    let seen: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    assert_eq!((s, seen["messages"].as_array().map(Vec::len)), (StatusCode::OK, Some(2)), "{seen}");
    assert_eq!(call(&b.app, Method::GET, "/api/v1/room/zendesk", None, &[], Vec::new()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(unread(&b.get("/api/v1/me/rooms", &alice).await.1), 1, "le message de Dan");
    // Alice met Dan en sourdine : ses messages disparaissent pour elle seule (et ne comptent plus), puis reviennent.
    let (s, mu) = b.post("/api/v1/me/rooms/mute", &alice, json!({ "plane": "zendesk", "author": dan, "on": true })).await;
    assert_eq!((s, mu["muted"].clone()), (StatusCode::OK, json!([dan])), "{mu}");
    let (_, r) = b.get("/api/v1/me/rooms/messages?plane=zendesk", &alice).await;
    assert_eq!((r["messages"].as_array().unwrap().len(), r["hidden"].as_u64()), (1, Some(1)), "{r}");
    assert!(r["members"].as_array().unwrap().iter().any(|m| m["hex"] == dan.as_str() && m["muted"] == true), "{r}");
    assert_eq!(unread(&b.get("/api/v1/me/rooms", &alice).await.1), 0);
    let (_, r) = b.get("/api/v1/me/rooms/messages?plane=zendesk", &bob).await;
    assert_eq!(r["messages"].as_array().unwrap().len(), 2, "la sourdine d'Alice ne touche pas Bob : {r}");
    let last = r["last"].as_i64().unwrap();
    let (_, r) = b.get(&format!("/api/v1/me/rooms/messages?plane=zendesk&after={last}"), &bob).await;
    assert!(r["messages"].as_array().unwrap().is_empty(), "rien de neuf après le repère : {r}");
    b.post("/api/v1/me/rooms/mute", &alice, json!({ "plane": "zendesk", "author": dan, "on": false })).await;
    assert_eq!(b.get("/api/v1/me/rooms/messages?plane=zendesk", &alice).await.1["messages"].as_array().unwrap().len(), 2);
    assert_eq!(b.post("/api/v1/me/rooms/mute", &alice, json!({ "plane": "zendesk", "author": hex(&ALICE), "on": true })).await.0, StatusCode::BAD_REQUEST, "pas soi-même");
    assert_eq!(b.get("/api/v1/me/rooms/messages?plane=zencarol", &bob).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/me/rooms/send", &bob, json!({ "plane": "zendesk", "text": "   " })).await.0, StatusCode::BAD_REQUEST);
    // Un salon lointain : seulement celui d'un portefeuille du membre, jamais une adresse quelconque.
    assert_eq!(b.get("/api/v1/me/rooms/messages?plane=zendesk&origin=http://127.0.0.1:9", &alice).await.0, StatusCode::FORBIDDEN);
    // Vu d'un autre Astroport : la station d'Alice tient « zendesk » de la station servie ici (sa liste chiffrée de
    // portefeuilles le dit) ; elle lit et écrit pour elle, en signant avec sa clé.
    let far = serve_local(b.app.clone()).await;
    let list = json!([{ "origin": far, "host": far.trim_start_matches("http://"), "plane": "zendesk", "name": "Desk", "symbol": "Ẑ" }]).to_string();
    let content = astro_crypto::nip44::encrypt_to_self(&ALICE, &hex(&ALICE), &list).unwrap();
    let ev = astro_nostr_proto::UnsignedEvent { created_at: now, kind: 30078, tags: vec![vec!["d".into(), astroportd::wallet_offer::D_TAG.into()]], content }.sign(&ALICE).unwrap();
    b.db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &ev).map(|_| ())).await.unwrap();
    // Sa station relève le salon lointain : les 2 messages des autres sont non lus, et elle est prévenue une fois.
    let before = woken(&hex(&ALICE));
    b.rooms.watch_once().await;
    let far_unread = |r: &Value| r["rooms"].as_array().unwrap().iter().find(|x| x["origin"] == far.as_str() && x["plane"] == "zendesk").unwrap()["unread"].as_i64().unwrap();
    let (_, rooms) = b.get("/api/v1/me/rooms", &alice).await;
    assert_eq!((far_unread(&rooms), woken(&hex(&ALICE)) - before), (2, 1), "Bob et Dan, pas les siens : {rooms}");
    b.rooms.watch_once().await;
    assert_eq!(woken(&hex(&ALICE)) - before, 1, "rien de neuf : pas de second réveil");
    let q = format!("/api/v1/me/rooms/messages?plane=zendesk&origin={far}");
    let (s, r) = b.get(&q, &alice).await;
    assert_eq!((s, r["messages"].as_array().map(Vec::len), r["origin"].as_str()), (StatusCode::OK, Some(2), Some(far.as_str())), "{r}");
    assert_eq!(far_unread(&b.get("/api/v1/me/rooms", &alice).await.1), 0, "lu");
    let (s, m) = b.post("/api/v1/me/rooms/send", &alice, json!({ "plane": "zendesk", "origin": far, "text": "Je passe par ma station" })).await;
    assert_eq!((s, m["author"].as_str()), (StatusCode::OK, Some(hex(&ALICE).as_str())), "{m}");
    assert_eq!(b.get(&q, &alice).await.1["messages"].as_array().unwrap().len(), 3);
    // La sourdine d'un salon lointain est rangée à part de celle du même salon vu d'ici.
    b.post("/api/v1/me/rooms/mute", &alice, json!({ "plane": "zendesk", "origin": far, "author": hex(&BOB), "on": true })).await;
    assert_eq!(b.get(&q, &alice).await.1["hidden"].as_u64(), Some(1));
    assert_eq!(b.get("/api/v1/me/rooms/messages?plane=zendesk", &alice).await.1["hidden"].as_u64(), Some(0));
    // Une UPlanet servie par plusieurs stations n'a qu'un salon : les stations sœurs s'échangent les messages de leurs membres,
    // chaque appel et chaque réponse signés par la clé de la coopérative, que seule une station de l'UPlanet sait dériver.
    let uname = "cd".repeat(32);
    let fp = astroportd::uplanet_mesh::short_fingerprint(&uname);
    let (coop_secret, coop_hex) = astroportd::coop_config::coop_keys(&uname).unwrap();
    let path = format!("/api/v1/room-sister/{fp}?after=0");
    let url = format!("http://station.test{path}");
    assert_eq!(call(&b.app, Method::GET, &path, None, &[], Vec::new()).await.0, StatusCode::UNAUTHORIZED);
    let member = astro_crypto::nip98::authorization_header(&ALICE, "GET", &url, None, now).unwrap();
    assert_eq!(call(&b.app, Method::GET, &path, Some(&member), &[], Vec::new()).await.0, StatusCode::FORBIDDEN, "un membre n'est pas une station sœur");
    let other = format!("/api/v1/room-sister/{}?after=0", "0".repeat(16));
    let auth = astro_crypto::nip98::authorization_header(&coop_secret, "GET", &format!("http://station.test{other}"), None, now).unwrap();
    assert_eq!(call(&b.app, Method::GET, &other, Some(&auth), &[], Vec::new()).await.0, StatusCode::NOT_FOUND, "UPlanet pas servie ici");
    let auth = astro_crypto::nip98::authorization_header(&coop_secret, "GET", &url, None, now).unwrap();
    let (s, _, raw) = call(&b.app, Method::GET, &path, Some(&auth), &[], Vec::new()).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&raw));
    let page: Value = serde_json::from_slice(&raw).unwrap();
    let body = page["body"].as_str().unwrap();
    let req = astro_crypto::nip98::Nip98Request { method: "GET", url: &url, body: Some(body.as_bytes()) };
    let proved = astro_crypto::nip98::verify_authorization(page["proof"].as_str().unwrap(), &req, now, &astro_crypto::nip98::MemoryReplayStore::new()).unwrap();
    assert_eq!(proved.pubkey, coop_hex, "la réponse est signée par la clé de la coopérative");
    let tampered = format!("{body} ");
    let req = astro_crypto::nip98::Nip98Request { method: "GET", url: &url, body: Some(tampered.as_bytes()) };
    assert!(astro_crypto::nip98::verify_authorization(page["proof"].as_str().unwrap(), &req, now, &astro_crypto::nip98::MemoryReplayStore::new()).is_err(), "page modifiée en route : refusée");
    let page: Value = serde_json::from_str(body).unwrap();
    assert_eq!(page["messages"].as_array().unwrap().len(), 3, "les messages des membres d'ici : {page}");
    // Une station sœur (autre base), qui annonce l'empreinte ; sa propre balise lui dit où joindre celle d'ici.
    let sdir = zdir.join("soeur");
    std::fs::create_dir_all(&sdir).unwrap();
    let sdb = Arc::new(Db::open(&sdir.join("uplanet.db"), 2).unwrap());
    sdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'alice@example.org', 1)", vec![V::Text(hex(&ALICE))]).await.unwrap();
    let tags = vec![vec!["d".into(), "economic-health".into()], vec!["station".into(), "12D3KooWTest".into()], vec![astroportd::uplanet_mesh::SERVES_TAG.into(), fp.clone()], vec!["url".into(), far.clone()]];
    let beacon = astro_nostr_proto::UnsignedEvent { created_at: now, kind: 30850, tags, content: String::new() }.sign(&[0x0F; 32]).unwrap();
    sdb.writer().transaction(move |tx| astro_db::events::insert_event(tx, &beacon).map(|_| ())).await.unwrap();
    assert_eq!(astroportd::uplanet_mesh::sister_hosts(&sdb, &fp, Some("https://soeur.test"), now).await, vec![far.clone()]);
    assert!(astroportd::uplanet_mesh::sister_hosts(&sdb, &fp, Some(&far), now).await.is_empty(), "pas soi-même");
    let mut lf = astroportd::fetch::FetchLimits::new(512 * 1024);
    lf.allow_private = true;
    let swallets = Arc::new(astroportd::wallet_offer::WalletOffers::new(sdb.clone(), Vec::new(), Arc::new(StaticKeySource::new().with(ALICE)), None));
    let sister = astroportd::plane_room::Rooms::new(sdb.clone(), Arc::new(StaticKeySource::new().with(ALICE)), swallets, Some("https://soeur.test".into())).with_fetch_limits(lf);
    let ev = astro_nostr_proto::UnsignedEvent { created_at: now, kind: 9, tags: vec![vec!["h".into(), "zendesk".into()]], content: "Bonjour de la station sœur".into() }.sign(&ALICE).unwrap();
    sister.post("zendesk", &ev).await.unwrap();
    sister.federate_once().await;
    let status = |db: Arc<Db>| async move {
        let raw: String = db.readers().read(|c| Ok(c.query_row("SELECT value FROM kv WHERE scope = 'room_sister_status'", [], |r| r.get(0))?)).await.unwrap();
        serde_json::from_str::<Value>(&raw).unwrap()
    };
    let st = status(sdb.clone()).await;
    assert_eq!((st["ok"].as_bool(), st["received"].as_u64(), st["sent"].as_u64()), (Some(true), Some(3), Some(1)), "{st}");
    let relayed: i64 = sdb.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM room_messages WHERE relayed = 1", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(relayed, 3, "les 3 messages d'ici sont chez la sœur");
    let (_, r) = b.get("/api/v1/me/rooms/messages?plane=zendesk", &bob).await;
    let got = r["messages"].as_array().unwrap().iter().find(|m| m["text"] == "Bonjour de la station sœur").cloned();
    assert!(got.as_ref().is_some_and(|m| m["author"] == hex(&ALICE).as_str() && m["name"].is_string()), "le message de la sœur est lu ici : {r}");
    // Rien de neuf au tour suivant ; et un message venu d'une sœur n'est jamais renvoyé (chacun relit chez chacun).
    sister.federate_once().await;
    let st = status(sdb.clone()).await;
    assert_eq!((st["received"].as_u64(), st["sent"].as_u64()), (Some(0), Some(0)), "{st}");
    // Un envoi signé par la clé de la coopérative, mais un événement falsifié : ignoré.
    let mut forged = astro_nostr_proto::UnsignedEvent { created_at: now, kind: 9, tags: vec![], content: "vrai".into() }.sign(&[0x0E; 32]).unwrap();
    forged.content = "faux".into();
    let body = json!({ "messages": [{ "event": forged, "name": "Ève" }] }).to_string();
    let post = format!("http://station.test/api/v1/room-sister/{fp}");
    let auth = astro_crypto::nip98::authorization_header(&coop_secret, "POST", &post, Some(body.as_bytes()), now).unwrap();
    let (s, _, raw) = call(&b.app, Method::POST, &format!("/api/v1/room-sister/{fp}"), Some(&auth), &[("content-type", "application/json")], body.into_bytes()).await;
    assert_eq!((s, serde_json::from_slice::<Value>(&raw).unwrap()["stored"].as_u64()), (StatusCode::OK, Some(0)));
    // Virer des Ẑ dans « zendesk » : la caisse de l'UPlanet paie, avec la clé du Capitaine LÀ-BAS ; pas de chaîne ici = 501.
    assert_eq!(b.post("/api/v1/station/uplanet/zendesk/credit/recipients", &bob, json!({})).await.0, StatusCode::NOT_IMPLEMENTED);
    let credit_calls: Arc<std::sync::Mutex<Vec<(String, Value)>>> = Arc::default();
    let credit_log = credit_calls.clone();
    zg.attach_credit(Arc::new(move |_ip, op, body| {
        credit_log.lock().unwrap().push((op.to_owned(), body["_who"].clone()));
        Box::pin(async move { Ok(json!({ "op": op })) })
    }));
    assert_eq!(b.post("/api/v1/station/uplanet/zendesk/credit/send", &bob, json!({ "to": zdan, "amount_zen": 5, "credit_id": "virement-dan-1", "confirm": true })).await.1["op"], "send");
    assert_eq!(credit_calls.lock().unwrap()[0].1, json!({ "hex": zbob, "email": "bob@example.org", "captain": true }), "la clé du Capitaine dans « zendesk »");
    assert_eq!(b.post("/api/v1/station/uplanet/zendesk/credit/member_send", &bob, json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.post("/api/v1/station/uplanet/zencarol/credit/preview", &bob, json!({})).await.0, StatusCode::FORBIDDEN);
    assert_ne!(b.post("/api/v1/station/uplanet/zendesk/credit/preview", &alice, json!({})).await.0, StatusCode::OK);
    // Rien de tout cela pour qui ne tient pas la barre là-bas.
    assert_eq!(b.get("/api/v1/station/uplanet/zencarol/coop", &bob).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/station/uplanet/zencarol/coop", &bob, json!({ "values": { "OCSLUG": "x" } })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/station/uplanet/zencarol/charter/accept", &bob, json!({ "sha256": sha })).await.0, StatusCode::FORBIDDEN);
    assert_ne!(b.post("/api/v1/station/uplanet/zendesk/coop", &alice, json!({ "values": { "OCSLUG": "x" } })).await.0, StatusCode::OK);
    // Pas la barre là-bas, pas Capitaine, ou UPlanet inconnue : rien.
    assert_eq!(b.get("/api/v1/station/uplanet/zencarol", &bob).await.0, StatusCode::FORBIDDEN);
    assert_ne!(b.get("/api/v1/station/uplanet/zendesk", &alice).await.0, StatusCode::OK);
    assert_eq!(b.get("/api/v1/station/uplanet/inconnue", &bob).await.0, StatusCode::NOT_FOUND);

    // Mes Ẑen d'Alice : son compte de « zendesk » (sur cette station, paie son hébergement), pas celui d'une UPlanet où elle n'est pas.
    let (s, w) = b.get("/api/v1/me/wallets", &alice).await;
    assert_eq!(s, StatusCode::OK, "{w}");
    // (Les autres tests de ce fichier ouvrent leurs propres guichets dans le même processus : on ne regarde que les nôtres.)
    let here: Vec<&Value> = w["wallets"].as_array().unwrap().iter().filter(|x| x["here"] == true && (x["plane"] == "zendesk" || x["plane"] == "zencarol")).collect();
    assert_eq!(here.len(), 1, "{w}");
    assert_eq!((here[0]["plane"].as_str(), here[0]["hex"].as_str(), here[0]["pays_hosting"].as_bool()), (Some("zendesk"), Some(zalice.as_str()), Some(true)), "{w}");
    let _ = std::fs::remove_dir_all(&zdir);
}

/// Niveaux et ventilation d'une UPlanet voisine, depuis ORIGIN : la demande part au guichet de ce plan, **au nom du Capitaine de
/// là-bas** (sa clé, pas celle d'ORIGIN) ; un membre, un autre Capitaine ou un plan inconnu n'y entrent pas, et la ventilation
/// d'un membre ne se règle jamais dans un autre plan.
#[tokio::test(flavor = "multi_thread")]
async fn levels_and_ventilation_of_a_neighbour_uplanet_go_through_its_desk_for_its_captain_only() {
    let zdir = std::env::temp_dir().join(format!("astroportd-ui-vent-zen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&zdir);
    std::fs::create_dir_all(&zdir).unwrap();
    let zdb = Arc::new(Db::open(&zdir.join("uplanet.db"), 2).unwrap());
    let zbob = "b5".repeat(32);
    zdb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'bob@example.org', 1)", vec![V::Text(zbob.clone())]).await.unwrap();
    let zreg = Arc::new(astroportd::register::Registrar::new(zdb.clone(), zdir.join("nostr"), "cd".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    let zg = Arc::new(astroportd::hosting_payer::Guichet::new(zreg, zdb.clone()));
    astroportd::hosting_payer::open_guichet("zenvent", zg.clone());
    // Une autre UPlanet de la station, tenue par quelqu'un d'autre.
    let odir = zdir.join("autre");
    std::fs::create_dir_all(&odir).unwrap();
    let odb = Arc::new(Db::open(&odir.join("uplanet.db"), 2).unwrap());
    odb.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'carol@example.org', 1)", vec![V::Text("c5".repeat(32))]).await.unwrap();
    let oreg = Arc::new(astroportd::register::Registrar::new(odb.clone(), odir.join("nostr"), "ce".repeat(32), Arc::new(|hex| derive_dav_token(SECRET, hex)), astroportd::register::Limits::default()));
    let og = Arc::new(astroportd::hosting_payer::Guichet::new(oreg, odb.clone()));
    astroportd::hosting_payer::open_guichet("zenventcarol", og.clone());
    // Ce que chaque plan sert : il note qui lui parle et ce qu'on lui demande.
    let seen: Arc<std::sync::Mutex<Vec<(String, String)>>> = Arc::default();
    for (g, name) in [(&zg, "zenvent"), (&og, "zenventcarol")] {
        let log = seen.clone();
        g.attach_ventilation(Arc::new(move |op, hex, _| {
            log.lock().unwrap().push((op.to_owned(), hex));
            Box::pin(async move { Ok(json!({ "plane": name })) })
        }));
    }
    let b = bench_planes("vent", None, |_| {}, None, vec![]).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));

    // Le Capitaine d'ORIGIN qui tient la barre de « zenvent » (même email là-bas) y règle les niveaux, sous la clé de là-bas.
    let (s, v) = b.get("/api/v1/station/hosting/levels?plane=zenvent", &bob).await;
    assert_eq!((s, v["plane"].as_str()), (StatusCode::OK, Some("zenvent")), "{v}");
    let (s, v) = b.post("/api/v1/station/hosting/levels", &bob, json!({ "plane": "zenvent", "armateur_zen_cents": 600, "legs": [] })).await;
    assert_eq!((s, v["plane"].as_str()), (StatusCode::OK, Some("zenvent")), "{v}");
    assert_eq!(b.get("/api/v1/station/hosting/ventilation?plane=zenvent", &bob).await.0, StatusCode::OK);
    assert_eq!(b.post("/api/v1/station/hosting/ventilation/trigger", &bob, json!({ "plane": "zenvent", "zen_cents": 0, "nonce": "n1", "confirm": true })).await.0, StatusCode::OK);
    let calls = seen.lock().unwrap().clone();
    assert_eq!(calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["levels_get", "levels_set", "hosting_get", "hosting_trigger"]);
    assert!(calls.iter().all(|c| c.1 == zbob), "sous la clé du Capitaine de « zenvent », pas celle d'ORIGIN : {calls:?}");
    // Un autre Capitaine, un membre, un plan inconnu : refusés, et le plan n'est pas appelé.
    let before = seen.lock().unwrap().len();
    assert_eq!(b.get("/api/v1/station/hosting/levels?plane=zenventcarol", &bob).await.0, StatusCode::FORBIDDEN, "la barre de « zenventcarol » est à Carol");
    assert_eq!(b.get("/api/v1/station/hosting/levels?plane=zenvent", &alice).await.0, StatusCode::FORBIDDEN, "un membre n'y entre pas");
    assert_eq!(b.get("/api/v1/station/hosting/levels?plane=inconnue", &bob).await.0, StatusCode::NOT_FOUND);
    // La règle d'un membre se règle dans son propre plan : jamais par le guichet d'un autre.
    let (s, v) = b.post("/api/v1/me/ventilation", &alice, json!({ "plane": "zenvent", "legs": [] })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(seen.lock().unwrap().len(), before, "aucun de ces refus n'a atteint un plan");
    let _ = std::fs::remove_dir_all(&zdir);
}

/// Accueil en direct (`docs/design/ACCUEIL.md`) : un visiteur sans compte, un membre volontaire, de bout en bout par HTTP.
#[tokio::test(flavor = "multi_thread")]
async fn a_visitor_without_account_gets_a_hand_from_a_volunteer() {
    let b = bench("hello", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let public = |uri: &str, body: Option<Value>, auth: Option<String>| {
        let app = b.app.clone();
        let uri = uri.to_owned();
        async move {
            let (m, bytes) = match body { Some(v) => (Method::POST, v.to_string().into_bytes()), None => (Method::GET, Vec::new()) };
            let (s, _, out) = call(&app, m, &uri, auth.as_deref(), &[("content-type", "application/json")], bytes).await;
            (s, serde_json::from_slice::<Value>(&out).unwrap_or(Value::Null))
        }
    };
    // Personne n'accueille : pas de porte (la bulle ne s'affiche pas, la demande est refusée).
    assert_eq!(public("/api/v1/hello/status", None, None).await.1["open"], false);
    assert_eq!(public("/api/v1/hello/knock", Some(json!({ "topic": "PASS ?", "page": "/register" })), None).await.0, StatusCode::SERVICE_UNAVAILABLE);

    // Alice se rend disponible et garde l'application ouverte.
    assert_eq!(b.get("/api/v1/hello", "Basic nope").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(b.post("/api/v1/hello/available", &alice, json!({ "on": true })).await.1["available"], true);
    let _open = b.bus.listen(&hex(&ALICE));
    assert_eq!(public("/api/v1/hello/status", None, None).await.1["helpers"], 1);

    let (s, k) = public("/api/v1/hello/knock", Some(json!({ "topic": "C'est quoi le PASS ?", "text": "Bonjour", "page": "/register", "lang": "fr" })), None).await;
    assert_eq!(s, StatusCode::OK, "{k}");
    let (room, token) = (k["room"].as_str().unwrap().to_owned(), k["token"].as_str().unwrap().to_owned());
    let visitor = format!("Bearer {room}.{token}");

    // Hostile : sans jeton, avec un autre jeton, ou un membre qui n'accueille pas.
    assert_eq!(public("/api/v1/hello/say", Some(json!({ "text": "x" })), None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(public("/api/v1/hello/say", Some(json!({ "text": "x" })), Some(format!("Bearer {room}.{}", "0".repeat(64)))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.post("/api/v1/hello/take", &bob, json!({ "room": room })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/hello/reply", &alice, json!({ "room": room, "text": "pas encore prise" })).await.0, StatusCode::NOT_FOUND);

    let o = b.get("/api/v1/hello", &alice).await.1;
    assert_eq!((o["waiting"][0]["room"].as_str(), o["waiting"][0]["msgs"][0]["text"].as_str()), (Some(room.as_str()), Some("Bonjour")));
    assert_eq!(b.post("/api/v1/hello/take", &alice, json!({ "room": room })).await.0, StatusCode::OK);
    assert_eq!(b.post("/api/v1/hello/reply", &alice, json!({ "room": room, "text": "Le PASS est votre code de connexion." })).await.0, StatusCode::OK);
    assert_eq!(public("/api/v1/hello/say", Some(json!({ "text": "Merci !" })), Some(visitor.clone())).await.0, StatusCode::OK);

    // Le flux du visiteur : jeton en en-tête, réponse privée, l'état « joined » puis les messages.
    let req = Request::builder().uri("/api/v1/hello/events").header(header::HOST, "station.test").header(header::AUTHORIZATION, &visitor).body(Body::empty()).unwrap();
    let resp = b.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/event-stream"));
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    let mut body = resp.into_body();
    let mut seen = String::new();
    while !seen.contains("Merci") {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame()).await.unwrap().unwrap().unwrap();
        seen.push_str(&String::from_utf8_lossy(frame.data_ref().unwrap()));
    }
    assert!(seen.contains("\"state\":\"joined\"") && seen.contains("Le PASS est votre code de connexion."), "{seen}");

    // Le visiteur s'en va : plus rien ne passe avec ce jeton.
    assert_eq!(public("/api/v1/hello/leave", Some(json!({})), Some(visitor.clone())).await.0, StatusCode::OK);
    assert_eq!(public("/api/v1/hello/say", Some(json!({ "text": "encore" })), Some(visitor)).await.0, StatusCode::NOT_FOUND);
    assert!(b.get("/api/v1/hello", &alice).await.1["mine"].as_array().unwrap().is_empty());
}

/// Accueil en direct, barreaux ② et la boucle (`docs/design/ACCUEIL.md`) par HTTP : les routes du visiteur se lisent depuis un
/// autre site (CORS sans cookie), mais une demande venue d'ailleurs ne va qu'à l'auteur du site ; le guidage attend l'accord du
/// visiteur et ne transporte jamais une valeur ; « Garder le contact » rend le compte et l'accompagnant amis réciproques.
#[tokio::test]
async fn guiding_a_visitor_and_keeping_in_touch_over_http() {
    let b = bench("hello-guide", None).await;
    let (alice, bob) = (basic("alice@example.org", &ALICE), basic("bob@example.org", &BOB));
    let send = |uri: &str, body: Value, auth: Option<String>, origin: Option<&str>| {
        let (app, uri, origin) = (b.app.clone(), uri.to_owned(), origin.map(str::to_owned));
        async move {
            let mut h = vec![("content-type", "application/json")];
            if let Some(o) = origin.as_deref() {
                h.push(("origin", o));
            }
            let (s, hd, out) = call(&app, Method::POST, &uri, auth.as_deref(), &h, body.to_string().into_bytes()).await;
            (s, hd, serde_json::from_slice::<Value>(&out).unwrap_or(Value::Null))
        }
    };
    assert_eq!(b.post("/api/v1/hello/available", &alice, json!({ "on": true })).await.0, StatusCode::OK);
    let _open = b.bus.listen(&hex(&ALICE));

    // Pré-vérification CORS des routes du visiteur ; une demande venue d'un autre site, sans `for`, est refusée.
    let (s, h, _) = call(&b.app, Method::OPTIONS, "/api/v1/hello/knock", None, &[("origin", "https://ailleurs.example"), ("access-control-request-method", "POST")], Vec::new()).await;
    assert_eq!((s, h[header::ACCESS_CONTROL_ALLOW_ORIGIN].to_str().unwrap()), (StatusCode::NO_CONTENT, "*"));
    let (s, h, _) = send("/api/v1/hello/knock", json!({ "topic": "Aide", "page": "/" }), None, Some("https://ailleurs.example")).await;
    assert_eq!((s, h[header::ACCESS_CONTROL_ALLOW_ORIGIN].to_str().unwrap()), (StatusCode::FORBIDDEN, "*"));
    // Le site d'Alice n'a pas de bulle : rien, même adressé à elle.
    let (s, _, _) = send("/api/v1/hello/knock", json!({ "topic": "Aide", "page": "/", "for": hex(&ALICE) }), None, Some("null")).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(send("/api/v1/hello/note", json!({ "for": hex(&ALICE), "text": "Bonjour" }), None, Some("null")).await.0, StatusCode::NOT_FOUND);

    let (s, _, k) = send("/api/v1/hello/knock", json!({ "topic": "PASS ?", "page": "/register" }), None, Some("http://station.test")).await;
    assert_eq!(s, StatusCode::OK, "{k}");
    let (room, token) = (k["room"].as_str().unwrap().to_owned(), k["token"].as_str().unwrap().to_owned());
    let visitor = Some(format!("Bearer {room}.{token}"));
    assert_eq!(b.post("/api/v1/hello/take", &alice, json!({ "room": room })).await.0, StatusCode::OK);

    // Guider : sans accord, ni état ni geste ; proposé puis accordé, l'état passe, sans la valeur tapée.
    let view = json!({ "path": "/register", "el": "#email", "filled": true, "valid": false, "value": "secret@exemple.org" });
    assert_eq!(send("/api/v1/hello/view", view.clone(), visitor.clone(), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/hello/point", &alice, json!({ "room": room, "el": "#go" })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(b.post("/api/v1/hello/guide", &bob, json!({ "room": room, "on": true })).await.0, StatusCode::NOT_FOUND, "pas son visiteur");
    assert_eq!(b.post("/api/v1/hello/guide", &alice, json!({ "room": room, "on": true })).await.1["guide"], "asked");
    assert_eq!(send("/api/v1/hello/consent", json!({ "on": true }), visitor.clone(), None).await.2["guide"], "on");
    let req = Request::builder().uri(format!("/api/v1/hello/watch?room={room}")).header(header::HOST, "station.test").header(header::AUTHORIZATION, &alice).body(Body::empty()).unwrap();
    let resp = b.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body();
    assert_eq!(send("/api/v1/hello/view", view, visitor.clone(), None).await.0, StatusCode::OK);
    let mut seen = String::new();
    while !seen.contains("event: view") {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame()).await.unwrap().unwrap().unwrap();
        seen.push_str(&String::from_utf8_lossy(frame.data_ref().unwrap()));
    }
    assert!(seen.contains("#email") && !seen.contains("secret@"), "jamais une valeur : {seen}");
    assert_eq!(b.post("/api/v1/hello/point", &alice, json!({ "room": room, "el": "#go" })).await.0, StatusCode::OK);
    let (s, _, ice) = send("/api/v1/hello/signal", json!({ "type": "offer", "media": "screen" }), visitor.clone(), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "offre sans description : {ice}");

    // « Garder le contact » : Bob (le compte que le visiteur vient de créer) devient l'ami réciproque d'Alice, une seule fois.
    assert_eq!(b.post("/api/v1/hello/befriend", &bob, json!({ "token": "0".repeat(64) })).await.0, StatusCode::NOT_FOUND);
    let (s, f) = b.post("/api/v1/hello/befriend", &bob, json!({ "token": token })).await;
    assert_eq!((s, f["friend"].as_str()), (StatusCode::OK, Some(hex(&ALICE).as_str())), "{f}");
    assert!(astroportd::friends::mutual(&b.db, &hex(&BOB), &hex(&ALICE)).await, "amis réciproques");
    // La conversation d'accueil d'Alice mène à la personne : son compte est connu, sa fiche est dans le carnet de chacun.
    let (_, o) = b.get("/api/v1/hello", &alice).await;
    assert_eq!(o["mine"][0]["friend"].as_str(), Some(hex(&BOB).as_str()), "{o}");
    let (_, book) = b.get("/api/v1/book", &alice).await;
    assert!(book["contacts"].as_array().unwrap().iter().any(|c| c["pubkey"] == hex(&BOB)), "fiche de Bob chez Alice : {book}");
    let (_, book) = b.get("/api/v1/book", &bob).await;
    assert!(book["contacts"].as_array().unwrap().iter().any(|c| c["pubkey"] == hex(&ALICE)), "fiche d'Alice chez Bob : {book}");
    // 📇 d'une conversation : la fiche existante, jamais une seconde.
    let (s, card) = b.post("/api/v1/book/for-key", &alice, json!({ "hex": hex(&BOB) })).await;
    assert_eq!((s, card["created"].as_bool()), (StatusCode::OK, Some(false)), "{card}");
    assert_eq!(b.post("/api/v1/book/for-key", &alice, json!({ "hex": hex(&ALICE) })).await.0, StatusCode::BAD_REQUEST, "pas soi-même");
    assert_eq!(send("/api/v1/hello/leave", json!({}), visitor, None).await.0, StatusCode::OK);
}
