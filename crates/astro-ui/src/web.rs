//! Application web embarquée (`rust-embed`) : HTML5 sémantique, CSS moderne, JavaScript sans framework.
//!
//! - `/` est négocié : un navigateur (`Accept: text/html`) reçoit l'application ; `application/nostr+json` (NIP-11)
//!   et `Upgrade: websocket` continuent d'aller au relais, comme avant ;
//! - `/ui/…` sert les fichiers statiques (ETag, revalidation, `nosniff`, CSP stricte).

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use axum::Router;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "web/"]
struct Assets;

/// Politique de sécurité du contenu : tout vient de la station, rien d'inline ni d'externe.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; media-src 'self' blob:; \
                   connect-src 'self'; font-src 'self'; manifest-src 'self'; worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn mime_of(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("LICENSE") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Taille cumulée des fichiers embarqués, en octets (budget : 60 Ko bruts, 20 Ko transférés compressés ; 52 Ko, puis 48 Ko et 15 Ko avant la refonte visuelle du 2026-10-31 : trois styles et leurs icônes).
pub fn embedded_bytes() -> usize {
    shell_files().map(|(_, f)| f.data.len()).sum()
}

/// Fichiers chargés à la demande : la page d'inscription (`register.*`, pour les seuls nouveaux venus), la bulle d'accueil
/// des visiteurs (`hello.*`, sur les pages qui l'incluent) et les écrans
/// lourds (`m-*.js` / `m-*.css`, tri des visages, réplication) n'entrent pas dans le budget de la coque ; ils ont le leur.
fn is_lazy(path: &str) -> bool {
    path.starts_with("look.") || path.starts_with("hello") || path == "call-core.js" || path.starts_with("c-") || path.starts_with("register.") || path.starts_with("restore.") || path.starts_with("pass.") || path.starts_with("stations.") || path.starts_with("invite.") || path.starts_with("claim.") || path.starts_with("wallet.") || path.starts_with("scan") || path.starts_with("jsqr.") || path.starts_with("m-")
}

/// Fichiers de la coque de l'application (tout sauf les fichiers chargés à la demande).
fn shell_files() -> impl Iterator<Item = (String, rust_embed::EmbeddedFile)> {
    Assets::iter().filter(|p| !is_lazy(p)).filter_map(|p| Assets::get(&p).map(|f| (p.into_owned(), f)))
}

/// Écrans chargés à la demande (`m-*`).
fn module_files() -> impl Iterator<Item = (String, rust_embed::EmbeddedFile)> {
    Assets::iter().filter(|p| p.starts_with("m-")).filter_map(|p| Assets::get(&p).map(|f| (p.into_owned(), f)))
}

/// Taille cumulée des écrans chargés à la demande (octets bruts, Gzip) : chacun ne se télécharge qu'à sa première visite.
/// Un visiteur ne charge qu'**une** langue : on compte toutes les parts de la plus lourde (`m-lang-<lg>.js`, phrases communes,
/// et `m-lang-<lg>-<écran>.js`, chargées avec chaque écran), pas la somme des langues.
pub fn module_bytes() -> (usize, usize) {
    let (mut raw, mut gz) = (0, 0);
    let mut langs: std::collections::HashMap<String, (usize, usize)> = std::collections::HashMap::new();
    for (p, f) in module_files() {
        let (r, g) = (f.data.len(), compressed(&p, Encoding::Gzip, &f.data).len());
        match p.strip_prefix("m-lang-") {
            Some(rest) => {
                let e = langs.entry(rest.chars().take(2).collect()).or_default();
                *e = (e.0 + r, e.1 + g);
            }
            None => (raw, gz) = (raw + r, gz + g),
        }
    }
    let lang = langs.values().fold((0, 0), |m, l| (m.0.max(l.0), m.1.max(l.1)));
    (raw + lang.0, gz + lang.1)
}

/// Taille du chat (`c-*` : écran, pièces jointes, choix du destinataire, styles), avec le plus lourd de ses dictionnaires
/// (`c-lang-<lg>.js`) : octets bruts, Gzip. Il a son budget, hors de celui des écrans, pour grandir sans les gêner.
pub fn chat_bytes() -> (usize, usize) {
    let (mut raw, mut gz, mut lang) = (0, 0, (0, 0));
    for p in Assets::iter().filter(|p| p.starts_with("c-")) {
        let Some(f) = Assets::get(&p) else { continue };
        let (r, g) = (f.data.len(), compressed(&p, Encoding::Gzip, &f.data).len());
        if p.starts_with("c-lang-") {
            lang = (lang.0.max(r), lang.1.max(g));
        } else {
            (raw, gz) = (raw + r, gz + g);
        }
    }
    (raw + lang.0, gz + lang.1)
}

/// Compression négociée par `Accept-Encoding` : Brotli de préférence, puis Gzip, sinon octets bruts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Encoding {
    Brotli,
    Gzip,
}

impl Encoding {
    fn token(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Gzip => "gzip",
        }
    }
}

/// Meilleur encodage accepté (`q=0` refuse ; Brotli l'emporte à qualité égale).
fn negotiate_encoding(accept: Option<&HeaderValue>) -> Option<Encoding> {
    let accept = accept?.to_str().ok()?.to_ascii_lowercase();
    let (mut br, mut gz, mut star) = (None, None, None);
    for part in accept.split(',') {
        let mut it = part.split(';');
        let name = it.next().unwrap_or("").trim();
        let q = it.find_map(|p| p.trim().strip_prefix("q=").and_then(|v| v.trim().parse::<f32>().ok())).unwrap_or(1.0);
        match name {
            "br" => br = Some(q),
            "gzip" | "x-gzip" => gz = Some(q),
            "*" => star = Some(q),
            _ => {}
        }
    }
    let (br, gz) = (br.or(star).unwrap_or(0.0), gz.or(star).unwrap_or(0.0));
    if br > 0.0 && br >= gz {
        Some(Encoding::Brotli)
    } else if gz > 0.0 {
        Some(Encoding::Gzip)
    } else {
        None
    }
}

