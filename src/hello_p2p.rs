//! Accueil en direct entre stations sœurs : service P2P [`SERVICE`] (lot 5 de `docs/design/ACCUEIL.md`).
//!
//! Quand personne n'est là pour accueillir un visiteur, sa station offre la demande à ses **sœurs de confiance** : les stations
//! de la même UPlanet (balise 30850 au même `swarm_id`, vue depuis moins de 7 jours) **signées par une clé du cercle social**
//! de la station (`social_graph`, N1/N2). Sans ce lien à un auteur connu, n'importe qui pourrait annoncer son PeerID et
//! recevoir les messages des visiteurs. La décision se prend en SQL, base illisible : aucune sœur (on ferme par défaut).
//!
//! Sur le fil : une ligne JSON par demande (`{op, …}`), une ligne de réponse (`{ok}` ou `{err, code}`, [`crate::hello::wire`]).
//! L'opération `watch` garde le flux ouvert et rend une ligne `{k, d}` par événement de la salle. La station qui parle est
//! celle du flux du maillage (prouvée par libp2p), jamais une déclaration ; elle doit être une sœur de confiance.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use astro_db::Db;
use astro_p2p::tunnel::protocol_name;
use astro_p2p::{P2pHandle, PeerId};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::compat::FuturesAsyncReadCompatExt;

use crate::hello::{Feed, Fut, Hello, Link};

/// Nom du service sur le maillage (`/x/hello-<PeerID>`).
pub const SERVICE: &str = "hello";
/// Fraîcheur d'une balise de sœur (secondes).
const BEACON_FRESH_SECS: u64 = 7 * 86_400;
/// Relecture de la liste des sœurs au plus toutes les … (secondes).
const SISTERS_CACHE_SECS: u64 = 60;
/// Sœurs interrogées au plus.
const MAX_SISTERS: usize = 16;
/// Octets au plus d'une ligne (une description WebRTC tient en 64 Kio).
const MAX_LINE: u64 = 192 << 10;
/// Demandes traitées en même temps, et flux d'accompagnant ouverts en même temps.
const PARALLEL: usize = 32;
const WATCHES: usize = 16;
/// Délai d'une demande (secondes).
const CALL_SECS: u64 = 15;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Stations sœurs de confiance, vues de cette station.
pub struct Sisters {
    db: Arc<Db>,
    swarm_id: String,
    own: String,
    cache: Mutex<(u64, Vec<String>)>,
}

impl Sisters {
    /// Sœurs de l'UPlanet `swarm_id` pour la station `own` (son PeerID).
    pub fn new(db: Arc<Db>, swarm_id: String, own: String) -> Self {
        Self { db, swarm_id, own, cache: Mutex::new((0, Vec::new())) }
    }

    /// PeerID des sœurs de confiance (liste relue au plus toutes les [`SISTERS_CACHE_SECS`] secondes).
    pub async fn list(&self) -> Vec<String> {
        let t = now();
        {
            let c = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if c.0 != 0 && t.saturating_sub(c.0) < SISTERS_CACHE_SECS {
                return c.1.clone();
            }
        }
        let found = trusted(&self.db, &self.swarm_id, &self.own, t).await;
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) = (t, found.clone());
        found
    }

    /// `peer` est-elle une sœur de confiance ?
    pub async fn trusts(&self, peer: &str) -> bool {
        self.list().await.iter().any(|p| p == peer)
    }
}

