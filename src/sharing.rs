//! Envoyer des fichiers de son uCloud à des **proches** (double suivi), sur cette station ou sur une autre.
//!
//! - ami hébergé **ici** : le fichier est rangé directement chez lui (`/Partages/De_<vous>/`), même blob, même clé ;
//! - ami hébergé **ailleurs** : un message fichier (NIP-17) emballé en NIP-59 part vers la station de l'ami
//!   ([`crate::mesh_outbox::MeshOutbox`]) ; sa station rapatrie le blob chiffré par le maillage ([`crate::share_inbox`]),
//!   sans kubo.
//!
//! Seuls les proches **réciproques** reçoivent : un envoi à quelqu'un qui ne vous suit pas est refusé avec sa raison. Le
//! destinataire garde la main : sa porte « Me envoyer des fichiers » ([`crate::proximity::may`]) s'applique de la même façon
//! qu'il soit hébergé ici (vérifiée à l'envoi) ou ailleurs (vérifiée par sa station, [`crate::share_inbox`]).
//!
//! Traçabilité : chaque fichier remis est noté chez l'expéditeur (`kv`, portée [`SENT_SCOPE`], clé `<moi>:<proche>:<cid>`,
//! état local effacé avec le compte) ; ce qu'on a reçu porte `shared_by` dans son entrée. [`exchanges`] réunit les deux pour
//! la fiche d'une personne du carnet.

use std::sync::Arc;

use astro_crypto::KeySource;
use astro_crypto::nip59::{Rumor, gift_wrap};
use astro_dav::ManifestPublisher;
use astro_dav::adopt::{SharedFile, sender_label};
use astro_db::Db;
use astro_facecloud::Outbox;
use astro_nostr_proto::kind;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

/// Fichiers au plus par envoi.
pub const MAX_FILES: usize = 200;
/// Destinataires au plus par envoi.
pub const MAX_FRIENDS: usize = 50;
/// Portée `kv` du journal des fichiers remis (état local de l'expéditeur).
pub const SENT_SCOPE: &str = "share_sent";
/// Fichiers au plus dans chaque sens, pour une fiche.
pub const MAX_EXCHANGES: usize = 60;

/// Un proche réciproque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Friend {
    /// Clé Nostr.
    pub hex: String,
    /// Nom affiché : profil Nostr, sinon email, sinon début de la clé.
    pub label: String,
    /// Hébergé sur cette station.
    pub hosted: bool,
    /// Son cercle chez l'expéditeur (1 Contact … 5 Famille), connu de lui seul.
    pub level: u8,
}