fn compress(enc: Encoding, data: &[u8]) -> Vec<u8> {
    match enc {
        Encoding::Brotli => {
            let mut out = Vec::new();
            {
                let mut w = brotli::CompressorWriter::new(&mut out, 4096, 11, 22);
                let _ = w.write_all(data);
            }
            out
        }
        Encoding::Gzip => {
            let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            let _ = w.write_all(data);
            w.finish().unwrap_or_default()
        }
    }
}

/// Les fichiers sont immuables (embarqués dans le binaire) : chacun n'est compressé qu'**une fois par encodage**, à la
/// première requête, puis servi depuis la mémoire. Aucun coût par requête, aucun fichier sur disque.
fn compressed(path: &str, enc: Encoding, data: &[u8]) -> Vec<u8> {
    type Cache = Mutex<HashMap<(String, Encoding), Vec<u8>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&(path.to_owned(), enc)) {
        return hit.clone();
    }
    let out = compress(enc, data);
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert((path.to_owned(), enc), out.clone());
    out
}

/// Octets réellement transférés pour toute l'application vers un client qui accepte `enc`.
pub fn transfer_bytes(enc: Option<&str>) -> usize {
    let accept = enc.and_then(|e| HeaderValue::from_str(e).ok());
    let chosen = negotiate_encoding(accept.as_ref());
    shell_files()
        .map(|(p, f)| { let d = served_bytes(&p, &f); chosen.map_or(d.len(), |e| compressed(&p, e, &d).len()) })
        .sum()
}

/// Nom du cache dans `sw.js`, remplacé au service par [`app_fingerprint`].
const SW_CACHE_PLACEHOLDER: &str = "'astroport-v1'";

/// Empreinte de l'application embarquée : un condensé de tous ses fichiers (hors `sw.js`). Elle change dès qu'un seul
/// fichier change, même sans nouveau numéro de version. Injectée dans `sw.js`, elle en fait un **autre** fichier pour le
/// navigateur : le nouveau worker s'installe et vide l'ancien cache d'un coup, au lieu de laisser une coque récente
/// côtoyer des écrans (`m-*.js`) d'une version précédente.
pub fn app_fingerprint() -> &'static str {
    static FP: OnceLock<String> = OnceLock::new();
    FP.get_or_init(|| {
        use sha2::Digest;
        let mut paths: Vec<String> = Assets::iter().filter(|p| p != "sw.js").map(|p| p.into_owned()).collect();
        paths.sort();
        let mut h = sha2::Sha256::new();
        for p in paths {
            if let Some(f) = Assets::get(&p) {
                h.update(p.as_bytes());
                h.update(f.metadata.sha256_hash());
            }
        }
        h.finalize().iter().take(6).map(|b| format!("{b:02x}")).collect()
    })
}

/// Contenu servi d'un fichier : tel qu'embarqué, sauf `sw.js` qui reçoit l'empreinte de l'application.
fn served_bytes(path: &str, file: &rust_embed::EmbeddedFile) -> Vec<u8> {
    if path == "sw.js" {
        let text = String::from_utf8_lossy(&file.data).replacen(SW_CACHE_PLACEHOLDER, &format!("'astroport-{}'", app_fingerprint()), 1);
        return text.into_bytes();
    }
    file.data.to_vec()
}

