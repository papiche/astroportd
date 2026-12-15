//! Validation humaine des visages : nommer un visage, accepter ou refuser une suggestion « est-ce X ? ».
//!
//! Fonctions libres (elles n'ont besoin que de la base) : l'interface web les appelle sans connaître le moteur
//! d'inférence ni le stockage des blobs.

use astro_db::Db;
use rusqlite::types::Value;

use crate::FaceError;

/// Nomme un visage (validation humaine) ; efface la suggestion et le lien vers une fiche (le rapprochement le refait par la clé).
pub async fn name_face(db: &Db, owner: &str, face_id: i64, pubkey: Option<&str>, name: &str) -> Result<(), FaceError> {
    let n = db
        .writer()
        .execute(
            "UPDATE faces SET name = ?3, pubkey = ?4, contact_uid = NULL, suggest_pubkey = NULL, suggest_name = NULL, suggest_score = NULL, suggest_contact_uid = NULL WHERE owner_hex = ?1 AND face_id = ?2",
            vec![owner.to_owned().into(), face_id.into(), name.to_owned().into(), pubkey.map_or(Value::Null, |p| p.to_owned().into())],
        )
        .await?;
    if n.changes == 0 {
        return Err(FaceError::Invalid("visage introuvable"));
    }
    resuggest_near(db, owner, &[face_id]).await;
    Ok(())
}

/// Valide la suggestion « est-ce X ? » d'un visage : il prend le nom, la clé et la fiche suggérés. `false` : rien à valider.
pub async fn accept_suggestion(db: &Db, owner: &str, face_id: i64) -> Result<bool, FaceError> {
    let n = db
        .writer()
        .execute(
            "UPDATE faces SET name = suggest_name, pubkey = suggest_pubkey, contact_uid = suggest_contact_uid, suggest_pubkey = NULL, suggest_name = NULL, suggest_score = NULL, suggest_contact_uid = NULL \
             WHERE owner_hex = ?1 AND face_id = ?2 AND suggest_name IS NOT NULL",
            vec![owner.to_owned().into(), face_id.into()],
        )
        .await?;
    if n.changes > 0 {
        resuggest_near(db, owner, &[face_id]).await;
    }
    Ok(n.changes > 0)
}

/// Seuil minimal d'une suggestion « est-ce X ? » (le même que `FaceConfig::maybe_min`).
const RESUGGEST_MIN: f64 = 0.55;
/// Visages rangés dont on cherche les voisins à chaque rangement (au-delà, un échantillon régulier) : le coût reste borné.
const RESUGGEST_SAMPLE: usize = 40;
/// Voisins examinés autour de chaque visage rangé.
const RESUGGEST_K: i64 = 60;

/// Après un rangement : propose « est-ce X ? » aux visages SANS NOM qui ressemblent aux visages qu'on vient de nommer.
///
/// Les suggestions ne se calculaient qu'à l'ajout d'une photo : un visage catalogué avant que la personne soit nommée n'en
/// recevait jamais. Plutôt que de tout recomparer (milliers de visages), on ne regarde que les voisins immédiats (`RESUGGEST_K`)
/// de quelques visages rangés (`RESUGGEST_SAMPLE`) ; une suggestion n'est remplacée que par une meilleure. Au mieux : une erreur est ignorée.
pub async fn resuggest_near(db: &Db, owner: &str, ids: &[i64]) -> usize {
    resuggest(db, owner, ids, RESUGGEST_K, RESUGGEST_SAMPLE).await
}

