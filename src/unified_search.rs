//! **Index unifié** : une seule table plein texte (`search_docs`, FTS5) pour ce qui n'est pas un fichier lu par OCR — fiches de la
//! Médiathèque, messages, fiches du carnet, noms de fichiers du coffre — et une seule façon de chercher, avec **champs** et **étendues**.
//!
//! - **Champs** (colonnes FTS5) : `title`, `people`, `body`, `place`, `audio`, `meta`. On les cible dans la requête :
//!   `acteur:miyazaki`, `langue:anglais`, `genre:animation`, `"titre:le voyage"` ; sans préfixe, tous les champs sont cherchés.
//!   Le classement est BM25 pondéré : un mot du titre pèse plus qu'un mot du résumé.
//! - **Étendues** : `media` (Médiathèque), `messages`, `contacts` (carnet), `coffre` (**noms de fichiers seulement** : le contenu
//!   d'un `.kdbx` est chiffré par un mot de passe que la station ne connaît pas), `n1` (notes et articles du membre et de ses amis
//!   réciproques) et `n2` (notes et articles **publics** des amis de ses amis : jamais un article réservé, jamais un brouillon).
//! - **Projection rejouable** : [`sync`] met l'index à jour depuis les tables sources, de façon incrémentale (une ligne n'est
//!   réécrite que si sa version a changé). Rien n'est vérité ici ; tout est filtré par `owner_hex`.
//!
//! Les notes ne sont pas copiées : elles se cherchent dans `nostr_fts` (l'index de NIP-50), avec le graphe social du membre.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

/// Étendues cherchables, dans l'ordre d'affichage.
pub const SCOPES: [&str; 7] = ["files", "media", "messages", "contacts", "coffre", "n1", "n2"];
/// Résultats au plus par appel.
pub const MAX_LIMIT: usize = 100;
/// Mots ou expressions de la requête, au plus.
const MAX_TERMS: usize = 8;
/// Texte d'un message gardé dans l'index, au plus (en caractères).
const MAX_TEXT: usize = 4000;

/// Un document de l'index : les champs cherchables et de quoi le montrer.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Doc {
    /// Nature (`film`, `episode`, `music`, `message`, `contact`, `coffre`…).
    pub kind: String,
    /// Date (secondes Unix) pour classer et afficher.
    pub ts: i64,
    /// Titre, nom.
    pub title: String,
    /// Personnes : distribution, équipe, artistes, interlocuteur, société.
    pub people: String,
    /// Texte : résumé, accroche, message, fiche du carnet.
    pub body: String,
    /// Lieux : pays (code et nom).
    pub place: String,
    /// Langues audio, dites par leur nom.
    pub audio: String,
    /// Le reste : genres, mots-clés, saga, production, métiers, groupes.
    pub meta: String,
}

// ───────────────────────────── Écriture de l'index ─────────────────────────────

fn remove(c: &Connection, owner: &str, scope: &str, r: &str) -> rusqlite::Result<()> {
    let doc: Option<i64> = c.query_row("SELECT doc FROM search_docs_ref WHERE owner_hex = ?1 AND scope = ?2 AND ref = ?3", params![owner, scope, r], |x| x.get(0)).optional()?;
    if let Some(d) = doc {
        c.execute("DELETE FROM search_docs WHERE rowid = ?1", [d])?;
        c.execute("DELETE FROM search_docs_ref WHERE owner_hex = ?1 AND scope = ?2 AND ref = ?3", params![owner, scope, r])?;
    }
    Ok(())
}

fn put(c: &Connection, owner: &str, scope: &str, r: &str, ver: &str, d: &Doc) -> rusqlite::Result<()> {
    remove(c, owner, scope, r)?;
    c.execute(
        "INSERT INTO search_docs(title, people, body, place, audio, meta, owner_hex, scope, kind, ref, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![d.title, d.people, d.body, d.place, d.audio, d.meta, owner, scope, d.kind, r, d.ts],
    )?;
    c.execute("INSERT OR REPLACE INTO search_docs_ref(owner_hex, scope, ref, ver, doc) VALUES (?1, ?2, ?3, ?4, ?5)", params![owner, scope, r, ver, c.last_insert_rowid()])?;
    Ok(())
}

/// Retire de l'index ce que la source n'a plus : `gone` est une condition SQL sur `r` (la ligne de `search_docs_ref`).
fn prune(c: &Connection, owner: &str, scope: &str, gone: &str) -> rusqlite::Result<()> {
    let sql = format!("SELECT r.ref FROM search_docs_ref r WHERE r.owner_hex = ?1 AND r.scope = ?2 AND {gone}");
    let refs: Vec<String> = c.prepare(&sql)?.query_map(params![owner, scope], |x| x.get(0))?.collect::<Result<_, _>>()?;
    refs.iter().try_for_each(|r| remove(c, owner, scope, r))
}

fn join<I, S>(parts: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    parts.into_iter().map(|s| s.as_ref().trim().to_owned()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned)).collect()
}

/// Noms des pays les plus courants, en français et en anglais : « Japon » trouve `JP`.
fn country_words(code: &str) -> &'static str {
    match code {
        "FR" => "france",
        "US" => "états-unis usa united states amérique",
        "GB" | "UK" => "royaume-uni angleterre united kingdom england",
        "JP" => "japon japan",
        "DE" => "allemagne germany",
        "IT" => "italie italy",
        "ES" => "espagne spain",
        "CA" => "canada",
        "CN" => "chine china",
        "KR" => "corée du sud south korea",
        "IN" => "inde india",
        "BE" => "belgique belgium",
        "CH" => "suisse switzerland",
        "SE" => "suède sweden",
        "NO" => "norvège norway",
        "DK" => "danemark denmark",
        "AU" => "australie australia",
        "NZ" => "nouvelle-zélande new zealand",
        "RU" => "russie russia",
        "BR" => "brésil brazil",
        "MX" => "mexique mexico",
        "IE" => "irlande ireland",
        "HK" => "hong kong",
        "TW" => "taïwan taiwan",
        "PL" => "pologne poland",
        "NL" => "pays-bas netherlands",
        "AR" => "argentine",
        "DZ" => "algérie algeria",
        "MA" => "maroc morocco",
        _ => "",
    }
}

