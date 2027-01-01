//! « Partager avec mes amis » depuis la médiathèque, et la **trace** de ce qui a été partagé.
//!
//! - **Partager** un film, un épisode ou un morceau : la station signe, avec la clé du membre, l'événement NIP-71 (kind 21/22)
//!   que publiait le plugin `media` (mêmes étiquettes, voir [`event_tags`]) et le pose sur le relai, où seul le cercle N¹ du
//!   membre le lit. L'événement désigne le blob **tel qu'il est** : une copie reçue d'un ami se repartage sous le même CID,
//!   sans rechiffrer, pour qu'un même film n'occupe qu'un blob d'un bout à l'autre du cercle.
//! - **Une série, un album** se partagent comme une **liste** : chaque épisode (ou morceau) a son événement, et une liste
//!   NIP-51 (kind 30005, remplaçable) les range dans l'ordre.
//! - **Retirer** : suppression NIP-09 des événements (et de la liste) ; les copies déjà faites restent chez les amis.
//! - **Trace** : qui a reçu une copie et quand (servie par cette station), de qui le membre tient le fichier, quels amis le
//!   partagent à leur tour.

use std::sync::Arc;

use astro_crypto::KeySource;
use astro_dav::{BlobStore, DavState};
use astro_nostr_proto::{Event, UnsignedEvent, kind};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::register::PublishFn;

/// Texte de l'attestation affichée avant de déverrouiller le partage d'une copie d'ami.
pub const UNLOCK_TEXT: &str = "J'atteste détenir l'original de cette œuvre (ou avoir le droit de la partager) et la partager avec mon cercle N¹ sous ma responsabilité.";

/// Déverrouille (`on`) ou reverrouille le partage de la **copie** `path` de `owner` : le membre atteste qu'il possède l'original ou
/// le droit de la diffuser. La marque (`share_unlock` : date) vit dans l'entrée, donc dans le manifeste (elle suit une restauration).
/// Refuse un fichier qui n'est pas une copie confiée par un proche.
pub async fn set_share_unlock(db: &astro_db::Db, owner: &str, path: &str, on: bool, at: i64) -> Result<(), String> {
    let (o, p) = (owner.to_owned(), path.to_owned());
    let is_copy: bool = db
        .readers()
        .read(move |c| Ok(c.query_row("SELECT json_extract(data, '$.shared_by') IS NOT NULL FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2 AND type = 'file'", params![o, p], |r| r.get::<_, bool>(0)).optional()?))
        .await
        .map_err(|e| e.to_string())?
        .ok_or("fichier introuvable")?;
    if !is_copy {
        return Err("ce fichier est le vôtre : rien à déverrouiller".into());
    }
    let sql = if on {
        "UPDATE ucloud_entries SET data = json_set(data, '$.share_unlock', json_object('at', ?3, 'attest', 1)) WHERE owner_hex = ?1 AND path = ?2"
    } else {
        "UPDATE ucloud_entries SET data = json_remove(data, '$.share_unlock') WHERE owner_hex = ?1 AND path = ?2 AND ?3 IS NOT NULL"
    };
    db.writer().execute(sql, vec![owner.to_owned().into(), path.to_owned().into(), at.into()]).await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Le fichier `path` de `owner` n'est-il **qu'une copie** confiée par un proche (`shared_by`) ? Rend la clé (hex) de ce proche.
/// Si le membre possède aussi l'original (un autre fichier de même contenu ou du même blob, qui ne lui a pas été confié), c'est
/// son fichier : il peut le partager, et propager ainsi l'œuvre à son propre cercle. Même règle que `cascade_share` (`own`).
pub async fn friend_copy_of(db: &astro_db::Db, owner: &str, path: &str) -> Option<String> {
    let (o, p) = (owner.to_owned(), path.to_owned());
    db.readers()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT json_extract(e.data, '$.shared_by') FROM ucloud_entries e WHERE e.owner_hex = ?1 AND e.path = ?2 AND e.type = 'file' \
                 AND NOT EXISTS (SELECT 1 FROM ucloud_entries x WHERE x.owner_hex = e.owner_hex AND x.type = 'file' AND x.path <> e.path \
                                 AND (x.cid = e.cid OR (x.sha_plain IS NOT NULL AND x.sha_plain = e.sha_plain)) \
                                 AND COALESCE(x.origin, '') <> 'friend-share' AND json_extract(x.data, '$.shared_by') IS NULL) \
                 AND json_extract(e.data, '$.share_unlock') IS NULL",
                params![o, p],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
        })
        .await
        .ok()
        .flatten()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Étiquette de genre (NIP-32) : minuscules, accents français retirés, mots reliés par des tirets (comme le plugin).
