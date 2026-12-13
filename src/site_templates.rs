//! **Modèles de site** du dossier `/Public` d'un membre : des sites tout faits, écrits par des codeurs, que chaque membre installe
//! en un geste depuis « Mon site public ».
//!
//! Un modèle est un **dossier libre** (`index.html`, CSS, JS, images, polices) accompagné de `modele.json` (nom, description,
//! licence, version, aperçu). Ses pages lisent le blog du membre dans `blog.json` (`public_blog::blog_json`) : un même modèle sert
//! donc à tous les membres, sans rien à remplir. Ses scripts tournent dans le bac à sable du site (origine opaque) : ils n'atteignent
//! ni la session ni l'API de la station.
//!
//! **Un modèle est un CID IPFS.** La station en calcule le **manifeste** (format, nom… et la liste `files` : chemin, CID, taille de
//! chaque fichier) ; le CID de ce manifeste désigne le modèle tout entier : changer un seul octet d'un seul fichier change le CID.
//! Chaque fichier tient dans **un bloc IPFS** (256 Kio au plus) : son CID est celui que donnerait `ipfs add --cid-version=1
//! --raw-leaves` ([`astro_dav::blob::cid_raw_sha256`]), et tout nœud IPFS qui l'a peut le servir. Quelle que soit la source
//! (dépôt, station de l'auteur, passerelle IPFS), la station **vérifie chaque fichier** contre son CID avant de l'installer.
//!
//! Deux façons de proposer un modèle :
//! - **Livré avec astroportd** : un dossier de `site-templates/` dans le dépôt (pull request relue), embarqué dans le binaire ;
//! - **Publié sur Nostr** : le membre range son modèle dans un dossier de son `/Public` et le propose ; la station signe pour lui un
//!   événement kind 30857 (`d` = nom du dossier, `content` = le manifeste, `cid`, `url` des fichiers). La galerie de chaque station
//!   liste ces modèles et les « J'aime » (kind 7) de ses membres.
//!
//! Installer copie les fichiers dans `/Public` ; ce qui s'y trouvait au même endroit, et les fichiers du modèle précédent, sont
//! **déplacés** dans `/Retirés de Public/…`, jamais effacés. Le modèle installé est noté dans `kv` (`site-template`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use astro_nostr_proto::kind;
use rust_embed::RustEmbed;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Format du manifeste.
pub const FORMAT: &str = "astroport-site-template/1";
/// Fichier de description écrit par l'auteur, à la racine du modèle.
pub const META: &str = "modele.json";
/// Un fichier : un seul bloc IPFS.
pub const MAX_FILE: usize = 256 * 1024;
/// Fichiers d'un modèle, `modele.json` compris.
pub const MAX_FILES: usize = 60;
/// Poids total d'un modèle.
pub const MAX_TOTAL: usize = 6 * 1024 * 1024;
/// Profondeur des sous-dossiers.
const MAX_DEPTH: usize = 4;
/// Modèles lus dans la galerie.
const GALLERY: i64 = 200;
/// Contenu d'un « J'aime » (jamais `+N`, qui paie).
pub const LIKE: &str = "❤";

/// Extensions acceptées et leur type MIME.
const TYPES: &[(&str, &str)] = &[
    ("html", "text/html"),
    ("htm", "text/html"),
    ("css", "text/css"),
    ("js", "text/javascript"),
    ("mjs", "text/javascript"),
    ("json", "application/json"),
    ("txt", "text/plain"),
    ("md", "text/markdown"),
    ("svg", "image/svg+xml"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
    ("ico", "image/x-icon"),
    ("woff2", "font/woff2"),
    ("woff", "font/woff"),
];

#[derive(RustEmbed)]
#[folder = "site-templates/"]
#[exclude = "LISEZMOI.md"]
struct Builtin;

/// CID d'un contenu : CID v1 `raw`, sha2-256 (celui d'`ipfs add --cid-version=1 --raw-leaves` pour un seul bloc).
#[must_use]
pub fn cid_of(bytes: &[u8]) -> String {
    let d: [u8; 32] = Sha256::digest(bytes).into();
    astro_dav::blob::cid_raw_sha256(&d)
}

/// Type MIME d'un chemin de modèle ; `None` : extension refusée.
#[must_use]
pub fn mime_of(path: &str) -> Option<&'static str> {
    let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
    TYPES.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)
}