/// Le document d'un élément de la Médiathèque (`media::summarize`).
pub fn media_doc(item: &Value) -> Doc {
    let kind = item["type"].as_str().unwrap_or("film");
    let mut people = strings(&item["cast"]);
    for r in item["roles"].as_array().into_iter().flatten() {
        people.extend(["name", "character"].iter().filter_map(|k| r[*k].as_str().map(str::to_owned)));
    }
    for c in item["crew"].as_array().into_iter().flatten() {
        people.extend(c["name"].as_str().map(str::to_owned));
    }
    people.extend(strings(&item["directors"]));
    for k in ["artist", "album_artist", "composer"] {
        people.extend(item["music"][k].as_str().map(str::to_owned));
    }
    let mut title = vec![item["title"].as_str().unwrap_or_default().to_owned(), item["original_title"].as_str().unwrap_or_default().to_owned()];
    title.extend(item["series"]["name"].as_str().map(str::to_owned));
    title.extend(item["music"]["album"].as_str().map(str::to_owned));
    let mut meta = strings(&item["genres"]);
    meta.extend(strings(&item["keywords"]));
    meta.extend(strings(&item["companies"]));
    meta.extend(item["collection"].as_str().map(str::to_owned));
    meta.extend(item["year"].as_i64().map(|y| y.to_string()));
    meta.extend(item["crew"].as_array().into_iter().flatten().filter_map(|c| c["job"].as_str().map(str::to_owned)));
    meta.push(kind.to_owned());
    for k in ["scientific", "family", "edible", "dangers"] {
        meta.extend(item["plant"][k].as_str().map(str::to_owned));
    }
    meta.extend(strings(&item["plant"]["common"]));
    let mut place: Vec<String> = Vec::new();
    for code in strings(&item["countries"]) {
        place.push(format!("{code} {}", country_words(&code)));
    }
    let mut audio: Vec<String> = item["audio"].as_array().into_iter().flatten().filter_map(|a| a["lang"].as_str()).map(|l| format!("{l} {}", crate::media::lang_words(l))).collect();
    if let Some(l) = item["original_language"].as_str() {
        place.push(format!("{l} {}", crate::media::lang_words(l).replace("audio ", "")));
    }
    audio.dedup();
    Doc {
        kind: kind.to_owned(),
        ts: item["added"].as_i64().unwrap_or(0),
        title: join(title),
        people: join(people),
        body: join([item["overview"].as_str().unwrap_or_default(), item["tagline"].as_str().unwrap_or_default()]),
        place: join(place),
        audio: join(audio),
        meta: join(meta),
    }
}

/// Budget d'un lot en `LIMIT` SQL.
fn lim(left: usize) -> i64 {
    i64::try_from(left).unwrap_or(i64::MAX)
}

fn sync_media(c: &Connection, owner: &str, left: &mut usize) -> rusqlite::Result<()> {
    prune(c, owner, "media", "NOT EXISTS (SELECT 1 FROM media_index m WHERE m.owner_hex = r.owner_hex AND m.path = r.ref AND m.item IS NOT NULL)")?;
    let rows: Vec<(String, String, String)> = c
        .prepare(
            "SELECT m.path, m.cid, m.item FROM media_index m LEFT JOIN search_docs_ref r ON r.owner_hex = m.owner_hex AND r.scope = 'media' AND r.ref = m.path \
             WHERE m.owner_hex = ?1 AND m.item IS NOT NULL AND (r.ver IS NULL OR r.ver <> m.cid) LIMIT ?2",
        )?
        .query_map(params![owner, lim(*left)], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (path, cid, item) in rows {
        *left = left.saturating_sub(1);
        if let Ok(v) = serde_json::from_str::<Value>(&item) {
            put(c, owner, "media", &path, &cid, &media_doc(&v))?;
        }
    }
    Ok(())
}

fn sync_messages(c: &Connection, owner: &str, left: &mut usize) -> rusqlite::Result<()> {
    prune(c, owner, "messages", "NOT EXISTS (SELECT 1 FROM chat_messages m WHERE m.owner_hex = r.owner_hex AND m.id = r.ref)")?;
    type Row = (String, String, i64, String, i64, Option<String>);
    let rows: Vec<Row> = c
        .prepare(
            "SELECT m.id, m.peer, m.at, m.text, m.edited, m.author FROM chat_messages m LEFT JOIN search_docs_ref r ON r.owner_hex = m.owner_hex AND r.scope = 'messages' AND r.ref = m.id \
             WHERE m.owner_hex = ?1 AND (r.ver IS NULL OR r.ver <> CAST(m.edited AS TEXT)) LIMIT ?2",
        )?
        .query_map(params![owner, lim(*left)], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?, x.get(5)?)))?
        .collect::<Result<_, _>>()?;
    let mut names: HashMap<String, String> = HashMap::new();
    for (id, peer, at, text, edited, author) in rows {
        *left = left.saturating_sub(1);
        let mut who = |k: &str| -> rusqlite::Result<String> {
            if let Some(n) = names.get(k) {
                return Ok(n.clone());
            }
            let n = crate::find_more::name_of(c, owner, k)?;
            names.insert(k.to_owned(), n.clone());
            Ok(n)
        };
        let group: Option<String> = c.query_row("SELECT COALESCE(name, '') FROM chat_groups WHERE owner_hex = ?1 AND id = ?2", params![owner, peer], |x| x.get(0)).optional()?;
        let people = match (&group, author) {
            (Some(_), Some(a)) => who(&a)?,
            (Some(_), None) => String::new(),
            (None, _) => who(&peer)?,
        };
        let doc = Doc { kind: "message".into(), ts: at, title: group.unwrap_or_default(), people, body: text.chars().take(MAX_TEXT).collect(), ..Doc::default() };
        put(c, owner, "messages", &id, &edited.to_string(), &doc)?;
    }
    Ok(())
}