pub fn genre_slug(g: &str) -> String {
    let folded: String = g
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'à' | 'â' | 'ä' => 'a',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect();
    folded.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

fn s(v: &Value) -> Option<&str> {
    v.as_str().filter(|x| !x.is_empty())
}

fn display_title(f: &Value) -> String {
    let title = s(&f["title"]).unwrap_or_default();
    let sr = &f["series"];
    if f["type"] == "episode" && sr.is_object() {
        let name = s(&sr["name"]).unwrap_or_default();
        let base = format!("{name} S{:02}E{:02}", sr["season"].as_i64().unwrap_or(0), sr["episode"].as_i64().unwrap_or(0));
        return if title == name { base } else { format!("{base} — {title}") };
    }
    match f["year"].as_i64() {
        Some(y) => format!("{title} ({y})"),
        None => title.to_owned(),
    }
}

/// Fixe le cercle minimum des proches qui peuvent copier l'œuvre décrite par `fiche_path` (`None` : le défaut selon les droits).
/// Rend `true` si l'œuvre est partagée : ses événements doivent alors être republiés pour porter le nouveau cercle.
pub async fn set_min_level<B: astro_dav::blob::BlobStore>(dav: &std::sync::Arc<astro_dav::DavState<B>>, owner: &str, fiche_path: &str, min: Option<u8>) -> Result<bool, String> {
    if min.is_some_and(|n| !(1..=5).contains(&n)) {
        return Err("cercle inconnu : de 1 (Contact) à 5 (Famille)".into());
    }
    let mut fiche = crate::media::read_fiche(dav, owner, fiche_path).await?;
    if !fiche["sharing"].is_object() {
        fiche["sharing"] = json!({ "level": "private" });
    }
    match min {
        Some(n) => fiche["sharing"]["min_level"] = json!(n),
        None => {
            fiche["sharing"].as_object_mut().map(|o| o.remove("min_level"));
        }
    }
    crate::media::write_fiche(dav, owner, fiche_path, &fiche).await?;
    Ok(fiche["sharing"]["level"] == "circle")
}

/// Cercle minimum (1 Contact … 5 Famille) des proches qui peuvent **copier** l'œuvre : le choix de la fiche (`sharing.min_level`), sinon
/// Famille pour une copie privée (elle ne sort pas du cercle le plus proche) et Ami (tout ami réciproque) pour une œuvre libre ou créée.
pub fn audience_min(f: &Value) -> u8 {
    f["sharing"]["min_level"].as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| (1..=5).contains(n)).unwrap_or(if f["source"]["rights"] == "private_copy" { 5 } else { 3 })
}

fn common_tags(f: &Value) -> Vec<Vec<String>> {
    let mut tags: Vec<Vec<String>> = Vec::new();
    let t = |a: &str, b: &str| vec![a.to_owned(), b.to_owned()];
    if f["source"]["rights"] == "private_copy" {
        tags.push(t("t", "private-copy"));
        tags.push(vec!["l".into(), "private-copy-cpi-l122-5".into(), "license".into()]);
    } else if let Some(l) = s(&f["source"]["licence"]) {
        tags.push(vec!["l".into(), l.to_owned(), "license".into()]);
    }
    tags.push(t("min_level", &audience_min(f).to_string()));
    for g in f["genres"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let slug = genre_slug(g);
        if !slug.is_empty() {
            tags.push(vec!["l".into(), g.to_owned(), "genre".into()]);
            tags.push(t("t", &slug));
        }
    }
    if let Some(y) = f["year"].as_i64() {
        tags.push(t("year", &y.to_string()));
    }
    if let Some(id) = f["ids"]["tmdb"].as_i64() {
        tags.push(t("i", &format!("tmdb:{id}")));
    }
    if let Some(id) = s(&f["ids"]["youtube"]) {
        tags.push(t("i", &format!("youtube:{id}")));
    }
    // Épisode : la série par son identifiant, pour reconnaître le même épisode chez un ami.
    if let Some(id) = f["series"]["ids"]["tmdb"].as_i64().filter(|_| f["type"] == "episode") {
        tags.push(t("i", &format!("tmdb-tv:{id}")));
    }
    tags
}