/// Chemin relatif acceptable : 1 à 4 segments de lettres, chiffres, `-`, `_`, `.` (jamais en tête), 120 caractères au plus, extension
/// connue. Ni `..`, ni fichier caché, ni chemin absolu.
#[must_use]
pub fn valid_path(path: &str) -> bool {
    let segs: Vec<&str> = path.split('/').collect();
    path.len() <= 120
        && segs.len() <= MAX_DEPTH
        && segs.iter().all(|s| !s.is_empty() && !s.starts_with('.') && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        && mime_of(path).is_some()
}

/// Un fichier d'un modèle : chemin relatif et contenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Chemin relatif (`css/style.css`).
    pub path: String,
    /// Contenu.
    pub bytes: Vec<u8>,
}

/// Une entrée du manifeste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Chemin relatif.
    pub path: String,
    /// CID du contenu.
    pub cid: String,
    /// Taille en octets.
    pub size: usize,
}

/// Manifeste d'un modèle, lu et vérifié.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// CID du manifeste : l'identité du modèle.
    pub cid: String,
    /// Le manifeste tel quel (JSON), dont `cid` est l'empreinte.
    pub raw: String,
    /// Nom affiché.
    pub name: String,
    /// Description.
    pub description: String,
    /// Licence (`AGPL-3.0`, `CC-BY-SA-4.0`…).
    pub license: String,
    /// Version libre (`1.0`).
    pub version: String,
    /// Auteur tel qu'il se présente (texte libre).
    pub author: String,
    /// Image d'aperçu (chemin d'un des fichiers).
    pub preview: Option<String>,
    /// Fichiers.
    pub files: Vec<Entry>,
}

impl Manifest {
    /// Résumé JSON pour l'écran (sans la liste des fichiers).
    #[must_use]
    pub fn summary(&self) -> Value {
        json!({ "cid": self.cid, "name": self.name, "description": self.description, "license": self.license, "version": self.version, "author": self.author, "preview": self.preview, "files": self.files.len(), "size": self.files.iter().map(|f| f.size).sum::<usize>() })
    }

    /// Entrée du manifeste au chemin `path`.
    #[must_use]
    pub fn entry(&self, path: &str) -> Option<&Entry> {
        self.files.iter().find(|f| f.path == path)
    }
}

fn text(v: &Value, key: &str, max: usize, label: &str, required: bool) -> Result<String, String> {
    match &v[key] {
        Value::String(s) if s.trim().chars().count() <= max && (!required || !s.trim().is_empty()) => Ok(s.trim().to_owned()),
        Value::Null if !required => Ok(String::new()),
        _ => Err(format!("{META} : « {key} » ({label}) : texte de {} {max} caractères attendu", if required { "1 à" } else { "0 à" })),
    }
}

/// Construit un modèle à partir des fichiers de son dossier (`modele.json` compris) : vérifie tout, calcule les CID, rend le manifeste
/// et les fichiers à installer.
pub fn build(mut files: Vec<File>) -> Result<(Manifest, Vec<File>), String> {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.dedup_by(|a, b| a.path == b.path);
    let meta = files.iter().find(|f| f.path == META).ok_or_else(|| format!("il manque {META} à la racine du modèle"))?;
    let meta: Value = serde_json::from_slice(&meta.bytes).map_err(|e| format!("{META} illisible : {e}"))?;
    let name = text(&meta, "name", 60, "nom", true)?;
    let description = text(&meta, "description", 300, "description", false)?;
    let license = text(&meta, "license", 40, "licence", true)?;
    let version = text(&meta, "version", 20, "version", false)?;
    let author = text(&meta, "author", 80, "auteur", false)?;
    let preview = text(&meta, "preview", 120, "aperçu", false)?;
    let entries: Vec<Value> = files.iter().map(|f| json!({ "path": f.path, "cid": cid_of(&f.bytes), "size": f.bytes.len() })).collect();
    let raw = json!({ "format": FORMAT, "name": name, "description": description, "license": license, "version": version, "author": author, "preview": if preview.is_empty() { Value::Null } else { Value::String(preview) }, "files": entries }).to_string();
    let m = parse(&raw, &cid_of(raw.as_bytes()))?;
    for f in &files {
        check_file(&m, f)?;
    }
    Ok((m, files))
}