fn sync_contacts(c: &Connection, owner: &str, left: &mut usize) -> rusqlite::Result<()> {
    prune(c, owner, "contacts", "NOT EXISTS (SELECT 1 FROM contact_cards k WHERE k.owner_hex = r.owner_hex AND k.path = r.ref)")?;
    let rows: Vec<(String, String, String)> = c
        .prepare(
            "SELECT k.path, k.fields, k.search FROM contact_cards k LEFT JOIN search_docs_ref r ON r.owner_hex = k.owner_hex AND r.scope = 'contacts' AND r.ref = k.path \
             WHERE k.owner_hex = ?1 AND (r.ver IS NULL OR r.ver <> k.search) LIMIT ?2",
        )?
        .query_map(params![owner, lim(*left)], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (path, fields, search) in rows {
        *left = left.saturating_sub(1);
        let f: Value = serde_json::from_str(&fields).unwrap_or(Value::Null);
        let s = |k: &str| f[k].as_str().unwrap_or_default().to_owned();
        let doc = Doc { kind: "contact".into(), title: s("name"), people: join([s("given"), s("family"), s("org")]), body: search.clone(), meta: join(strings(&f["groups"])), ..Doc::default() };
        put(c, owner, "contacts", &path, &search, &doc)?;
    }
    Ok(())
}

/// Le coffre : le nom de ses fichiers, jamais leur contenu (chiffré par un mot de passe que la station ne connaît pas).
fn sync_coffre(c: &Connection, owner: &str, left: &mut usize) -> rusqlite::Result<()> {
    const IN_COFFRE: &str = "e.path >= '/_/Coffre/' AND e.path < '/_/Coffre0' AND e.type = 'file' AND e.cid IS NOT NULL";
    prune(c, owner, "coffre", &format!("NOT EXISTS (SELECT 1 FROM ucloud_entries e WHERE e.owner_hex = r.owner_hex AND e.path = r.ref AND {IN_COFFRE})"))?;
    let rows: Vec<(String, String, Option<i64>)> = c
        .prepare(&format!(
            "SELECT e.path, e.cid, e.mtime FROM ucloud_entries e LEFT JOIN search_docs_ref r ON r.owner_hex = e.owner_hex AND r.scope = 'coffre' AND r.ref = e.path \
             WHERE e.owner_hex = ?1 AND {IN_COFFRE} AND (r.ver IS NULL OR r.ver <> e.cid) LIMIT ?2"
        ))?
        .query_map(params![owner, lim(*left)], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (path, cid, mtime) in rows {
        *left = left.saturating_sub(1);
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        put(c, owner, "coffre", &path, &cid, &Doc { kind: "coffre".into(), ts: mtime.unwrap_or(0), title: name, ..Doc::default() })?;
    }
    Ok(())
}

/// Les fichiers (hors tiroir système, hors compagnons de fiche, hors ce que la Médiathèque décrit déjà) : nom, texte lu (OCR, parole),
/// description, personnes reconnues, dossier, année et mois. Ce que la photo **montre** (vecteurs de vision) reste à `library::search`.
fn sync_files(c: &Connection, owner: &str, left: &mut usize) -> rusqlite::Result<()> {
    let files = format!("SELECT e.path, e.cid, e.sha_plain, e.mime, COALESCE(e.taken_at, e.mtime, 0), COALESCE(length(e.desc_text), 0) FROM ucloud_entries e WHERE {}", crate::library::FILES);
    prune(c, owner, "files", &format!("NOT EXISTS (SELECT 1 FROM ucloud_entries e WHERE e.path = r.ref AND {})", crate::library::FILES.replace("?1", "r.owner_hex")))?;
    let in_media: std::collections::HashSet<String> =
        c.prepare("SELECT json_extract(item, '$.path') FROM media_index WHERE owner_hex = ?1 AND item IS NOT NULL")?.query_map([owner], |x| x.get::<_, Option<String>>(0))?.filter_map(|x| x.ok().flatten()).collect();
    // Texte lu par empreinte du fichier : une seule lecture de la table, pas une recherche par fichier.
    let mut read: HashMap<String, (i64, Vec<String>)> = HashMap::new();
    for row in c.prepare("SELECT sha, body FROM search_text WHERE owner_hex = ?1 AND src IN ('ocr', 'speech')")?.query_map([owner], |x| Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?)))? {
        let (sha, body) = row?;
        let e = read.entry(sha).or_default();
        e.0 += i64::try_from(body.len()).unwrap_or(0);
        e.1.push(body);
    }
    let mut faces: HashMap<String, Vec<String>> = HashMap::new();
    for row in c
        .prepare("SELECT ucloud_path, name FROM faces WHERE owner_hex = ?1 AND ucloud_path IS NOT NULL AND name IS NOT NULL AND name NOT LIKE 'Inconnu\\_%' ESCAPE '\\'")?
        .query_map([owner], |x| Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?)))?
    {
        let (path, name) = row?;
        faces.entry(path).or_default().push(name);
    }
    let known: HashMap<String, String> = c.prepare("SELECT ref, ver FROM search_docs_ref WHERE owner_hex = ?1 AND scope = 'files'")?.query_map([owner], |x| Ok((x.get(0)?, x.get(1)?)))?.collect::<Result<_, _>>()?;
    type Row = (String, String, Option<String>, Option<String>, i64, i64);
    let all: Vec<Row> = c.prepare(&files)?.query_map([owner], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?, x.get(5)?)))?.collect::<Result<_, _>>()?;
    for (path, cid, sha, mime, ts, desc_len) in all {
        if in_media.contains(&path) {
            continue;
        }
        let text = sha.as_ref().and_then(|h| read.get(h));
        let names = faces.get(&path).cloned().unwrap_or_default();
        // Version : change quand le fichier, sa description, son texte lu ou ses personnes changent (l'OCR arrive après le dépôt).
        let ver = format!("{cid}:{desc_len}:{}:{}", text.map_or(0, |t| t.0), names.len());
        if known.get(&path) == Some(&ver) {
            continue;
        }
        if *left == 0 {
            break; // lot plein : la suite au prochain lot
        }
        *left -= 1;
        let desc: Option<String> = c.query_row("SELECT desc_text FROM ucloud_entries WHERE owner_hex = ?1 AND path = ?2", params![owner, path], |x| x.get(0)).optional()?.flatten();
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let parent = path.rsplit_once('/').map_or("", |p| p.0);
        let kind = match mime.as_deref().unwrap_or_default().split('/').next().unwrap_or_default() {
            "image" => "image",
            "video" => "video",
            "audio" => "audio",
            _ if mime.as_deref().is_some_and(|m| m.contains("pdf") || m.starts_with("text/")) => "document",
            _ => "file",
        };
        let (year, month) = civil(ts);
        let body = join(desc.into_iter().chain(text.map(|t| t.1.join(" "))).collect::<Vec<_>>().iter().map(|b| b.chars().take(20_000).collect::<String>()));
        let doc = Doc { kind: kind.to_owned(), ts, title: name, people: join(names), body, place: String::new(), audio: String::new(), meta: join([parent.replace('/', " "), year, month, kind.to_owned()]) };
        put(c, owner, "files", &path, &ver, &doc)?;
    }
    Ok(())
}

/// Année et mois (en toutes lettres, français et anglais) d'une date : « mars 2024 » se cherche comme un mot.
fn civil(ts: i64) -> (String, String) {
    if ts <= 0 {
        return (String::new(), String::new());
    }
    let days = ts.div_euclid(86_400);
    // Calendrier grégorien civil (algorithme de Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const MONTHS: [&str; 12] = ["janvier january", "février february", "mars march", "avril april", "mai may", "juin june", "juillet july", "août august", "septembre september", "octobre october", "novembre november", "décembre december"];
    (year.to_string(), MONTHS[usize::try_from(month - 1).unwrap_or(0).min(11)].to_owned())
}

/// Les fichiers ne sont relus au plus qu'une fois par ce délai (ils peuvent être des dizaines de milliers).
const FILES_EVERY_S: i64 = 20;

/// Documents réécrits au plus par lot (une transaction de l'acteur d'écriture) : la première indexation d'un gros compte se fait
/// en plusieurs lots, sans bloquer les autres écritures de la station.
pub const BATCH_DOCS: usize = 500;
/// Lots au plus par recherche : au-delà, la suite se fait aux recherches suivantes.
const MAX_BATCHES: usize = 8;
/// Écart minimal entre deux mises à jour de l'index d'un même compte par la recherche (index complet).
pub const SYNC_EVERY_S: i64 = 10;