/// Fichiers (et contenu des dossiers) de `owner` désignés par `paths`, avec ce qu'il faut pour les envoyer : chemin et
/// fichier chiffré (CID, clé). Les chemins qui n'existent pas, ou qui ne sont pas à `owner`, ne rendent rien.
pub async fn resolve_files(db: &Db, owner: &str, paths: &[String]) -> Result<Vec<(String, SharedFile)>, String> {
    let (o, paths) = (owner.to_owned(), paths.to_vec());
    db.readers()
        .read(move |c| {
            let mut out = Vec::new();
            for p in &paths {
                let like = format!("{}/%", p.trim_end_matches('/').replace('%', "\\%").replace('_', "\\_"));
                let mut stmt = c.prepare(
                    "SELECT e.path, e.cid, COALESCE(e.mime, 'application/octet-stream'), COALESCE(e.size, 0), COALESCE(e.sha_plain, ''), k.key_hex \
                     FROM ucloud_entries e JOIN ucloud_keyring k ON k.owner_hex = e.owner_hex AND k.cid = e.cid \
                     WHERE e.owner_hex = ?1 AND e.type = 'file' AND e.cid IS NOT NULL AND (e.path = ?2 OR e.path LIKE ?3 ESCAPE '\\') ORDER BY e.path LIMIT ?4",
                )?;
                let rows = stmt.query_map(rusqlite::params![o, p, like, i64::try_from(MAX_FILES + 1).unwrap_or(i64::MAX)], |r| {
                    let path: String = r.get(0)?;
                    let name = astro_dav::vfs::name_of(&path).to_owned();
                    Ok((path, SharedFile { cid: r.get(1)?, mime: r.get(2)?, size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0), sha_plain: r.get(4)?, key_hex: r.get(5)?, name }))
                })?;
                for row in rows {
                    let row = row?;
                    // Le coffre de mots de passe ne part jamais, même en désignant `/` ou `/_/Coffre`.
                    if !astro_dav::vfs::is_vault(&row.0) {
                        out.push(row);
                    }
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())
}

/// Note chez `owner` que `file` est parti vers `friend` (`via` : `local`, remis ; `maillage`, confié à sa station).
async fn record_sent(db: &Db, owner: &str, friend: &str, file: &SharedFile, via: &str, at: i64) {
    let value = json!({ "name": file.name, "size": file.size, "mime": file.mime, "via": via, "at": at }).to_string();
    let _ = db
        .writer()
        .execute(
            "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            vec![SENT_SCOPE.to_owned().into(), format!("{owner}:{friend}:{}", file.cid).into(), value.into(), at.into()],
        )
        .await;
}

/// Fichiers échangés entre `owner` et `other` : reçus de lui (rangés chez `owner`, `shared_by`) et remis par `owner`
/// (journal [`SENT_SCOPE`]), les plus récents d'abord, [`MAX_EXCHANGES`] au plus dans chaque sens. Aucun contenu, aucune clé.
pub async fn exchanges(db: &Db, owner: &str, other: &str) -> Result<Value, String> {
    let (o, p) = (owner.to_owned(), other.to_owned());
    db.readers()
        .read(move |c| {
            let lim = i64::try_from(MAX_EXCHANGES).unwrap_or(60);
            let mut st = c.prepare(
                "SELECT path, COALESCE(size, 0), COALESCE(mime, ''), COALESCE(mtime, 0) FROM ucloud_entries \
                 WHERE owner_hex = ?1 AND type = 'file' AND json_extract(data, '$.shared_by') = ?2 ORDER BY mtime DESC LIMIT ?3",
            )?;
            let received = st
                .query_map(rusqlite::params![o, p, lim], |r| {
                    let path: String = r.get(0)?;
                    Ok(json!({ "name": astro_dav::vfs::name_of(&path), "dir": astro_dav::vfs::parent_of(&path), "path": path, "size": r.get::<_, i64>(1)?, "mime": r.get::<_, String>(2)?, "at": r.get::<_, i64>(3)? }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let like = format!("{o}:{p}:%");
            let mut st = c.prepare("SELECT value FROM kv WHERE scope = ?1 AND key LIKE ?2 ORDER BY updated_at DESC LIMIT ?3")?;
            let sent = st
                .query_map(rusqlite::params![SENT_SCOPE, like, lim], |r| r.get::<_, String>(0))?
                .filter_map(|v| v.ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()))
                .collect::<Vec<_>>();
            Ok(json!({ "received": received, "sent": sent }))
        })
        .await
        .map_err(|e| e.to_string())
}

/// Nombre de fichiers échangés par personne depuis `since` : `(reçus, remis)`, pour les étages de la tour des cercles.
pub fn exchange_counts(c: &rusqlite::Connection, owner: &str, since: i64) -> rusqlite::Result<std::collections::HashMap<String, (i64, i64)>> {
    let mut out: std::collections::HashMap<String, (i64, i64)> = std::collections::HashMap::new();
    let mut st = c.prepare("SELECT json_extract(data, '$.shared_by'), COUNT(*) FROM ucloud_entries WHERE owner_hex = ?1 AND type = 'file' AND origin = 'friend-share' AND mtime >= ?2 GROUP BY 1")?;
    for r in st.query_map(rusqlite::params![owner, since], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?)))? {
        if let (Some(who), n) = r? {
            out.entry(who).or_default().0 += n;
        }
    }
    let prefix = format!("{owner}:");
    let mut st = c.prepare("SELECT key FROM kv WHERE scope = ?1 AND key LIKE ?2 AND updated_at >= ?3")?;
    for k in st.query_map(rusqlite::params![SENT_SCOPE, format!("{prefix}%"), since], |r| r.get::<_, String>(0))? {
        if let Some(who) = k?.strip_prefix(&prefix).and_then(|rest| rest.split(':').next()).map(str::to_owned) {
            out.entry(who).or_default().1 += 1;
        }
    }
    Ok(out)
}

/// Envoi de fichiers.
pub struct Sharing<O: Outbox> {
    db: Arc<Db>,
    keys: Arc<dyn KeySource>,
    outbox: Arc<O>,
    publisher: Option<ManifestPublisher>,
    station_peer: Option<String>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

impl<O: Outbox> Sharing<O> {
    /// `station_peer` : PeerID de cette station, indiqué au destinataire pour rapatrier le blob au bon endroit.
    pub fn new(db: Arc<Db>, keys: Arc<dyn KeySource>, outbox: Arc<O>, publisher: Option<ManifestPublisher>, station_peer: Option<String>) -> Self {
        Self { db, keys, outbox, publisher, station_peer }
    }

    /// Proches réciproques de `owner` : il les suit (niveau 1) et ils le suivent (leur dernière liste de contacts).
    pub async fn friends(&self, owner: &str) -> Result<Vec<Friend>, String> {
        let o = owner.to_owned();
        let rows = self.db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare(
                    "SELECT g.pubkey, COALESCE((SELECT hosted FROM identities i WHERE i.hex = g.pubkey), 0), \
                            (SELECT email FROM identities i WHERE i.hex = g.pubkey), \
                            (SELECT json_extract(e.content, '$.name') FROM nostr_events e WHERE e.pubkey = g.pubkey AND e.kind = 0 ORDER BY e.created_at DESC LIMIT 1) \
                     FROM social_graph g WHERE g.owner_hex = ?1 AND g.level = 1 \
                       AND EXISTS (SELECT 1 FROM nostr_events k JOIN nostr_tags t ON t.event_id = k.seq WHERE k.kind = 3 AND k.pubkey = g.pubkey AND t.name = 'p' AND t.value = ?1) \
                     ORDER BY 1",
                )?;
                let rows = stmt
                    .query_map([&o], |r| {
                        let (hex, hosted, email, name): (String, i64, Option<String>, Option<String>) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
                        let label = name.filter(|n| !n.trim().is_empty()).or_else(|| email.map(|e| e.split('@').next().unwrap_or_default().to_owned())).filter(|l| !l.is_empty()).unwrap_or_else(|| hex.chars().take(8).collect());
                        Ok(Friend { hex, label, hosted: hosted == 1, level: crate::proximity::default_level(true) })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .map_err(|e| e.to_string())?;
        // Cercles illisibles : le niveau par défaut (Ami) reste, l'envoi n'en dépend pas.
        let ranks = crate::proximity::load(&self.db, self.keys.as_ref(), owner).await.map(|r| r.0).unwrap_or_default();
        let mut rows = rows;
        for f in &mut rows {
            if let Some(l) = ranks.get(&f.hex) {
                f.level = *l;
            }
        }
        // Du plus proche au plus lointain, puis par nom : l'envoi se pense par cercle.
        rows.sort_by(|a, b| b.level.cmp(&a.level).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())));
        Ok(rows)
    }

    /// [`exchanges`] avec `other`, plus ses portes chez `owner` (`doors` : `chat`, `call`, `files`), décidées par les cercles
    /// et les seuils d'`owner` seulement : ce que la fiche du carnet montre, sans rien dire de ce que l'autre a choisi.
    pub async fn exchanges_with_doors(&self, owner: &str, other: &str) -> Result<Value, String> {
        let mut out = exchanges(&self.db, owner, other).await?;
        let mut doors = serde_json::Map::new();
        for (right, _, _) in crate::proximity::RIGHTS {
            doors.insert(right.to_owned(), json!(crate::proximity::may(&self.db, self.keys.as_ref(), owner, other, right).await));
        }
        out["doors"] = Value::Object(doors);
        Ok(out)
    }

    /// Message fichier (NIP-17, kind 15) emballé en NIP-59 pour `friend`, avec l'indication de la station qui détient le blob.
    fn wrap_for(&self, secret: &[u8; 32], owner: &str, friend: &str, file: &SharedFile, library: Option<&str>, chain_json: Option<String>) -> Result<astro_nostr_proto::Event, String> {
        let mut tags = vec![
            vec!["p".to_owned(), friend.to_owned()],
            vec!["file-type".into(), file.mime.clone()],
            vec!["encryption-algorithm".into(), "uenc-v2".into()],
            vec!["decryption-key".into(), file.key_hex.clone()],
            vec!["cid".into(), file.cid.clone()],
            vec!["ox".into(), file.sha_plain.clone()],
            vec!["size".into(), file.size.to_string()],
            vec!["name".into(), file.name.clone()],
        ];
        if let Some(peer) = &self.station_peer {
            tags.push(vec!["station".into(), peer.clone()]);
        }
        // Copie de médiathèque : le dossier d'origine, pour que l'ami la range au même endroit (vérifié chez lui).
        if let Some(dir) = library {
            tags.push(vec!["dir".into(), dir.to_owned()]);
        }
        // Chaîne de partage N¹ (Lot 1b) : chiffrée dans l'enveloppe NIP-59, jamais exposée en clair.
        if let Some(chain) = chain_json {
            tags.push(vec![crate::cascade_share::SHARE_CHAIN_TAG.into(), chain]);
        }
        let rumor = Rumor { pubkey: owner.to_owned(), created_at: u64::try_from(now()).unwrap_or(0), kind: kind::FILE, tags, content: format!("ipfs://{}", file.cid) };
        gift_wrap(secret, friend, &rumor, rumor.created_at).map_err(|_| "emballage NIP-59 impossible".to_owned())
    }

    /// Enveloppes de `files` pour `friend`, **remises à sa station** qui les demande (invitation acceptée, page par page) plutôt que
    /// poussées sur son relai : il n'admet que quelques enveloppes d'inconnu par minute. Rend aussi la première erreur.
    pub async fn wraps(&self, owner: &str, friend: &str, files: &[SharedFile]) -> (Vec<astro_nostr_proto::Event>, Option<String>) {
        let Some(secret) = self.keys.secret(owner) else { return (Vec::new(), Some("clé du compte indisponible : envoi impossible".into())) };
        let (mut out, mut first) = (Vec::new(), None);
        let ts = now();
        for file in files {
            let chain_json = crate::cascade_share::extend_for_send(&self.db, owner, &secret, friend, file, None, ts).await.and_then(|c| serde_json::to_string(&c).ok());
            match self.wrap_for(&secret, owner, friend, file, None, chain_json) {
                Ok(wrap) => {
                    out.push(wrap);
                    record_sent(&self.db, owner, friend, file, "maillage", ts).await;
                }
                Err(e) => first = first.or(Some(e)),
            }
        }
        (out, first)
    }

    /// Envoie `files` de `owner` à `friend`, hébergé **ailleurs**, sans vérifier le suivi réciproque : l'appelant (une invitation
    /// acceptée) vient de l'établir. Rend `(envoyés, première erreur)`.
    pub async fn deliver_remote(&self, owner: &str, friend: &str, files: &[SharedFile]) -> (usize, Option<String>) {
        let Some(secret) = self.keys.secret(owner) else { return (0, Some("clé du compte indisponible : envoi impossible".into())) };
        let (mut sent, mut first, mut failed) = (0usize, None, 0);
        let ts = now();
        for file in files {
            // Station injoignable : inutile d'attendre un délai par fichier.
            if failed >= 3 {
                break;
            }
            let chain_json = crate::cascade_share::extend_for_send(&self.db, owner, &secret, friend, file, None, ts)
                .await
                .and_then(|c| serde_json::to_string(&c).ok());
            let result = match self.wrap_for(&secret, owner, friend, file, None, chain_json) {
                Ok(wrap) => self.outbox.send(friend, wrap).await.map_err(|e| e.to_string()),
                Err(e) => Err(e),
            };
            match result {
                Ok(()) => {
                    sent += 1;
                    failed = 0;
                    record_sent(&self.db, owner, friend, file, "maillage", ts).await;
                }
                Err(e) => {
                    failed += 1;
                    first = first.or(Some(e));
                }
            }
        }
        (sent, first)
    }

    /// Fichiers (et contenu des dossiers) désignés par `paths`, avec ce qu'il faut pour les envoyer.
    async fn files(&self, owner: &str, paths: &[String]) -> Result<Vec<(String, SharedFile)>, String> {
        resolve_files(&self.db, owner, paths).await
    }

    /// Envoie `paths` à chacun de `friends`. Rend, par ami, ce qui est parti ou la raison du refus.
    pub async fn send(&self, owner: &str, paths: &[String], friends: &[String]) -> Result<Value, String> {
        self.send_with(owner, paths, friends, false).await
    }

    /// Comme [`Self::send`], pour une copie de médiathèque : chaque fichier est rangé chez l'ami dans le **même dossier** que chez
    /// soi mais sous `/Media` (`/Media/Films`, `/Media/Series`, `/Media/Music/<artiste>/<album>`…), pas dans `/Partages`.
    pub async fn send_to_library(&self, owner: &str, paths: &[String], friends: &[String]) -> Result<Value, String> {
        self.send_with(owner, paths, friends, true).await
    }

    async fn send_with(&self, owner: &str, paths: &[String], friends: &[String], library: bool) -> Result<Value, String> {
        if paths.is_empty() || friends.is_empty() || friends.len() > MAX_FRIENDS {
            return Err(format!("1 à {MAX_FILES} fichiers et 1 à {MAX_FRIENDS} proches attendus"));
        }
        let mut files = self.files(owner, paths).await?;
        files.dedup_by(|a, b| a.0 == b.0);
        if files.is_empty() {
            return Err("aucun fichier à envoyer (chemins introuvables, ou dossiers vides)".into());
        }
        if files.len() > MAX_FILES {
            return Err(format!("trop de fichiers (maximum {MAX_FILES})"));
        }
        let allowed = self.friends(owner).await?;
        let secret = self.keys.secret(owner).ok_or("clé du compte indisponible : envoi impossible")?;
        let my_label = {
            let o = owner.to_owned();
            self.db.readers().read(move |c| Ok(c.query_row("SELECT email FROM identities WHERE hex = ?1", [&o], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())).await.ok().flatten()
        };
        let my_label = sender_label(my_label.as_deref(), owner);
        let mut report = Vec::new();
        for friend in friends {
            let Some(f) = allowed.iter().find(|a| &a.hex == friend) else {
                report.push(json!({ "friend": friend, "sent": 0, "error": "pas un proche réciproque (vous vous suivez mutuellement ?)" }));
                continue;
            };
            // Même porte qu'à distance : un proche hébergé ici qui a fermé ses fichiers à ce cercle ne les reçoit pas. On le dit
            // (ici, la station sait) sans dire à quel cercle il vous a rangé.
            if f.hosted && !crate::proximity::may(&self.db, self.keys.as_ref(), &f.hex, owner, "files").await {
                report.push(json!({ "friend": f.hex, "label": f.label, "via": "local", "sent": 0, "error": "ce proche ne reçoit pas de fichiers de votre part pour l'instant" }));
                continue;
            }
            let (mut sent, mut errors) = (0usize, Vec::new());
            let ts = now();
            for (path, file) in &files {
                let dir = library.then(|| astro_dav::vfs::parent_of(path).to_owned());
                let fiche_cid = crate::cascade_share::sibling_fiche_cid(&self.db, owner, path).await;
                let next_chain = crate::cascade_share::extend_for_send(&self.db, owner, &secret, &f.hex, file, fiche_cid, ts).await;
                let result = if f.hosted {
                    let adopted = astro_dav::adopt::adopt_shared_file_into(&self.db, &f.hex, owner, &my_label, file, "friend-share", dir.as_deref()).await.map(|_| ()).map_err(|e| e.to_string());
                    if adopted.is_ok() {
                        if let Some(chain) = &next_chain {
                            crate::cascade_share::save_chain(&self.db, &f.hex, chain).await;
                        }
                    }
                    adopted
                } else {
                    let chain_json = next_chain.as_ref().and_then(|c| serde_json::to_string(c).ok());
                    match self.wrap_for(&secret, owner, &f.hex, file, dir.as_deref(), chain_json) {
                        Ok(wrap) => self.outbox.send(&f.hex, wrap).await.map_err(|e| e.to_string()),
                        Err(e) => Err(e),
                    }
                };
                match result {
                    Ok(()) => {
                        sent += 1;
                        astro_dav::adopt::mark_shared(&self.db, owner, vec![file.cid.clone()], "friend").await;
                        record_sent(&self.db, owner, &f.hex, file, if f.hosted { "local" } else { "maillage" }, ts).await;
                    }
                    Err(e) => errors.push(e),
                }
            }
            if f.hosted && sent > 0 {
                if let Some(p) = &self.publisher {
                    p.notify(&f.hex);
                }
            }
            errors.dedup();
            report.push(json!({ "friend": f.hex, "label": f.label, "via": if f.hosted { "local" } else { "maillage" }, "sent": sent, "error": errors.first() }));
        }
        let total: usize = report.iter().filter_map(|r| r["sent"].as_u64()).map(|n| n as usize).sum();
        let _ = self
            .db
            .writer()
            .execute("INSERT INTO journal(stream, at, data) VALUES ('share_out', ?1, ?2)", vec![now().into(), json!({ "owner": owner, "files": files.len(), "friends": friends.len(), "sent": total }).to_string().into()])
            .await;
        Ok(json!({ "files": files.len(), "results": report }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astro_crypto::StaticKeySource;
    use astro_crypto::nip59;
    use astro_db::events::insert_event;
    use astro_facecloud::OutboxError;
    use astro_nostr_proto::{Event, UnsignedEvent, pubkey_of};

    use super::*;

    const ALICE: [u8; 32] = [0xA1; 32];
    const BOB: [u8; 32] = [0xB2; 32]; // ami réciproque hébergé ici
    const CAROL: [u8; 32] = [0xC3; 32]; // amie réciproque hébergée ailleurs
    const DAVE: [u8; 32] = [0xD4; 32]; // suivi par Alice, ne la suit pas

    fn hex(s: &[u8; 32]) -> String {
        pubkey_of(s).unwrap()
    }

    #[derive(Default)]
    struct Capture(Mutex<Vec<(String, Event)>>);

    impl Outbox for Capture {
        async fn send(&self, to: &str, wrap: Event) -> Result<(), OutboxError> {
            self.0.lock().unwrap().push((to.to_owned(), wrap));
            Ok(())
        }
    }

    async fn rig(tag: &str) -> (std::path::PathBuf, Arc<Db>, Arc<Capture>, Sharing<Capture>) {
        let dir = std::env::temp_dir().join(format!("astroportd-sharing-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        for (s, email, hosted) in [(&ALICE, "alice@example.org", 1), (&BOB, "bob@example.org", 1), (&CAROL, "carol@example.org", 0), (&DAVE, "dave@example.org", 0)] {
            db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', ?2, ?3)", vec![hex(s).into(), email.to_owned().into(), i64::from(hosted).into()]).await.unwrap();
        }
        for who in [&BOB, &CAROL, &DAVE] {
            db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 0)", vec![hex(&ALICE).into(), hex(who).into()]).await.unwrap();
        }
        // Bob, hébergé ici, suit Alice : sa porte « fichiers » se décide sur cette station.
        db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 0)", vec![hex(&BOB).into(), hex(&ALICE).into()]).await.unwrap();
        for (secret, follows) in [(&BOB, vec![&ALICE]), (&CAROL, vec![&ALICE]), (&DAVE, vec![&CAROL]), (&ALICE, vec![&BOB, &CAROL, &DAVE])] {
            let ev = UnsignedEvent { created_at: 100, kind: 3, tags: follows.iter().map(|f| vec!["p".to_owned(), hex(f)]).collect(), content: String::new() }.sign(secret).unwrap();
            db.writer().transaction(move |tx| insert_event(tx, &ev).map(|_| ())).await.unwrap();
        }
        let cid = "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e";
        for (path, parent) in [("/Photos/a.jpg", "/Photos"), ("/Photos/b.jpg", "/Photos")] {
            db.writer()
                .execute(
                    "INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, sha_plain, data) VALUES (?1, ?2, ?3, 'file', ?4, 'image/jpeg', 10, 1, ?5, '{}')",
                    vec![hex(&ALICE).into(), path.to_owned().into(), parent.to_owned().into(), cid.to_owned().into(), "ee".repeat(32).into()],
                )
                .await
                .unwrap();
        }
        db.writer().execute("INSERT INTO ucloud_keyring(owner_hex, cid, key_hex, enc) VALUES (?1, ?2, ?3, 'uenc2')", vec![hex(&ALICE).into(), cid.to_owned().into(), "ab".repeat(32).into()]).await.unwrap();
        let outbox = Arc::new(Capture::default());
        let keys: Arc<dyn KeySource> = Arc::new(StaticKeySource::new().with(ALICE).with(BOB));
        let sharing = Sharing::new(db.clone(), keys, outbox.clone(), None, Some("12D3KooWSender".into()));
        (dir, db, outbox, sharing)
    }

    #[tokio::test]
    async fn only_reciprocal_friends_are_offered_and_labelled() {
        let (dir, _, _, sharing) = rig("friends").await;
        let friends = sharing.friends(&hex(&ALICE)).await.unwrap();
        let mut got: Vec<(String, bool)> = friends.iter().map(|f| (f.label.clone(), f.hosted)).collect();
        got.sort();
        assert_eq!(got, [("bob".to_owned(), true), ("carol".to_owned(), false)], "Dave ne la suit pas : absent");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn files_go_straight_to_a_local_friend_and_as_a_sealed_message_to_a_remote_one() {
        let (dir, db, outbox, sharing) = rig("send").await;
        let r = sharing.send(&hex(&ALICE), &["/Photos".to_owned()], &[hex(&BOB), hex(&CAROL), hex(&DAVE)]).await.unwrap();
        assert_eq!(r["files"], 2);
        let by = |h: &str| r["results"].as_array().unwrap().iter().find(|x| x["friend"] == h).unwrap().clone();
        assert_eq!((by(&hex(&BOB))["via"].as_str(), by(&hex(&BOB))["sent"].as_u64()), (Some("local"), Some(2)));
        assert_eq!((by(&hex(&CAROL))["via"].as_str(), by(&hex(&CAROL))["sent"].as_u64()), (Some("maillage"), Some(2)));
        assert!(by(&hex(&DAVE))["error"].as_str().unwrap().contains("réciproque"), "refus dit avec sa raison");
        // Bob : rangé chez lui, même blob et lignée N¹ enregistrée ; Carol : deux enveloppes qu'elle seule peut ouvrir, avec station + share-chain.
        let n: i64 = db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex = ?1 AND path LIKE '/Partages/De_alice/%'", [hex(&BOB)], |r| r.get(0))?)).await.unwrap();
        assert_eq!(n, 2);
        let bob_chain = crate::cascade_share::load_chain(&db, &hex(&BOB), &"ee".repeat(32)).await.unwrap();
        assert_eq!(bob_chain.depth(), 1);
        assert_eq!(bob_chain.origin_pubkey, hex(&ALICE));
        let sent = outbox.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|(to, _)| to == &hex(&CAROL)));
        let opened = nip59::unwrap(&CAROL, &sent[0].1).unwrap();
        assert_eq!(opened.sender, hex(&ALICE));
        let tag = |n: &str| opened.rumor.tags.iter().find(|t| t[0] == n).map(|t| t[1].clone());
        assert_eq!((tag("station").as_deref(), tag("decryption-key").as_deref(), opened.rumor.kind), (Some("12D3KooWSender"), Some("ab".repeat(32).as_str()), kind::FILE));
        let carol_chain = crate::cascade_share::verify_incoming_chain(&tag(crate::cascade_share::SHARE_CHAIN_TAG).unwrap(), &"ee".repeat(32), &hex(&ALICE), &hex(&CAROL)).unwrap();
        assert_eq!(carol_chain.depth(), 1);
        assert!(nip59::unwrap(&BOB, &sent[0].1).is_err(), "personne d'autre ne l'ouvre");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_local_friend_who_closed_his_files_door_receives_nothing_and_the_sender_is_told() {
        let (dir, db, outbox, sharing) = rig("door").await;
        // Bob ne reçoit plus de fichiers que de sa Famille (5) ; Alice reste à son défaut (Ami, 3).
        let mut rights = crate::proximity::Rights::new();
        crate::proximity::set_right(&mut rights, "files", Some(5)).unwrap();
        let keys = StaticKeySource::new().with(BOB);
        let ev = crate::proximity::rights_event(&keys, &hex(&BOB), &rights, 200, 0).unwrap();
        db.writer().transaction(move |tx| insert_event(tx, &ev).map(|_| ())).await.unwrap();
        let r = sharing.send(&hex(&ALICE), &["/Photos/a.jpg".to_owned()], &[hex(&BOB)]).await.unwrap();
        let bob = &r["results"][0];
        assert_eq!(bob["sent"], 0);
        let why = bob["error"].as_str().unwrap();
        assert!(why.contains("ne reçoit pas") && !why.contains("Famille") && !why.contains("cercle"), "refus dit, sans révéler le cercle : {why}");
        let n: i64 = db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex = ?1 AND path LIKE '/Partages/%'", [hex(&BOB)], |r| r.get(0))?)).await.unwrap();
        assert_eq!(n, 0, "rien n'est déposé chez Bob");
        assert!(outbox.0.lock().unwrap().is_empty());
        assert_eq!(exchanges(&db, &hex(&ALICE), &hex(&BOB)).await.unwrap()["sent"].as_array().unwrap().len(), 0, "rien de noté comme remis");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn each_card_shows_what_was_given_and_received_with_that_person_only() {
        let (dir, db, _, sharing) = rig("trace").await;
        let (alice, bob, carol) = (hex(&ALICE), hex(&BOB), hex(&CAROL));
        sharing.send(&alice, &["/Photos/a.jpg".to_owned()], &[bob.clone(), carol.clone()]).await.unwrap();
        // Côté Alice : remis à Bob (sur place) et confié à la station de Carol ; rien de l'un chez l'autre.
        let to_bob = exchanges(&db, &alice, &bob).await.unwrap();
        assert_eq!((to_bob["sent"][0]["name"].as_str(), to_bob["sent"][0]["via"].as_str()), (Some("a.jpg"), Some("local")));
        assert_eq!(to_bob["received"].as_array().unwrap().len(), 0);
        assert_eq!(exchanges(&db, &alice, &carol).await.unwrap()["sent"][0]["via"], "maillage");
        // Côté Bob : reçu d'Alice, rangé dans son dossier de partages ; aucun envoi de sa part.
        let from_alice = exchanges(&db, &bob, &alice).await.unwrap();
        assert_eq!(from_alice["received"][0]["dir"], "/Partages/De_alice");
        assert_eq!(from_alice["sent"].as_array().unwrap().len(), 0);
        // Les compteurs de la tour : Alice a remis 1 fichier à Bob et 1 à Carol ; Bob en a reçu 1 d'Alice.
        let (a, b) = (alice.clone(), bob.clone());
        let (mine, his) = db.readers().read(move |c| Ok((exchange_counts(c, &a, 0)?, exchange_counts(c, &b, 0)?))).await.unwrap();
        assert_eq!((mine.get(&bob).copied(), mine.get(&carol).copied()), (Some((0, 1)), Some((0, 1))));
        assert_eq!(his.get(&alice).copied(), Some((1, 0)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_password_vault_is_never_sent_to_a_friend() {
        let (dir, db, outbox, sharing) = rig("vault").await;
        let owner = hex(&ALICE);
        let cid = "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e";
        db.writer()
            .execute(
                "INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, sha_plain, data) VALUES (?1, '/_/Coffre/perso.kdbx', '/_/Coffre', 'file', ?2, 'application/x-keepass2', 10, 1, ?3, '{}')",
                vec![owner.clone().into(), cid.to_owned().into(), "ee".repeat(32).into()],
            )
            .await
            .unwrap();
        // Désigné seul, par son dossier ou par la racine : le coffre n'est jamais résolu.
        assert!(sharing.send(&owner, &["/_/Coffre/perso.kdbx".into()], &[hex(&CAROL)]).await.unwrap_err().contains("aucun fichier"));
        assert!(sharing.send(&owner, &["/_/Coffre".into()], &[hex(&CAROL)]).await.is_err());
        let all = resolve_files(&db, &owner, &["/".to_owned()]).await.unwrap();
        assert!(all.iter().all(|(p, _)| !p.starts_with("/_/Coffre")) && all.len() == 2, "{all:?}");
        assert!(outbox.0.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn bad_requests_are_refused_before_anything_leaves() {
        let (dir, _, outbox, sharing) = rig("bad").await;
        let owner = hex(&ALICE);
        assert!(sharing.send(&owner, &[], &[hex(&BOB)]).await.is_err());
        assert!(sharing.send(&owner, &["/Photos/a.jpg".into()], &[]).await.is_err());
        assert!(sharing.send(&owner, &["/inexistant".into()], &[hex(&CAROL)]).await.unwrap_err().contains("aucun fichier"));
        assert!(outbox.0.lock().unwrap().is_empty());
        // Les fichiers d'un autre compte ne sont jamais joignables.
        assert!(sharing.send(&hex(&BOB), &["/Photos/a.jpg".into()], &[hex(&ALICE)]).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