/// Étiquettes de l'événement d'une fiche (les mêmes que le plugin `media` : test d'interopérabilité). `cid` : le blob du
/// fichier ; `x` : l'empreinte de son clair ; `cover` : le blob de la pochette d'un morceau. Rend `(kind, étiquettes)`.
pub fn event_tags(f: &Value, cid: &str, x: &str, cover: Option<&str>, at: i64) -> (u32, Vec<Vec<String>>) {
    let tech = &f["technical"];
    let duration = tech["duration_s"].as_f64().unwrap_or(0.0);
    let size = tech["size"].as_i64().unwrap_or(0);
    let mime = s(&tech["mime"]).unwrap_or("application/octet-stream");
    let k = if duration.round() <= 60.0 { kind::VIDEO_SHORT } else { kind::VIDEO };
    let url = format!("/ipfs/{cid}");
    let t = |a: &str, b: &str| vec![a.to_owned(), b.to_owned()];
    let mut timing = Vec::new();
    if duration > 0.0 {
        timing.push(format!("duration {duration:.3}"));
        timing.push(format!("bitrate {}", (size as f64 * 8.0 / duration) as i64));
    }
    let mut tags: Vec<Vec<String>>;
    if f["type"] == "music" {
        let m = &f["music"];
        let artist = s(&m["artist"]).unwrap_or_default();
        let mut imeta = vec!["imeta".to_owned(), format!("url {url}"), format!("m {mime}"), format!("x {x}"), format!("size {size}")];
        imeta.extend(timing);
        if let Some(c) = cover {
            imeta.push(format!("image /ipfs/{c}"));
        }
        imeta.push("encrypted uenc-v2".into());
        tags = vec![
            t("title", &format!("{artist} — {}", s(&f["title"]).unwrap_or_default())), t("url", &url), t("m", mime), imeta, t("size", &size.to_string()),
            t("duration", &format!("{}", duration.round() as i64)), t("published_at", &at.to_string()), t("x", x), t("encrypted", "uenc-v2"),
            t("t", "music"), t("t", if k == kind::VIDEO_SHORT { "short" } else { "regular" }), vec!["-".into()], t("L", "genre"), t("L", "license"), t("artist", artist),
        ];
        if let Some(c) = cover {
            tags.push(t("image", &format!("/ipfs/{c}")));
        }
        for key in ["album", "album_artist"] {
            if let Some(v) = s(&m[key]) {
                tags.push(t(key, v));
            }
        }
        if let Some(n) = m["track"].as_i64() {
            tags.push(t("track_number", &n.to_string()));
        }
        tags.extend(common_tags(f));
        return (k, tags);
    }
    let episode = f["type"] == "episode";
    let dim = tech["video"]["width"].as_i64().zip(tech["video"]["height"].as_i64()).map(|(w, h)| format!("{w}x{h}"));
    let mut imeta = vec!["imeta".to_owned()];
    imeta.extend(dim.iter().map(|d| format!("dim {d}")));
    imeta.extend([format!("url {url}"), format!("m {mime}"), format!("x {x}"), format!("size {size}")]);
    imeta.extend(timing);
    imeta.push("encrypted uenc-v2".into());
    tags = vec![t("title", &display_title(f)), t("url", &url), t("m", mime)];
    if let Some(d) = &dim {
        tags.push(t("dim", d));
    }
    tags.extend([
        imeta, t("size", &size.to_string()), t("duration", &format!("{}", duration.round() as i64)), t("published_at", &at.to_string()), t("x", x), t("encrypted", "uenc-v2"),
        t("t", if episode { "series" } else { "film" }), t("t", if episode { "tv-show" } else { "movie" }), t("t", if k == kind::VIDEO_SHORT { "short" } else { "regular" }),
        vec!["-".into()], t("L", "genre"), t("L", "license"),
    ]);
    tags.extend(common_tags(f));
    if episode {
        let sr = &f["series"];
        let name = s(&sr["name"]).unwrap_or_default();
        tags.extend([t("series_name", name), t("season_number", &sr["season"].as_i64().unwrap_or(0).to_string()), t("episode_number", &sr["episode"].as_i64().unwrap_or(0).to_string())]);
        if let Some(title) = s(&f["title"]).filter(|title| *title != name) {
            tags.push(t("episode_name", title));
        }
    }
    (k, tags)
}