/// Met l'index du membre à jour depuis les tables sources : seul ce qui a changé est réécrit. À appeler dans une transaction.
pub fn sync(c: &Connection, owner: &str) -> rusqlite::Result<()> {
    sync_with(c, owner, FILES_EVERY_S)
}

/// [`sync`] avec le délai minimal entre deux relectures des fichiers (0 : toujours).
pub fn sync_with(c: &Connection, owner: &str, files_every_s: i64) -> rusqlite::Result<()> {
    sync_batch(c, owner, files_every_s, usize::MAX).map(|_| ())
}

/// Un lot de [`sync`] : au plus `batch` documents réécrits. Rend `true` s'il en reste (à reprendre dans un autre lot).
pub fn sync_batch(c: &Connection, owner: &str, files_every_s: i64, batch: usize) -> rusqlite::Result<bool> {
    let mut left = batch;
    sync_media(c, owner, &mut left)?;
    sync_messages(c, owner, &mut left)?;
    sync_contacts(c, owner, &mut left)?;
    sync_coffre(c, owner, &mut left)?;
    if left == 0 {
        return Ok(true);
    }
    let now: i64 = c.query_row("SELECT CAST(strftime('%s', 'now') AS INTEGER)", [], |x| x.get(0))?;
    let last: Option<i64> = c.query_row("SELECT updated_at FROM kv WHERE scope = 'unified_files' AND key = ?1", [owner], |x| x.get(0)).optional()?;
    if last.is_none_or(|l| now - l >= files_every_s) {
        sync_files(c, owner, &mut left)?;
        if left == 0 {
            return Ok(true); // fichiers pas tous relus : pas d'horodatage, le lot suivant reprend
        }
        c.execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('unified_files', ?1, '', ?2) ON CONFLICT(scope, key) DO UPDATE SET updated_at = excluded.updated_at", params![owner, now])?;
    }
    Ok(false)
}

/// Met l'index de `owner` à jour avant une recherche : au plus une fois toutes les [`SYNC_EVERY_S`] quand il est complet, et
/// par lots de [`BATCH_DOCS`] (une transaction chacun, au plus [`MAX_BATCHES`]). Rend `false` si rien n'a été fait (trop tôt).
pub async fn refresh(db: &astro_db::Db, owner: &str) -> Result<bool, astro_db::DbError> {
    refresh_with(db, owner, BATCH_DOCS, SYNC_EVERY_S).await
}

/// [`refresh`] avec une taille de lot et un écart donnés (les tests en prennent de petits).
pub async fn refresh_with(db: &astro_db::Db, owner: &str, batch: usize, every_s: i64) -> Result<bool, astro_db::DbError> {
    let o = owner.to_owned();
    let recent: bool = db
        .readers()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM kv WHERE scope = 'unified_sync' AND key = ?1 AND value = '' AND updated_at > CAST(strftime('%s', 'now') AS INTEGER) - ?2)",
                params![o, every_s],
                |r| r.get(0),
            )?)
        })
        .await?;
    if recent {
        return Ok(false);
    }
    for _ in 0..MAX_BATCHES {
        let o = owner.to_owned();
        let more = db
            .writer()
            .transaction(move |tx| {
                let more = sync_batch(tx, &o, FILES_EVERY_S, batch)?;
                // Valeur « 1 » : index incomplet, la prochaine recherche reprend sans attendre.
                tx.execute(
                    "INSERT INTO kv(scope, key, value, updated_at) VALUES ('unified_sync', ?1, ?2, CAST(strftime('%s', 'now') AS INTEGER)) \
                     ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    params![o, if more { "1" } else { "" }],
                )?;
                Ok(more)
            })
            .await?;
        if !more {
            break;
        }
    }
    Ok(true)
}

// ───────────────────────────── La requête ─────────────────────────────

/// Un mot ou une expression de la requête, avec le champ visé (`None` : tous).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    /// Colonne FTS5 ciblée.
    pub field: Option<&'static str>,
    /// Le texte, sans syntaxe : lettres, chiffres et espaces.
    pub text: String,
    /// Expression entre guillemets : mots dans l'ordre, sans début de mot.
    pub phrase: bool,
}

/// Le champ que désigne un préfixe de requête (`acteur`, `langue`…), sans accents ni casse.
pub fn field_of(prefix: &str) -> Option<&'static str> {
    Some(match astro_dav::vcard::name_key(prefix).as_str() {
        "titre" | "title" | "nom" => "title",
        "acteur" | "acteurs" | "actrice" | "personne" | "personnes" | "avec" | "realisateur" | "realisation" | "director" | "cast" | "people" | "artiste" | "auteur" | "de" => "people",
        "texte" | "resume" | "synopsis" | "message" | "body" => "body",
        "pays" | "lieu" | "place" | "country" => "place",
        "langue" | "audio" | "vo" | "lang" => "audio",
        "genre" | "genres" | "motcle" | "mot-cle" | "tag" | "tags" | "saga" | "studio" | "groupe" | "meta" => "meta",
        _ => return None,
    })
}

fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Découpe la requête : `champ:mot`, `champ:"deux mots"`, `"expression"`, mots simples. Aucune syntaxe FTS5 ne passe : seuls
/// les lettres et chiffres subsistent, chaque mot devient un début de mot entre guillemets.
pub fn parse(q: &str) -> Vec<Term> {
    let mut tokens: Vec<String> = Vec::new();
    let (mut cur, mut quoted) = (String::new(), false);
    for ch in q.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                cur.push(ch);
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    let mut out = Vec::new();
    for tok in tokens {
        let (field, rest) = match tok.split_once(':') {
            Some((p, v)) if field_of(p).is_some() && !v.is_empty() => (field_of(p), v.to_owned()),
            _ => (None, tok.clone()),
        };
        let phrase = rest.contains('"');
        let text = clean(&rest);
        if text.is_empty() {
            continue;
        }
        if phrase {
            out.push(Term { field, text, phrase: true });
        } else {
            out.extend(text.split(' ').map(|w| Term { field, text: w.to_owned(), phrase: false }));
        }
    }
    out.truncate(MAX_TERMS);
    out
}

