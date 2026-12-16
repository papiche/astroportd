//! Événements privés confiés aux gardiens (3.13.2).
//!
//! Le pointeur du manifeste uCloud (kind 30078 `d = ucloud:manifest`, chiffré vers soi : CID **et clé** du manifeste) et la
//! liste des portefeuilles (30078 `d = uplanet/wallets`) ne vivent que sur la station du membre : le crawl ne rapatrie pas
//! les 30078, privés. Quand cette station brûle et que le membre n'avait pas d'autre relai, ses blobs reviennent de chez
//! ses gardiens mais restent illisibles faute de clé du manifeste (constat du scénario `lab/scenarios/perte_totale.py`).
//!
//! La station du membre confie donc à chaque gardien, à chaque changement, la dernière version signée de ces événements
//! (`op = keep`) ; le gardien les range (état local, `kv` [`KEPT`]) sans pouvoir les lire, et les rend (`op = kept`) dès
//! qu'une restauration lui est demandée. La nouvelle station vérifie la signature (celle du compte lui-même) et les range
//! comme s'ils venaient d'un relai : le plus récent l'emporte (`insert_event`). Une station d'une version antérieure
//! ignore ces deux messages ; rien ne change dans le format des paquets ni de l'index.

use astro_core::Audience;
use astro_crypto::nip59::Rumor;
use astro_dav::BlobStore;
use astro_dav::manifest;
use astro_facecloud::Outbox;
use astro_nostr_proto::{Event, kind};
use sha2::{Digest, Sha256};

use super::PrivateBackup;

/// Côté gardien : événement confié, clé `<gardien>:<propriétaire>:<d>`, valeur l'événement signé (JSON).
pub(super) const KEPT: &str = "backup_kept";
/// Côté propriétaire : empreinte des événements déjà confiés à un gardien, clé `<propriétaire>:<gardien>`.
pub(super) const KEPT_SENT: &str = "backup_kept_sent";
/// Les `d` confiés : le pointeur du manifeste, puis la liste des portefeuilles.
const KEPT_D: [&str; 2] = [manifest::D_TAG, crate::wallet_offer::D_TAG];
/// Taille au plus d'un événement confié (le pointeur fait quelques centaines d'octets, la liste quelques Kio).
const MAX_KEPT_BYTES: usize = 64 * 1024;

/// Un événement confiable : signé par `owner` lui-même, kind 30078, `d` attendu, taille bornée.
fn valid(event: &Event, owner: &str) -> Option<&'static str> {
    if event.pubkey != owner || event.kind != kind::APP_DATA || event.content.len() > MAX_KEPT_BYTES || event.verify().is_err() {
        return None;
    }
    let d = event.tag_value("d")?;
    KEPT_D.into_iter().find(|k| *k == d)
}

fn parse(rumor: &Rumor, owner: &str) -> Vec<(&'static str, Event)> {
    rumor
        .tags
        .iter()
        .filter(|t| t.first().map(String::as_str) == Some("event"))
        .filter_map(|t| t.get(1))
        .take(KEPT_D.len())
        .filter_map(|json| serde_json::from_str::<Event>(json).ok())
        .filter_map(|e| valid(&e, owner).map(|d| (d, e)))
        .collect()
}

impl<O: Outbox, B: BlobStore> PrivateBackup<O, B> {
    /// Côté propriétaire : confie au gardien `host` la dernière version des événements privés, si elle a changé.
    pub(super) async fn send_kept(&self, owner: &str, host: &str, at: i64) {
        let mut events = Vec::new();
        for d in KEPT_D {
            if let Some(e) = self.latest_event(owner, kind::APP_DATA, Some(d)).await {
                events.push(e);
            }
        }
        if events.is_empty() {
            return;
        }
        let fp = hex::encode(Sha256::digest(events.iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join(",")));
        let key = format!("{owner}:{host}");
        if self.kv_get(KEPT_SENT, &key).await.is_some_and(|(v, _)| v == fp) {
            return;
        }
        let tags: Vec<Vec<String>> = events.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|j| vec!["event".to_owned(), j]).collect();
        match self.control(owner, host, "keep", tags).await {
            Ok(()) => self.kv_put(KEPT_SENT, &key, &fp, at).await,
            Err(e) => {
                self.activity.publish_to(Audience::Captain, "alert", "backup", format!("sauvegarde : pointeur du manifeste non confié à …{} ({e})", &host[..8.min(host.len())]), None);
            }
        }
    }

    /// Côté gardien : range les événements que `sender` me confie (accord accepté seulement), le plus récent par `d`.
    pub(super) async fn store_kept(&self, me: &str, sender: &str, rumor: &Rumor, at: i64) {
        if self.pact_quota(sender, me).await == 0 {
            return;
        }
        for (d, event) in parse(rumor, sender) {
            let key = format!("{me}:{sender}:{d}");
            let newer = self.kv_get(KEPT, &key).await.and_then(|(v, _)| serde_json::from_str::<Event>(&v).ok()).is_none_or(|old| event.created_at > old.created_at);
            if newer && let Ok(json) = serde_json::to_string(&event) {
                self.kv_put(KEPT, &key, &json, at).await;
            }
        }
    }

    /// Côté gardien : rend à `owner`, qui se restaure ailleurs, les événements qu'il m'a confiés.
    pub(super) async fn return_kept(&self, me: &str, owner: &str) {
        let mut tags = Vec::new();
        for d in KEPT_D {
            if let Some((json, _)) = self.kv_get(KEPT, &format!("{me}:{owner}:{d}")).await {
                tags.push(vec!["event".to_owned(), json]);
            }
        }
        if tags.is_empty() {
            return;
        }
        if let Err(e) = self.control(me, owner, "kept", tags).await {
            self.activity.publish_to(Audience::Captain, "alert", "backup", format!("restauration d'un ami : pointeur du manifeste non rendu ({e})"), None);
        }
    }

    /// Côté propriétaire, en restauration : range les événements rendus (signés par le compte), puis tente le manifeste.
    pub(super) async fn adopt_kept(&self, me: &str, rumor: &Rumor, at: i64) {
        if self.kv_get("restore", me).await.is_none() {
            return; // aucune restauration demandée : rien à reprendre
        }
        let events = parse(rumor, me);
        if events.is_empty() {
            return;
        }
        let stored = self
            .db
            .writer()
            .transaction(move |tx| {
                for (_, event) in &events {
                    astro_db::events::insert_event(tx, event)?;
                }
                Ok(())
            })
            .await;
        if let Err(e) = stored {
            self.activity.publish_to(Audience::Captain, "alert", "backup", format!("restauration : pointeur du manifeste non rangé ({e})"), None);
            return;
        }
        self.keep_origin(me, at).await;
        self.try_restore_manifest(me, at).await;
    }
}

#[cfg(test)]
pub(super) fn parse_for_test(rumor: &Rumor, owner: &str) -> Vec<(&'static str, Event)> {
    parse(rumor, owner)
}