fn asset(path: &str, headers_in: &HeaderMap) -> Response {
    let Some(file) = Assets::get(path) else { return (StatusCode::NOT_FOUND, "introuvable").into_response() };
    let if_none_match = headers_in.get(header::IF_NONE_MATCH);
    let encoding = negotiate_encoding(headers_in.get(header::ACCEPT_ENCODING));
    let base = if path == "sw.js" { app_fingerprint().to_owned() } else { file.metadata.sha256_hash().iter().take(8).map(|b| format!("{b:02x}")).collect::<String>() };
    let etag = match encoding {
        Some(e) => format!("\"{base}-{}\"", e.token()),
        None => format!("\"{base}\""),
    };
    let mut headers = HeaderMap::new();
    let put = |h: &mut HeaderMap, name, value: &str| {
        if let Ok(v) = HeaderValue::from_str(value) {
            h.insert(name, v);
        }
    };
    put(&mut headers, header::ETAG, &etag);
    put(&mut headers, header::CACHE_CONTROL, "no-cache");
    put(&mut headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    put(&mut headers, header::REFERRER_POLICY, "no-referrer");
    put(&mut headers, header::CONTENT_SECURITY_POLICY, CSP);
    // Les modules de la bulle d'accueil sont importés depuis les sites des membres (`import()` : requête CORS) ; publics, sans cookie.
    if matches!(path, "hello-live.js" | "hello-lang.js" | "call-core.js") {
        put(&mut headers, header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    }
    // Le service worker pilote tout le site (scope `/`) bien qu'il vive sous `/ui/` ; la page `/` varie selon `Accept`.
    if path == "sw.js" {
        headers.insert(header::HeaderName::from_static("service-worker-allowed"), HeaderValue::from_static("/"));
    }
    put(&mut headers, header::VARY, if path == "index.html" { "Accept, Accept-Encoding" } else { "Accept-Encoding" });
    if let Some(e) = encoding {
        put(&mut headers, header::CONTENT_ENCODING, e.token());
    }
    if if_none_match.and_then(|v| v.to_str().ok()) == Some(etag.as_str()) {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    put(&mut headers, header::CONTENT_TYPE, mime_of(path));
    let data = served_bytes(path, &file);
    let body = match encoding {
        Some(e) => compressed(path, e, &data),
        None => data,
    };
    (headers, body).into_response()
}

/// Le client veut-il la page web ? Oui seulement s'il le dit (`text/html`), qu'il ne réclame pas NIP-11 et qu'il
/// ne demande pas une mise à niveau WebSocket.
pub fn wants_html(h: &HeaderMap) -> bool {
    let upgrade = h.get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let accept = h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    !upgrade && accept.contains("text/html") && !accept.contains("application/nostr+json")
}

/// Canal d'une requête, pour l'interface cryptographique (P0.5, `astro_core::keyops`) : WebDAV sous `/dav` et
/// `/.well-known/{carddav,caldav}`, le web pour tout le reste. Le compte s'y ajoute quand la requête s'authentifie.
pub fn channel_of(path: &str) -> astro_core::keyops::Channel {
    let dav = path == "/dav" || path.starts_with("/dav/") || path.starts_with("/.well-known/carddav") || path.starts_with("/.well-known/caldav");
    if dav { astro_core::keyops::Channel::Dav } else { astro_core::keyops::Channel::Web }
}

/// Intergiciel « qui demande » (P0.5) : toute opération sur une clé faite pendant la requête connaît son canal, puis son
/// compte une fois authentifié. À poser sur le routeur complet de la station.
pub async fn tag_caller(req: Request, next: Next) -> Response {
    let caller = astro_core::keyops::Caller::of(channel_of(req.uri().path()));
    astro_core::keyops::scope(caller, next.run(req)).await
}

/// Intergiciel de négociation de contenu sur `/` : à poser sur le routeur complet de la station.
pub async fn negotiate(req: Request, next: Next) -> Response {
    if req.method() == Method::GET && req.uri().path() == "/" && wants_html(req.headers()) {
        return asset("index.html", req.headers());
    }
    next.run(req).await
}

async fn static_file(Path(path): Path<String>, headers: HeaderMap) -> Response {
    asset(&path, &headers)
}

async fn register_page(headers: HeaderMap) -> Response {
    asset("register.html", &headers)
}

/// Page où l'on rétablit son compte sur cette station depuis sa carte secrète (`/restore`). Jamais indexée.
async fn restore_page(headers: HeaderMap) -> Response {
    let mut r = asset("restore.html", &headers);
    r.headers_mut().insert(header::HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex, nofollow, noarchive"));
    r
}

/// Page « PASS oublié » (`/pass`) : carte de secours + confirmation d'un gardien ou du Capitaine. Jamais indexée.
async fn pass_page(headers: HeaderMap) -> Response {
    let mut r = asset("pass.html", &headers);
    r.headers_mut().insert(header::HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex, nofollow, noarchive"));
    r
}

/// Annuaire public des stations de l'UPlanet (`/stations`) : trouver la plus proche qui a encore de la place.
async fn stations_page(headers: HeaderMap) -> Response {
    asset("stations.html", &headers)
}

/// Page d'un lien d'invitation (`/i/<jeton>`) : la même pour tous les jetons, qui se lit dans l'adresse. Jamais indexée.
async fn invite_page(headers: HeaderMap) -> Response {
    let mut r = asset("invite.html", &headers);
    r.headers_mut().insert(header::HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex, nofollow, noarchive"));
    r
}

/// Page où l'on accepte l'invitation d'une autre station avec son compte d'ici (`/claim#origin=…&token=…`). Jamais indexée.
async fn claim_page(headers: HeaderMap) -> Response {
    let mut r = asset("claim.html", &headers);
    r.headers_mut().insert(header::HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex, nofollow, noarchive"));
    r
}

/// Page d'une offre de portefeuille (`/wallet/<jeton>`) : dit qui l'offre, puis mène à la station du membre. Jamais indexée.
async fn wallet_page(headers: HeaderMap) -> Response {
    let mut r = asset("wallet.html", &headers);
    r.headers_mut().insert(header::HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex, nofollow, noarchive"));
    r
}

/// Page où l'on vérifie et encaisse un Ğ1Billet (`/scan`, avec ou sans `?g1pub=`). Jamais indexée.
async fn scan_page(headers: HeaderMap) -> Response {
    let mut r = asset("scan.html", &headers);
    r.headers_mut().insert(header::HeaderName::from_static("x-robots-tag"), HeaderValue::from_static("noindex, nofollow, noarchive"));
    r
}

/// Routes `/ui/{fichier}`, `/register` (inscription d'un MULTIPASS), `/restore` (rétablir son compte), `/pass` (PASS oublié), `/stations` (annuaire) et `/i/{jeton}` (invitation à recevoir des photos).
pub fn static_router() -> Router {
    Router::new().route("/ui/{*path}", get(static_file)).route("/register", get(register_page)).route("/welcome", get(register_page)).route("/w/{token}", get(register_page)).route("/restore", get(restore_page)).route("/pass", get(pass_page)).route("/stations", get(stations_page)).route("/i/{token}", get(invite_page)).route("/claim", get(claim_page)).route("/wallet/{token}", get(wallet_page)).route("/scan", get(scan_page))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use tower::ServiceExt;

    #[test]
    fn webdav_and_web_are_two_channels() {
        use astro_core::keyops::Channel;
        for p in ["/dav", "/dav/alice/Photos/x.jpg", "/.well-known/carddav", "/.well-known/caldav/"] {
            assert_eq!(super::channel_of(p), Channel::Dav, "{p}");
        }
        for p in ["/", "/api/v1/me", "/davide", "/ui/app.js"] {
            assert_eq!(super::channel_of(p), Channel::Web, "{p}");
        }
    }

    use super::*;

    fn app() -> Router {
        Router::new().route("/", get(|| async { "relais" })).merge(static_router()).layer(axum::middleware::from_fn(negotiate))
    }

    async fn call(accept: Option<&str>, upgrade: bool, uri: &str) -> (StatusCode, String, HeaderMap) {
        let mut req = Request::builder().uri(uri);
        if let Some(a) = accept {
            req = req.header(header::ACCEPT, a);
        }
        if upgrade {
            req = req.header(header::UPGRADE, "websocket");
        }
        let resp = app().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let (status, headers) = (resp.status(), resp.headers().clone());
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned(), headers)
    }

    #[tokio::test]
    async fn root_is_negotiated_between_the_app_nip11_and_websocket() {
        let browser = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
        let (s, body, h) = call(Some(browser), false, "/").await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("<!doctype html>") && body.contains("/ui/app.js"));
        assert!(h[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("script-src 'self'"));
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        // NIP-11, curl, WebSocket : toujours le relais.
        assert_eq!(call(Some("application/nostr+json"), false, "/").await.1, "relais");
        assert_eq!(call(Some("text/html, application/nostr+json"), false, "/").await.1, "relais");
        assert_eq!(call(Some("*/*"), false, "/").await.1, "relais");
        assert_eq!(call(None, false, "/").await.1, "relais");
        assert_eq!(call(Some(browser), true, "/").await.1, "relais");
    }

    #[tokio::test]
    async fn assets_have_etags_and_revalidate_with_304() {
        let (s, css, h) = call(None, false, "/ui/app.css").await;
        assert_eq!((s, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "text/css; charset=utf-8"));
        assert!(css.contains(":root"));
        let etag = h[header::ETAG].to_str().unwrap().to_owned();
        let resp = app().oneshot(Request::builder().uri("/ui/app.css").header(header::IF_NONE_MATCH, etag).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(call(None, false, "/ui/../Cargo.toml").await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(None, false, "/ui/inexistant.js").await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_scan_page_is_public_not_indexed_and_loads_the_qr_reader_on_demand() {
        let (s, html, h) = call(Some("text/html"), false, "/scan").await;
        assert_eq!(s, StatusCode::OK);
        assert!(html.contains("/ui/scan.js") && html.contains("id=\"video\""));
        assert!(!html.contains("jsqr"), "le décodeur n'est pas chargé d'avance");
        assert!(h["x-robots-tag"].to_str().unwrap().contains("noindex"));
        let (_, js, _) = call(None, false, "/ui/scan.js").await;
        assert!(js.contains("/ui/scan-cam.js"), "lecteur partagé avec « Payer »");
        let (_, js, _) = call(None, false, "/ui/scan-cam.js").await;
        assert!(js.contains("BarcodeDetector") && js.contains("/ui/jsqr.min.js"));
        assert_eq!(call(None, false, "/ui/jsqr.min.js").await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn the_pwa_files_are_served_with_the_right_types_and_scope() {
        let (s, body, h) = call(None, false, "/ui/manifest.webmanifest").await;
        assert_eq!((s, h[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "application/manifest+json"));
        let m: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!((m["display"].as_str(), m["start_url"].as_str(), m["scope"].as_str()), (Some("standalone"), Some("/"), Some("/")));
        assert!(m["icons"][0]["src"].as_str().unwrap().starts_with("/ui/") && m["theme_color"].is_string() && m["name"] == "MULTIPASS" && m["short_name"] == "MULTIPASS");
        let (s, js, h) = call(None, false, "/ui/sw.js").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h["service-worker-allowed"], "/", "le worker sous /ui/ peut contrôler toute l'application");
        // Données privées : jamais en cache.
        assert!(js.contains("/ui/") && !js.contains("/api/") && !js.contains("/dav"), "le worker ne met en cache que la coque");
        assert!(js.contains("ignoreVary"), "`/` varie selon Accept");
        // Le cache porte l'empreinte de l'application : un écran modifié change `sw.js`, donc le cache entier.
        assert!(js.contains(&format!("'astroport-{}'", app_fingerprint())) && !js.contains(SW_CACHE_PLACEHOLDER), "nom de cache versionné");
        assert_eq!(app_fingerprint().len(), 12);
        let etag = h[header::ETAG].to_str().unwrap().to_owned();
        assert!(etag.contains(app_fingerprint()), "l'ETag de sw.js suit l'empreinte, pas le fichier source");
        let (_, html, h) = call(Some("text/html"), false, "/").await;
        assert!(html.contains("rel=\"manifest\"") && html.contains("theme-color") && html.contains("id=\"toasts\""));
        assert_eq!(h[header::VARY], "Accept, Accept-Encoding");
        assert!(h[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("worker-src 'self'"));
    }

    #[test]
    fn the_whole_app_stays_under_its_budgets_raw_and_on_the_wire() {
        let size = embedded_bytes();
        assert!(size > 5_000, "l'application est-elle vraiment embarquée ? {size}");
        assert!(size < 60 * 1024, "{size} octets bruts : budget de 60 Ko dépassé");
        let (br, gz) = (transfer_bytes(Some("br, gzip")), transfer_bytes(Some("gzip")));
        assert!(br < 20 * 1024, "{br} octets en Brotli : budget réseau de 20 Ko dépassé");
        assert!(gz < 21 * 1024, "{gz} octets en Gzip : budget réseau de 21 Ko dépassé (20 Ko avant le clavier chiffres du PASS et les pages « Sans se connecter » de la connexion)");
        eprintln!("poids de l'application : {size} o bruts, {gz} o en gzip, {br} o en brotli");
        let (mraw, mgz) = module_bytes();
        eprintln!("écrans à la demande : {mraw} o bruts, {mgz} o en gzip");
        // Le cumul des écrans (qu'un visiteur ne télécharge qu'à la demande) est borné, et chaque écran garde sa propre limite.
        assert!(mraw > 0 && mraw < 1392 * 1024 && mgz < 528 * 1024, "écrans à la demande : {mraw} o bruts (budget 1392 Ko — 1376 Ko avant le cercle qui peut copier une œuvre, l'espace de la médiathèque avec « Libérer de la place », les droits (copies privées / libres) et les tailles sur les cartes ; 1368 Ko avant l'origine et les droits d'un média (« Copie de… », déverrouiller le partage d'une copie, nombre d'amis destinataires, supprimer avec ses fichiers) ; 1360 Ko avant l'écran « Inviter » (photos d'un proche ou invitation sans fichier, station au choix) ; 1344 Ko avant la fiche de chaque membre (quotas, services prêtés, usage de la semaine) et la fiche de chaque personne (ce qui vous relie, ses photos) ; 1328 Ko avant la barre « Visages, Partager, Plus » de la visionneuse (publication dans les communs confirmée), la zone de photo envoyée à Pl@ntNet, la destination des messages de BRO et le bilan de sauvegarde en états séparés ; 1312 Ko avant la visionneuse unique des visages (cadres cliquables, choix d'une fiche du carnet au clavier), « Ma disponibilité » (visio, accueil, bulle du site au même endroit) et les clés IA et Pl@ntNet de chaque membre ; 1280 Ko avant « Connecter mon appareil » (assistant par plateforme, jeton « compte complet »), les visages de la photo ouverte et les plantes publiées sorties de la Médiathèque ; 1260 Ko avant « Ensemble » (dossier commun, photo de vous deux, visages nommés d'un geste), « Mon parcours » sous ✨ et les gardiens l'un de l'autre ; 1252 Ko avant « Et maintenant, ensemble » de Se rencontrer (photo, premier message, visio, fiche du carnet) ; 1244 Ko avant le rapprochement des virements (Constellation : mouvements inexpliqués, stations sœurs, indexeur en retard) ; 1236 Ko avant « PASS oublié » (demande à confirmer, annulation par le titulaire, marche à suivre) ; 1228 Ko avant les modèles de site (galerie, aperçus vérifiés, installer, proposer son dossier, « J'aime ») ; 1220 Ko avant le lot 5 de l'accueil (BRO pendant l'attente, visiteurs des stations voisines) ; 1208 Ko avant l'accueil en direct (Accueillir : guider sur la page, visio et écran du visiteur, « Sur mon site », mots laissés) ; 1168 Ko avant la refonte de Fichiers : barre qui suit la sélection, grille et tri, « Qui voit ce fichier ? », corbeille avec « Annuler », récents, aperçus, partage depuis le téléphone ; 1120 Ko avant la présentation « catalogue » de la Médiathèque : bandeau du soir, étagères, fiche riche, filtres, saisons ; 1112 Ko avant les modèles de planche et le parcours court « Créer et activer » des Ğ1Billets, la liste unique de Mes portefeuilles et le choix du style dans Moi ; 1104 Ko avant le suivi et la destination d'un billet (lieu à la création, position de l'encaissement) ; 1100 Ko avant le parcours en étapes et la liste filtrée de Mes Ğ1Billets (Financer dans la liste) ; 1096 Ko avant la vue d’ensemble des Ğ1Billets (une UPlanet à la fois, barre d’états, boutons vers la gestion) ; 1088 Ko avant la santé de la coopérative et les dépenses de la page Constellation (tuiles Trésorerie, Recherche, Actifs, Impôt ; demande publique, vote des Capitaines) ; 1024 Ko avant le concepteur visuel de planche de Ğ1Billets (m-billets-design : zones glissables, aperçu à l’échelle, habillages) ; 1016 Ko avant le prix des loyers par UPlanet : carte « Prix des loyers » de l'Hébergement (Ẑ entiers, date de facturation dite avant, confirmation d'une hausse, règles de saisie) ; 976 Ko avant Mon Ẑ circule et le Compte d'hébergement : règle de ventilation sur réception, niveaux ARMATEUR / CAPITAINE par UPlanet, geste manuel et lien vers l'Île ; 968 Ko avant Membres qui dit où vit chaque personne : portefeuilles dans les UPlanet Ẑen, « Écrire », portefeuille seul et MULTIPASS sur un autre Astroport ; 960 Ko avant l'Économie unifiée : choix de l'UPlanet au-dessus des sous-onglets, île Ğ1 d'une UPlanet voisine, points à régler de chaque UPlanet dans Santé ; 944 Ko avant la caisse des UPlanet : sélecteur d'UPlanet, comptes, bilan et billets d'une UPlanet voisine, autres monnaies dans Mes Ẑen ; 936 Ko avant la barre des constellations ajoutées et les Ğ1Billets dans chaque devise ; 920 Ko avant le payeur de l'hébergement et les portefeuilles offerts : Offrir un portefeuille dans Membres, Mes portefeuilles dans Mes Ẑen, lecture de leur QR dans Payer ; 900 Ko avant Mes retombées, Merci NIP-59, Ardoise groupée, Sous-titres recette, Documents/Articles et Atlas botanique du cercle ; 884 Ko avant la chaîne N¹, la liste officielle WoT, le paiement Voie A et la publication remix/communs dans m-media.js et m-plant.js ; 876 Ko avant le pli des sections (m-fold.js), la liste des plantes et les vidéos sans fiche de la Médiathèque ; 852 Ko avant la fiche des stations de l'essaim (Capitaines réunis, suivre, stockage libre), la reconnaissance des plantes (Pl@ntNet), le relai dans les Écluses et le solde dans l'en-tête ; 832 Ko avant la refonte de Membres (liste réglable sur place, aide par colonne, tri par activité, disque et ancienneté, retrait des comptes inactifs) ; 800 Ko avant l'écran À propos (crédits, contribuer) et l'IA des membres : carte IA (station prêtée, sa propre IA, test des capacités, parrainage), droits, quota et prix par membre dans Membres ; 768 Ko avant la refonte de Moi en une seule rangée (Compte, Appareils, Sauvegarde avec son bilan « Suis-je à l’abri ? ») et la traduction des phrases restées en français (accueil, appareils, sauvegarde chez un ami) ; 736 Ko avant Payer, Recevoir, Se rencontrer et Mes cercles : QR face à face, caméra, rencontre prouvée, recherche dans la constellation, cercles de proximité privés ; 700 Ko avant l'île « Ğ1 en différé » : promesses pendant une coupure de Duniter, écran du membre et du Capitaine ; 648 Ko avant la mise à jour depuis l'interface, la recherche dans les échanges (messages, notes, carnet), les voyages, la page d'une personne et la répartition des données ; le chat a son propre budget depuis — 640 Ko avant l'annonce de la bêta et le formulaire de retour (souci, idée) ; 616 Ko avant le déménagement depuis Google ou Apple : lecture des archives zip/zip64 dans le navigateur, dates, lieux et albums, contacts, agenda, documents, doublons évités ; 600 Ko avant les Favoris (liens privés en .url), « Chez mes amis » (articles réservés) et le choix privé/blog du partage ; 576 Ko avant Mon blog : éditeur de notes et d'articles, aperçu fidèle, brouillons, programmation, réponses et commentaires, « Partager » du téléphone ; 568 Ko avant l'aide « ? » de Mon compte, « Bien démarrer » (contacts, appareils, photos cherchables) et « Mon espace » (part de chaque nature de fichier, privé et public) ; 536 Ko avant la recherche unique de Fichiers : une case pour tout le uCloud, personnes, lieux et dates compris, meilleurs résultats, « Peut-être », pause et effacement par le membre ; 512 Ko avant « Documents et photos cherchables » : recherche dans le texte lu et par ce que montrent les photos, accord du membre pour une station amie, réglages du Capitaine par MULTIPASS ; 504 Ko avant « Chez mes amis » : films et morceaux des amis, copie à la demande, sources ; 480 Ko avant la Médiathèque : films, séries et albums, lecteur en flux, file d'écoute, correction des fiches ; 468 Ko avant la refonte de la configuration coopérative et du premier contact du maillage : sections par tâche, état et aide de chaque section, jeton de parrainage, « Devenir station relais », 444 Ko avant l'écran Écluses : canal animé, trois modes de station, « Suivre » expliqué, 440 Ko avant la vigie « vie privée » de l'accueil et l'interrupteur du partage automatique des photos, 424 Ko avant la refonte de la navigation : table de routes, Membres, Mon argent, Détails techniques, coque de navigation ; 392 Ko avant la gestion de fichiers du uCloud (m-files : téléverser, glisser-déposer, renommer, déplacer), 388 Ko avant le bouton de bascule du service, 384 Ko avant l'état du démarrage automatique et le test OVH des écrans du Capitaine, 380 Ko avant les traductions des écrans du Capitaine (constellations, configuration coopérative, Mon compte), 368 Ko avant l'ergonomie Capitaine et MULTIPASS : onglets de Mon compte, procédure de secours, « Pour vous », tri au pouce, voix seule automatique ; 352 Ko avant la vigilance des intrus, 336 Ko avant le maillage et les Capitaines amis, 328 Ko avant les liens d'accueil, la voix seule et les brouillons du chat, 324 Ko avant le carburant et le domaine du cockpit, 316 Ko avant les dictionnaires par écran et les appels de groupe, 312 Ko avant la présence visio, 296 Ko avant la visio, 292 Ko avant la fusion des doublons, 284 Ko avant l'écran Personnes, 280 Ko avant Trier en grand, 260 Ko avant le site public, 240 Ko avant les Ğ1Billets, 224 Ko avant la vision de la constellation), {mgz} o en gzip (budget 524 Ko, 516 Ko avant l'écran « Inviter », 508 Ko avant la barre « Plus » de la visionneuse, la zone envoyée à Pl@ntNet, la destination des messages de BRO et le bilan de sauvegarde ; 500 Ko avant la visionneuse unique des visages, « Ma disponibilité » et les clés de chaque membre ; 492 Ko avant « Connecter mon appareil », les visages de la photo ouverte et les plantes publiées ; 480 Ko avant « Ensemble », « Mon parcours » et les gardiens l'un de l'autre, 476 Ko avant « Retrouver ses QR codes » (P0.8 : QR P1 réaffiché, carte du titulaire), 472 Ko avant « PASS oublié », 468 Ko avant les modèles de site, 464 Ko avant l'accueil en direct, 452 Ko avant la refonte de Fichiers, 432 Ko avant la présentation « catalogue » de la Médiathèque, 428 Ko avant le suivi et la destination d'un billet, 424 Ko avant la vue d’ensemble des Ğ1Billets, 420 Ko avant la santé de la coopérative et les dépenses, 400 Ko avant le concepteur visuel de planche de Ğ1Billets, 396 Ko avant le prix des loyers par UPlanet, 380 Ko avant Mon Ẑ circule et le Compte d'hébergement, 376 Ko avant Membres qui dit où vit chaque personne, 368 Ko avant la caisse des UPlanet, 364 Ko avant la barre des constellations ajoutées et les Ğ1Billets dans chaque devise, 360 Ko avant le payeur de l'hébergement et les portefeuilles offerts, 344 Ko avant Mes retombées et l'Atlas botanique, 328 Ko avant la fiche des stations de l'essaim, Pl@ntNet, le relai dans les Écluses et le solde dans l'en-tête ; 320 Ko avant la refonte de Membres, 312 Ko avant l'écran À propos et l'IA des membres, 296 Ko avant la refonte de Moi et la traduction des phrases restées en français, 284 Ko avant Payer, Recevoir, Se rencontrer et Mes cercles, 272 Ko avant l'île « Ğ1 en différé », 260 Ko avant la mise à jour depuis l'interface, la recherche dans les échanges, les voyages, la page d'une personne et la répartition des données, 256 Ko avant l'annonce de la bêta, 244 Ko avant le déménagement depuis Google ou Apple, 236 Ko avant les Favoris, « Chez mes amis » et le partage privé, 220 Ko avant Mon blog, 216 Ko avant l'aide « ? », « Bien démarrer » et « Mon espace », 204 Ko avant la recherche unique de Fichiers, 196 Ko avant « Documents et photos cherchables », 192 Ko avant « Chez mes amis », 184 Ko avant la Médiathèque, 180 Ko avant la refonte de la configuration coopérative et du premier contact du maillage, 176 Ko avant l'écran Écluses, 162 Ko avant la refonte de la navigation, 150 Ko avant la gestion de fichiers du uCloud, 148 Ko avant l'état du démarrage automatique et le test OVH, 144 Ko avant les traductions, 136 Ko avant l'ergonomie Capitaine et MULTIPASS, 132 Ko avant le maillage et les Capitaines amis, 128 Ko avant le partage de services à chaud, 120 Ko avant les dictionnaires par écran et les appels de groupe, 116 Ko avant la visio, 112 Ko avant la fusion des doublons, 108 Ko avant l'écran Personnes, 100 Ko avant le site public, 92 Ko avant les Ğ1Billets, 86 Ko avant la vision de la constellation, 80 Ko avant l'accueil des membres, 76 Ko avant le cockpit du Capitaine ; 64 Ko avant le carnet d'adresses, 56 Ko avant la carte et le fil du temps ; 128 Ko et 48 Ko avant les écrans Sources et Ranger)");
        // Le chat : son propre budget (écran, pièces jointes et messages vocaux, choix du destinataire, styles, une langue).
        let (craw, cgz) = chat_bytes();
        eprintln!("chat : {craw} o bruts, {cgz} o en gzip");
        assert!(craw > 0 && craw < 96 * 1024 && cgz < 36 * 1024, "chat : {craw} o bruts (budget 96 Ko, 64 Ko avant les réactions, la modification, « écrit… », la gestion des groupes et les conversations épinglées, archivées, en sourdine), {cgz} o en gzip (budget 36 Ko, 24 Ko avant)");
        for (name, f) in module_files().chain(Assets::iter().filter(|p| p.starts_with("c-") && !p.starts_with("c-lang-")).filter_map(|p| Assets::get(&p).map(|f| (p.into_owned(), f)))).filter(|(p, _)| !p.starts_with("m-lang-")) {
            let gz = compressed(&name, Encoding::Gzip, &f.data).len();
            assert!(gz < 12 * 1024, "{name} : {gz} o en gzip, au-delà des 12 Ko par écran");
        }
        // Page publique /scan : sa feuille, ses règles et son script, plus le décodeur de QR (chargé seulement si le navigateur n'a pas
        // BarcodeDetector). Hors budget de la coque : un visiteur ne les télécharge qu'en venant encaisser un billet.
        let scan = |pred: fn(&str) -> bool| Assets::iter().filter(|p| pred(p)).filter_map(|p| Assets::get(&p).map(|f| (p.into_owned(), f))).fold((0, 0), |(r, g), (p, f)| { let d = served_bytes(&p, &f); (r + d.len(), g + compressed(&p, Encoding::Gzip, &d).len()) });
        // Un visiteur ne télécharge qu'une langue : on compte la page (français compris) plus la plus lourde des autres.
        let (page_raw, page_gz) = scan(|p| p.starts_with("scan") && !p.starts_with("scan-lang-"));
        let lang = ["scan-lang-en.js", "scan-lang-es.js"].map(|n| Assets::get(n).map_or((0, 0), |f| (f.data.len(), compressed(n, Encoding::Gzip, &f.data).len())));
        let (page_raw, page_gz) = (page_raw + lang.iter().map(|l| l.0).max().unwrap_or(0), page_gz + lang.iter().map(|l| l.1).max().unwrap_or(0));
        let (qr_raw, qr_gz) = scan(|p| p.starts_with("jsqr."));
        assert!(page_raw > 0 && page_raw < 48 * 1024 && page_gz < 18 * 1024, "page /scan : {page_raw} o bruts (budget 48 Ko, 40 Ko avant le carnet de route d'un billet traçant (liste publique, photo réduite, étape), 35 Ko avant le lieu du billet (avis, consentement, position), 34 Ko avant le lecteur de QR partagé avec « Payer »), {page_gz} o en gzip (budget 18 Ko, 15 Ko avant le carnet de route, 14 Ko avant le lieu du billet, 13 Ko avant)");
        // Bulle « 🙋 Un coup de main ? » (hello.js + hello.css) : chargée par les pages publiques qui l'incluent, jamais par la coque.
        let (hello_raw, hello_gz) = scan(|p| p.starts_with("hello."));
        assert!(hello_raw > 0 && hello_raw < 32 * 1024 && hello_gz < 10 * 1024, "bulle d'accueil : {hello_raw} o bruts (budget 32 Ko), {hello_gz} o en gzip (budget 10 Ko)");
        let (lang_raw, lang_gz) = scan(|p| p == "hello-lang.js");
        assert!(lang_raw > 0 && lang_raw < 16 * 1024 && lang_gz < 6 * 1024, "traductions de la bulle : {lang_raw} o bruts (budget 16 Ko), {lang_gz} o en gzip (budget 6 Ko), chargées hors du français seulement");
        // Guidage, écran partagé et visio du visiteur (hello-live.js + call-core.js) : chargés seulement s'il les accepte.
        let (live_raw, live_gz) = scan(|p| p == "hello-live.js" || p == "call-core.js");
        assert!(live_raw > 0 && live_raw < 16 * 1024 && live_gz < 6 * 1024, "accueil en direct : {live_raw} o bruts (budget 16 Ko), {live_gz} o en gzip (budget 6 Ko)");
        assert!(qr_raw > 0 && qr_raw < 135 * 1024 && qr_gz < 50 * 1024, "décodeur QR : {qr_raw} o bruts (budget 135 Ko), {qr_gz} o en gzip (budget 50 Ko)");
        assert!(br <= gz && gz < size / 2, "la compression doit diviser par plus de deux : brut {size}, gzip {gz}, br {br}");
    }

    #[test]
    fn encodings_are_negotiated_with_quality_values() {
        let n = |v: &str| negotiate_encoding(Some(&HeaderValue::from_str(v).unwrap()));
        assert_eq!(n("gzip, deflate, br"), Some(Encoding::Brotli));
        assert_eq!(n("gzip"), Some(Encoding::Gzip));
        assert_eq!(n("br;q=0, gzip"), Some(Encoding::Gzip), "q=0 refuse");
        assert_eq!(n("gzip;q=1.0, br;q=0.5"), Some(Encoding::Gzip));
        assert_eq!(n("*"), Some(Encoding::Brotli));
        assert_eq!(n("identity"), None);
        assert_eq!(n("br;q=0, gzip;q=0"), None);
        assert_eq!(negotiate_encoding(None), None);
    }

    #[tokio::test]
    async fn assets_are_compressed_on_demand_and_decode_to_the_original() {
        let raw = call(None, false, "/ui/app.js").await.1;
        for (accept, token) in [("br", "br"), ("gzip", "gzip"), ("gzip, br", "br")] {
            let req = Request::builder().uri("/ui/app.js").header(header::ACCEPT_ENCODING, accept).body(Body::empty()).unwrap();
            let resp = app().oneshot(req).await.unwrap();
            let h = resp.headers().clone();
            assert_eq!(h[header::CONTENT_ENCODING], token);
            assert_eq!(h[header::VARY], "Accept-Encoding");
            assert!(h[header::ETAG].to_str().unwrap().ends_with(&format!("-{token}\"")), "l'ETag distingue les encodages");
            let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
            // Moins de la moitié : la coque a maigri de ce qui se compressait le mieux (2/5 avant que le choix d'UPlanet passe dans m-shell.js).
            assert!(body.len() < raw.len() / 2, "{token} : {} octets pour {}", body.len(), raw.len());
            let mut decoded = Vec::new();
            match token {
                "br" => {
                    std::io::Read::read_to_end(&mut brotli::Decompressor::new(&body[..], 4096), &mut decoded).unwrap();
                }
                _ => {
                    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&body[..]), &mut decoded).unwrap();
                }
            }
            assert_eq!(String::from_utf8(decoded).unwrap(), raw, "{token} : aller-retour exact");
            // Revalidation : 304 avec l'ETag de CET encodage.
            let req = Request::builder().uri("/ui/app.js").header(header::ACCEPT_ENCODING, accept).header(header::IF_NONE_MATCH, h[header::ETAG].clone()).body(Body::empty()).unwrap();
            assert_eq!(app().oneshot(req).await.unwrap().status(), StatusCode::NOT_MODIFIED);
        }
        // Sans Accept-Encoding : octets bruts, sans Content-Encoding.
        let (_, h) = { let r = app().oneshot(Request::builder().uri("/ui/app.js").body(Body::empty()).unwrap()).await.unwrap(); (r.status(), r.headers().clone()) };
        assert!(h.get(header::CONTENT_ENCODING).is_none());
        // La page `/` est négociée de la même façon.
        let req = Request::builder().uri("/").header(header::ACCEPT, "text/html").header(header::ACCEPT_ENCODING, "br").body(Body::empty()).unwrap();
        let resp = app().oneshot(req).await.unwrap();
        assert_eq!((resp.headers()[header::CONTENT_ENCODING].to_str().unwrap(), resp.headers()[header::VARY].to_str().unwrap()), ("br", "Accept, Accept-Encoding"));
    }
}