/// La requête FTS5 : chaque terme doit être trouvé (ET), dans le champ visé ou dans tous.
fn match_expr(terms: &[Term]) -> String {
    terms
        .iter()
        .map(|t| {
            let w = format!("\"{}\"{}", t.text, if t.phrase { "" } else { "*" });
            t.field.map_or(w.clone(), |f| format!("{f} : {w}"))
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn scopes_in(scopes: &[String]) -> Vec<&'static str> {
    let chosen: Vec<&'static str> = SCOPES.iter().copied().filter(|s| scopes.iter().any(|x| x == s)).collect();
    if chosen.is_empty() { SCOPES.to_vec() } else { chosen }
}

fn docs(c: &Connection, owner: &str, expr: &str, scopes: &[&str], limit: usize) -> rusqlite::Result<(Vec<Value>, HashMap<String, i64>)> {
    let list = scopes.iter().filter(|s| !matches!(**s, "n1" | "n2")).map(|s| format!("'{s}'")).collect::<Vec<_>>().join(",");
    if list.is_empty() {
        return Ok((Vec::new(), HashMap::new()));
    }
    let mut counts = HashMap::new();
    let mut s = c.prepare(&format!("SELECT scope, count(*) FROM search_docs WHERE search_docs MATCH ?1 AND owner_hex = ?2 AND scope IN ({list}) GROUP BY scope"))?;
    for row in s.query_map(params![expr, owner], |x| Ok((x.get::<_, String>(0)?, x.get::<_, i64>(1)?)))? {
        let (k, n) = row?;
        counts.insert(k, n);
    }
    let mut s = c.prepare(&format!(
        "SELECT scope, kind, ref, ts, title, snippet(search_docs, -1, '', '', '…', 12), bm25(search_docs, 10.0, 6.0, 2.0, 1.0, 1.0, 3.0) AS rank \
         FROM search_docs WHERE search_docs MATCH ?1 AND owner_hex = ?2 AND scope IN ({list}) ORDER BY rank LIMIT ?3"
    ))?;
    let rows = s.query_map(params![expr, owner, limit as i64], |x| {
        Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?, x.get::<_, String>(2)?, x.get::<_, i64>(3)?, x.get::<_, String>(4)?, x.get::<_, String>(5)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (scope, kind, r, ts, title, snippet) = row?;
        let mut it = json!({ "scope": scope, "kind": kind, "ref": r, "ts": ts, "title": title, "snippet": snippet });
        match scope.as_str() {
            "messages" => {
                let m: Option<(String, i64)> = c.query_row("SELECT peer, mine FROM chat_messages WHERE owner_hex = ?1 AND id = ?2", params![owner, r], |x| Ok((x.get(0)?, x.get(1)?))).optional()?;
                if let Some((peer, mine)) = m {
                    // Une conversation de groupe porte son nom dans `title` ; sinon c'est le nom de l'interlocuteur.
                    it["group"] = json!(!title.is_empty());
                    it["name"] = json!(if title.is_empty() { crate::find_more::name_of(c, owner, &peer)? } else { title.clone() });
                    it["peer"] = json!(peer);
                    it["mine"] = json!(mine == 1);
                }
            }
            "media" => {
                let p: Option<String> = c.query_row("SELECT json_extract(item, '$.path') FROM media_index WHERE owner_hex = ?1 AND path = ?2", params![owner, r], |x| x.get(0)).optional()?.flatten();
                it["path"] = json!(p);
            }
            "files" => it["path"] = json!(r),
            _ => {}
        }
        out.push(it);
    }
    Ok((out, counts))
}

/// Notes et articles : `n1` = le membre et ses amis réciproques (articles réservés à lui ou à ses destinataires, ses brouillons) ;
/// `n2` = les amis de ses amis, **publics seulement** (ni article réservé NIP-70, ni brouillon).
fn notes(c: &Connection, owner: &str, words: &[String], scope: &str, now: i64, limit: usize) -> rusqlite::Result<Vec<Value>> {
    let (who, kinds) = if scope == "n1" {
        ("(e.pubkey = ?2 OR e.pubkey IN (SELECT pubkey FROM social_graph WHERE owner_hex = ?2 AND level <= 1))", "(e.kind IN (1, 30023) OR (e.kind = 30024 AND e.pubkey = ?2))")
    } else {
        ("e.pubkey IN (SELECT pubkey FROM social_graph WHERE owner_hex = ?2 AND level = 2)", "e.kind IN (1, 30023)")
    };
    let private = if scope == "n1" { "(e.pubkey = ?2 OR instr(e.tags, '[\"-\"]') = 0 OR EXISTS (SELECT 1 FROM nostr_tags t WHERE t.event_id = e.seq AND t.name = 'p' AND t.value = ?2))" } else { "instr(e.tags, '[\"-\"]') = 0" };
    let sql = format!(
        "SELECT e.pubkey, e.kind, e.created_at, e.content, e.tags, e.id, e.d_tag FROM nostr_fts f JOIN nostr_events e ON e.seq = f.rowid \
         WHERE nostr_fts MATCH ?1 AND {kinds} AND {who} AND (e.expires_at IS NULL OR e.expires_at > ?3) AND {private} ORDER BY f.rank, e.created_at DESC LIMIT ?4"
    );
    let mut s = c.prepare(&sql)?;
    let rows = s.query_map(params![crate::find_more::fts(words), owner, now, limit as i64], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, Option<String>>(6)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (pubkey, kind, at, content, tags, id, d) = row?;
        let tags: Vec<Vec<String>> = serde_json::from_str(&tags).unwrap_or_default();
        let tag = |k: &str| tags.iter().find(|t| t.first().is_some_and(|x| x == k)).and_then(|t| t.get(1)).cloned();
        let at = if kind >= 30023 { tag("published_at").and_then(|p| p.parse().ok()).unwrap_or(at) } else { at };
        let mine = pubkey == owner;
        let name = if mine { String::new() } else { crate::find_more::name_of(c, owner, &pubkey)? };
        out.push(json!({
            "scope": scope, "kind": if kind >= 30023 { "article" } else { "note" }, "ref": id, "ts": at, "title": tag("title").unwrap_or_default(),
            "snippet": crate::find_more::excerpt(&content, words), "author": pubkey, "mine": mine, "name": name, "draft": kind == 30024, "d": d,
        }));
    }
    Ok(out)
}

/// Cherche `q` dans les étendues demandées (toutes si `scopes` est vide). Rend `{ items, counts, terms }`.
///
/// `items` : les documents les mieux classés (BM25 pondéré par champ), puis les notes ; `counts` : le nombre de résultats par étendue,
/// pour proposer d'affiner ; `terms` : ce que la requête a été comprise comme (champ et texte de chaque terme).
pub fn search(c: &Connection, owner: &str, q: &str, scopes: &[String], now: i64, limit: usize) -> rusqlite::Result<Value> {
    let terms = parse(q);
    let shown: Vec<Value> = terms.iter().map(|t| json!({ "field": t.field, "text": t.text, "phrase": t.phrase })).collect();
    if terms.is_empty() {
        return Ok(json!({ "items": [], "counts": {}, "terms": shown }));
    }
    let limit = limit.clamp(1, MAX_LIMIT);
    let scopes = scopes_in(scopes);
    let (mut items, mut counts) = docs(c, owner, &match_expr(&terms), &scopes, limit)?;
    // Les notes n'ont ni champs ni titre indexés à part : elles ne répondent qu'à une recherche sans champ, ou sur le texte.
    if terms.iter().all(|t| matches!(t.field, None | Some("body"))) {
        let words: Vec<String> = terms.iter().map(|t| t.text.to_lowercase()).collect();
        for scope in ["n1", "n2"].into_iter().filter(|s| scopes.contains(s)) {
            let found = notes(c, owner, &words, scope, now, limit)?;
            counts.insert(scope.to_owned(), found.len() as i64);
            items.extend(found);
        }
    }
    items.truncate(limit * 2);
    Ok(json!({ "items": items, "counts": counts, "terms": shown }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "aa";

    fn db() -> Connection {
        astro_db::open_in_memory().unwrap()
    }

    fn media(c: &Connection, owner: &str, path: &str, cid: &str, item: &Value) {
        c.execute("INSERT OR REPLACE INTO media_index(owner_hex, path, cid, item) VALUES (?1, ?2, ?3, ?4)", params![owner, path, cid, item.to_string()]).unwrap();
    }

    fn hits(c: &Connection, q: &str, scopes: &[&str]) -> Vec<String> {
        let r = search(c, ME, q, &scopes.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(), 0, 20).unwrap();
        r["items"].as_array().unwrap().iter().map(|i| format!("{}:{}", i["scope"].as_str().unwrap(), i["title"].as_str().unwrap())).collect()
    }

    fn chihiro() -> Value {
        json!({ "type": "film", "path": "/F/c.mp4", "title": "Le Voyage de Chihiro", "year": 2001, "genres": ["Animation"], "keywords": ["esprits"], "overview": "Une fillette dans un monde d'esprits.",
                "roles": [{ "name": "Rumi Hiiragi", "character": "Chihiro" }], "crew": [{ "name": "Hayao Miyazaki", "job": "Director" }], "countries": ["JP"], "original_language": "ja",
                "audio": [{ "lang": "fr" }], "collection": "Ghibli", "tagline": "Un voyage" })
    }

    #[test]
    fn a_first_indexing_is_cut_into_bounded_batches() {
        let c = db();
        for n in 0..12 {
            media(&c, ME, &format!("/F/{n}.mp4"), &format!("c{n}"), &chihiro());
        }
        let docs = |c: &Connection| c.query_row("SELECT count(*) FROM search_docs_ref WHERE owner_hex = ?1", [ME], |r| r.get::<_, i64>(0)).unwrap();
        assert!(sync_batch(&c, ME, 0, 5).unwrap(), "il en reste");
        assert_eq!(docs(&c), 5, "un lot ne réécrit pas plus que son budget");
        assert!(sync_batch(&c, ME, 0, 5).unwrap());
        assert!(!sync_batch(&c, ME, 0, 5).unwrap(), "tout est là");
        assert_eq!(docs(&c), 12);
    }

    #[tokio::test]
    async fn a_search_refreshes_the_index_in_batches_and_not_at_every_keystroke() {
        let dir = std::env::temp_dir().join(format!("astroportd-unified-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = astro_db::Db::open(&dir.join("u.db"), 1).unwrap();
        db.writer()
            .transaction(|tx| {
                for n in 0..12 {
                    tx.execute("INSERT INTO media_index(owner_hex, path, cid, item) VALUES (?1, ?2, ?3, ?4)", params![ME, format!("/F/{n}.mp4"), format!("c{n}"), chihiro().to_string()])?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let docs = || db.readers().read(|c| Ok(c.query_row("SELECT count(*) FROM search_docs_ref WHERE owner_hex = ?1", [ME], |r| r.get::<_, i64>(0))?));
        assert!(refresh_with(&db, ME, 5, 60).await.unwrap());
        assert_eq!(docs().await.unwrap(), 12, "trois lots de 5 au plus, une transaction chacun");
        db.writer().execute("INSERT INTO media_index(owner_hex, path, cid, item) VALUES (?1, '/F/x.mp4', 'cx', ?2)", vec![ME.to_owned().into(), chihiro().to_string().into()]).await.unwrap();
        assert!(!refresh_with(&db, ME, 5, 60).await.unwrap(), "index complet mis à jour il y a moins d'une minute : pas de nouvelle écriture");
        assert_eq!(docs().await.unwrap(), 12);
        assert!(refresh_with(&db, ME, 5, -1).await.unwrap(), "le délai passé, la mise à jour reprend");
        assert_eq!(docs().await.unwrap(), 13);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_query_is_cut_into_fields_words_and_phrases_and_never_into_syntax() {
        let t = parse("acteur:miyazaki langue:\"anglais vo\" \"voyage de\" esprit");
        assert_eq!((t[0].field, t[0].text.as_str()), (Some("people"), "miyazaki"));
        assert_eq!((t[1].field, t[1].text.as_str(), t[1].phrase), (Some("audio"), "anglais vo", true));
        assert_eq!((t[2].field, t[2].phrase), (None, true));
        assert_eq!((t[3].field, t[3].text.as_str()), (None, "esprit"));
        assert_eq!(field_of("Réalisateur"), Some("people"), "sans accents ni casse");
        assert_eq!(parse("inconnu:x").iter().map(|t| (t.field, t.text.as_str())).collect::<Vec<_>>(), [(None, "inconnu"), (None, "x")], "un préfixe inconnu n'est que deux mots");
        assert_eq!(match_expr(&parse("OR * NEAR( -- ; title:x")), "\"OR\"* AND \"NEAR\"* AND title : \"x\"*", "les opérateurs FTS5 deviennent des mots entre guillemets");
        assert_eq!(match_expr(&parse("\" OR * NEAR( -- ; x")), "\"OR NEAR x\"", "un guillemet resté ouvert : une expression, jamais une syntaxe");
        assert!(parse("\" * -- ;").is_empty());
        assert_eq!(parse(&"mot ".repeat(30)).len(), MAX_TERMS);
    }

    #[test]
    fn a_film_is_found_by_field_and_ranked_by_where_the_word_is() {
        let c = db();
        media(&c, ME, "/F/c.media.json", "c1", &chihiro());
        media(&c, ME, "/F/m.media.json", "c2", &json!({ "type": "film", "path": "/F/m.mp4", "title": "Le Château ambulant", "overview": "Chihiro est citée dans ce résumé.", "audio": [{ "lang": "en" }] }));
        sync(&c, ME).unwrap();
        assert_eq!(hits(&c, "acteur:miyazaki", &[]), ["media:Le Voyage de Chihiro"]);
        assert_eq!(hits(&c, "langue:anglais", &[]), ["media:Le Château ambulant"], "la langue audio se cherche par son nom");
        assert_eq!(hits(&c, "pays:japon", &[]), ["media:Le Voyage de Chihiro"], "un pays par son nom, pas seulement son code");
        assert_eq!(hits(&c, "voyage", &[]).len(), 1);
        assert_eq!(hits(&c, "chihiro", &[])[0], "media:Le Voyage de Chihiro", "le mot du titre passe avant le mot du résumé");
        assert!(hits(&c, "titre:miyazaki", &[]).is_empty(), "le champ visé est le seul cherché");
        assert_eq!(hits(&c, "ghibli esprits", &[]).len(), 1, "tous les mots, champs mêlés");
        assert_eq!(hits(&c, "\"voyage de chihiro\"", &[]).len(), 1, "une expression");
    }

    #[test]
    fn the_index_follows_the_sources_without_rewriting_what_did_not_change() {
        let c = db();
        media(&c, ME, "/F/c.media.json", "c1", &chihiro());
        sync(&c, ME).unwrap();
        let rowid = |c: &Connection| c.query_row("SELECT doc FROM search_docs_ref WHERE ref = '/F/c.media.json'", [], |r| r.get::<_, i64>(0)).unwrap();
        let first = rowid(&c);
        sync(&c, ME).unwrap();
        assert_eq!(rowid(&c), first, "rien n'a changé : rien n'est réécrit");
        let mut v = chihiro();
        v["title"] = json!("Sen to Chihiro");
        media(&c, ME, "/F/c.media.json", "c2", &v);
        sync(&c, ME).unwrap();
        assert_eq!(hits(&c, "sen", &[]), ["media:Sen to Chihiro"]);
        assert!(hits(&c, "\"voyage de chihiro\"", &[]).is_empty(), "l'ancienne version a disparu de l'index");
        c.execute("DELETE FROM media_index", []).unwrap();
        sync(&c, ME).unwrap();
        assert!(hits(&c, "chihiro", &[]).is_empty());
        assert_eq!(c.query_row("SELECT count(*) FROM search_docs", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn messages_contacts_and_the_coffre_names_are_found_and_nothing_crosses_accounts() {
        let c = db();
        c.execute("INSERT INTO chat_messages(owner_hex, id, peer, mine, at, text) VALUES (?1, 'm1', ?2, 0, 5, 'Rendez-vous au Café des Écluses')", params![ME, "bb".repeat(32)]).unwrap();
        c.execute("INSERT INTO chat_messages(owner_hex, id, peer, mine, at, text) VALUES ('zz', 'm9', 'cc', 0, 5, 'café secret de zz')", []).unwrap();
        c.execute("INSERT INTO contact_cards(owner_hex, path, fields, search, me) VALUES (?1, '/_/Contacts/l.vcf', ?2, 'lea martin cafe lyon', 0)", params![ME, json!({ "name": "Léa Martin", "org": "Café Lyon", "groups": ["Famille"] }).to_string()]).unwrap();
        c.execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, sha_plain, data) VALUES (?1, '/_/Coffre/perso.kdbx', '/_/Coffre', 'file', 'k1', 'application/octet-stream', 1, 1, 's', '{}')", [ME]).unwrap();
        c.execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, sha_plain, data) VALUES (?1, '/Docs/cafe.txt', '/Docs', 'file', 'k2', 'text/plain', 1, 1, 's2', '{}')", [ME]).unwrap();
        sync(&c, ME).unwrap();
        sync(&c, "zz").unwrap();
        assert_eq!(hits(&c, "cafe", &["messages"]).len(), 1, "sans accents, début de mot");
        let m = search(&c, ME, "cafe", &["messages".to_owned()], 0, 5).unwrap();
        assert_eq!((m["items"][0]["peer"].as_str(), m["items"][0]["name"].as_str().map(str::len)), (Some("bb".repeat(32).as_str()), Some(8)), "le nom de l'interlocuteur (ici le début de sa clé) accompagne le message");
        assert_eq!(hits(&c, "cafe", &["contacts"]), ["contacts:Léa Martin"]);
        assert_eq!(hits(&c, "famille", &["contacts"]).len(), 1, "le groupe du carnet est un champ");
        assert_eq!(hits(&c, "perso", &["coffre"]), ["coffre:perso.kdbx"], "le nom du fichier du coffre, jamais son contenu");
        assert!(hits(&c, "cafe", &["coffre"]).is_empty(), "un fichier hors du coffre n'y entre pas");
        assert_eq!(hits(&c, "secret", &[]), Vec::<String>::new(), "les messages d'un autre compte restent à lui");
        let r = search(&c, ME, "cafe", &[], 0, 20).unwrap();
        assert_eq!((r["counts"]["messages"].as_i64(), r["counts"]["contacts"].as_i64()), (Some(1), Some(1)), "le décompte par étendue");
        // Un message modifié est réindexé, un message effacé disparaît.
        c.execute("UPDATE chat_messages SET text = 'Rendez-vous au bar', edited = 1 WHERE id = 'm1'", []).unwrap();
        sync(&c, ME).unwrap();
        assert!(hits(&c, "cafe", &["messages"]).is_empty() && hits(&c, "bar", &["messages"]).len() == 1);
        c.execute("DELETE FROM chat_messages WHERE id = 'm1'", []).unwrap();
        sync(&c, ME).unwrap();
        assert!(hits(&c, "bar", &["messages"]).is_empty());
    }

    #[test]
    fn files_are_found_by_name_read_text_people_folder_and_month_but_not_twice_or_from_the_drawer() {
        let c = db();
        let file = |path: &str, mime: &str, sha: &str, taken: i64| {
            let parent = path.rsplit_once('/').unwrap().0;
            c.execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, taken_at, sha_plain, data) VALUES (?1, ?2, ?3, 'file', ?4, ?5, 1, 1, ?6, ?7, '{}')", params![ME, path, parent, format!("c-{sha}"), mime, taken, sha]).unwrap();
        };
        file("/Scans/scan001.jpg", "image/jpeg", "s1", 1_710_000_000); // 9 mars 2024
        file("/Photos/anniv.jpg", "image/jpeg", "s2", 1_710_000_000);
        file("/Vidéos/Films/c.mp4", "video/mp4", "s3", 0);
        file("/_/Coffre/perso.kdbx", "application/octet-stream", "s4", 0);
        c.execute("INSERT INTO search_text(body, owner_hex, sha, src, t_ms) VALUES ('FACTURE Électricité du hameau', ?1, 's1', 'ocr', 0)", [ME]).unwrap();
        c.execute("INSERT INTO faces(owner_hex, source_path, name, embed_hash, ts, ucloud_path) VALUES (?1, '/Photos/anniv.jpg', 'Léa Martin', 'h1', 0, '/Photos/anniv.jpg'), (?1, '/Photos/anniv.jpg', 'Inconnu_ab12cd34', 'h2', 0, '/Photos/anniv.jpg')", [ME]).unwrap();
        media(&c, ME, "/Vidéos/Films/c.media.json", "m1", &json!({ "type": "film", "path": "/Vidéos/Films/c.mp4", "title": "Chihiro" }));
        sync_with(&c, ME, 0).unwrap();
        assert_eq!(hits(&c, "electricite", &["files"]), ["files:scan001.jpg"], "le texte lu par OCR");
        assert_eq!(hits(&c, "texte:facture", &["files"]).len(), 1, "le champ texte");
        assert_eq!(hits(&c, "personnes:lea", &["files"]), ["files:anniv.jpg"], "la personne reconnue ; un visage inconnu n'est pas un nom");
        assert!(hits(&c, "inconnu", &["files"]).is_empty());
        assert_eq!(hits(&c, "scans", &["files"]).len(), 1, "le dossier");
        assert_eq!(hits(&c, "mars 2024", &["files"]).len(), 2, "le mois et l'année se cherchent comme des mots");
        assert_eq!(hits(&c, "chihiro", &[]), ["media:Chihiro"], "un film décrit par une fiche n'est pas aussi un fichier");
        assert!(hits(&c, "perso", &["files"]).is_empty() && hits(&c, "perso", &["coffre"]).len() == 1, "le tiroir système n'est pas un fichier ordinaire");
        // Le texte lu arrive après le dépôt : la ligne est réindexée ; un fichier effacé disparaît.
        c.execute("INSERT INTO search_text(body, owner_hex, sha, src, t_ms) VALUES ('Quittance de loyer', ?1, 's2', 'ocr', 0)", [ME]).unwrap();
        c.execute("DELETE FROM ucloud_entries WHERE path = '/Scans/scan001.jpg'", []).unwrap();
        sync_with(&c, ME, 0).unwrap();
        assert_eq!(hits(&c, "quittance", &["files"]), ["files:anniv.jpg"]);
        assert!(hits(&c, "electricite", &["files"]).is_empty());
        let rows = |c: &Connection| c.query_row("SELECT count(*) FROM search_docs_ref WHERE scope = 'files'", [], |r| r.get::<_, i64>(0)).unwrap();
        // Le délai : une relecture trop proche ne refait rien.
        c.execute("INSERT INTO search_text(body, owner_hex, sha, src, t_ms) VALUES ('Contrat', ?1, 's2', 'ocr', 0)", [ME]).unwrap();
        sync_with(&c, ME, 3600).unwrap();
        assert!(hits(&c, "contrat", &["files"]).is_empty() && rows(&c) == 1, "relecture limitée dans le temps");
    }

    #[test]
    fn n1_sees_friends_notes_n2_only_the_public_ones_and_strangers_nothing() {
        let c = db();
        let (lea, ami2, inconnu) = ("bb".repeat(32), "dd".repeat(32), "cc".repeat(32));
        c.execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 0), (?1, ?3, 2, 0)", params![ME, lea, ami2]).unwrap();
        let note = |id: &str, pubkey: &str, content: &str, tags: &str| {
            c.execute("INSERT INTO nostr_events(id, pubkey, created_at, kind, tags, content, sig) VALUES (?1, ?2, 10, 1, ?3, ?4, 'ss')", params![id, pubkey, tags, content]).unwrap();
            let seq: i64 = c.query_row("SELECT seq FROM nostr_events WHERE id = ?1", [id], |r| r.get(0)).unwrap();
            c.execute("INSERT INTO nostr_fts(rowid, content) VALUES (?1, ?2)", params![seq, content]).unwrap();
        };
        note(&"01".repeat(32), &lea, "le marché du samedi", "[]");
        note(&"02".repeat(32), &ami2, "le marché des producteurs", "[]");
        note(&"03".repeat(32), &ami2, "le marché réservé", "[[\"-\"]]");
        note(&"04".repeat(32), &inconnu, "le marché inconnu", "[]");
        let by = |scopes: &[&str]| hits(&c, "marche", scopes).len();
        assert_eq!(by(&["n1"]), 1, "un ami réciproque");
        assert_eq!(by(&["n2"]), 1, "l'ami d'un ami : sa note publique seulement, pas la réservée");
        assert_eq!(by(&[]), 2, "l'inconnu n'apparaît nulle part");
        assert_eq!(by(&["media"]), 0);
        assert!(hits(&c, "titre:marche", &["n1", "n2"]).is_empty(), "les notes n'ont pas de champs : une recherche ciblée ne les cherche pas");
    }

    #[test]
    fn a_large_account_is_indexed_once_then_searched_fast() {
        let c = db();
        let tx = c.unchecked_transaction().unwrap();
        for i in 0..20_000 {
            tx.execute("INSERT INTO chat_messages(owner_hex, id, peer, mine, at, text) VALUES (?1, ?2, 'bb', 0, ?3, ?4)", params![ME, format!("m{i}"), i, format!("message numéro {i} sur le jardin et la récolte")]).unwrap();
        }
        tx.commit().unwrap();
        let t = std::time::Instant::now();
        let tx = c.unchecked_transaction().unwrap();
        sync(&tx, ME).unwrap();
        tx.commit().unwrap();
        let first = t.elapsed();
        let t = std::time::Instant::now();
        let tx = c.unchecked_transaction().unwrap();
        sync(&tx, ME).unwrap();
        tx.commit().unwrap();
        let again = t.elapsed();
        let t = std::time::Instant::now();
        assert_eq!(search(&c, ME, "recolte jardin", &[], 0, 30).unwrap()["counts"]["messages"], 20_000);
        eprintln!("PERF 20000 messages : première indexation {first:?}, mise à jour sans changement {again:?}, recherche {:?}", t.elapsed());
        assert!(again.as_millis() < 500, "une synchro sans changement doit rester légère : {again:?}");
    }

    #[test]
    fn twenty_thousand_files_are_indexed_once_then_left_alone() {
        let c = db();
        let tx = c.unchecked_transaction().unwrap();
        for i in 0..20_000 {
            tx.execute("INSERT INTO ucloud_entries(owner_hex, path, parent, type, cid, mime, size, mtime, taken_at, sha_plain, data) VALUES (?1, ?2, '/Photos', 'file', ?3, 'image/jpeg', 1, 1, ?4, ?5, '{}')", params![ME, format!("/Photos/img{i}.jpg"), format!("c{i}"), 1_700_000_000 + i * 3600, format!("s{i}")]).unwrap();
        }
        tx.execute("INSERT INTO search_text(body, owner_hex, sha, src, t_ms) VALUES ('facture du plombier', ?1, 's77', 'ocr', 0)", [ME]).unwrap();
        tx.commit().unwrap();
        let time = |f: &dyn Fn()| {
            let t = std::time::Instant::now();
            f();
            t.elapsed()
        };
        let first = time(&|| {
            let tx = c.unchecked_transaction().unwrap();
            sync_with(&tx, ME, 0).unwrap();
            tx.commit().unwrap();
        });
        let again = time(&|| {
            let tx = c.unchecked_transaction().unwrap();
            sync_with(&tx, ME, 0).unwrap();
            tx.commit().unwrap();
        });
        let t = std::time::Instant::now();
        assert_eq!(hits(&c, "plombier", &["files"]), ["files:img77.jpg"]);
        eprintln!("PERF 20000 fichiers : première indexation {first:?}, relecture sans changement {again:?}, recherche {:?}", t.elapsed());
        assert!(again.as_secs() < 2, "{again:?}");
    }
}