async fn resuggest(db: &Db, owner: &str, ids: &[i64], k: i64, sample: usize) -> usize {
    if ids.is_empty() {
        return 0;
    }
    let step = ids.len().div_ceil(sample).max(1);
    let (o, picked): (String, Vec<i64>) = (owner.to_owned(), ids.iter().copied().step_by(step).collect());
    db.writer()
        .transaction(move |tx| {
            let mut touched = 0;
            for id in picked {
                type FaceSource = (Vec<u8>, String, Option<String>, Option<String>);
                let src: Option<FaceSource> = tx
                    .query_row(
                        "SELECT v.embedding, f.name, f.pubkey, f.contact_uid FROM face_vectors v JOIN faces f ON f.face_id = v.face_id WHERE v.face_id = ?1 AND f.owner_hex = ?2",
                        rusqlite::params![id, o],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .ok();
                let Some((blob, name, pubkey, contact)) = src else { continue };
                if pubkey.is_none() && (name.is_empty() || name.starts_with("Inconnu")) {
                    continue;
                }
                let near: Vec<(i64, f64)> = {
                    let mut st = tx.prepare(
                        "SELECT v.face_id, v.distance FROM (SELECT face_id, distance FROM face_vectors WHERE embedding MATCH ?1 AND owner_hex = ?2 AND k = ?3) v \
                         JOIN faces f ON f.face_id = v.face_id \
                         WHERE f.ref IS NULL AND f.pubkey IS NULL AND f.name LIKE 'Inconnu%' AND (f.suggest_score IS NULL OR f.suggest_score < 1.0 - v.distance)",
                    )?;
                    let rows = st.query_map(rusqlite::params![blob, o, k], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)))?;
                    rows.collect::<Result<_, _>>()?
                };
                for (fid, dist) in near {
                    let score = 1.0 - dist;
                    if score >= RESUGGEST_MIN {
                        touched += tx.execute(
                            "UPDATE faces SET suggest_pubkey = ?2, suggest_name = ?3, suggest_score = ?4, suggest_contact_uid = ?5 WHERE face_id = ?1 AND (suggest_score IS NULL OR suggest_score < ?4)",
                            rusqlite::params![fid, pubkey, name, score, contact],
                        )?;
                    }
                }
            }
            Ok(touched)
        })
        .await
        .unwrap_or(0)
}

/// Réglage / état du rescan manuel de chaque membre (`kv`, clé = son hex) : JSON `{ state, at, persons, suggested }`.
pub const RESCAN_SCOPE: &str = "facecloud_rescan";
/// Visages de référence examinés au plus par personne lors d'un rescan.
const RESCAN_PER_PERSON: usize = 25;
/// Voisins examinés autour de chaque visage de référence lors d'un rescan (plus large qu'après un rangement).
const RESCAN_K: i64 = 200;
/// Visages de référence traités par transaction : le verrou d'écriture est relâché entre deux lots.
const RESCAN_CHUNK: usize = 20;
/// Un seul rescan à la fois sur la station : les demandes suivantes font la queue.
static RESCAN_LANE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

async fn set_rescan_state(db: &Db, owner: &str, state: &str, persons: usize, suggested: usize) {
    let value = serde_json::json!({ "state": state, "at": unix_now(), "persons": persons, "suggested": suggested }).to_string();
    let _ = db
        .writer()
        .execute(
            "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            vec![RESCAN_SCOPE.to_owned().into(), owner.to_owned().into(), value.into(), unix_now().into()],
        )
        .await;
}

/// État du dernier rescan du membre : `{ state: queued|running|night|done, at, persons, suggested }`, `None` s'il n'en a jamais demandé.
pub async fn rescan_state(db: &Db, owner: &str) -> Option<serde_json::Value> {
    let o = owner.to_owned();
    let raw: Option<String> = db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![RESCAN_SCOPE, o], |r| r.get(0)).ok())).await.ok()?;
    serde_json::from_str(&raw?).ok()
}

