//! `/ipfs/<cid>/<chemin>` par le Kubo de la station : les dossiers IPFS (un site publié par `ipfs add -r`, un CID `Qm…`)
//! n'existent que dans Kubo, le magasin d'astroportd ne tenant que des blobs à plat. Sur ORIGIN avec Kubo, la passerelle
//! `/ipfs/` de la station est donc **transparente** : ce qu'astroportd sert lui-même (blob public, blob d'un lien actif)
//! d'abord, tout le reste relayé à la passerelle locale de Kubo.
//!
//! Garde-fous : lecture seule (GET, HEAD), CID vérifié, requête refaite (jamais les en-têtes du visiteur, sauf ceux d'une
//! reprise : `Range`, `If-None-Match`, `If-Modified-Since`, `Accept`), seuls `filename` et `download` passent dans la
//! requête, nombre de relais simultanés borné (429 au-delà), réponse sous la politique `sandbox` : une page venue d'IPFS
//! tourne dans une origine opaque et ne voit jamais le stockage ni les sessions de l'application de la station.
//! Ce que Kubo sert est déjà lisible de tout le réseau IPFS : relayer n'expose rien de plus.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, Empty};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use tokio::sync::Semaphore;

/// Relais simultanés au plus (un fichier lourd garde sa place jusqu'au dernier octet).
pub const MAX_INFLIGHT: usize = 64;
/// Attente maximale des en-têtes de Kubo (il peut chercher les blocs sur le réseau).
const HEAD_TIMEOUT: Duration = Duration::from_secs(180);
/// Politique de toute réponse relayée : origine opaque, aucun accès au stockage de la station.
const CSP: &str = "sandbox allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox allow-modals allow-downloads";

type HttpClient = Client<HttpConnector, Empty<Bytes>>;

/// Passerelle locale de Kubo (`http://127.0.0.1:8080`).
pub struct KuboGateway {
    client: HttpClient,
    base: String,
    slots: Arc<Semaphore>,
}

/// `s` a-t-il la forme d'un CID IPFS (v0 `Qm…` en base58, ou v1 en base32 `b…`) ?
#[must_use]
pub fn is_ipfs_cid(s: &str) -> bool {
    const B58: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    (s.len() == 46 && s.starts_with("Qm") && s.bytes().all(|b| B58.contains(&b)))
        || ((50..=120).contains(&s.len()) && s.starts_with('b') && s.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)))
}

/// Adresse `http://hôte:port` d'une multiadresse de passerelle Kubo (`/ip4/127.0.0.1/tcp/8080`) ; `0.0.0.0` devient la
/// boucle locale. `None` si elle n'est pas de cette forme.
#[must_use]
pub fn http_of_multiaddr(ma: &str) -> Option<String> {
    let parts: Vec<&str> = ma.split('/').collect();
    match parts.as_slice() {
        ["", "ip4", host, "tcp", port, ..] if port.parse::<u16>().is_ok() => Some(format!("http://{}:{port}", if *host == "0.0.0.0" { "127.0.0.1" } else { host })),
        ["", "ip6", host, "tcp", port, ..] if port.parse::<u16>().is_ok() => Some(format!("http://[{}]:{port}", if *host == "::" { "::1" } else { host })),
        _ => None,
    }
}

impl KuboGateway {
    /// `base` : passerelle HTTP de Kubo, par exemple `http://127.0.0.1:8080`.
    #[must_use]
    pub fn new(base: &str) -> Self {
        let mut http = HttpConnector::new();
        http.set_connect_timeout(Some(Duration::from_secs(5)));
        Self { client: Client::builder(TokioExecutor::new()).build(http), base: base.trim_end_matches('/').to_owned(), slots: Arc::new(Semaphore::new(MAX_INFLIGHT)) }
    }

