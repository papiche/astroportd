//! `/ipfs/<cid>/<chemin>` transparent : ce que la station ne sert pas elle-même passe à la passerelle de Kubo (ici un faux
//! Kubo HTTP réel en boucle locale), en lecture seule, sous une politique qui isole la page de l'application de la station.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use astro_dav::kubo_gateway::KuboGateway;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use common::*;

const DIR: &str = "QmehH34ZMdG7ujZdsT8Tcqzua6HWAN4ttDKMgweefJvRH1";

/// Faux Kubo : rend ce qu'on lui a demandé (chemin, requête, en-têtes reçus) et des en-têtes qu'il ne faut pas relayer.
async fn fake_kubo(seen: Arc<Mutex<Vec<String>>>) -> String {
    let app = axum::Router::new().fallback(move |req: Request| {
        let seen = seen.clone();
        async move {
            let (path, query) = (req.uri().path().to_owned(), req.uri().query().unwrap_or("").to_owned());
            seen.lock().unwrap().push(format!("{} {path}?{query} cookie={} range={}", req.method(), req.headers().contains_key(header::COOKIE), req.headers().get(header::RANGE).map_or("", |v| v.to_str().unwrap())));
            if path == format!("/ipfs/{DIR}") {
                return axum::response::Response::builder().status(301).header(header::LOCATION, format!("/ipfs/{DIR}/")).body(Body::empty()).unwrap();
            }
            if path.ends_with("/evil") {
                return axum::response::Response::builder().status(302).header(header::LOCATION, "https://ailleurs.example/").body(Body::empty()).unwrap();
            }
            axum::response::Response::builder()
                .header(header::CONTENT_TYPE, "text/html")
                .header(header::SET_COOKIE, "piege=1")
                .header(header::CONTENT_SECURITY_POLICY, "default-src *")
                .header("x-ipfs-path", path.clone())
                .body(Body::from(format!("<h1>{path}</h1>")))
                .unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    at
}

async fn text(r: axum::http::Response<Body>) -> String {
    String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).into_owned()
}

#[tokio::test]
async fn a_folder_published_on_ipfs_is_served_through_kubo_in_an_opaque_origin() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let at = fake_kubo(seen.clone()).await;
    let b = bench_with("kubo-gw", |c| c.kubo_gateway = Some(Arc::new(KuboGateway::new(&at)))).await;

    let r = call(&b.app, "GET", &format!("/ipfs/{DIR}/js/app.js?format=car&filename=a.js"), None, &[("cookie", "session=1"), ("range", "bytes=0-9")], Body::empty()).await;
    assert_eq!(r.status(), StatusCode::OK);
    let h = r.headers().clone();
    let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(csp.starts_with("sandbox") && !csp.contains("allow-same-origin"), "origine opaque : {csp}");
    assert!(!h.contains_key(header::SET_COOKIE), "aucun cookie de Kubo ne passe");
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(h["x-ipfs-path"], format!("/ipfs/{DIR}/js/app.js"));
    assert_eq!(text(r).await, format!("<h1>/ipfs/{DIR}/js/app.js</h1>"));
    assert_eq!(seen.lock().unwrap().last().unwrap(), &format!("GET /ipfs/{DIR}/js/app.js?filename=a.js cookie=false range=bytes=0-9"), "ni cookie, ni format=car ; la reprise passe");

    // Dossier sans barre finale : la redirection de Kubo reste dans /ipfs/ ; une redirection ailleurs n'est pas reprise.
    let r = call(&b.app, "GET", &format!("/ipfs/{DIR}"), None, &[], Body::empty()).await;
    assert_eq!((r.status(), r.headers()[header::LOCATION].to_str().unwrap()), (StatusCode::MOVED_PERMANENTLY, format!("/ipfs/{DIR}/").as_str()));
    let r = call(&b.app, "GET", &format!("/ipfs/{DIR}/"), None, &[], Body::empty()).await;
    assert_eq!(r.status(), StatusCode::OK);
    let r = call(&b.app, "GET", &format!("/ipfs/{DIR}/evil"), None, &[], Body::empty()).await;
    assert!(!r.headers().contains_key(header::LOCATION), "pas de rebond vers un autre site");

    // HEAD relayé en HEAD ; écriture, CID invalide : jamais relayés.
    assert_eq!(call(&b.app, "HEAD", &format!("/ipfs/{DIR}/index.html"), None, &[], Body::empty()).await.status(), StatusCode::OK);
    assert!(seen.lock().unwrap().last().unwrap().starts_with("HEAD "));
    let before = seen.lock().unwrap().len();
    for (m, p) in [("POST", format!("/ipfs/{DIR}/x")), ("PUT", format!("/ipfs/{DIR}/x")), ("GET", "/ipfs/pas-un-cid/x".to_owned()), ("GET", "/ipfs/k51qzi5uqu5dlvj2baxnqndepeb86cbk3ng7n3i46uzyxzyqj2xjonzllnv0v8/x".to_owned())] {
        assert_ne!(call(&b.app, m, &p, None, &[], Body::empty()).await.status(), StatusCode::OK, "{m} {p}");
    }
    assert_eq!(seen.lock().unwrap().len(), before, "rien de tout cela n'atteint Kubo");
}

#[tokio::test]
async fn without_kubo_ipfs_folders_stay_unknown_and_an_absent_kubo_is_a_bad_gateway() {
    let b = bench("kubo-none").await;
    assert_eq!(call(&b.app, "GET", &format!("/ipfs/{DIR}/index.html"), None, &[], Body::empty()).await.status(), StatusCode::NOT_FOUND);
    // Kubo déclaré mais arrêté : 502, la station reste debout.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let b = bench_with("kubo-dead", |c| c.kubo_gateway = Some(Arc::new(KuboGateway::new(&dead)))).await;
    assert_eq!(call(&b.app, "GET", &format!("/ipfs/{DIR}/index.html"), None, &[], Body::empty()).await.status(), StatusCode::BAD_GATEWAY);
}

/// Avec un vrai Kubo : `ASTRO_KUBO_GATEWAY=http://127.0.0.1:8080 ASTRO_IPFS_DIR=<CID d'un dossier> cargo test -p astro-dav --test kubo_gateway -- --ignored`.
#[tokio::test]
#[ignore = "demande un Kubo réel"]
async fn a_real_kubo_serves_a_published_folder() {
    let (Ok(at), Ok(dir)) = (std::env::var("ASTRO_KUBO_GATEWAY"), std::env::var("ASTRO_IPFS_DIR")) else { return };
    let b = bench_with("kubo-real", |c| c.kubo_gateway = Some(Arc::new(KuboGateway::new(&at)))).await;
    let r = call(&b.app, "GET", &format!("/ipfs/{dir}"), None, &[], Body::empty()).await;
    println!("/ipfs/<dir> → {} {:?}", r.status(), r.headers().get(header::LOCATION));
    let r = call(&b.app, "GET", &format!("/ipfs/{dir}/index.html"), None, &[], Body::empty()).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert!(r.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert!(text(r).await.contains("<html"));
    let r = call(&b.app, "GET", &format!("/ipfs/{dir}/js/app.js"), None, &[("range", "bytes=0-99")], Body::empty()).await;
    assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(text(r).await.len(), 100);
}