/// Re-cherche des ressemblances pour TOUS les visages sans nom du membre : voisins larges de quelques visages de chaque personne
/// nommée (au plus `RESCAN_PER_PERSON`). Coût ∝ nombre de personnes, pas de photos. Rend (personnes, suggestions posées).
pub async fn rescan_owner(db: &Db, owner: &str) -> Result<(usize, usize), FaceError> {
    let o = owner.to_owned();
    let rows: Vec<(i64, String)> = db
        .readers()
        .read(move |c| {
            let mut st = c.prepare(
                "SELECT face_id, COALESCE(contact_uid, pubkey, name) FROM faces WHERE owner_hex = ?1 AND ref IS NULL \
                 AND (pubkey IS NOT NULL OR (name <> '' AND name NOT LIKE 'Inconnu%')) ORDER BY det_score DESC",
            )?;
            let v = st.query_map([o], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await?;
    let mut per: std::collections::HashMap<String, Vec<i64>> = std::collections::HashMap::new();
    for (id, key) in rows {
        let v = per.entry(key).or_default();
        if v.len() < RESCAN_PER_PERSON {
            v.push(id);
        }
    }
    let persons = per.len();
    let ids: Vec<i64> = per.into_values().flatten().collect();
    let mut suggested = 0;
    for chunk in ids.chunks(RESCAN_CHUNK) {
        suggested += resuggest(db, owner, chunk, RESCAN_K, RESCAN_CHUNK).await;
        tokio::task::yield_now().await;
    }
    Ok((persons, suggested))
}

async fn rescan_job(db: &Db, owner: &str) {
    let Ok(_lane) = RESCAN_LANE.acquire().await else { return };
    set_rescan_state(db, owner, "running", 0, 0).await;
    match rescan_owner(db, owner).await {
        Ok((p, s)) => set_rescan_state(db, owner, "done", p, s).await,
        Err(e) => {
            eprintln!("visages : rescan de {owner} : {e}");
            set_rescan_state(db, owner, "done", 0, 0).await;
        }
    }
}

/// Demande un rescan : `night = false` → mis en file d'attente tout de suite (un seul à la fois, en arrière-plan) ;
/// `night = true` → fait par l'orchestrateur de nuit à 20h12.
pub async fn request_rescan(db: &std::sync::Arc<Db>, owner: &str, night: bool) {
    if night {
        set_rescan_state(db, owner, "night", 0, 0).await;
    } else {
        set_rescan_state(db, owner, "queued", 0, 0).await;
        let (db, owner) = (db.clone(), owner.to_owned());
        tokio::spawn(async move { rescan_job(&db, &owner).await });
    }
}

/// Étape de la nuit de 20h12 : les rescans demandés « pour cette nuit ». Rend un compte rendu d'une ligne.
pub async fn run_night_rescans(db: &Db) -> Result<String, String> {
    let owners: Vec<String> = db
        .readers()
        .read(|c| {
            let mut st = c.prepare("SELECT key FROM kv WHERE scope = ?1 AND value LIKE '%\"state\":\"night\"%'")?;
            let v = st.query_map([RESCAN_SCOPE], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
            Ok(v)
        })
        .await
        .map_err(|e| e.to_string())?;
    let (mut persons, mut suggested) = (0, 0);
    for o in &owners {
        rescan_job(db, o).await;
        if let Some(st) = rescan_state(db, o).await {
            persons += st["persons"].as_u64().unwrap_or(0);
            suggested += st["suggested"].as_u64().unwrap_or(0);
        }
    }
    Ok(format!("{} membre(s) : {persons} personne(s) revues, {suggested} suggestion(s) de visages posée(s)", owners.len()))
}

/// Visages rangés ou oubliés au plus par appel.
pub const BULK_MAX: usize = 2_000;

fn checked_ids(ids: &[i64]) -> Result<(), FaceError> {
    if ids.is_empty() || ids.len() > BULK_MAX || ids.iter().any(|i| *i <= 0) {
        return Err(FaceError::Invalid("1 à 2000 identifiants de visages attendus"));
    }
    Ok(())
}

/// Range des visages dans une personne : ils prennent `name`, la fiche `contact` (UID vCard) et la clé Nostr de la personne.
///
/// **La fiche fait foi, jamais le nom** : sans `pubkey`, la clé est reprise d'un visage déjà rangé dans **la même fiche** ;
/// deux « Marie » de deux fiches restent deux personnes. Sans `contact`, les visages ne sont reliés à aucune fiche.
/// Les références de contacts et visages confiés par des amis ne sont jamais touchés. Rend le nombre de visages modifiés.
pub async fn name_faces(db: &Db, owner: &str, ids: &[i64], contact: Option<&str>, pubkey: Option<&str>, name: &str) -> Result<usize, FaceError> {
    checked_ids(ids)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(FaceError::Invalid("nom attendu (80 caractères, sans caractère de contrôle)"));
    }
    if pubkey.is_some_and(|p| !astro_nostr_proto::is_hex64(p)) {
        return Err(FaceError::Invalid("clé Nostr invalide (64 caractères hexadécimaux)"));
    }
    if contact.is_some_and(|c| c.is_empty() || c.len() > 200 || c.chars().any(char::is_control)) {
        return Err(FaceError::Invalid("fiche de contact invalide"));
    }
    let (o, n, ct, pk, ids) = (owner.to_owned(), name.to_owned(), contact.map(str::to_owned), pubkey.map(str::to_owned), ids.to_vec());
    let ids_all = ids.to_vec();
    let changed = db
        .writer()
        .transaction(move |tx| {
            let pk = match (pk, &ct) {
                (Some(p), _) => Some(p),
                (None, Some(c)) => tx
                    .query_row("SELECT pubkey FROM faces WHERE owner_hex = ?1 AND contact_uid = ?2 AND pubkey IS NOT NULL AND ref IS NULL LIMIT 1", rusqlite::params![o, c], |r| r.get::<_, String>(0))
                    .ok(),
                (None, None) => None,
            };
            let mut changed = 0;
            for id in ids {
                changed += tx.execute(
                    "UPDATE faces SET name = ?3, pubkey = ?4, contact_uid = ?5, suggest_pubkey = NULL, suggest_name = NULL, suggest_score = NULL, suggest_contact_uid = NULL WHERE owner_hex = ?1 AND face_id = ?2 AND ref IS NULL",
                    rusqlite::params![o, id, n, pk, ct],
                )?;
            }
            Ok(changed)
        })
        .await?;
    if changed > 0 {
        resuggest_near(db, owner, &ids_all).await;
    }
    Ok(changed)
}

/// « Pas à reconnaître » : oublie ces visages (empreinte et fiche). Les photos restent dans le uCloud.
/// Rend le nombre de visages oubliés.
pub async fn forget_faces(db: &Db, owner: &str, ids: &[i64]) -> Result<usize, FaceError> {
    checked_ids(ids)?;
    let (o, ids) = (owner.to_owned(), ids.to_vec());
    Ok(db
        .writer()
        .transaction(move |tx| {
            let mut gone = 0;
            for id in ids {
                let mine: Option<i64> = tx.query_row("SELECT face_id FROM faces WHERE owner_hex = ?1 AND face_id = ?2 AND ref IS NULL", rusqlite::params![o, id], |r| r.get(0)).ok();
                if mine.is_none() {
                    continue;
                }
                tx.execute("DELETE FROM face_vectors WHERE face_id = ?1", [id])?;
                gone += tx.execute("DELETE FROM faces WHERE owner_hex = ?1 AND face_id = ?2", rusqlite::params![o, id])?;
            }
            Ok(gone)
        })
        .await?)
}

/// Lot de photos en attente de confirmation pour un ami (zone de précaution : visage flou ou score < seuil d'envoi direct).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBatch {
    /// Clé Nostr de l'ami.
    pub recipient_hex: String,
    /// Nom de la personne (celui de ses visages), à défaut le début de sa clé.
    pub name: String,
    /// Nombre de photos en attente.
    pub count: usize,
    /// Une photo du lot, pour l'aperçu.
    pub sample_path: String,
}

/// Réglage « partage automatique avec mes amis » de chaque membre (`kv`, clé = son hex ; `0` = coupé, absent = actif).
pub const AUTO_SHARE_SCOPE: &str = "facecloud_auto_share";

/// Le membre laisse-t-il partir seules les photos de ses amis ? Oui par défaut ; sinon tout attend son accord.
pub async fn auto_share(db: &Db, owner: &str) -> Result<bool, FaceError> {
    let o = owner.to_owned();
    let sql = "SELECT COALESCE((SELECT value FROM kv WHERE scope = ?1 AND key = ?2), '1') <> '0'";
    Ok(db.readers().read(move |c| Ok(c.query_row(sql, rusqlite::params![AUTO_SHARE_SCOPE, o], |r| r.get::<_, bool>(0))?)).await?)
}

/// Règle l'envoi automatique du membre (`false` : chaque photo attend un clic).
pub async fn set_auto_share(db: &Db, owner: &str, on: bool) -> Result<(), FaceError> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    db.writer()
        .execute(
            "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            vec![AUTO_SHARE_SCOPE.to_owned().into(), owner.to_owned().into(), (if on { "1" } else { "0" }).to_owned().into(), now.into()],
        )
        .await?;
    Ok(())
}

/// Lots en attente de `owner`, du plus fourni au plus petit.
pub async fn pending_batches(db: &Db, owner: &str) -> Result<Vec<PendingBatch>, FaceError> {
    let o = owner.to_owned();
    Ok(db
        .readers()
        .read(move |c| {
            let mut stmt = c.prepare(
                "SELECT p.recipient_hex, COUNT(*), MAX(p.path), \
                        (SELECT f.name FROM faces f WHERE f.owner_hex = p.owner_hex AND f.pubkey = p.recipient_hex ORDER BY f.face_id DESC LIMIT 1) \
                 FROM face_share_pending p WHERE p.owner_hex = ?1 GROUP BY p.recipient_hex ORDER BY COUNT(*) DESC, p.recipient_hex",
            )?;
            let rows = stmt.query_map([&o], |r| {
                let hex: String = r.get(0)?;
                let name: Option<String> = r.get(3)?;
                Ok(PendingBatch { name: name.unwrap_or_else(|| hex.chars().take(8).collect()), recipient_hex: hex, count: usize::try_from(r.get::<_, i64>(1)?).unwrap_or(0), sample_path: r.get(2)? })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await?)
}