    /// Adresse de la passerelle relayée.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Relaie `path` (qui commence par `/ipfs/<cid>`) à Kubo. `query` : la requête brute du visiteur.
    pub async fn relay(&self, method: &Method, path: &str, query: Option<&str>, headers: &HeaderMap) -> Response {
        let cid = path.strip_prefix("/ipfs/").and_then(|r| r.split('/').next()).unwrap_or("");
        if !is_ipfs_cid(cid) || !matches!(*method, Method::GET | Method::HEAD) || path.contains("//") {
            return StatusCode::NOT_FOUND.into_response();
        }
        let Ok(permit) = self.slots.clone().try_acquire_owned() else {
            return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "10")]).into_response();
        };
        let kept: Vec<&str> = query.unwrap_or("").split('&').filter(|p| p.starts_with("filename=") || p == &"download=true" || p == &"download=false").collect();
        let url = if kept.is_empty() { format!("{}{path}", self.base) } else { format!("{}{path}?{}", self.base, kept.join("&")) };
        let mut req = hyper::Request::builder().method(method.clone()).uri(&url);
        for h in [header::RANGE, header::IF_NONE_MATCH, header::IF_MODIFIED_SINCE, header::ACCEPT] {
            if let Some(v) = headers.get(&h) {
                req = req.header(h, v);
            }
        }
        let Ok(req) = req.body(Empty::<Bytes>::new()) else { return StatusCode::NOT_FOUND.into_response() };
        let resp = match tokio::time::timeout(HEAD_TIMEOUT, self.client.request(req)).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => return (StatusCode::BAD_GATEWAY, "passerelle IPFS (Kubo) injoignable").into_response(),
            Err(_) => return (StatusCode::GATEWAY_TIMEOUT, "contenu IPFS introuvable à temps").into_response(),
        };
        let (parts, body) = resp.into_parts();
        // Le jeton du relais suit le corps : il n'est rendu qu'au dernier octet (ou à l'abandon du visiteur).
        let stream = body.into_data_stream().map(move |r| {
            let _held = &permit;
            r
        });
        let mut out = Response::new(Body::from_stream(stream));
        *out.status_mut() = parts.status;
        let h = out.headers_mut();
        for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH, header::CONTENT_RANGE, header::ACCEPT_RANGES, header::ETAG, header::LAST_MODIFIED, header::CACHE_CONTROL, header::CONTENT_DISPOSITION] {
            if let Some(v) = parts.headers.get(&name) {
                h.insert(name, v.clone());
            }
        }
        for name in ["x-ipfs-path", "x-ipfs-roots"] {
            if let Some(v) = parts.headers.get(name) {
                h.insert(name, v.clone());
            }
        }
        // Redirection de Kubo (barre finale d'un dossier) : gardée seulement si elle reste dans /ipfs/ de cette station.
        if let Some(v) = parts.headers.get(header::LOCATION).filter(|v| v.to_str().is_ok_and(|s| s.starts_with("/ipfs/") && !s.starts_with("//"))) {
            h.insert(header::LOCATION, v.clone());
        }
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        h.insert("Cross-Origin-Resource-Policy", HeaderValue::from_static("cross-origin"));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ipfs_cids_and_tcp_multiaddrs_are_accepted() {
        assert!(is_ipfs_cid("QmehH34ZMdG7ujZdsT8Tcqzua6HWAN4ttDKMgweefJvRH1"));
        assert!(is_ipfs_cid("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"));
        for bad in ["", "Qm0OIl", "QmehH34ZMdG7ujZdsT8Tcqzua6HWAN4ttDKMgweefJvRH1/..", "../etc", "k51qzi5uqu5dl", "BAFYBEIG"] {
            assert!(!is_ipfs_cid(bad), "{bad}");
        }
        assert_eq!(http_of_multiaddr("/ip4/127.0.0.1/tcp/8080").as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(http_of_multiaddr("/ip4/0.0.0.0/tcp/8080").as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(http_of_multiaddr("/ip6/::/tcp/8081").as_deref(), Some("http://[::1]:8081"));
        assert_eq!(http_of_multiaddr("/unix/run/kubo.sock"), None);
    }
}
