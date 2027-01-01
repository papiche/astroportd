//! uCloud : listing, photos, bibliothèque, partage, sauvegarde chez un ami, organisation, reprise WebDAV.
//!
//! La structure ne porte que les champs que ce domaine utilise ; elle est assemblée par `StationUi::into_router`.

use rusqlite::OptionalExtension;

use super::*;

/// État du domaine « ucloud ».
pub struct UcloudBackend<B: BlobStore> {
    /// Services partagés.
    pub(super) services: Arc<StationServices>,
    /// Authentification et WebDAV.
    pub(super) dav: Arc<DavState<B>>,
    pub(super) friends_fn: Option<FriendsFn>,
    pub(super) backup: Option<BackupFns>,
    pub(super) media_friends: Option<MediaFriendsFns>,
    pub(super) replicate_fn: Option<ReplicateFn>,
    pub(super) site: Option<Arc<crate::public_site::Site<B>>>,
    pub(super) pull: Option<Arc<crate::webdav_pull::PullService<B>>>,
    pub(super) organize: Option<Arc<crate::organize::OrganizeService<B>>>,
    pub(super) send_fn: Option<SendFn>,
    pub(super) exchanges_fn: Option<ExchangesFn>,
    pub(super) seer: Option<Arc<astro_index::LocalIndexer>>,
    pub(super) zen_credit: Option<BilletFn>,
    /// Paramètres d'IA du membre : ils portent aussi sa clé Pl@ntNet.
    pub(super) ai: Option<Arc<crate::member_ai::MemberAi>>,
    /// uPl@ntNet : reconnaissance par ce que la station et le cercle ont déjà vu.
    pub(super) plants: Arc<crate::uplantnet::Learner<B>>,
}

impl_auth!(UcloudBackend);

/// Recherche par l'image : les mots « à voir » d'une requête (ni personne, ni lieu, ni date : `search_query`) deviennent un
/// vecteur ici (moteur local SigLIP), avant de lire la base. `None` : pas de moteur, ou rien à voir. Partagé par l'écran
/// Fichiers et l'outil « chercher » de BRO.
pub(super) async fn vision_query(services: &StationServices, seer: Option<&Arc<astro_index::LocalIndexer>>, owner: &str, text: &str) -> Result<Option<Vec<f32>>, astro_db::DbError> {
    let Some(seer) = seer.filter(|s| astro_index::Indexer::tasks(s.as_ref()).contains(&astro_index::Task::VisionQuery)) else { return Ok(None) };
    if text.trim().is_empty() {
        return Ok(None);
    }
    let (o, t) = (owner.to_owned(), text.to_owned());
    let to_see = services.db.readers().read(move |c| Ok(crate::search_query::to_see(&crate::search_query::understand(c, &o, &t)?))).await?;
    if to_see.trim().is_empty() {
        return Ok(None);
    }
    let input = astro_index::Input { mime: "text/plain".into(), bytes: bytes::Bytes::from(to_see.chars().take(200).collect::<String>()) };
    Ok(astro_index::Indexer::index(seer.as_ref(), astro_index::Task::VisionQuery, input).await.ok().and_then(|o| o.vector))
}

/// Nom d'affichage d'une clé, en SQL (`{who}` : l'expression de la clé) : profil Nostr, sinon partie locale de l'email d'un
/// compte hébergé ici, sinon début de la clé.
const LABEL_SQL: &str = "COALESCE(NULLIF((SELECT json_extract(k.content, '$.name') FROM nostr_events k WHERE k.pubkey = {who} AND k.kind = 0 ORDER BY k.created_at DESC LIMIT 1), ''), \
     NULLIF((SELECT substr(i.email, 1, instr(i.email, '@') - 1) FROM identities i WHERE i.hex = {who}), ''), substr({who}, 1, 8))";

/// `path` est `/Public` ou s'y trouve : visible de tous sur le site du membre.
fn is_public(path: &str) -> bool {
    path == crate::public_site::DIR || path.starts_with("/Public/")
}

/// Bornes `[bas, haut[` des clés du journal des fichiers remis par `owner` (`<moi>:<proche>:<cid>`, [`crate::sharing::SENT_SCOPE`]).
fn sent_bounds(owner: &str) -> (String, String) {
    (format!("{owner}:"), format!("{owner};"))
}

/// Entrées de l'écran Fichiers : la forme de [`entry_json`], plus, pour un fichier, `thumb` (une miniature existe), `from`
/// (nom du proche qui l'a envoyé) et `seen` (qui le voit hors de l'espace du membre : sous-ensemble trié de `friend`,
/// `invite`, `link`, `public` ; vide = jamais sorti) ; pour un dossier, `seen` = `["public"]` sous `/Public`. Trois lectures
/// pour toute la liste, jamais une par fichier.
fn decorate(c: &Connection, owner: &str, entries: &[astro_dav::vfs::Entry]) -> rusqlite::Result<Vec<Value>> {
    use std::collections::{BTreeSet, HashMap, HashSet};
    let files: Vec<&str> = entries.iter().filter(|e| e.kind == astro_dav::vfs::EntryKind::File).map(|e| e.path.as_str()).collect();
    let cids: HashSet<&str> = entries.iter().filter_map(|e| e.cid.as_deref()).collect();
    let mut extra: HashMap<String, (bool, Option<String>)> = HashMap::new();
    if !files.is_empty() {
        let sql = format!(
            "SELECT e.path, json_extract(e.data, '$.thumb.cid') IS NOT NULL, CASE WHEN json_extract(e.data, '$.shared_by') IS NOT NULL THEN {} END \
             FROM ucloud_entries e WHERE e.owner_hex = ?1 AND e.path IN (SELECT value FROM json_each(?2))",
            LABEL_SQL.replace("{who}", "json_extract(e.data, '$.shared_by')")
        );
        let mut stmt = c.prepare(&sql)?;
        for row in stmt.query_map(params![owner, json!(files).to_string()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, Option<String>>(2)?)))? {
            let (path, thumb, from) = row?;
            extra.insert(path, (thumb, from));
        }
    }
    let mut kinds: HashMap<String, BTreeSet<&'static str>> = HashMap::new();
    if !cids.is_empty() {
        let mut stmt = c.prepare("SELECT cid, kind FROM ucloud_sharing WHERE owner_hex = ?1 AND cid IN (SELECT value FROM json_each(?2))")?;
        for row in stmt.query_map(params![owner, json!(cids).to_string()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (cid, kind) = row?;
            let k = match kind.as_str() {
                "friend" => "friend",
                "link" => "link",
                _ => "invite",
            };
            kinds.entry(cid).or_default().insert(k);
        }
        // Le journal des fichiers remis à des proches (clé `<moi>:<proche>:<cid>`) : une lecture de la plage du membre.
        let (low, high) = sent_bounds(owner);
        let mut stmt = c.prepare("SELECT key FROM kv WHERE scope = ?1 AND key >= ?2 AND key < ?3")?;
        for key in stmt.query_map(params![crate::sharing::SENT_SCOPE, low, high], |r| r.get::<_, String>(0))? {
            if let Some((_, cid)) = key?.rsplit_once(':') {
                if cids.contains(cid) {
                    kinds.entry(cid.to_owned()).or_default().insert("friend");
                }
            }
        }
    }
    Ok(entries
        .iter()
        .map(|e| {
            let mut v = entry_json(e);
            let mut seen: BTreeSet<&str> = e.cid.as_deref().and_then(|cid| kinds.get(cid)).cloned().unwrap_or_default();
            if is_public(&e.path) {
                seen.insert("public");
            }
            if e.kind == astro_dav::vfs::EntryKind::File {
                let (thumb, from) = extra.remove(&e.path).unwrap_or((false, None));
                v["thumb"] = json!(thumb);
                v["from"] = json!(from);
            }
            v["seen"] = json!(seen);
            v
        })
        .collect())
}