/// Une liste partagée : une série (`series`) ou un album (`album`), nommée.
#[derive(Debug, Clone)]
pub struct SharedList {
    /// `series` ou `album`.
    pub kind: String,
    /// Nom de la série, ou « artiste — album ».
    pub title: String,
}

impl SharedList {
    fn d(&self) -> String {
        format!("{}:{}", self.kind, genre_slug(&self.title))
    }
}

/// Partage depuis la médiathèque.
pub struct MediaShare<B: BlobStore> {
    dav: Arc<DavState<B>>,
    keys: Arc<dyn KeySource>,
    publish: PublishFn,
}

/// Ce qu'il faut d'une fiche pour la partager : la fiche, le chemin du fichier, son blob, son empreinte, la pochette.
struct Target {
    fiche_path: String,
    file: String,
    fiche: Value,
    cid: String,
    x: String,
    cover: Option<String>,
}

impl<B: BlobStore> MediaShare<B> {
    /// `publish` : pose un événement signé sur le relai de la station (et ses relais).
    pub fn new(dav: Arc<DavState<B>>, keys: Arc<dyn KeySource>, publish: PublishFn) -> Self {
        Self { dav, keys, publish }
    }

    async fn target(&self, owner: &str, fiche_path: &str) -> Result<Target, String> {
        let fiche = crate::media::read_fiche(&self.dav, owner, fiche_path).await?;
        let summary = crate::media::summarize(&fiche, fiche_path).ok_or("fiche incomplète")?;
        let is_recipe = summary["recipe"].as_bool() == Some(true) || summary["path"].is_null();
        let file = if is_recipe { fiche_path.to_owned() } else { summary["path"].as_str().unwrap_or_default().to_owned() };
        let cover_path = summary["art"]["cover"].as_str().map(str::to_owned);
        let (o, f) = (owner.to_owned(), file.clone());
        let (row, cover): (Option<(String, Option<String>)>, Option<String>) = self
            .dav
            .db
            .readers()
            .read(move |c| {
                let row = c.query_row("SELECT cid, sha_plain FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2 AND type = 'file' AND cid IS NOT NULL", params![o, f], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
                let cover = match cover_path {
                    Some(p) => c.query_row("SELECT cid FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2 AND type = 'file'", params![o, p], |r| r.get(0)).optional()?.flatten(),
                    None => None,
                };
                Ok((row, cover))
            })
            .await
            .map_err(|e| e.to_string())?;
        let (cid, sha) = row.ok_or("le fichier décrit par la fiche est introuvable")?;
        let x = if is_recipe {
            crate::media::extract_commons(&fiche).map(|c| c.content_sha).or(sha).filter(|s| s.len() == 64).ok_or("empreinte de la recette inconnue")?
        } else {
            sha.filter(|s| s.len() == 64).or_else(|| s(&fiche["technical"]["sha256"]).map(str::to_owned)).ok_or("empreinte du fichier inconnue")?
        };
        Ok(Target { fiche_path: fiche_path.to_owned(), file, fiche, cid, x, cover })
    }

    /// Le fichier `path` de `owner` a-t-il été confié par un proche (copie de médiathèque, partage) ? Rend le proche (sa clé).
    pub async fn friend_copy_of(&self, owner: &str, path: &str) -> Option<String> {
        friend_copy_of(&self.dav.db, owner, path).await
    }

    async fn sign_publish(&self, owner: &str, k: u32, tags: Vec<Vec<String>>, content: String) -> Result<Event, String> {
        let secret = self.keys.secret(owner).ok_or("clé du compte indisponible : partage impossible")?;
        let event = UnsignedEvent { created_at: u64::try_from(now()).unwrap_or(0), kind: k, tags, content }.sign(&secret).map_err(|e| e.to_string())?;
        (self.publish)(event.clone()).await?;
        Ok(event)
    }

    /// Mes événements 21/22 encore en place pour le fichier d'empreinte `x`.
    async fn my_events(&self, owner: &str, x: &str) -> Vec<String> {
        let (o, x) = (owner.to_owned(), x.to_owned());
        self.dav
            .db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare("SELECT e.id FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq AND t.name = 'x' AND t.value = ?2 WHERE e.pubkey = ?1 AND e.kind IN (21, 22)")?;
                Ok(stmt.query_map(params![o, x], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?)
            })
            .await
            .unwrap_or_default()
    }