/// Stations de l'UPlanet `swarm_id` (balise 30850 récente) signées par une clé du cercle social (N1/N2), sauf `own`.
pub async fn trusted(db: &Db, swarm_id: &str, own: &str, now: u64) -> Vec<String> {
    let since = i64::try_from(now.saturating_sub(BEACON_FRESH_SECS)).unwrap_or(0);
    let swarm = swarm_id.to_owned();
    let rows: Vec<String> = db
        .readers()
        .read(move |c| {
            let mut stmt = c.prepare(
                "SELECT json_extract(s.value, '$[1]') AS peer, MAX(e.created_at) AS at FROM nostr_events e, json_each(e.tags) s, json_each(e.tags) w \
                 WHERE e.kind = 30850 AND e.created_at >= ?1 AND json_valid(e.tags) \
                   AND EXISTS (SELECT 1 FROM social_graph g WHERE g.pubkey = e.pubkey AND g.level IN (1, 2)) \
                   AND json_extract(s.value, '$[0]') = 'station' \
                   AND json_extract(w.value, '$[0]') = 'swarm_id' AND json_extract(w.value, '$[1]') = ?2 \
                 GROUP BY peer ORDER BY at DESC LIMIT 200",
            )?;
            let rows = stmt.query_map(rusqlite::params![since, swarm], |r| r.get::<_, Option<String>>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
        })
        .await
        .unwrap_or_default();
    rows.into_iter().filter(|p| p != own && p.starts_with("12D3KooW") && p.len() <= 64 && p.bytes().all(|b| b.is_ascii_alphanumeric()) && p.parse::<PeerId>().is_ok()).take(MAX_SISTERS).collect()
}

/// Lien du maillage pour [`Hello`] : demandes et flux vers les sœurs.
pub struct P2pLink {
    handle: P2pHandle,
    sisters: Arc<Sisters>,
}

impl P2pLink {
    /// Lien porté par le nœud `handle`.
    pub fn new(handle: P2pHandle, sisters: Arc<Sisters>) -> Self {
        Self { handle, sisters }
    }
}

async fn open(handle: &P2pHandle, peer: &str, msg: &Value) -> Result<BufReader<impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static>, String> {
    let id: PeerId = peer.parse().map_err(|_| "station inconnue".to_owned())?;
    let protocol = protocol_name(SERVICE, &id).map_err(|e| e.to_string())?;
    let mut stream = handle.control().open_stream(id, protocol).await.map_err(|e| e.to_string())?.compat();
    let mut line = msg.to_string();
    line.push('\n');
    stream.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;
    Ok(BufReader::new(stream))
}

/// Une ligne JSON au plus de [`MAX_LINE`] octets ; `None` en fin de flux.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> Result<Option<Value>, String> {
    let mut buf = Vec::new();
    let n = r.take(MAX_LINE).read_until(b'\n', &mut buf).await.map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    serde_json::from_slice(&buf).map(Some).map_err(|_| "réponse illisible".to_owned())
}

impl Link for P2pLink {
    fn sisters(&self) -> Fut<Vec<String>> {
        let s = self.sisters.clone();
        Box::pin(async move { s.list().await })
    }

    fn call(&self, peer: String, msg: Value) -> Fut<Result<Value, String>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            let exchange = async {
                let mut r = open(&handle, &peer, &msg).await?;
                read_line(&mut r).await?.ok_or_else(|| "pas de réponse".to_owned())
            };
            tokio::time::timeout(Duration::from_secs(CALL_SECS), exchange).await.map_err(|_| "la station ne répond pas".to_owned())?
        })
    }

    fn watch(&self, peer: String, msg: Value) -> Fut<Result<Feed, String>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            let mut r = tokio::time::timeout(Duration::from_secs(CALL_SECS), async {
                let mut r = open(&handle, &peer, &msg).await?;
                // Première ligne : l'accord (`{ok}`) ou le refus.
                let first = read_line(&mut r).await?.ok_or_else(|| "pas de réponse".to_owned())?;
                if let Some(e) = first["err"].as_str() {
                    return Err(e.to_owned());
                }
                Ok(r)
            })
            .await
            .map_err(|_| "la station ne répond pas".to_owned())??;
            let (tx, rx) = tokio::sync::mpsc::channel(64);
            tokio::spawn(async move {
                while let Ok(Some(v)) = read_line(&mut r).await {
                    let (Some(k), Some(d)) = (v["k"].as_str(), v["d"].as_str()) else { break };
                    if tx.send((k.to_owned(), Arc::from(d))).await.is_err() {
                        break;
                    }
                }
            });
            Ok(rx)
        })
    }
}

