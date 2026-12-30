//! Envoi des enveloppes NIP-59 (partages de fichiers, photos de FaceCloud) **à la station de l'ami**.
//!
//! Le relai d'un ami qui vit sur une autre station n'est pas forcément dans `--relay`. La station d'accueil de
//! l'ami est donc cherchée d'abord (`home_station` de son DID, répliqué par le crawl N¹/N²), puis jointe par le maillage
//! (`/x/strfry-<PeerID>`, adresse publique en repli) ; les relais de `--relay` passent ensuite. L'envoi réussit dès qu'un
//! relai accepte l'enveloppe : celui de l'ami accepte un gift wrap adressé à un MULTIPASS qu'il héberge, sans authentification.
//!
//! Station d'accueil inconnue (un compte jamais croisé, la station NODE d'un inconnu qui se rétablit) : les stations de l'essaim
//! sont essayées à la suite ([`MAX_SWARM_TRIES`] au plus). Seule celle qui héberge le destinataire accepte l'enveloppe ; les autres
//! la refusent sans la garder, et elle reste illisible pour toutes.
//!
//! **File d'attente** (`outbox_later`, état local) : un relai n'admet que quelques enveloppes d'une même station par minute
//! (`gift_wrap_burst`, `gift_wrap_per_minute` d'astro-relay). Un envoi de cent photos dépasse vite ce débit : la suite est rangée
//! et part une à une ([`MeshOutbox::run`]), même après un redémarrage. On reste sous le débit admis pour laisser passer ce qui
//! ne peut pas attendre : messages, appels, présence et assistance prennent [`Outbox::send_now`], qui ne met rien en file.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use astro_db::Db;
use astro_facecloud::{Outbox, OutboxError};
use astro_nostr_proto::Event;
use rusqlite::OptionalExtension;

use crate::p2p_relay::P2pRelayClient;

/// Stations de l'essaim essayées au plus quand la station d'accueil du destinataire est inconnue.
pub const MAX_SWARM_TRIES: usize = 32;

/// Enveloppes remises à une même station en une minute avant de mettre la suite en file (elle en admet dix).
const DIRECT_PER_MINUTE: usize = 6;
/// Une enveloppe en file part toutes les huit secondes par station : 7,5 par minute sur les dix admises.
pub const PACE: Duration = Duration::from_secs(8);
/// Enveloppes en file au plus pour une station ; au-delà, l'envoi est refusé et dit.
const MAX_QUEUED: i64 = 5000;
/// Une enveloppe que la station n'a pas prise en sept jours est abandonnée.
const KEEP_SECS: i64 = 7 * 86_400;
/// Attente la plus longue entre deux essais d'une station injoignable.
const MAX_HOLD: Duration = Duration::from_secs(3600);

/// Ce que cette station sait du débit des autres (mémoire vive : au pire, un refus de plus après un redémarrage).
#[derive(Default)]
struct Pace {
    /// Destinataire → cible qui a pris (ou freiné) sa dernière enveloppe : elle l'héberge.
    routes: HashMap<String, String>,
    /// Cible → instants des enveloppes prises depuis une minute.
    recent: HashMap<String, VecDeque<Instant>>,
    /// Cible injoignable → essais ratés de suite, et pas avant.
    hold: HashMap<String, (u32, Instant)>,
}

impl Pace {
    fn took(&mut self, recipient: &str, target: &str) {
        if self.routes.len() > 2000 {
            self.routes.clear();
        }
        self.routes.insert(recipient.to_owned(), target.to_owned());
        self.recent.entry(target.to_owned()).or_default().push_back(Instant::now());
        self.hold.remove(target);
    }

    fn busy(&mut self, target: &str) -> bool {
        let Some(times) = self.recent.get_mut(target) else { return false };
        while times.front().is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
            times.pop_front();
        }
        times.len() >= DIRECT_PER_MINUTE
    }
}