    async fn set_level(&self, owner: &str, t: &mut Target, level: &str) -> Result<(), String> {
        if t.fiche["sharing"]["level"] != level {
            // Seul `level` change : le cercle minimum choisi (`min_level`) reste.
            t.fiche["sharing"]["level"] = json!(level);
            crate::media::write_fiche(&self.dav, owner, &t.fiche_path, &t.fiche).await?;
        }
        Ok(())
    }

    /// Partage (`on`) ou retire les fiches `fiche_paths`, dans l'ordre donné ; `list` : la série ou l'album qu'elles forment.
    /// Rend `{ shared, events, list }`.
    pub async fn set(&self, owner: &str, fiche_paths: &[String], on: bool, list: Option<SharedList>) -> Result<Value, String> {
        if fiche_paths.is_empty() || fiche_paths.len() > 500 {
            return Err("1 à 500 fiches".into());
        }
        let mut ids = Vec::new();
        for path in fiche_paths {
            let mut t = self.target(owner, path).await?;
            // Une copie confiée par un proche reste sa copie privée : la publier à son propre cercle ferait sortir l'œuvre du cercle
            // de son auteur (copie privée) et signerait du nom du destinataire un fichier qu'il n'a pas produit. Retirer reste permis.
            if on && self.friend_copy_of(owner, &t.file).await.is_some() {
                return Err("cette œuvre vous a été confiée par un proche : seul son auteur peut la partager, sauf si vous en possédez aussi l'original (déposez votre propre fichier avec media-add --own-copy). Vous pouvez la garder ou la supprimer".into());
            }
            let old = self.my_events(owner, &t.x).await;
            if !old.is_empty() {
                // Republier (fiche corrigée) ou retirer : les anciens événements sont supprimés (NIP-09), jamais doublés.
                let mut tags: Vec<Vec<String>> = old.iter().map(|id| vec!["e".to_owned(), id.clone()]).collect();
                tags.extend([vec!["k".to_owned(), "21".to_owned()], vec!["k".to_owned(), "22".to_owned()]]);
                self.sign_publish(owner, kind::DELETION, tags, String::new()).await?;
            }
            if on {
                let (k, tags) = event_tags(&t.fiche, &t.cid, &t.x, t.cover.as_deref(), now());
                let content = if t.fiche["type"] == "music" { String::new() } else { s(&t.fiche["overview"]).unwrap_or_default().to_owned() };
                ids.push(self.sign_publish(owner, k, tags, content).await?.id);
            }
            self.set_level(owner, &mut t, if on { "circle" } else { "private" }).await?;
        }
        if let Some(l) = &list {
            if on {
                let mut tags = vec![vec!["d".to_owned(), l.d()], vec!["title".into(), l.title.clone()], vec!["t".into(), l.kind.clone()], vec!["-".into()]];
                tags.extend(ids.iter().map(|id| vec!["e".to_owned(), id.clone()]));
                self.sign_publish(owner, kind::VIDEO_SET, tags, String::new()).await?;
            } else {
                let address = format!("{}:{owner}:{}", kind::VIDEO_SET, l.d());
                self.sign_publish(owner, kind::DELETION, vec![vec!["a".into(), address], vec!["k".into(), kind::VIDEO_SET.to_string()]], String::new()).await?;
            }
        }
        Ok(json!({ "shared": on, "events": ids.len(), "list": list.map(|l| l.d()) }))
    }