/// Lit un manifeste reçu et vérifie qu'il est bien celui de `cid`, puis ses limites (chemins, tailles, `index.html`, aperçu).
pub fn parse(raw: &str, cid: &str) -> Result<Manifest, String> {
    if cid_of(raw.as_bytes()) != cid {
        return Err("le manifeste ne correspond pas à son CID : modèle refusé".into());
    }
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("manifeste illisible : {e}"))?;
    if v["format"] != FORMAT {
        return Err(format!("format de modèle inconnu (attendu : {FORMAT})"));
    }
    let mut files = Vec::new();
    for f in v["files"].as_array().ok_or("manifeste : « files » manquant")? {
        let path = f["path"].as_str().filter(|p| valid_path(p)).ok_or_else(|| format!("chemin refusé dans le modèle : {}", f["path"]))?;
        let cid = f["cid"].as_str().filter(|c| c.starts_with("bafkrei") && c.len() == 59).ok_or_else(|| format!("{path} : CID attendu (bafkrei…)"))?;
        let size = f["size"].as_u64().and_then(|s| usize::try_from(s).ok()).filter(|s| *s <= MAX_FILE).ok_or_else(|| format!("{path} : plus de {} Kio (un seul bloc IPFS par fichier)", MAX_FILE / 1024))?;
        files.push(Entry { path: path.to_owned(), cid: cid.to_owned(), size });
    }
    let mut seen = std::collections::BTreeSet::new();
    if files.iter().any(|f| !seen.insert(f.path.to_ascii_lowercase())) {
        return Err("deux fichiers portent le même chemin".into());
    }
    if files.len() > MAX_FILES {
        return Err(format!("{} fichiers au plus par modèle", MAX_FILES));
    }
    if files.iter().map(|f| f.size).sum::<usize>() > MAX_TOTAL {
        return Err(format!("{} Mio au plus par modèle", MAX_TOTAL >> 20));
    }
    if !files.iter().any(|f| f.path == "index.html") {
        return Err("il manque index.html à la racine du modèle".into());
    }
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let preview = v["preview"].as_str().map(str::to_owned);
    if let Some(p) = &preview {
        if !files.iter().any(|f| &f.path == p && mime_of(p).is_some_and(|m| m.starts_with("image/"))) {
            return Err(format!("aperçu « {p} » : une image du modèle attendue"));
        }
    }
    if s("name").is_empty() || s("license").is_empty() {
        return Err("le modèle doit avoir un nom et une licence".into());
    }
    Ok(Manifest { cid: cid.to_owned(), raw: raw.to_owned(), name: s("name"), description: s("description"), license: s("license"), version: s("version"), author: s("author"), preview, files })
}

/// Vérifie un fichier reçu contre le manifeste : chemin connu, taille et CID identiques.
pub fn check_file(m: &Manifest, f: &File) -> Result<(), String> {
    let e = m.entry(&f.path).ok_or_else(|| format!("{} : absent du manifeste", f.path))?;
    if e.size != f.bytes.len() || e.cid != cid_of(&f.bytes) {
        return Err(format!("{} : contenu différent de son CID, modèle refusé", f.path));
    }
    Ok(())
}

/// Modèles livrés avec astroportd (`site-templates/<dossier>/`), construits une fois.
pub fn builtins() -> &'static [(Manifest, Vec<File>)] {
    static ALL: OnceLock<Vec<(Manifest, Vec<File>)>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut by_dir: BTreeMap<String, Vec<File>> = BTreeMap::new();
        for path in Builtin::iter() {
            let Some((dir, rel)) = path.split_once('/') else { continue };
            if let Some(f) = Builtin::get(&path) {
                by_dir.entry(dir.to_owned()).or_default().push(File { path: rel.to_owned(), bytes: f.data.into_owned() });
            }
        }
        by_dir.into_values().filter_map(|files| build(files).ok()).collect()
    })
}