fn is_rate_limited(message: &str) -> bool {
    message.starts_with("rate-limited")
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Boîte d'envoi par le maillage.
pub struct MeshOutbox {
    db: Arc<Db>,
    client: Arc<P2pRelayClient>,
    fixed: Vec<String>,
    swarm_dir: Option<PathBuf>,
    pace: Mutex<Pace>,
}

impl MeshOutbox {
    /// `fixed` : relais de `--relay`, essayés après la station d'accueil du destinataire.
    pub fn new(db: Arc<Db>, client: Arc<P2pRelayClient>, fixed: Vec<String>, swarm_dir: Option<PathBuf>) -> Self {
        Self { db, client, fixed, swarm_dir, pace: Mutex::default() }
    }

    /// Cibles à essayer, la station d'accueil d'abord.
    async fn targets(&self, recipient: &str) -> Vec<String> {
        let hex = recipient.to_owned();
        let home: Option<String> = self.db.readers().read(move |c| Ok(c.query_row("SELECT home_station FROM identities WHERE hex = ?1", [hex], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())).await.ok().flatten();
        let mut out = Vec::new();
        let dir = self.swarm_dir.clone();
        let peers = match dir {
            Some(dir) => tokio::task::spawn_blocking(move || astro_sync::read_peers(&dir)).await.unwrap_or_default(),
            None => Vec::new(),
        };
        // Une station de l'essaim se reconnaît aussi à sa clé NODE (`NODEHEX` de son 12345.json) : réponse adressée à la station même.
        let node = peers.iter().find(|p| p.node_hex.as_deref() == Some(recipient));
        let known = home.is_some() || node.is_some();
        if let Some(p) = node {
            out.push(p.target());
        }
        if let (Some(home), true) = (home, self.swarm_dir.is_some()) {
            let node_id = home.split(':').next().unwrap_or_default().to_owned();
            // La station est connue du maillage par son PeerID même quand son 12345.json manque : le tunnel suffit.
            out.push(peers.iter().find(|p| p.node_id == node_id).map_or_else(|| format!("p2p://{node_id}"), astro_sync::Peer::target));
        }
        // NIP-65 : sinon (ou en plus), les relais de LECTURE annoncés par le destinataire (kind 10002).
        for url in read_relays_of(&self.db, recipient).await {
            if !out.contains(&url) {
                out.push(url);
            }
        }
        for fixed in &self.fixed {
            if !out.contains(fixed) {
                out.push(fixed.clone());
            }
        }
        if !known {
            for target in peers.iter().take(MAX_SWARM_TRIES).map(astro_sync::Peer::target) {
                if !out.contains(&target) {
                    out.push(target);
                }
            }
        }
        out
    }
}

/// Relais de lecture annoncés par un compte (NIP-65, dernier kind 10002 connu).
pub async fn read_relays_of(db: &Db, hex: &str) -> Vec<String> {
    let hex = hex.to_owned();
    let tags: Option<String> = db.readers().read(move |c| Ok(c.query_row("SELECT tags FROM nostr_events WHERE pubkey = ?1 AND kind = 10002 ORDER BY created_at DESC LIMIT 1", [hex], |r| r.get::<_, String>(0)).optional()?)).await.ok().flatten();
    let listed: Vec<Vec<String>> = tags.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    astro_nostr_proto::relay_list::parse(&listed).into_iter().filter(|e| e.read).map(|e| e.url).collect()
}

impl MeshOutbox {
    /// Lit `filter` chez la station de `author` (sa station d'accueil d'abord, puis ses relais de lecture et `--relay` ;
    /// quatre cibles au plus : une lecture ne balaie pas l'essaim). Le défi NIP-42 est signé par `signer`, le membre qui lit :
    /// le relai de l'ami décide lui-même de ce qu'il lui montre (ses vidéos ne vont qu'à son cercle N¹). Rend la première
    /// réponse non vide (une autre station répond « rien » sans mentir), vide si toutes ont répondu vide, l'erreur sinon.
    pub async fn fetch_as(&self, author: &str, filter: &astro_nostr_proto::Filter, signer: astro_sync::Signer) -> Result<Vec<Event>, String> {
        let (mut failures, mut answered) = (Vec::new(), false);
        for target in self.targets(author).await.into_iter().take(4) {
            match self.client.fetch_signed(&target, filter, signer.clone()).await {
                Ok(events) if !events.is_empty() => return Ok(events),
                Ok(_) => answered = true,
                Err(e) => failures.push(format!("{target} : {e}")),
            }
        }
        if answered {
            return Ok(Vec::new());
        }
        if failures.is_empty() {
            failures.push("aucune station d'accueil connue".to_owned());
        }
        Err(failures.join(" ; "))
    }
}

impl MeshOutbox {
    /// Synchronise `local` (événements de `author` déjà connus) avec sa station d'accueil (Negentropy, NIP-77) : seuls les
    /// nouveaux événements voyagent, et ceux qu'il a supprimés sont signalés. Sa station d'accueil seule fait foi ; sans
    /// elle (inconnue ou injoignable), lecture complète par [`MeshOutbox::fetch_as`] et différence calculée ici.
    pub async fn sync_as(&self, author: &str, filter: &astro_nostr_proto::Filter, local: &[(u64, String)], signer: astro_sync::Signer) -> Result<astro_sync::SyncResult, String> {
        let home: Option<String> = {
            let hex = author.to_owned();
            self.db.readers().read(move |c| Ok(c.query_row("SELECT home_station FROM identities WHERE hex = ?1", [hex], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())).await.ok().flatten()
        };
        if let Some(home) = home {
            let target = format!("p2p://{}", home.split(':').next().unwrap_or_default());
            if let Ok(r) = self.client.sync_signed(&target, filter, local, signer.clone()).await {
                return Ok(r);
            }
        }
        let events = self.fetch_as(author, filter, signer).await?;
        let theirs: std::collections::HashSet<&str> = events.iter().map(|e| e.id.as_str()).collect();
        let mine: std::collections::HashSet<&str> = local.iter().map(|(_, id)| id.as_str()).collect();
        let gone = local.iter().filter(|(_, id)| !theirs.contains(id.as_str())).map(|(_, id)| id.clone()).collect();
        let missing = events.iter().filter(|e| !mine.contains(e.id.as_str())).cloned().collect();
        Ok(astro_sync::SyncResult { missing, gone, negentropy: false })
    }
}

impl Outbox for MeshOutbox {
    async fn send(&self, recipient_hex: &str, wrap: Event) -> Result<(), OutboxError> {
        self.deliver(recipient_hex, wrap, None, true).await
    }

    async fn send_now(&self, recipient_hex: &str, wrap: Event) -> Result<(), OutboxError> {
        self.deliver(recipient_hex, wrap, None, false).await
    }

    async fn send_at(&self, recipient_hex: &str, wrap: Event, home: &str) -> Result<(), OutboxError> {
        self.deliver(recipient_hex, wrap, Some(home), false).await
    }
}

impl MeshOutbox {
    /// Seulement la station `home` (son PeerID) quand elle est donnée : un repli vers les autres cibles livrerait le message
    /// ailleurs (à la nouvelle station elle-même) et le dirait parti ; sinon les cibles habituelles du destinataire.
    /// `may_wait` : une station qui freine (ou qu'on a déjà assez sollicitée) reçoit l'enveloppe plus tard, par la file.
    async fn deliver(&self, recipient_hex: &str, wrap: Event, home: Option<&str>, may_wait: bool) -> Result<(), OutboxError> {
        if may_wait {
            let route = self.pace().routes.get(recipient_hex).cloned();
            if let Some(target) = route {
                if self.pace().busy(&target) || self.queued(&target).await > 0 {
                    return self.queue(&target, recipient_hex, &wrap).await;
                }
            }
        }
        let targets = match home {
            Some(h) => h.split_once(':').map(|(peer, _)| vec![format!("p2p://{peer}")]).unwrap_or_default(),
            None => self.targets(recipient_hex).await,
        };
        let mut failures = Vec::new();
        let mut slowed = None;
        for target in targets {
            match self.client.publish(&target, &wrap).await {
                Ok((true, _)) => {
                    self.pace().took(recipient_hex, &target);
                    return Ok(());
                }
                Ok((false, message)) if may_wait && is_rate_limited(&message) => {
                    // Une station ne freine que ce qu'elle accepterait : elle héberge le destinataire, inutile de chercher ailleurs.
                    let station = target.starts_with("p2p://");
                    slowed.get_or_insert(target);
                    if station {
                        break;
                    }
                }
                Ok((false, message)) => failures.push(format!("{target} : {message}")),
                Err(e) => failures.push(format!("{target} : {e}")),
            }
        }
        if let Some(target) = slowed {
            self.pace().routes.insert(recipient_hex.to_owned(), target.clone());
            return self.queue(&target, recipient_hex, &wrap).await;
        }
        if failures.is_empty() {
            failures.push("aucune station d'accueil connue pour ce destinataire et aucun relai (--relay)".to_owned());
        }
        Err(OutboxError(format!("enveloppe pour {}… non livrée ({})", &recipient_hex[..8.min(recipient_hex.len())], failures.join(" ; "))))
    }

    fn pace(&self) -> std::sync::MutexGuard<'_, Pace> {
        self.pace.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Enveloppes en file pour `target`.
    pub async fn queued(&self, target: &str) -> i64 {
        let target = target.to_owned();
        self.db.readers().read(move |c| Ok(c.query_row("SELECT COUNT(*) FROM outbox_later WHERE target = ?1", [target], |r| r.get(0))?)).await.unwrap_or(0)
    }

    async fn queue(&self, target: &str, recipient: &str, wrap: &Event) -> Result<(), OutboxError> {
        if self.queued(target).await >= MAX_QUEUED {
            return Err(OutboxError("trop d'envois attendent déjà pour cette station : réessayez plus tard".into()));
        }
        let json = serde_json::to_string(wrap).map_err(|e| OutboxError(e.to_string()))?;
        self.db
            .writer()
            .execute(
                "INSERT OR IGNORE INTO outbox_later(id, target, recipient, wrap, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                vec![wrap.id.clone().into(), target.to_owned().into(), recipient.to_owned().into(), json.into(), now().into()],
            )
            .await
            .map(|_| ())
            .map_err(|e| OutboxError(format!("mise en file impossible : {e}")))
    }

    /// Fait avancer la file jusqu'à l'arrêt : une enveloppe par station toutes les [`PACE`].
    pub async fn run(self: Arc<Self>, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(PACE);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stop.changed() => return,
                _ = tick.tick() => {}
            }
            tokio::select! {
                _ = stop.changed() => return,
                () = self.clone().pump() => {}
            }
        }
    }

    /// Un passage : la plus ancienne enveloppe de chaque station joignable, toutes à la fois (une station muette ne retarde
    /// pas les autres). Une enveloppe envoyée deux fois porte le même identifiant : le relai n'en garde qu'une.
    pub async fn pump(self: Arc<Self>) {
        let expired = now() - KEEP_SECS;
        match self.db.writer().execute("DELETE FROM outbox_later WHERE created_at < ?1", vec![expired.into()]).await {
            Ok(o) if o.changes > 0 => eprintln!("envois entre stations : {} enveloppe(s) abandonnée(s), station injoignable depuis sept jours", o.changes),
            Ok(_) => {}
            Err(e) => eprintln!("envois entre stations : file illisible : {e}"),
        }
        // SQLite rend les colonnes de la ligne qui porte le MIN.
        let next: Vec<(i64, String, String, String)> = self
            .db
            .readers()
            .read(|c| {
                let mut stmt = c.prepare("SELECT MIN(n), target, recipient, wrap FROM outbox_later GROUP BY target")?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .unwrap_or_default();
        let mut sends = tokio::task::JoinSet::new();
        for (n, target, recipient, wrap) in next {
            if self.pace().hold.get(&target).is_some_and(|(_, until)| Instant::now() < *until) {
                continue;
            }
            let me = self.clone();
            sends.spawn(async move { me.send_queued(n, &target, &recipient, &wrap).await });
        }
        while sends.join_next().await.is_some() {}
    }

    async fn send_queued(&self, n: i64, target: &str, recipient: &str, wrap: &str) {
        let done = match serde_json::from_str::<Event>(wrap) {
            Err(_) => true,
            Ok(wrap) => match self.client.publish(target, &wrap).await {
                Ok((true, _)) => {
                    self.pace().took(recipient, target);
                    true
                }
                Ok((false, message)) if is_rate_limited(&message) => false,
                Ok((false, message)) => {
                    eprintln!("envois entre stations : enveloppe refusée par {target} : {message}");
                    // Le destinataire a pu changer de station : le prochain envoi la cherchera de nouveau.
                    self.pace().routes.remove(recipient);
                    true
                }
                Err(_) => {
                    let mut pace = self.pace();
                    let tries = pace.hold.get(target).map_or(0, |(t, _)| *t);
                    let wait = (PACE * 2u32.saturating_pow(tries.min(10))).min(MAX_HOLD);
                    pace.hold.insert(target.to_owned(), (tries + 1, Instant::now() + wait));
                    false
                }
            },
        };
        if done {
            if let Err(e) = self.db.writer().execute("DELETE FROM outbox_later WHERE n = ?1", vec![n.into()]).await {
                eprintln!("envois entre stations : enveloppe partie mais encore en file : {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use astro_nostr_proto::UnsignedEvent;

    use super::*;

    #[tokio::test]
    async fn an_unknown_recipient_is_tried_on_the_swarm_and_a_node_key_reaches_its_own_station() {
        let dir = std::env::temp_dir().join(format!("astroportd-swarm-try-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (peer, node) in [("12D3KooWAaaa", "a1"), ("12D3KooWBbbb", "b2")] {
            std::fs::create_dir_all(dir.join("swarm").join(peer)).unwrap();
            std::fs::write(dir.join("swarm").join(peer).join("12345.json"), format!(r#"{{"NODEHEX":"{}"}}"#, node.repeat(32))).unwrap();
        }
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let client = Arc::new(P2pRelayClient::new(astro_sync::WsClient::new(std::time::Duration::from_secs(1)), None));
        let outbox = MeshOutbox::new(db.clone(), client, vec!["wss://fixe.example".into()], Some(dir.join("swarm")));
        assert_eq!(outbox.targets(&"cc".repeat(32)).await, ["wss://fixe.example", "p2p://12D3KooWAaaa", "p2p://12D3KooWBbbb"], "inconnu : le relai fixe, puis l'essaim");
        assert_eq!(outbox.targets(&"b2".repeat(32)).await, ["p2p://12D3KooWBbbb", "wss://fixe.example"], "clé NODE : sa station, sans balayer l'essaim");
        // Station d'accueil connue : pas de balayage.
        db.writer().execute("INSERT INTO identities(hex, role, hosted, home_station) VALUES (?1, 'multipass', 0, ?2)", vec!["dd".repeat(32).into(), format!("12D3KooWAaaa:{}", "a1".repeat(32)).into()]).await.unwrap();
        assert_eq!(outbox.targets(&"dd".repeat(32)).await, ["p2p://12D3KooWAaaa", "wss://fixe.example"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_latest_nip65_list_gives_the_read_relays_only() {
        let dir = std::env::temp_dir().join(format!("astroportd-nip65-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 2).unwrap();
        let sign = |at: u64, tags: Vec<Vec<String>>| UnsignedEvent { created_at: at, kind: 10_002, tags, content: String::new() }.sign(&[7; 32]).unwrap();
        let r = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let hex = astro_nostr_proto::pubkey_of(&[7; 32]).unwrap();
        assert!(read_relays_of(&db, &hex).await.is_empty(), "aucune liste connue");
        for e in [sign(1_800_000_000, vec![r(&["r", "wss://vieux.example"])]), sign(1_800_000_100, vec![r(&["r", "wss://lit.example", "read"]), r(&["r", "wss://ecrit.example", "write"]), r(&["r", "wss://les-deux.example"])])] {
            db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.unwrap();
        }
        assert_eq!(read_relays_of(&db, &hex).await, ["wss://lit.example", "wss://les-deux.example"]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