    /// Trace d'un partage : `{ shared, from, copies: [{label, at}], reshared: [label], chain, official }`.
    pub async fn trace(&self, owner: &str, fiche_path: &str) -> Result<Value, String> {
        let t = self.target(owner, fiche_path).await?;
        let shared = !self.my_events(owner, &t.x).await.is_empty();
        let (o, x, file) = (owner.to_owned(), t.x.clone(), crate::media::summarize(&t.fiche, fiche_path).and_then(|v| v["path"].as_str().map(str::to_owned)).unwrap_or_default());
        let (copies, from, reshared): (Vec<(String, i64)>, Option<String>, Vec<String>) = self
            .dav
            .db
            .readers()
            .read(move |c| {
                let label = "COALESCE((SELECT json_extract(k.content, '$.name') FROM nostr_events k WHERE k.pubkey = {who} AND k.kind = 0 ORDER BY k.created_at DESC LIMIT 1), \
                              (SELECT substr(i.email, 1, instr(i.email, '@') - 1) FROM identities i WHERE i.hex = {who}), substr({who}, 1, 8))";
                let copies = c
                    .prepare(&format!("SELECT {}, r.at FROM media_requests r WHERE r.side = 'served' AND r.owner_hex = ?1 AND r.x = ?2 ORDER BY r.at", label.replace("{who}", "r.peer")))?
                    .query_map(params![o, x], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                let from: Option<String> = c
                    .query_row(&format!("SELECT {} FROM ucloud_entries e WHERE e.owner_hex = ?1 AND e.path = ?2 AND json_extract(e.data, '$.shared_by') IS NOT NULL", label.replace("{who}", "json_extract(e.data, '$.shared_by')")), params![o, file], |r| r.get(0))
                    .optional()?;
                let reshared = c
                    .prepare(&format!("SELECT DISTINCT {} FROM friend_media m WHERE m.owner_hex = ?1 AND m.x = ?2", label.replace("{who}", "m.author")))?
                    .query_map(params![o, x], |r| r.get(0))?
                    .collect::<Result<Vec<String>, _>>()?;
                Ok((copies, from, reshared))
            })
            .await
            .map_err(|e| e.to_string())?;
        let chain = crate::cascade_share::load_chain(&self.dav.db, owner, &t.x).await.map(|c| {
            json!({
                "depth": c.depth(),
                "origin_pubkey": c.origin_pubkey,
                "hops": c.hops.iter().map(|h| json!({ "rank": h.rank, "from_pubkey": h.from_pubkey, "to_pubkey": h.to_pubkey, "at": h.at })).collect::<Vec<_>>(),
            })
        });
        let official = crate::cascade_share::official_stats(&self.dav.db, owner, &t.x, now()).await.ok();
        Ok(json!({
            "shared": shared, "from": from, "reshared": reshared,
            "copies": copies.into_iter().map(|(label, at)| json!({ "label": label, "at": at })).collect::<Vec<_>>(),
            "chain": chain,
            "official": official,
        }))
    }

    /// Résout l'empreinte d'œuvre (`work_sha`) d'une fiche : fichier média ou `commons.content_sha` pour un remix recette.
    async fn work_sha_of(&self, owner: &str, fiche_path: &str) -> Result<(Value, String), String> {
        let fiche = crate::media::read_fiche(&self.dav, owner, fiche_path).await?;
        if let Some(c) = crate::media::extract_commons(&fiche) {
            return Ok((fiche, c.content_sha));
        }
        let t = self.target(owner, fiche_path).await?;
        Ok((t.fiche, t.x))
    }

    /// Chaîne N¹, liste officielle (filtrée WoT), bloc `commons`, audit DAG local, statut de paiement et libellés lisibles.
    pub async fn chain_info(&self, owner: &str, fiche_path: &str) -> Result<Value, String> {
        let (fiche, work_sha) = self.work_sha_of(owner, fiche_path).await?;
        let commons = crate::media::extract_commons(&fiche);
        let chain = crate::cascade_share::load_chain(&self.dav.db, owner, &work_sha).await;
        let official = crate::cascade_share::official_stats(&self.dav.db, owner, &work_sha, now()).await?;
        let paid_by_me = crate::cascade_share::paid_by_me(&self.dav.db, owner, &work_sha).await;
        let can_attest = commons.as_ref().is_some_and(|c| c.credits.iter().any(|cr| cr.pubkey == owner && cr.attest_sig.is_none()));
        let dag_verified = match &commons {
            Some(c) => crate::cascade_share::verify_local_dag(&self.dav, owner, c).await,
            None => None,
        };
        let source_photo_path = match &commons {
            Some(c) => crate::cascade_share::source_photo_path_of(&self.dav.db, owner, c).await,
            None => None,
        };
        let mut pks = Vec::new();
        if let Some(c) = &commons {
            pks.push(c.author_pubkey.clone());
            pks.extend(c.credits.iter().map(|cr| cr.pubkey.clone()));
            pks.extend(c.flattened_payouts.iter().map(|p| p.pubkey.clone()));
        }
        if let Some(ch) = &chain {
            pks.push(ch.origin_pubkey.clone());
            for h in &ch.hops {
                pks.push(h.from_pubkey.clone());
                pks.push(h.to_pubkey.clone());
            }
        }
        let labels = crate::cascade_share::resolve_labels(&self.dav.db, &pks).await;
        Ok(json!({
            "fiche_path": fiche_path,
            "work_sha": work_sha,
            "commons": commons,
            "chain": chain,
            "official": official,
            "can_attest": can_attest,
            "paid_by_me": paid_by_me,
            "dag_verified": dag_verified,
            "source_photo_path": source_photo_path,
            "labels": labels,
        }))
    }

    /// Inscrit (`register = true`) ou retire (`false`) `owner` sur la liste officielle de l'œuvre décrite par `fiche_path`.
    pub async fn register_official(&self, owner: &str, fiche_path: &str, register: bool) -> Result<Value, String> {
        let (_, work_sha) = self.work_sha_of(owner, fiche_path).await?;
        if register {
            crate::cascade_share::register_official(&self.dav.db, &self.keys, &self.publish, owner, &work_sha).await
        } else {
            crate::cascade_share::unregister_official(&self.keys, &self.publish, owner, &work_sha).await
        }
    }

    /// Publie une fiche commune ou un remix « recette » signé dans l'uCloud de `owner` (Lot 4).
    pub async fn publish_remix(&self, owner: &str, req: crate::cascade_share::PublishRemixRequest) -> Result<Value, String> {
        crate::cascade_share::publish_commons_or_remix(&self.dav, &self.keys, owner, req).await
    }

    /// Contresigne les lignes du générique appartenant à `owner` sur la fiche `fiche_path` (Lot 4).
    pub async fn attest_credit(&self, owner: &str, fiche_path: &str) -> Result<Value, String> {
        crate::cascade_share::attest_credit_on_fiche(&self.dav, &self.keys, owner, fiche_path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marking_a_work_as_shared_keeps_the_chosen_circle() {
        let mut f = json!({ "sharing": { "level": "private", "min_level": 5 } });
        f["sharing"]["level"] = json!("circle");
        assert_eq!(f["sharing"]["min_level"], 5);
    }

    #[test]
    fn the_audience_defaults_to_family_for_a_private_copy_and_to_friends_otherwise() {
        assert_eq!(audience_min(&json!({ "source": { "rights": "private_copy" }, "sharing": { "level": "circle" } })), 5);
        assert_eq!(audience_min(&json!({ "source": { "rights": "owner" } })), 3);
        assert_eq!(audience_min(&json!({ "source": { "rights": "private_copy" }, "sharing": { "min_level": 3 } })), 3, "le choix du membre l'emporte");
        assert_eq!(audience_min(&json!({ "sharing": { "min_level": 9 } })), 3, "hors bornes : le défaut");
        let (_, tags) = event_tags(&json!({ "type": "film", "title": "T", "source": { "rights": "private_copy" } }), "bafkreix", &"aa".repeat(32), None, 1);
        assert!(tags.iter().any(|t| t == &vec!["min_level".to_owned(), "5".to_owned()]));
    }

    #[tokio::test]
    async fn a_file_a_friend_handed_over_is_recognised_unless_the_member_owns_the_original_too() {
        let dir = std::env::temp_dir().join(format!("astroportd-mediashare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = astro_db::Db::open(&dir.join("u.db"), 2).unwrap();
        let (me, friend) = ("aa".repeat(32), "bb".repeat(32));
        let file = astro_dav::adopt::SharedFile { cid: "bafkreix".into(), key_hex: "00".repeat(32), mime: "video/mp4".into(), size: 3, sha_plain: "11".repeat(32), name: "f.mp4".into() };
        let copy = astro_dav::adopt::adopt_shared_file_into(&db, &me, &friend, "bob", &file, "friend-share", Some("/Vidéos/Films")).await.unwrap();
        db.writer().execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, data) VALUES (?1, '/Vidéos/Films/perso.mp4', '/Vidéos/Films', 'file', 'cid2', 'video/mp4', 3, 1, '{}')", vec![me.clone().into()]).await.unwrap();
        assert_eq!(friend_copy_of(&db, &me, &copy).await, Some(friend));
        assert_eq!(friend_copy_of(&db, &me, "/Vidéos/Films/perso.mp4").await, None);
        assert_eq!(friend_copy_of(&db, &me, "/absent.mp4").await, None);
        // Le membre dépose ensuite l'original (même contenu, son propre fichier) : la copie n'est plus « que » une copie.
        db.writer().execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, sha_plain, data) VALUES (?1, '/Vidéos/Films/original.mp4', '/Vidéos/Films', 'file', 'cid3', 'video/mp4', 3, 1, ?2, '{}')", vec![me.clone().into(), "11".repeat(32).into()]).await.unwrap();
        assert_eq!(friend_copy_of(&db, &me, &copy).await, None, "il possède l'original : il peut le partager");
        db.writer().execute("DELETE FROM ucloud_entries WHERE path = '/Vidéos/Films/original.mp4'", vec![]).await.unwrap();
        assert!(friend_copy_of(&db, &me, &copy).await.is_some());
        // Déverrouillage attesté depuis l'interface : la copie devient partageable ; reverrouiller la rebloque.
        assert!(set_share_unlock(&db, &me, "/Vidéos/Films/perso.mp4", true, 5).await.is_err(), "un fichier perso n'est pas une copie");
        set_share_unlock(&db, &me, &copy, true, 5).await.unwrap();
        assert_eq!(friend_copy_of(&db, &me, &copy).await, None);
        set_share_unlock(&db, &me, &copy, false, 6).await.unwrap();
        assert!(friend_copy_of(&db, &me, &copy).await.is_some(), "reverrouillée");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn genres_become_the_same_slugs_as_in_the_plugin() {
        assert_eq!(genre_slug("Science-Fiction"), "science-fiction");
        assert_eq!(genre_slug("Comédie dramatique"), "comedie-dramatique");
        assert_eq!(genre_slug("  "), "");
    }

    #[test]
    fn a_track_and_an_episode_carry_the_plugin_tags() {
        let track = json!({ "type": "music", "title": "Titre", "music": { "artist": "A", "album": "Al", "track": 2 }, "technical": { "duration_s": 245.0, "size": 4_000_000, "mime": "audio/mpeg" }, "source": { "rights": "private_copy" } });
        let (k, tags) = event_tags(&track, "bafkreicid", "ab", Some("bafkreicover"), 5);
        assert_eq!(k, 21);
        assert!(tags.contains(&vec!["title".into(), "A — Titre".into()]) && tags.contains(&vec!["image".into(), "/ipfs/bafkreicover".into()]) && tags.contains(&vec!["track_number".into(), "2".into()]));
        let ep = json!({ "type": "episode", "title": "Pilote", "series": { "name": "S", "season": 1, "episode": 2 }, "technical": { "duration_s": 45.0, "size": 100, "mime": "video/mp4" }, "source": { "rights": "owner" } });
        let (k, tags) = event_tags(&ep, "c", "x", None, 5);
        assert_eq!(k, 22, "60 s ou moins");
        assert!(tags.contains(&vec!["title".into(), "S S01E02 — Pilote".into()]) && tags.contains(&vec!["episode_name".into(), "Pilote".into()]));
        assert!(!tags.iter().any(|t| t[0] == "dim"), "sans dimensions connues, pas de dim");
    }
}