/// Modèle livré de CID `cid`.
#[must_use]
pub fn builtin(cid: &str) -> Option<&'static (Manifest, Vec<File>)> {
    builtins().iter().find(|(m, _)| m.cid == cid)
}

/// Modèle publié sur Nostr (kind 30857), tel que la galerie le montre.
#[derive(Debug, Clone)]
pub struct Published {
    /// Manifeste vérifié contre le tag `cid`.
    pub manifest: Manifest,
    /// Auteur (clé Nostr).
    pub author: String,
    /// Identifiant de l'événement.
    pub id: String,
    /// Tag `d` (nom du dossier chez l'auteur).
    pub d: String,
    /// Adresse des fichiers (`url` : préfixe auquel on ajoute le chemin, ou gabarit avec `{cid}`).
    pub url: String,
    /// Dossier chez l'auteur (`/Public/...`), quand il est hébergé ici : lu sans passer par le réseau.
    pub folder: Option<String>,
    /// Date de publication.
    pub created: i64,
}

impl Published {
    /// Adresse `a` de l'événement (`30857:<auteur>:<d>`), visée par les « J'aime ».
    #[must_use]
    pub fn address(&self) -> String {
        format!("{}:{}:{}", kind::SITE_TEMPLATE, self.author, self.d)
    }
}

/// Événement (non signé) qui propose un modèle : `d` = nom du dossier, `url` = adresse publique du dossier, `folder` = son chemin
/// dans l'uCloud de l'auteur.
#[must_use]
pub fn event(m: &Manifest, d: &str, url: &str, folder: &str) -> Value {
    let mut tags = vec![json!(["d", d]), json!(["cid", m.cid]), json!(["title", m.name]), json!(["url", url]), json!(["folder", folder]), json!(["license", m.license]), json!(["t", "site-template"])];
    if !m.description.is_empty() {
        tags.push(json!(["summary", m.description]));
    }
    json!({ "kind": kind::SITE_TEMPLATE, "content": m.raw, "tags": tags })
}

fn tag<'a>(tags: &'a [Vec<String>], name: &str) -> Option<&'a str> {
    tags.iter().find(|t| t.first().map(String::as_str) == Some(name)).and_then(|t| t.get(1)).map(String::as_str)
}

/// Lit un événement kind 30857 : rien n'est gardé si son manifeste ne correspond pas à son CID.
#[must_use]
pub fn published(id: String, author: String, created: i64, content: &str, tags: &str) -> Option<Published> {
    let tags: Vec<Vec<String>> = serde_json::from_str(tags).ok()?;
    let manifest = parse(content, tag(&tags, "cid")?).ok()?;
    let url = tag(&tags, "url").filter(|u| u.starts_with("https://") || u.starts_with("http://")).unwrap_or_default().to_owned();
    let folder = tag(&tags, "folder").filter(|f| f.starts_with("/Public/") && !f.contains("..")).map(str::to_owned);
    Some(Published { manifest, author, id, d: tag(&tags, "d")?.to_owned(), url, folder, created })
}