/// Message lisible d'un échec de la corbeille.
fn trash_error(e: &astro_dav::vfs::VfsError) -> String {
    use astro_dav::vfs::VfsError as E;
    match e {
        E::NotFound => "cet élément n'existe plus".into(),
        E::BadPath => "chemin invalide".into(),
        E::NotCollection => "la place d'origine est occupée par un fichier".into(),
        E::Exists => "aucun nom libre pour le remettre à sa place".into(),
        other => {
            eprintln!("interface : corbeille : {other}");
            "opération impossible pour l'instant".into()
        }
    }
}

impl<B: BlobStore> UcloudBackend<B> {
    /// Clé Pl@ntNet de `owner` : la sienne d'abord, sinon celle de la station ou de la coopérative.
    async fn plant_key(&self, owner: &str) -> Option<(String, crate::plantnet::KeySource)> {
        crate::plantnet::key_for(&self.services.db, &self.services.uplanet_name, self.ai.as_deref(), owner).await
    }
    fn now() -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
    }

    fn organize_service(&self) -> Result<&Arc<crate::organize::OrganizeService<B>>, ApiError> {
        self.organize.as_ref().ok_or_else(|| ApiError::unavailable("rangement non disponible sur cette station"))
    }

    fn pull_service(&self) -> Result<&Arc<crate::webdav_pull::PullService<B>>, ApiError> {
        self.pull.as_ref().ok_or_else(|| ApiError::unavailable("reprise depuis un autre serveur WebDAV non disponible sur cette station"))
    }

    async fn load_cascade_context(&self, owner: &str, path: &str) -> Result<(astro_economy::cascade::CommonsBlock, astro_economy::cascade::ShareChain), ApiError> {
        let path = astro_dav::vfs::normalize_path(path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let fiche = crate::media::read_fiche(&self.dav, owner, &path).await.map_err(ApiError::not_found)?;
        let commons = crate::media::extract_commons(&fiche).ok_or_else(|| ApiError::bad_request("cette fiche ne porte pas de bloc commons"))?;
        let chain = match crate::cascade_share::load_chain(&self.dav.db, owner, &commons.content_sha).await {
            Some(c) => c,
            None => {
                let (o, p) = (owner.to_owned(), path.clone());
                let cid: String = self
                    .dav
                    .db
                    .readers()
                    .read(move |c| Ok(c.query_row("SELECT cid FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2 AND type = 'file'", params![o, p], |r| r.get(0)).optional()?.flatten()))
                    .await
                    .map_err(db_err)?
                    .unwrap_or_else(|| "bafkreiroot".into());
                astro_economy::cascade::ShareChain::new_root(&commons.content_sha, cid, None, &commons.author_pubkey).map_err(|e| ApiError::bad_request(e.to_string()))?
            }
        };
        Ok((commons, chain))
    }
}