/// Reçoit les demandes des sœurs de confiance (service [`SERVICE`]). Détachée : s'arrête avec le processus.
pub fn serve(handle: &P2pHandle, hello: &Arc<Hello>, sisters: Arc<Sisters>) -> Option<tokio::task::JoinHandle<()>> {
    let protocol = protocol_name(SERVICE, &handle.peer_id()).ok()?;
    let mut incoming = match handle.control().accept(protocol) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("accueil : service des stations sœurs indisponible : {e}");
            return None;
        }
    };
    let me = Arc::downgrade(hello);
    let limit = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
    let watches = Arc::new(tokio::sync::Semaphore::new(WATCHES));
    Some(tokio::spawn(async move {
        while let Some((peer, stream)) = incoming.next().await {
            let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
            let Some(hello) = me.upgrade() else { return };
            let (sisters, watches) = (sisters.clone(), watches.clone());
            tokio::spawn(async move {
                let peer = peer.to_string();
                let mut r = BufReader::new(stream.compat());
                let msg = match tokio::time::timeout(Duration::from_secs(CALL_SECS), read_line(&mut r)).await {
                    Ok(Ok(Some(m))) => m,
                    _ => return,
                };
                if !sisters.trusts(&peer).await {
                    let _ = send(&mut r, &json!({ "err": "station inconnue", "code": "forbidden" })).await;
                    return;
                }
                if msg["op"] == "watch" {
                    drop(permit);
                    let Ok(_w) = watches.try_acquire_owned() else {
                        let _ = send(&mut r, &json!({ "err": "trop de flux ouverts", "code": "busy" })).await;
                        return;
                    };
                    match hello.sister_watch(&peer, &msg) {
                        Ok(mut feed) => {
                            drop(hello);
                            if send(&mut r, &json!({ "ok": true })).await.is_err() {
                                return;
                            }
                            while let Some((k, d)) = feed.recv().await {
                                if send(&mut r, &json!({ "k": k, "d": &*d })).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Err(e) => {
                            let _ = send(&mut r, &crate::hello::wire(Err(e))).await;
                        }
                    }
                    return;
                }
                let reply = hello.sister(&peer, &msg).await;
                let _ = send(&mut r, &reply).await;
                drop(permit);
            });
        }
    }))
}

async fn send<W: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(w: &mut BufReader<W>, v: &Value) -> std::io::Result<()> {
    let mut line = v.to_string();
    line.push('\n');
    let w = w.get_mut();
    w.write_all(line.as_bytes()).await?;
    w.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTN";
    const B: &str = "12D3KooWLRPJAA5o6BqpLWLZJsvTJDbYCfbGMHaGBo9RU4cvm4Sv";
    const C: &str = "12D3KooWQYhTNQdmr3ArTeUHRYzFg94BKyTkoWBDWez9kSCVe2Xo";

    #[tokio::test]
    async fn only_beacons_of_the_same_uplanet_signed_by_the_social_circle_are_sisters() {
        let dir = std::env::temp_dir().join(format!("astroportd-hello-p2p-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 2).unwrap();
        let t = now();
        let friend = "11".repeat(32);
        let stranger = "22".repeat(32);
        let at = i64::try_from(t).unwrap();
        let old = at - i64::try_from(BEACON_FRESH_SECS).unwrap() - 10;
        db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, ?3)", vec!["ff".repeat(32).into(), friend.clone().into(), at.into()]).await.unwrap();
        let beacon = |n: u8, who: &str, peer: &str, swarm: &str, when: i64| {
            let tags = json!([["station", peer], ["swarm_id", swarm]]).to_string();
            ("INSERT INTO nostr_events(id, pubkey, kind, created_at, content, sig, tags) VALUES (?1, ?2, 30850, ?3, '', '', ?4)", vec![format!("{n:064}").into(), who.to_owned().into(), when.into(), tags.into()])
        };
        for (sql, args) in [
            beacon(1, &friend, A, "g1X", at),         // sœur de confiance
            beacon(2, &stranger, B, "g1X", at),       // hostile : auteur inconnu qui annonce son PeerID
            beacon(3, &friend, C, "g1Autre", at),     // autre UPlanet
            beacon(4, &friend, B, "g1X", old),        // balise trop ancienne
            beacon(5, &friend, "12D3KooWmoi", "g1X", at), // soi-même (PeerID illisible de toute façon)
        ] {
            db.writer().execute(sql, args).await.unwrap();
        }
        assert_eq!(trusted(&db, "g1X", "12D3KooWmoi", t).await, vec![A.to_owned()]);
        assert!(trusted(&db, "g1X", A, t).await.is_empty(), "jamais soi-même");
        let _ = std::fs::remove_dir_all(dir);
    }
}