/// Galerie : les modèles publiés (dernière version de chaque `auteur:d`), avec leurs « J'aime » et si `me` aime déjà.
pub async fn gallery(db: &astro_db::Db, me: &str) -> Vec<(Published, i64, bool)> {
    let me = me.to_owned();
    let rows: Vec<(String, String, i64, String, String, i64, bool)> = db
        .readers()
        .read(move |c| {
            let mut st = c.prepare(
                "SELECT e.id, e.pubkey, e.created_at, e.content, e.tags, \
                   (SELECT COUNT(DISTINCT r.pubkey) FROM nostr_tags t JOIN nostr_events r ON r.seq = t.event_id WHERE t.name = 'a' AND t.value = ?1 || ':' || e.pubkey || ':' || e.d_tag AND r.kind = 7 AND r.content = ?2), \
                   EXISTS (SELECT 1 FROM nostr_tags t JOIN nostr_events r ON r.seq = t.event_id WHERE t.name = 'a' AND t.value = ?1 || ':' || e.pubkey || ':' || e.d_tag AND r.kind = 7 AND r.content = ?2 AND r.pubkey = ?3) \
                 FROM nostr_events e WHERE e.kind = ?1 AND e.d_tag IS NOT NULL ORDER BY e.created_at DESC LIMIT ?4",
            )?;
            let rows = st.query_map(rusqlite::params![kind::SITE_TEMPLATE, LIKE, me, GALLERY], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap_or_default();
    let mut list: Vec<(Published, i64, bool)> = rows.into_iter().filter_map(|(id, pk, at, content, tags, likes, mine)| published(id, pk, at, &content, &tags).map(|p| (p, likes, mine))).collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.created.cmp(&a.0.created)));
    list
}

/// Modèle publié de CID `cid` (le plus récent qui le porte).
pub async fn find(db: &astro_db::Db, cid: &str) -> Option<Published> {
    let c = cid.to_owned();
    let row: Option<(String, String, i64, String, String)> = db
        .readers()
        .read(move |conn| {
            Ok(rusqlite::OptionalExtension::optional(conn.query_row(
                // Seuls les tags d'une lettre sont indexés : le CID (59 caractères, sans ambiguïté) est cherché dans les tags des kinds 30857.
                "SELECT id, pubkey, created_at, content, tags FROM nostr_events WHERE kind = ?2 AND instr(tags, '[\"cid\",\"' || ?1 || '\"]') > 0 ORDER BY created_at DESC LIMIT 1",
                rusqlite::params![c, kind::SITE_TEMPLATE],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            ))?)
        })
        .await
        .ok()
        .flatten();
    let (id, pk, at, content, tags) = row?;
    published(id, pk, at, &content, &tags)
}

/// Adresse d'un fichier du modèle chez sa source : `{cid}` dans `url` est remplacé par le CID du fichier (passerelle IPFS),
/// sinon le chemin est ajouté au préfixe.
#[must_use]
pub fn file_url(url: &str, e: &Entry) -> String {
    if url.contains("{cid}") {
        url.replace("{cid}", &e.cid)
    } else {
        format!("{}/{}", url.trim_end_matches('/'), e.path)
    }
}

/// Télécharge les fichiers d'un modèle depuis `url` (adresses publiques seulement) et vérifie chacun contre son CID.
pub async fn fetch_files(m: &Manifest, url: &str) -> Result<Vec<File>, String> {
    if url.is_empty() {
        return Err("ce modèle n'indique pas où trouver ses fichiers".into());
    }
    let mut out = Vec::with_capacity(m.files.len());
    for e in &m.files {
        out.push(fetch_file(m, e, url).await?);
    }
    Ok(out)
}

/// Télécharge un fichier du modèle et le vérifie contre son CID.
pub async fn fetch_file(m: &Manifest, e: &Entry, url: &str) -> Result<File, String> {
    let limits = crate::fetch::FetchLimits::new(MAX_FILE as u64);
    let got = crate::fetch::fetch(&file_url(url, e), &limits).await.map_err(|err| format!("{} : {err}", e.path))?;
    let mut bytes = Vec::with_capacity(e.size);
    tokio::io::AsyncReadExt::read_to_end(&mut tokio::io::AsyncReadExt::take(got.body, MAX_FILE as u64 + 1), &mut bytes).await.map_err(|err| format!("{} : {err}", e.path))?;
    let f = File { path: e.path.clone(), bytes };
    check_file(m, &f).map_err(|_| format!("{} : le fichier a changé depuis la publication du modèle (CID différent) ; l'auteur doit le reproposer", e.path))?;
    Ok(f)
}

/// Garde, des fichiers lus dans le dossier de l'auteur, ceux du manifeste, s'ils sont tous là et identiques à leur CID.
#[must_use]
pub fn matching(m: &Manifest, found: Vec<File>) -> Option<Vec<File>> {
    let mut keep: Vec<File> = found.into_iter().filter(|f| m.entry(&f.path).is_some()).collect();
    keep.sort_by(|a, b| a.path.cmp(&b.path));
    (keep.len() == m.files.len() && keep.iter().all(|f| check_file(m, f).is_ok())).then_some(keep)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::*;

    fn f(path: &str, s: &str) -> File {
        File { path: path.into(), bytes: s.as_bytes().to_vec() }
    }

    #[test]
    fn a_template_is_a_cid_and_one_changed_byte_is_refused() {
        let meta = r#"{"name":"Carnet","license":"AGPL-3.0","preview":"apercu.svg"}"#;
        let (m, files) = build(vec![f("index.html", "<h1>a</h1>"), f(META, meta), f("apercu.svg", "<svg/>")]).expect("modèle");
        assert_eq!(files.len(), 3);
        assert!(m.cid.starts_with("bafkrei"));
        // Le CID d'un fichier est celui d'`ipfs add --cid-version=1 --raw-leaves` (« hello world », vérifié avec Kubo).
        assert_eq!(cid_of(b"hello world"), "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e");
        assert_eq!(parse(&m.raw, &m.cid).expect("relu"), m);
        // Un manifeste retouché n'est plus celui de son CID.
        assert!(parse(&m.raw.replace("Carnet", "Carnot"), &m.cid).is_err());
        // Un fichier changé d'un octet est refusé.
        assert!(check_file(&m, &f("index.html", "<h1>b</h1>")).is_err());
        assert!(check_file(&m, &f("index.html", "<h1>a</h1>")).is_ok());
    }

    #[test]
    fn paths_sizes_and_required_files_are_checked() {
        for bad in ["../x.html", ".cache/a.css", "/abs.html", "a//b.css", "x.exe", "a/b/c/d/e.css", "é.html"] {
            assert!(!valid_path(bad), "{bad}");
        }
        assert!(valid_path("css/style.css") && valid_path("img/fond-1.webp"));
        let meta = r#"{"name":"X","license":"MIT"}"#;
        assert!(build(vec![f(META, meta), f("style.css", "")]).unwrap_err().contains("index.html"));
        assert!(build(vec![f("index.html", "")]).unwrap_err().contains(META));
        assert!(build(vec![f(META, r#"{"name":"X"}"#), f("index.html", "")]).unwrap_err().contains("licence"));
        let big = File { path: "big.js".into(), bytes: vec![b'a'; MAX_FILE + 1] };
        assert!(build(vec![f(META, meta), f("index.html", ""), big]).unwrap_err().contains("Kio"));
        assert!(build(vec![f(META, r#"{"name":"X","license":"MIT","preview":"index.html"}"#), f("index.html", "")]).unwrap_err().contains("aperçu"));
    }

    #[test]
    fn the_builtin_templates_are_valid() {
        let all = builtins();
        assert!(all.len() >= 2, "modèles livrés : {}", all.len());
        for (m, files) in all {
            assert!(m.preview.is_some(), "{} : aperçu", m.name);
            assert!(files.iter().all(|x| check_file(m, x).is_ok()));
            assert!(builtin(&m.cid).is_some());
        }
    }

    #[test]
    fn a_published_template_is_kept_only_when_its_manifest_matches_its_cid() {
        let (m, _) = build(vec![f(META, r#"{"name":"X","license":"MIT"}"#), f("index.html", "x")]).expect("modèle");
        let ev = event(&m, "x", "https://st.example/site/alice/modeles/x/", "/Public/modeles/x");
        let tags = ev["tags"].to_string();
        let p = published("id".into(), "ab".into(), 1, &m.raw, &tags).expect("publié");
        assert_eq!(p.address(), "30857:ab:x");
        assert_eq!(p.folder.as_deref(), Some("/Public/modeles/x"));
        assert_eq!(file_url(&p.url, &m.files[1]), "https://st.example/site/alice/modeles/x/modele.json");
        assert_eq!(file_url("https://ipfs.example/ipfs/{cid}", &m.files[0]), format!("https://ipfs.example/ipfs/{}", m.files[0].cid));
        assert!(published("id".into(), "ab".into(), 1, &m.raw.replace("\"X\"", "\"Y\""), &tags).is_none());
    }
}