impl<B: BlobStore> UcloudApi for UcloudBackend<B> {
    async fn upload_image(&self, who: &Principal, data: Vec<u8>, host: String) -> Result<Value, ApiError> {
        use sha2::{Digest, Sha256};
        // Deux images décodées à la fois au plus : le décodage est du processeur, et la station a d'autres métiers.
        static BUSY: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _permit = BUSY.try_acquire().map_err(|_| ApiError::too_many("des images sont en cours de traitement : réessayez dans un instant"))?;
        let original = hex::encode(Sha256::digest(&data));
        let prepared = tokio::task::spawn_blocking(move || crate::upload_image::normalize(&data)).await.map_err(|e| ApiError::internal(e.to_string()))?.map_err(ApiError::bad_request)?;
        // Une seule copie, **publique et en clair** (CID brut) : servie à `/ipfs/<cid>` par toute station qui l'a vue passer ou qui la
        // rapatrie chez ses pairs, de sorte qu'un post Nostr qui cite l'adresse reste lisible si cette station s'éteint. Ses octets
        // entament le quota du membre (`vfs::used_bytes`) : pas de volume caché, et un refus net quand le quota est atteint.
        let account = astro_dav::auth::lookup_by_hex(&self.services.db, &who.hex).await.ok_or_else(|| ApiError::not_found("compte non hébergé ici"))?;
        let quota = self.dav.config.limits_for(&account).quota_total;
        let cid = astro_dav::public::put(&self.dav.db, self.dav.blobs.as_ref(), &prepared.data, prepared.mime, Some(astro_dav::public::Owner { hex: &who.hex, quota })).await.map_err(ApiError::bad_request)?;
        let size = prepared.data.len();
        // Option A : la photo est aussi un fichier du membre, sous `/Public/Blog/`, qu'il voit et supprime depuis Fichiers. Copie
        // chiffrée à part (l'uCloud chiffre tout), **comptée une seule fois** avec le blob public (vue `public_twins`). Un échec (quota, disque)
        // ne défait pas l'envoi : l'adresse `/ipfs/<cid>` de l'article reste valable.
        let name = format!("photo-{}.{}", &prepared.sha256[..prepared.sha256.len().min(12)], prepared.ext);
        if let Err(e) = astro_dav::ingest::replace(&self.dav, &who.hex, "/Public/Blog", &name, Some(prepared.mime), std::io::Cursor::new(prepared.data.clone())).await {
            eprintln!("interface : photo du blog non copiée dans /Public/Blog : {e}");
        }
        let url = format!("{}/ipfs/{cid}", self.public_origin(&host));
        // Réponse NIP-96 (`nip94_event`), plus `url` à la racine : c'est ce que lisent les clients historiques.
        Ok(json!({
            "status": "success", "message": "Upload successful.", "url": url, "cid": cid,
            "nip94_event": { "tags": [["url", url], ["ox", original], ["x", prepared.sha256], ["m", prepared.mime], ["size", size.to_string()]], "content": "" },
        }))
    }
    async fn attach(&self, who: &Principal, data: Vec<u8>, days: i64, origin: String) -> Result<Value, ApiError> {
        use astro_dav::share::{ShareError, store_attachment};
        if !self.dav.config.ipfs_gateway {
            return Err(ApiError::unavailable("passerelle /ipfs non activée sur cette station (--ipfs-gateway) : pièces jointes impossibles"));
        }
        let a = store_attachment(&self.dav.db, self.dav.blobs.as_ref(), &who.hex, &data, days * 86_400, Self::now()).await.map_err(|e| match e {
            ShareError::Refused(m) => ApiError::bad_request(m),
            other => {
                eprintln!("interface : pièce jointe impossible : {other}");
                ApiError::internal("dépôt de la pièce jointe impossible")
            }
        })?;
        if let Some(replicate) = self.replicate_fn.clone() {
            let (owner, cid, size, expires_at) = (who.hex.clone(), a.cid.clone(), a.size, a.expires_at);
            tokio::spawn(async move { replicate(owner, cid, size, expires_at).await });
        }
        // L'adresse est celle d'un contenu : n'importe quelle passerelle de la constellation qui l'a peut le servir à la même
        // adresse ; `gateway` n'est que celle où il se trouve aujourd'hui.
        Ok(json!({ "cid": a.cid, "size": a.size, "expires_at": a.expires_at, "gateway": origin, "url": format!("{origin}/ipfs/{}", a.cid) }))
    }
    async fn media_list(&self, who: &Principal) -> Result<Value, ApiError> {
        crate::media::library(&self.dav, &who.hex).await.map_err(db_err)
    }
    async fn media_play(&self, who: &Principal, paths: Vec<String>) -> Result<Value, ApiError> {
        let paths = paths.iter().map(|p| astro_dav::vfs::normalize_path(p).map_err(|_| ApiError::bad_request("chemin invalide"))).collect::<Result<Vec<_>, _>>()?;
        crate::media::play_urls(&self.dav, &who.hex, paths, Self::now()).await.map_err(db_err)
    }
    async fn media_fiche(&self, who: &Principal, path: String) -> Result<Value, ApiError> {
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        crate::media::fiche(&self.dav, &who.hex, &path).await.map_err(ApiError::not_found)
    }
    async fn media_edit(&self, who: &Principal, path: String, set: Value) -> Result<Value, ApiError> {
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let item = crate::media::edit(&self.dav, &who.hex, &path, &set).await.map_err(ApiError::bad_request)?;
        Ok(json!({ "item": item }))
    }
    async fn media_make(&self, who: &Principal, path: String, licence: Option<String>) -> Result<Value, ApiError> {
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let item = crate::media::make_fiche(&self.dav, &who.hex, &path, licence.as_deref()).await.map_err(ApiError::bad_request)?;
        Ok(json!({ "item": item }))
    }
    async fn media_friends(&self, who: &Principal, force: bool) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("médiathèque des amis non disponible sur cette station"))?;
        (f.list)(who.hex.clone(), force).await.map_err(ApiError::internal)
    }
    async fn media_friend_match(&self, who: &Principal, w: astro_ui::api::MediaWork) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("médiathèque des amis non disponible sur cette station"))?;
        let list = (f.list)(who.hex.clone(), false).await.map_err(ApiError::internal)?;
        let work = crate::friends_media::Work { tmdb: w.tmdb, tv: w.tv, series: w.series, season: w.season, episode: w.episode, youtube: w.youtube };
        let items = list["items"].as_array().map(Vec::as_slice).unwrap_or_default();
        Ok(json!({ "match": crate::friends_media::best_copy(items, &work) }))
    }
    async fn media_friend_request(&self, who: &Principal, event_id: String) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("médiathèque des amis non disponible sur cette station"))?;
        (f.request)(who.hex.clone(), event_id).await.map_err(ApiError::bad_request)
    }
    async fn media_share(&self, who: &Principal, paths: Vec<String>, on: bool, list: Option<(String, String)>) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("partage depuis la médiathèque non disponible sur cette station"))?;
        let paths = paths.iter().map(|p| astro_dav::vfs::normalize_path(p).map_err(|_| ApiError::bad_request("chemin invalide"))).collect::<Result<Vec<_>, _>>()?;
        (f.share)(who.hex.clone(), paths, on, list).await.map_err(ApiError::bad_request)
    }
    async fn media_audience(&self, who: &Principal, path: String, min: Option<u8>) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("partage depuis la médiathèque non disponible sur cette station"))?;
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let fiche = if path.ends_with(".media.json") { path.clone() } else { format!("{}.media.json", path.rsplit_once('.').map_or(path.as_str(), |(b, _)| b)) };
        let shared = crate::media_share::set_min_level(&self.dav, &who.hex, &fiche, min).await.map_err(ApiError::bad_request)?;
        if shared {
            (f.share)(who.hex.clone(), vec![fiche.clone()], true, None).await.map_err(ApiError::bad_request)?;
        }
        Ok(json!({ "path": fiche, "min_level": min, "shared": shared }))
    }
    async fn media_unlock(&self, who: &Principal, path: String, on: bool) -> Result<Value, ApiError> {
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let at = Self::now();
        crate::media_share::set_share_unlock(&self.services.db, &who.hex, &path, on, at).await.map_err(ApiError::bad_request)?;
        self.dav.publisher.as_ref().inspect(|p| p.notify(&who.hex));
        Ok(json!({ "path": path, "unlocked": on, "attestation": crate::media_share::UNLOCK_TEXT }))
    }
    async fn media_safety(&self, who: &Principal) -> Result<Value, ApiError> {
        let b = self.backup.as_ref().ok_or_else(|| ApiError::unavailable("sauvegarde privée non activée"))?;
        (b.media_copies)(who.hex.clone()).await.map_err(|e| {
            eprintln!("interface : copies des fichiers partagés : {e}");
            ApiError::internal("mise à l'abri des fichiers indisponible")
        })
    }
    async fn media_trace(&self, who: &Principal, path: String) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("partage depuis la médiathèque non disponible sur cette station"))?;
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        (f.trace)(who.hex.clone(), path).await.map_err(ApiError::not_found)
    }
    async fn media_chain(&self, who: &Principal, path: String) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("chaîne de partage non disponible sur cette station"))?;
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        (f.chain_info)(who.hex.clone(), path).await.map_err(ApiError::not_found)
    }
    async fn media_chain_register(&self, who: &Principal, path: String, register: bool) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("liste officielle non disponible sur cette station"))?;
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        (f.register_official)(who.hex.clone(), path, register).await.map_err(ApiError::bad_request)
    }
    async fn media_remix(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("publication vers le commun non disponible sur cette station"))?;
        (f.publish_remix)(who.hex.clone(), body).await.map_err(ApiError::bad_request)
    }
    async fn media_credit_attest(&self, who: &Principal, path: String) -> Result<Value, ApiError> {
        let f = self.media_friends.as_ref().ok_or_else(|| ApiError::unavailable("contresignature non disponible sur cette station"))?;
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        (f.attest_credit)(who.hex.clone(), path).await.map_err(ApiError::bad_request)
    }
    async fn media_pay_preview(&self, who: &Principal, path: String, amount_deci_zen: u64) -> Result<Value, ApiError> {
        let zc = self.zen_credit.as_ref().ok_or_else(|| ApiError::unavailable("paiement en cascade non activé sur cette station"))?;
        let (commons, chain) = self.load_cascade_context(&who.hex, &path).await?;
        let body = who_body(who, json!({ "amount_deci_zen": amount_deci_zen, "commons": commons, "chain": chain }));
        zc(None, "member_cascade_preview", body).await.map_err(billet_api_error)
    }
    async fn media_pay(&self, who: &Principal, path: String, amount_deci_zen: u64, credit_id: String, confirm: bool, note: Option<String>, anonymous: bool) -> Result<Value, ApiError> {
        let zc = self.zen_credit.as_ref().ok_or_else(|| ApiError::unavailable("paiement en cascade non activé sur cette station"))?;
        let (commons, chain) = self.load_cascade_context(&who.hex, &path).await?;
        let title = crate::media::read_fiche(&self.dav, &who.hex, &path).await.ok().and_then(|f| f["title"].as_str().map(str::to_owned)).unwrap_or_default();
        let body = who_body(who, json!({
            "amount_deci_zen": amount_deci_zen, "commons": commons, "chain": chain,
            "credit_id": credit_id, "confirm": confirm, "note": note, "anonymous": anonymous, "title": title,
        }));
        zc(None, "member_cascade_pay", body).await.map_err(billet_api_error)
    }
    async fn media_earnings(&self, who: &Principal) -> Result<Value, ApiError> {
        crate::cascade_features::earnings_summary(&self.dav.db, &who.hex).await.map_err(ApiError::bad_request)
    }
    async fn media_slate_list(&self, who: &Principal) -> Result<Value, ApiError> {
        let items = crate::cascade_features::slate_list(&self.dav.db, &who.hex).await.map_err(ApiError::bad_request)?;
        let total: u64 = items.iter().map(|i| i.amount_deci_zen).sum();
        Ok(json!({ "items": items, "count": items.len(), "total_deci_zen": total }))
    }
    async fn media_slate_update(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let path = body.get("path").and_then(Value::as_str).ok_or_else(|| ApiError::bad_request("chemin manquant"))?;
        let path = astro_dav::vfs::normalize_path(path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let items = if body.get("remove").and_then(Value::as_bool) == Some(true) {
            crate::cascade_features::slate_remove(&self.dav.db, &who.hex, &path).await.map_err(ApiError::bad_request)?
        } else {
            let amount = body.get("amount_deci_zen").and_then(Value::as_u64).unwrap_or(5);
            let add = body.get("add").and_then(Value::as_bool).unwrap_or(true);
            let fiche = crate::media::read_fiche(&self.dav, &who.hex, &path).await.map_err(ApiError::not_found)?;
            let commons = crate::media::extract_commons(&fiche).ok_or_else(|| ApiError::bad_request("cette fiche ne porte pas de bloc commons"))?;
            let title = fiche["title"].as_str().unwrap_or("").to_owned();
            let entry = crate::cascade_features::SlateEntry {
                path,
                work_sha: commons.content_sha,
                title,
                amount_deci_zen: amount,
                note: crate::cascade_features::clean_note(body.get("note").and_then(Value::as_str)),
                anonymous: body.get("anonymous").and_then(Value::as_bool).unwrap_or(false),
                added_at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0)),
            };
            crate::cascade_features::slate_upsert(&self.dav.db, &who.hex, entry, add).await.map_err(ApiError::bad_request)?
        };
        let total: u64 = items.iter().map(|i| i.amount_deci_zen).sum();
        Ok(json!({ "items": items, "count": items.len(), "total_deci_zen": total }))
    }
    async fn media_slate_settle(&self, who: &Principal, preview: bool, credit_id: Option<String>, confirm: bool) -> Result<Value, ApiError> {
        let zc = self.zen_credit.as_ref().ok_or_else(|| ApiError::unavailable("paiement en cascade non activé sur cette station"))?;
        let entries = crate::cascade_features::slate_list(&self.dav.db, &who.hex).await.map_err(ApiError::bad_request)?;
        if entries.is_empty() {
            return Err(ApiError::bad_request("votre ardoise est vide"));
        }
        let mut payload_items = Vec::with_capacity(entries.len());
        for e in &entries {
            let (commons, chain) = self.load_cascade_context(&who.hex, &e.path).await?;
            payload_items.push(json!({
                "commons": commons, "chain": chain, "title": e.title,
                "amount_deci_zen": e.amount_deci_zen, "note": e.note, "anonymous": e.anonymous,
            }));
        }
        let op = if preview { "member_slate_preview" } else { "member_slate_pay" };
        let body = who_body(who, json!({ "items": payload_items, "credit_id": credit_id, "confirm": confirm }));
        let res = zc(None, op, body).await.map_err(billet_api_error)?;
        if !preview && res["ok"].as_bool() == Some(true) {
            let _ = crate::cascade_features::slate_clear(&self.dav.db, &who.hex).await;
        }
        Ok(res)
    }
    async fn plants_atlas(&self, who: &Principal) -> Result<Value, ApiError> {
        crate::cascade_features::plants_atlas(&self.dav, &who.hex).await.map_err(ApiError::bad_request)
    }
    async fn ucloud_list(&self, who: &Principal, path: String) -> Result<Value, ApiError> {
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let total = astro_dav::auth::lookup_by_hex(&self.services.db, &who.hex).await.map(|a| self.dav.config.limits_for(&a).quota_total);
        let (owner, p) = (who.hex.clone(), path.clone());
        let listing = self
            .services
            .db
            .readers()
            .read(move |c| {
                let Some(dir) = astro_dav::vfs::get_entry(c, &owner, &p).map_err(|_| astro_db::DbError::Aborted)? else { return Ok(None) };
                let entries = if dir.kind == astro_dav::vfs::EntryKind::Dir { astro_dav::vfs::list_children(c, &owner, &p).map_err(|_| astro_db::DbError::Aborted)? } else { Vec::new() };
                // Fiches de la médiathèque et leurs compagnons (affiche, pochette, sous-titres) : rangés avec le fichier qu'ils
                // décrivent, visibles dans la Médiathèque et par WebDAV, pas dans cette liste.
                let hidden = crate::media::hidden_names(entries.iter().map(|e| astro_dav::vfs::name_of(&e.path)));
                let shown: Vec<astro_dav::vfs::Entry> = entries.into_iter().filter(|e| !hidden.contains(astro_dav::vfs::name_of(&e.path))).collect();
                let rows = decorate(c, &owner, &shown)?;
                let used = astro_dav::vfs::used_bytes(c, &owner).map_err(|_| astro_db::DbError::Aborted)?;
                let trash = astro_dav::trash::count(c, &owner).map_err(|_| astro_db::DbError::Aborted)?;
                Ok(Some((rows, used, trash)))
            })
            .await
            .map_err(db_err)?;
        let Some((mut entries, used, trash)) = listing else { return Err(ApiError::not_found("dossier introuvable")) };
        // Dossiers d'abord, puis par nom.
        entries.sort_by(|a, b| (a["type"] != "dir", a["name"].as_str()).cmp(&(b["type"] != "dir", b["name"].as_str())));
        Ok(json!({ "path": path, "dav": self.dav.config.mount, "entries": entries, "quota": { "used": used, "total": total }, "trash": trash }))
    }
    async fn ucloud_recent(&self, who: &Principal, limit: usize) -> Result<Value, ApiError> {
        let owner = who.hex.clone();
        let limit = i64::try_from(limit.clamp(1, 60)).unwrap_or(24);
        let items = self
            .services
            .db
            .readers()
            .read(move |c| {
                // Hors tiroir système, hors éléments cachés (un segment qui commence par `.`), hors compagnons de la médiathèque.
                let sql = concat!(
                    "SELECT e.path, e.cid, e.mime, e.size, e.mtime FROM ucloud_entries e WHERE e.owner_hex = ?1 AND e.type = 'file' AND e.cid IS NOT NULL \
                     AND NOT (e.path >= '/_/' AND e.path < '/_0') AND e.path NOT LIKE '%/.%' AND ",
                    crate::not_companion_sql!(),
                    " ORDER BY e.mtime DESC, e.path LIMIT ?2"
                );
                let mut stmt = c.prepare_cached(sql)?;
                let entries = stmt
                    .query_map(params![owner, limit], |r| {
                        Ok(astro_dav::vfs::Entry {
                            path: r.get(0)?,
                            kind: astro_dav::vfs::EntryKind::File,
                            cid: r.get(1)?,
                            mime: r.get(2)?,
                            size: u64::try_from(r.get::<_, Option<i64>>(3)?.unwrap_or(0)).unwrap_or(0),
                            mtime: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                            dead_props: Vec::new(),
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(decorate(c, &owner, &entries)?)
            })
            .await
            .map_err(db_err)?;
        Ok(json!({ "dav": self.dav.config.mount, "items": items }))
    }
    async fn ucloud_audience(&self, who: &Principal, path: String) -> Result<Value, ApiError> {
        let path = astro_dav::vfs::normalize_path(&path).map_err(|_| ApiError::bad_request("chemin invalide"))?;
        let (owner, p) = (who.hex.clone(), path.clone());
        let found = self
            .services
            .db
            .readers()
            .read(move |c| {
                if p == "/" {
                    return Ok(None);
                }
                let row: Option<(Option<String>, Option<String>)> = c
                    .query_row(
                        &format!("SELECT e.cid, CASE WHEN json_extract(e.data, '$.shared_by') IS NOT NULL THEN {} END FROM ucloud_entries e WHERE e.owner_hex = ?1 AND e.path = ?2", LABEL_SQL.replace("{who}", "json_extract(e.data, '$.shared_by')")),
                        params![owner, p],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((cid, from)) = row else { return Ok(None) };
                let (mut link, mut invite, mut friends) = (None, None, Vec::new());
                if let Some(cid) = &cid {
                    let mut stmt = c.prepare("SELECT kind, at FROM ucloud_sharing WHERE owner_hex = ?1 AND cid = ?2")?;
                    for row in stmt.query_map(params![owner, cid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                        match row? {
                            (k, at) if k == "link" => link = Some(at),
                            (k, at) if k == "invite" => invite = Some(at),
                            _ => {}
                        }
                    }
                    let (low, high) = sent_bounds(&owner);
                    let suffix = format!(":{cid}");
                    let mut stmt = c.prepare("SELECT key FROM kv WHERE scope = ?1 AND key >= ?2 AND key < ?3 AND substr(key, -length(?4)) = ?4 ORDER BY updated_at DESC")?;
                    let hexes: Vec<String> = stmt
                        .query_map(params![crate::sharing::SENT_SCOPE, low, high, suffix], |r| r.get::<_, String>(0))?
                        .filter_map(|k| k.ok().and_then(|k| k.strip_prefix(&low).and_then(|rest| rest.split(':').next()).map(str::to_owned)))
                        .collect();
                    if !hexes.is_empty() {
                        let mut stmt = c.prepare(&format!("SELECT j.value, {} FROM json_each(?1) j ORDER BY j.key", LABEL_SQL.replace("{who}", "j.value")))?;
                        friends = stmt.query_map([json!(hexes).to_string()], |r| Ok(json!({ "hex": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)? })))?.collect::<Result<Vec<_>, _>>()?;
                    }
                }
                Ok(Some(json!({ "path": p, "public": is_public(&p), "link": link, "invite": invite, "friends": friends, "from": from })))
            })
            .await
            .map_err(db_err)?;
        found.ok_or_else(|| ApiError::not_found("fichier introuvable"))
    }
    async fn trash_put(&self, who: &Principal, paths: Vec<String>) -> Result<Value, ApiError> {
        let (mut trashed, mut failed) = (Vec::new(), Vec::new());
        for raw in paths {
            let path = match astro_dav::vfs::normalize_path(&raw) {
                Ok(p) => p,
                Err(_) => {
                    failed.push(json!({ "path": raw, "error": "chemin invalide" }));
                    continue;
                }
            };
            if let Err(why) = astro_dav::trash::check_trashable(&path) {
                failed.push(json!({ "path": path, "error": why }));
                continue;
            }
            let (o, p, now) = (who.hex.clone(), path.clone(), Self::now());
            match astro_dav::vfs::vfs_tx(&self.dav.db, move |tx| astro_dav::trash::trash_tx(tx, &o, &p, now)).await {
                Ok(item) => trashed.push(json!({ "id": item.id, "path": item.path })),
                Err(e) => failed.push(json!({ "path": path, "error": trash_error(&e) })),
            }
        }
        if !trashed.is_empty() {
            self.dav.publisher.as_ref().inspect(|p| p.notify(&who.hex));
            self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "ucloud", "ui:trash", format!("{} élément(s) mis à la corbeille", trashed.len()), None);
        }
        Ok(json!({ "trashed": trashed, "failed": failed }))
    }
    async fn trash_list(&self, who: &Principal) -> Result<Value, ApiError> {
        let owner = who.hex.clone();
        let items = self.services.db.readers().read(move |c| astro_dav::trash::list(c, &owner).map_err(|_| astro_db::DbError::Aborted)).await.map_err(db_err)?;
        let items: Vec<Value> = items
            .iter()
            .map(|i| {
                json!({
                    "id": i.id, "path": i.path, "name": astro_dav::vfs::name_of(&i.path),
                    "type": if i.kind == astro_dav::vfs::EntryKind::Dir { "dir" } else { "file" },
                    "size": i.size, "mime": i.mime, "at": i.at, "expires": i.expires(),
                })
            })
            .collect();
        Ok(json!({ "items": items, "retention_days": astro_dav::trash::RETENTION_DAYS }))
    }
    async fn trash_restore(&self, who: &Principal, ids: Vec<i64>) -> Result<Value, ApiError> {
        let (mut restored, mut failed) = (Vec::new(), Vec::new());
        for id in ids {
            let (o, now) = (who.hex.clone(), Self::now());
            match astro_dav::vfs::vfs_tx(&self.dav.db, move |tx| astro_dav::trash::restore_tx(tx, &o, id, now)).await {
                Ok(path) => restored.push(json!({ "id": id, "path": path })),
                Err(astro_dav::vfs::VfsError::NotFound) => failed.push(json!({ "id": id, "error": "cet élément n'est plus dans la corbeille" })),
                Err(e) => failed.push(json!({ "id": id, "error": trash_error(&e) })),
            }
        }
        if !restored.is_empty() {
            self.dav.publisher.as_ref().inspect(|p| p.notify(&who.hex));
            self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "ucloud", "ui:trash", format!("{} élément(s) restauré(s)", restored.len()), None);
        }
        Ok(json!({ "restored": restored, "failed": failed }))
    }
    async fn trash_empty(&self, who: &Principal, ids: Option<Vec<i64>>) -> Result<Value, ApiError> {
        let o = who.hex.clone();
        let out = astro_dav::vfs::vfs_tx(&self.dav.db, move |tx| astro_dav::trash::empty_tx(tx, &o, ids.as_deref())).await.map_err(db_err)?;
        // Seuls les blobs que plus aucune entrée ne référence quittent le magasin (une copie ailleurs les garde).
        astro_dav::server::release_blobs(&self.dav, out.cids).await;
        Ok(json!({ "removed": out.removed, "freed": out.freed }))
    }
    async fn ucloud_photos(&self, who: &Principal, before: Option<i64>, limit: usize) -> Result<Value, ApiError> {
        let owner = who.hex.clone();
        let limit_i = i64::try_from(limit).unwrap_or(60);
        let (items, next) = self
            .services
            .db
            .readers()
            .read(move |c| {
                const COLS: &str = "path, mime, size, mtime, taken_at, COALESCE(taken_at, mtime) AS t, json_extract(data, '$.thumb')";
                // Les affiches et pochettes de la médiathèque ne sont pas des photos du membre ; les vidéos n'y restent que si elles viennent d'un appareil photo (DCIM, Camera), les autres sont dans la Médiathèque.
                const KIND: &str = concat!("owner_hex = ?1 AND type = 'file' AND cid IS NOT NULL AND (mime LIKE 'image/%' OR (mime LIKE 'video/%' AND (path LIKE '/DCIM/%' OR path LIKE '%/DCIM/%' OR path LIKE '%/Camera/%'))) AND ", crate::not_companion_sql!());
                let map = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(i64, Value)> {
                    let t: i64 = r.get(5)?;
                    Ok((t, json!({ "path": r.get::<_, String>(0)?, "mime": r.get::<_, Option<String>>(1)?, "size": r.get::<_, Option<i64>>(2)?, "mtime": r.get::<_, Option<i64>>(3)?, "taken_at": r.get::<_, Option<i64>>(4)?, "thumb": thumb_of(r.get::<_, Option<String>>(6)?) })))
                };
                let mut stmt = c.prepare_cached(&format!("SELECT {COLS} FROM ucloud_entries e WHERE {KIND} AND (?2 IS NULL OR COALESCE(taken_at, mtime) < ?2) ORDER BY t DESC, path LIMIT ?3"))?;
                let mut rows = stmt.query_map(params![owner, before, limit_i], map)?.collect::<Result<Vec<_>, _>>()?;
                let mut next = None;
                if rows.len() as i64 == limit_i {
                    // Page pleine : on y ajoute les photos de la même seconde que la dernière (ordre par chemin),
                    // sinon la page suivante (`t < dernier`) les sauterait.
                    if let Some((t, last)) = rows.last().cloned() {
                        let last_path = last["path"].as_str().unwrap_or("").to_owned();
                        let mut tie = c.prepare_cached(&format!("SELECT {COLS} FROM ucloud_entries e WHERE {KIND} AND COALESCE(taken_at, mtime) = ?2 AND path > ?3 ORDER BY path"))?;
                        rows.extend(tie.query_map(params![owner, t, last_path], map)?.collect::<Result<Vec<_>, _>>()?);
                        next = Some(t);
                    }
                }
                Ok((rows.into_iter().map(|r| r.1).collect::<Vec<_>>(), next))
            })
            .await
            .map_err(db_err)?;
        Ok(json!({ "dav": self.dav.config.mount, "items": items, "next": next }))
    }
    async fn import_meta(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let items = body["items"].as_array().ok_or_else(|| ApiError::bad_request("items : liste attendue"))?;
        if items.len() > 500 {
            return Err(ApiError::bad_request("500 fichiers au plus par appel"));
        }
        let now = now_secs();
        // Chaque valeur est vérifiée ; une valeur douteuse est ignorée (jamais une erreur pour tout le lot).
        // (chemin, date de prise de vue, latitude, longitude, description)
        type Meta = (String, Option<i64>, Option<f64>, Option<f64>, Option<String>);
        let rows: Vec<Meta> = items
            .iter()
            .filter_map(|it| {
                let path = astro_dav::vfs::normalize_path(it["path"].as_str()?).ok()?;
                let taken = it["taken_at"].as_i64().filter(|t| (31_536_000..=now + 86_400).contains(t));
                let (lat, lon) = match (it["lat"].as_f64(), it["lon"].as_f64()) {
                    (Some(a), Some(o)) if (-90.0..=90.0).contains(&a) && (-180.0..=180.0).contains(&o) && (a != 0.0 || o != 0.0) => (Some(a), Some(o)),
                    _ => (None, None),
                };
                let desc = it["desc"].as_str().map(str::trim).filter(|d| !d.is_empty()).map(|d| d.chars().take(2000).collect::<String>());
                (taken.is_some() || lat.is_some() || desc.is_some()).then_some((path, taken, lat, lon, desc))
            })
            .collect();
        let owner = who.hex.clone();
        // Une valeur déjà notée (saisie, import précédent) n'est jamais écrasée ; la lecture EXIF qui suivra non plus (voir `thumb`).
        let updated = self
            .services
            .db
            .writer()
            .transaction(move |tx| {
                let mut n = 0usize;
                for (path, taken, lat, lon, desc) in &rows {
                    n += tx.execute(
                        "UPDATE ucloud_entries SET taken_at = COALESCE(taken_at, ?3), lat = COALESCE(lat, ?4), lon = COALESCE(lon, ?5), desc_text = COALESCE(NULLIF(desc_text, ''), ?6) \
                         WHERE owner_hex = ?1 AND path = ?2 AND type = 'file'",
                        rusqlite::params![owner, path, taken, lat, lon, desc],
                    )?;
                }
                Ok(n)
            })
            .await
            .map_err(db_err)?;
        if updated > 0 {
            self.dav.publisher.as_ref().inspect(|p| p.notify(&who.hex));
        }
        Ok(json!({ "updated": updated }))
    }
    async fn library(&self, who: &Principal, q: astro_ui::api::LibraryQuery) -> Result<Value, ApiError> {
        use astro_ui::api::LibraryQuery as Q;
        let owner = who.hex.clone();
        let now = now_secs();
        let query_vec = match &q {
            Q::Search(s) => vision_query(&self.services, self.seer.as_ref(), &owner, s.q.as_deref().unwrap_or_default()).await.map_err(db_err)?,
            _ => None,
        };
        self.services
            .db
            .readers()
            .read(move |c| {
                Ok(match q {
                    Q::Have(shas) => Ok(json!({ "have": crate::library::have(c, &owner, &shas)? })),
                    Q::Memories(day) => {
                        if let Some((md, y)) = day {
                            return Ok(Ok(json!({ "memories": crate::library::memories(c, &owner, &md, y)? })));
                        }
                        let (y, md): (i64, String) = c.query_row("SELECT CAST(strftime('%Y', ?1, 'unixepoch') AS INTEGER), strftime('%m-%d', ?1, 'unixepoch')", [now], |r| Ok((r.get(0)?, r.get(1)?)))?;
                        Ok(json!({ "memories": crate::library::memories(c, &owner, &md, y)? }))
                    }
                    Q::Trips => Ok(crate::souvenirs::trips(c, &owner, 40)?),
                    Q::Person(name, uid) => Ok(crate::souvenirs::person(c, &owner, &name, uid.as_deref())?),
                    Q::Timeline(None) => Ok(json!({ "months": crate::library::timeline_buckets(c, &owner)? })),
                    Q::Timeline(Some(ym)) => crate::library::timeline_month(c, &owner, &ym)?.map(|items| json!({ "ym": ym, "items": items })).ok_or_else(|| ApiError::bad_request("mois attendu au format AAAA-MM")),
                    Q::Search(s) => {
                        let bbox = match s.bbox.as_deref() {
                            None => None,
                            Some(b) => {
                                let v: Vec<f64> = b.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                                match v[..] {
                                    [s, w, n, e] if (-90.0..=90.0).contains(&s) && (-90.0..=90.0).contains(&n) && s <= n && (-180.0..=180.0).contains(&w) && (-180.0..=180.0).contains(&e) => Some((s, w, n, e)),
                                    _ => return Ok(Err(ApiError::bad_request("zone attendue : sud,ouest,nord,est en degrés"))),
                                }
                            }
                        };
                        let after = s.after_t.zip(s.after_p.clone());
                        let seen = match &query_vec {
                            Some(v) => crate::library::seen(c, &owner, v)?,
                            None => crate::library::Seen::default(),
                        };
                        let query = crate::library::Search { q: s.q, person: s.person, from: s.from, to: s.to, bbox, kind: s.kind, after, limit: s.limit.unwrap_or(60), seen: seen.strict, near: seen.near };
                        Ok(crate::library::search(c, &owner, &query)?)
                    }
                    Q::Map(m) => {
                        let bbox = m.bbox.as_deref().and_then(|b| {
                            let v: Vec<f64> = b.split(',').filter_map(|x| x.parse().ok()).collect();
                            (v.len() == 4).then(|| (v[0], v[1], v[2], v[3]))
                        });
                        let area = crate::library::MapArea { from: m.from, to: m.to, bbox, cell: m.cell.unwrap_or(5.0), items: m.items == Some(1) };
                        Ok(crate::library::map(c, &owner, &area)?)
                    }
                    Q::Duplicates(all) => Ok(crate::library::duplicates(c, &owner, all)?),
                    Q::Text(path) => Ok(crate::library::text(c, &owner, &path)?),
                })
            })
            .await
            .map_err(db_err)?
    }
    async fn ucloud_share(&self, who: &Principal, paths: Vec<String>, ttl_secs: i64, origin: String) -> Result<Value, ApiError> {
        use astro_dav::share::{ShareError, create_guest_link};
        let title = who.email.clone().unwrap_or_else(|| "uCloud".into());
        let link = create_guest_link(&self.dav.db, self.dav.blobs.as_ref(), &who.hex, &paths, &title, ttl_secs, Self::now()).await.map_err(|e| match e {
            ShareError::Nothing(p) => ApiError::not_found(format!("rien à partager : {p}")),
            ShareError::TooMany => ApiError::bad_request("trop de fichiers pour un seul lien"),
            other => {
                eprintln!("interface : partage impossible : {other}");
                ApiError::internal("création du lien impossible")
            }
        })?;
        self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "ucloud", "ui:share", format!("lien magique créé ({} fichier(s))", link.items), None);
        Ok(json!({ "url": format!("{origin}{}#{}", link.path, link.key_hex), "expires_at": link.expires_at, "items": link.items }))
    }
    async fn organize_status(&self, who: &Principal) -> Result<Value, ApiError> {
        self.organize_service()?.status(&who.hex).await.map_err(organize_err)
    }
    async fn organize_preview(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        self.organize_service()?.preview(&who.hex, &organize_options(body)?).await.map_err(organize_err)
    }
    async fn organize_run(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        self.organize_service()?.run(&who.hex, organize_options(body)?).await.map_err(organize_err)?;
        Ok(json!({ "started": true }))
    }
    async fn organize_stop(&self, who: &Principal) -> Result<Value, ApiError> {
        self.organize_service()?.stop(&who.hex).map_err(organize_err)?;
        Ok(json!({ "stopping": true }))
    }
    async fn organize_undo(&self, who: &Principal, run: String) -> Result<Value, ApiError> {
        let n = self.organize_service()?.undo(&who.hex, &run).await.map_err(organize_err)?;
        Ok(json!({ "restored": n }))
    }
    async fn pull_list(&self, who: &Principal) -> Result<Value, ApiError> {
        self.pull_service()?.list(&who.hex).await.map_err(pull_err)
    }
    async fn pull_add(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let draft: crate::webdav_pull::Draft = serde_json::from_value(body).map_err(|_| ApiError::bad_request("adresse, identifiant et mot de passe attendus"))?;
        self.pull_service()?.add(&who.hex, draft).await.map_err(pull_err)
    }
    async fn pull_remove(&self, who: &Principal, id: String) -> Result<Value, ApiError> {
        self.pull_service()?.remove(&who.hex, &id).await.map_err(pull_err)?;
        Ok(json!({ "removed": id }))
    }
    async fn pull_run(&self, who: &Principal, id: String, dry_run: bool) -> Result<Value, ApiError> {
        self.pull_service()?.run(&who.hex, &id, dry_run).await.map_err(pull_err)?;
        Ok(json!({ "started": id, "dry_run": dry_run }))
    }
    async fn pull_browse(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let b: crate::webdav_pull::Browse = serde_json::from_value(body).map_err(|_| ApiError::bad_request("source, ou adresse et identifiants, attendus"))?;
        self.pull_service()?.browse(&who.hex, b).await.map_err(pull_err)
    }
    async fn pull_folders(&self, who: &Principal, id: String, include: Vec<String>) -> Result<Value, ApiError> {
        self.pull_service()?.set_folders(&who.hex, &id, include).await.map_err(pull_err)
    }
    async fn pull_stop(&self, who: &Principal) -> Result<Value, ApiError> {
        self.pull_service()?.stop(&who.hex).map_err(pull_err)?;
        Ok(json!({ "stopping": true }))
    }
    async fn rotate_photos(&self, who: &Principal, paths: Vec<String>, turn: i8) -> Result<Value, ApiError> {
        let (mut rotated, mut failed) = (0, Vec::new());
        for p in paths {
            match crate::rotate::rotate_entry(&self.dav, &who.hex, &p, turn).await {
                Ok(()) => rotated += 1,
                Err(error) => failed.push(json!({ "path": p, "error": error })),
            }
        }
        Ok(json!({ "rotated": rotated, "failed": failed }))
    }
    async fn plant_fiche(&self, who: &Principal, path: String) -> Result<Value, ApiError> {
        let key = self.plant_key(&who.hex).await.map(|k| k.1);
        crate::plant_fiche::view(&self.dav, key, &who.hex, &path).await.map_err(ApiError::bad_request)
    }
    async fn plant_list(&self, who: &Principal) -> Result<Value, ApiError> {
        let key = self.plant_key(&who.hex).await.map(|k| k.1);
        crate::plant_fiche::list(&self.dav, key, &who.hex).await.map_err(ApiError::internal)
    }
    async fn plant_edit(&self, who: &Principal, path: String, edit: Value, lang: String) -> Result<Value, ApiError> {
        let edit: crate::plant_fiche::Edit = serde_json::from_value(edit).map_err(|e| ApiError::bad_request(format!("fiche illisible : {e}")))?;
        let out = crate::plant_fiche::edit(&self.dav, &who.hex, &path, edit, &lang).await.map_err(ApiError::bad_request)?;
        // uPl@ntNet apprend de l'espèce confirmée, en tâche de fond (regarder la photo prend un instant) ; un échec est dit au membre.
        let (plants, hex) = (self.plants.clone(), who.hex.clone());
        tokio::spawn(async move {
            if let Err(e) = plants.learn(&hex, &path).await {
                plants.activity.publish_to(astro_core::Audience::Owner(hex), "alert", "uplantnet", format!("uPl@ntNet n'a pas pu apprendre de cette plante ({e})"), None);
            }
        });
        Ok(out)
    }
    async fn plant_local(&self, who: &Principal, path: String, crop: Option<[u16; 4]>) -> Result<Value, ApiError> {
        let crop = crop.map(|[x, y, w, h]| crate::plantnet::Crop { x, y, w, h });
        self.plants.recognize(&who.hex, &path, crop).await.map_err(ApiError::bad_request)
    }
    async fn plant_learning(&self, who: &Principal) -> Result<Value, ApiError> {
        self.plants.status(&who.hex).await.map_err(ApiError::internal)
    }
    async fn plant_share(&self, who: &Principal, share: bool) -> Result<Value, ApiError> {
        self.plants.set_sharing(&who.hex, share).await.map_err(ApiError::bad_request)
    }
    async fn plant_identify(&self, who: &Principal, path: String, lang: String, crop: Option<[u16; 4]>) -> Result<Value, ApiError> {
        let key = self.plant_key(&who.hex).await.map(|k| k.0);
        let crop = crop.map(|[x, y, w, h]| crate::plantnet::Crop { x, y, w, h });
        crate::plant_fiche::recognize(&self.dav, key, &who.hex, &path, &lang, crop).await.map_err(ApiError::bad_request)
    }
    async fn public_move(&self, who: &Principal, paths: Vec<String>, publish: bool) -> Result<Value, ApiError> {
        let site = self.site.as_ref().ok_or_else(|| ApiError::unavailable("site public non activé sur cette station"))?;
        if paths.is_empty() {
            return Err(ApiError::bad_request("aucun fichier choisi"));
        }
        let out = site.set_public(&who.hex, &paths, publish).await;
        let n = out["moved"].as_array().map_or(0, Vec::len);
        if n > 0 {
            self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "system", "public", format!("{n} élément(s) {} Public", if publish { "publié(s) dans" } else { "retiré(s) de" }), None);
        }
        Ok(out)
    }
    async fn public_images(&self, who: &Principal) -> Result<Value, ApiError> {
        let site = self.site.as_ref().ok_or_else(|| ApiError::unavailable("site public non activé sur cette station"))?;
        Ok(site.images(&who.hex).await)
    }
    async fn friends(&self, who: &Principal) -> Result<Value, ApiError> {
        let f = self.friends_fn.as_ref().ok_or_else(|| ApiError::unavailable("envoi à des proches non activé"))?;
        f(who.hex.clone()).await.map_err(|e| {
            eprintln!("interface : proches : {e}");
            ApiError::internal("liste des proches indisponible")
        })
    }
    async fn backup_status(&self, who: &Principal) -> Result<Value, ApiError> {
        let b = self.backup.as_ref().ok_or_else(|| ApiError::unavailable("sauvegarde privée non activée"))?;
        (b.status)(who.hex.clone()).await.map_err(|e| {
            eprintln!("interface : sauvegarde privée : {e}");
            ApiError::internal("état de la sauvegarde indisponible")
        })
    }
    async fn backup_rescue(&self, who: &Principal, owner: String, accept: bool) -> Result<Value, ApiError> {
        let b = self.backup.as_ref().ok_or_else(|| ApiError::unavailable("sauvegarde privée non activée"))?;
        (b.rescue_answer)(who.hex.clone(), owner, accept).await.map_err(ApiError::bad_request)
    }
    async fn backup_pass_reset(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let b = self.backup.as_ref().ok_or_else(|| ApiError::unavailable("sauvegarde privée non activée"))?;
        (b.pass_reset)(Some(who.hex.clone()), body).await.map_err(ApiError::bad_request)
    }
    async fn backup_set(&self, who: &Principal, enabled: bool, host: Option<String>) -> Result<Value, ApiError> {
        let b = self.backup.as_ref().ok_or_else(|| ApiError::unavailable("sauvegarde privée non activée"))?;
        (b.set)(who.hex.clone(), enabled, host).await.map_err(ApiError::bad_request)
    }
    async fn backup_respond(&self, who: &Principal, owner: String, accept: bool, quota_bytes: u64) -> Result<Value, ApiError> {
        let b = self.backup.as_ref().ok_or_else(|| ApiError::unavailable("sauvegarde privée non activée"))?;
        // Volume maximal : ce qui reste du quota de l'hébergeur, sauvegarde déjà hébergée comprise dans son occupation.
        let account = astro_dav::auth::lookup_by_hex(&self.services.db, &who.hex).await.ok_or_else(|| ApiError::not_found("compte non hébergé ici"))?;
        let quota = self.dav.config.limits_for(&account).quota_total;
        let hex = who.hex.clone();
        let used = self.services.db.readers().read(move |c| astro_dav::vfs::used_bytes(c, &hex).map_err(|_| astro_db::DbError::Aborted)).await.map_err(db_err)?;
        (b.respond)(who.hex.clone(), owner, accept, quota_bytes, quota.saturating_sub(used)).await.map_err(ApiError::bad_request)
    }
    async fn exchanges(&self, who: &Principal, other: String) -> Result<Value, ApiError> {
        let f = self.exchanges_fn.as_ref().ok_or_else(|| ApiError::unavailable("envoi à des proches non activé"))?;
        f(who.hex.clone(), other).await.map_err(|e| {
            eprintln!("interface : échanges : {e}");
            ApiError::internal("échanges illisibles")
        })
    }
    async fn ucloud_send(&self, who: &Principal, paths: Vec<String>, friends: Vec<String>) -> Result<Value, ApiError> {
        let f = self.send_fn.as_ref().ok_or_else(|| ApiError::unavailable("envoi à des proches non activé"))?;
        f(who.hex.clone(), paths, friends).await.map_err(ApiError::bad_request)
    }
    async fn replication(&self, who: &Principal) -> Result<Value, ApiError> {
        let hex = who.hex.clone();
        let (mine, crawl, routes) = self
            .services
            .db
            .readers()
            .read(move |c| {
                let get = |scope: &str, key: &str| -> Option<Value> {
                    rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", [scope, key], |r| r.get::<_, String>(0))).ok().flatten().and_then(|t| serde_json::from_str(&t).ok())
                };
                Ok((get("replication", &hex), get("crawl_status", "last"), get("crawl_status", "routes")))
            })
            .await
            .map_err(db_err)?;
        Ok(json!({ "mine": mine, "crawl": crawl, "routes": routes.unwrap_or_else(|| json!([])) }))
    }
}
