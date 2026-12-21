//! **uPl@ntNet** : la station apprend à reconnaître les plantes avec ses membres, sans appeler Pl@ntNet.
//!
//! 1. *Reconnaître ce qu'on a déjà vu.* Quand un membre confirme l'espèce de sa fiche ([`crate::plant_fiche::edit`]), la station
//!    regarde la zone de la plante avec son modèle de vision local (SigLIP 2, celui de la recherche par l'image) et garde le
//!    vecteur et l'espèce (`plant_seen`). Une nouvelle photo se compare ensuite à tous ces exemples : les plus proches votent
//!    ([`vote`]). Ni la photo ni rien d'autre ne quitte la station.
//! 2. *Apprendre ensemble.* Le membre qui le choisit partage ses exemples avec son cercle : un kind 30860 par espèce confirmée
//!    (nom latin, nom commun, modèle, vecteur réduit à 768 octets), jamais la photo, jamais le lieu, `d` opaque. Les stations du
//!    cercle les rangent dans `plant_circle` (projection) et votent avec. Le membre peut tout retirer à tout moment.
//!
//! Chaque confirmation note aussi ce qu'uPl@ntNet aurait dit (`plant_trials`) : le membre voit s'il a vu juste, et combien de
//! fois. Une reconnaissance peut se tromper, et deux plantes semblables peuvent être l'une comestible, l'autre mortelle :
//! uPl@ntNet propose, il ne choisit jamais à la place du membre.

use std::sync::Arc;

use astro_dav::{BlobStore, DavState};
use astro_db::Db;
use astro_index::{Indexer, Input, LocalIndexer, Task};
use astro_nostr_proto::kind;
use astro_sync::projector::PLANT_DIM;
use rusqlite::types::Value as Sql;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::Digest as _;

use crate::plant_fiche::{self, Fiche};
use crate::plantnet;

/// Exemples qui votent.
pub const K: usize = 7;
/// En dessous de cette ressemblance (cosinus), un exemple ne vote pas : il ne ressemble pas assez.
pub const FLOOR: f32 = 0.55;
/// Exemples du cercle lus au plus par reconnaissance (les plus récents).
const MAX_CIRCLE: usize = 20_000;
/// Fiches anciennes apprises au plus à chaque passage de rattrapage.
const CATCH_UP: usize = 8;
/// Exemples publiés ou retirés au plus quand le membre change d'avis sur le partage.
const MAX_SHARE: usize = 2_000;
/// Portée `kv` du choix « apprendre avec mon cercle ».
const SHARE_SCOPE: &str = "uplantnet_share";

/// Un exemple : une espèce et le vecteur de la photo qui la montre.
#[derive(Debug, Clone)]
pub struct Example {
    /// Nom latin.
    pub scientific: String,
    /// Nom commun.
    pub common: String,
    /// Vecteur réduit ([`quantize`]).
    pub vec: Vec<u8>,
    /// Exemple du membre lui-même (sinon : du cercle).
    pub mine: bool,
}

/// Une espèce proposée.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Guess {
    /// Nom latin.
    pub scientific: String,
    /// Nom commun.
    pub common: String,
    /// Part des votes, en pour cent.
    pub score: u8,
    /// Exemples qui ont voté pour elle.
    pub votes: u32,
    /// Ressemblance du plus proche, en pour cent.
    pub near: u8,
    /// Au moins un de ces exemples vient du cercle.
    pub circle: bool,
    /// Plante de la liste des très toxiques : l'avertissement à montrer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub danger: Option<String>,
}

/// Réduit un vecteur normalisé à [`PLANT_DIM`] octets signés, à l'échelle de sa plus grande composante (le cosinus n'en dépend
/// pas). `None` : mauvaise dimension, vecteur nul ou valeur non finie.
#[must_use]
pub fn quantize(v: &[f32]) -> Option<Vec<u8>> {
    if v.len() != PLANT_DIM || v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    if max <= f32::EPSILON {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(v.iter().map(|x| ((x / max * 127.0).round().clamp(-127.0, 127.0) as i8).to_ne_bytes()[0]).collect())
}

/// Cosinus de deux vecteurs réduits ; 0 si l'un n'a pas la bonne taille.
#[must_use]
pub fn cosine(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != PLANT_DIM || b.len() != PLANT_DIM {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0i64, 0i64, 0i64);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (i64::from(i8::from_ne_bytes([*x])), i64::from(i8::from_ne_bytes([*y])));
        (dot, na, nb) = (dot + x * y, na + x * x, nb + y * y);
    }
    if na == 0 || nb == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let c = dot as f64 / ((na as f64).sqrt() * (nb as f64).sqrt());
    #[allow(clippy::cast_possible_truncation)]
    let c = c as f32;
    c
}

/// Vote des [`K`] exemples les plus proches de `query` (au-dessus de [`FLOOR`]) : un exemple pèse d'autant plus qu'il ressemble.
/// Rend au plus trois espèces, la plus soutenue d'abord. Vide : rien de ce qui a été vu ne ressemble assez.
#[must_use]
pub fn vote(query: &[u8], examples: &[Example]) -> Vec<Guess> {
    let mut near: Vec<(f32, &Example)> = examples.iter().map(|e| (cosine(query, &e.vec), e)).filter(|(s, _)| *s >= FLOOR).collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0));
    near.truncate(K);
    let mut tally: Vec<(String, String, f32, u32, f32, bool)> = Vec::new();
    let mut total = 0f32;
    for (s, e) in near {
        let w = (s - FLOOR + 0.01).powi(2);
        total += w;
        let key = e.scientific.to_lowercase();
        match tally.iter_mut().find(|t| t.0.to_lowercase() == key) {
            Some(t) => {
                t.2 += w;
                t.3 += 1;
                t.4 = t.4.max(s);
                t.5 |= !e.mine;
                if t.1.is_empty() {
                    t.1.clone_from(&e.common);
                }
            }
            None => tally.push((e.scientific.clone(), e.common.clone(), w, 1, s, !e.mine)),
        }
    }
    tally.sort_by(|a, b| b.2.total_cmp(&a.2));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pct = |x: f32| (x * 100.0).round().clamp(0.0, 100.0) as u8;
    tally.into_iter().take(3).map(|(scientific, common, w, votes, best, circle)| Guess { danger: plantnet::danger_of(&scientific).map(str::to_owned), scientific, common, score: pct(w / total), votes, near: pct(best), circle }).collect()
}

/// Identifiant opaque d'un exemple partagé : ne révèle pas l'empreinte de la photo.
#[must_use]
pub fn d_of(owner: &str, sha: &str) -> String {
    hex::encode(&sha2::Sha256::digest(format!("uplantnet:{owner}:{sha}"))[..16])
}

/// Événement (non signé) d'un exemple partagé, ou de son retrait (`example` = `None`).
#[must_use]
pub fn event(d: &str, example: Option<(&str, &str, &str, &[u8])>) -> Value {
    let mut tags = vec![json!(["d", d])];
    let content = match example {
        Some((sci, common, model, vec)) => {
            tags.push(json!(["name", sci]));
            if !common.is_empty() {
                tags.push(json!(["common", common]));
            }
            tags.push(json!(["model", model]));
            hex::encode(vec)
        }
        None => String::new(),
    };
    json!({ "kind": kind::PLANT_EXAMPLE, "tags": tags, "content": content })
}

/// Signe et publie un événement pour le membre.
pub type PublishFn = Arc<dyn Fn(String, Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Moteur d'uPl@ntNet d'une station.
pub struct Learner<B: BlobStore> {
    /// WebDAV et base.
    pub dav: Arc<DavState<B>>,
    /// Modèle de vision local (`None` : uPl@ntNet n'est pas possible ici).
    pub seer: Option<Arc<LocalIndexer>>,
    /// Publication au nom du membre (partage avec le cercle).
    pub publish: Option<PublishFn>,
    /// Bus d'activité : ce qui échoue en tâche de fond est dit au membre.
    pub activity: astro_core::ActivityBus,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

impl<B: BlobStore> Learner<B> {
    fn say(&self, owner: &str, msg: String) {
        self.activity.publish_to(astro_core::activity::Audience::Owner(owner.to_owned()), "alert", "uplantnet", msg, None);
    }

    fn seer(&self) -> Result<&Arc<LocalIndexer>, String> {
        self.seer.as_ref().filter(|s| s.tasks().contains(&Task::Vision)).ok_or_else(|| "uPl@ntNet n'est pas disponible : la station n'a pas de modèle de vision (Capitaine : astroportd models add)".to_owned())
    }

    /// Vecteur réduit de la zone `crop` de la photo `path`, et le modèle qui l'a calculé (`id:début de son empreinte`).
    async fn look(&self, owner: &str, path: &str, crop: Option<plantnet::Crop>) -> Result<(String, String, Vec<u8>), String> {
        let seer = self.seer()?.clone();
        let (sha, _, size) = plantnet::photo(&self.dav.db, owner, path).await?;
        if u64::try_from(size).unwrap_or(u64::MAX) > plantnet::MAX_PHOTO {
            return Err("photo trop lourde".into());
        }
        let bytes = astro_dav::carddav::read_file(&self.dav, owner, path).await.ok_or("photo illisible")?;
        let jpeg = tokio::task::spawn_blocking(move || plantnet::prepare(&bytes, crop)).await.map_err(|e| e.to_string())??;
        let out = seer.index(Task::Vision, Input { mime: "image/jpeg".into(), bytes: bytes::Bytes::from(jpeg) }).await.map_err(|e| format!("vision : {e}"))?;
        let vec = out.vector.as_deref().and_then(quantize).ok_or("vision : vecteur inattendu")?;
        let model = format!("{}:{}", out.model.id, out.model.sha256.get(..12).unwrap_or(&out.model.sha256));
        Ok((sha, model, vec))
    }

    /// Tous les exemples qui peuvent voter pour `owner` avec le modèle `model`, sauf celui de la photo `except`.
    async fn examples(db: &Db, owner: &str, model: &str, except: &str) -> Result<Vec<Example>, String> {
        let (o, m, x) = (owner.to_owned(), model.to_owned(), except.to_owned());
        db.readers()
            .read(move |c| {
                let mut out = Vec::new();
                let mut st = c.prepare("SELECT scientific, common, vec FROM plant_seen WHERE owner_hex = ?1 AND model = ?2 AND sha != ?3")?;
                for r in st.query_map([&o, &m, &x], |r| Ok(Example { scientific: r.get(0)?, common: r.get(1)?, vec: r.get(2)?, mine: true }))? {
                    out.push(r?);
                }
                let mut st = c.prepare(&format!("SELECT scientific, common, vec FROM plant_circle WHERE model = ?1 AND scientific != '' AND author_hex != ?2 ORDER BY at DESC LIMIT {MAX_CIRCLE}"))?;
                for r in st.query_map([&m, &o], |r| Ok(Example { scientific: r.get(0)?, common: r.get(1)?, vec: r.get(2)?, mine: false }))? {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .map_err(|e| e.to_string())
    }

    /// Le membre partage-t-il ses exemples avec son cercle ?
    pub async fn sharing(db: &Db, owner: &str) -> bool {
        let o = owner.to_owned();
        db.readers().read(move |c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM kv WHERE scope = ?1 AND key = ?2 AND value = '1')", [SHARE_SCOPE, &o], |r| r.get::<_, bool>(0))?)).await.unwrap_or(false)
    }

    /// Ce que le membre a appris, ce que son cercle lui apporte, et combien de fois uPl@ntNet a vu juste.
    pub async fn status(&self, owner: &str) -> Result<Value, String> {
        let o = owner.to_owned();
        let (mine, circle, species, hits, total): (i64, i64, i64, i64, i64) = self
            .dav
            .db
            .readers()
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT (SELECT COUNT(*) FROM plant_seen WHERE owner_hex = ?1), \
                            (SELECT COUNT(*) FROM plant_circle WHERE scientific != '' AND author_hex != ?1), \
                            (SELECT COUNT(DISTINCT lower(scientific)) FROM (SELECT scientific FROM plant_seen WHERE owner_hex = ?1 UNION ALL SELECT scientific FROM plant_circle WHERE scientific != '' AND author_hex != ?1)), \
                            (SELECT COUNT(*) FROM plant_trials WHERE owner_hex = ?1 AND guess != '' AND lower(guess) = lower(chosen)), \
                            (SELECT COUNT(*) FROM plant_trials WHERE owner_hex = ?1)",
                    [&o],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?)
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({ "available": self.seer().is_ok(), "share": Self::sharing(&self.dav.db, owner).await, "mine": mine, "circle": circle, "species": species, "hits": hits, "trials": total }))
    }

    /// Reconnaissance par ce qui a déjà été vu, ici et dans le cercle : aucun appel extérieur. Lance aussi, en tâche de fond,
    /// l'apprentissage des anciennes fiches que la station ne connaît pas encore.
    pub async fn recognize(self: &Arc<Self>, owner: &str, path: &str, crop: Option<plantnet::Crop>) -> Result<Value, String> {
        let crop = crop.map(plantnet::Crop::checked).transpose()?;
        let (sha, model, vec) = self.look(owner, path, crop).await?;
        let examples = Self::examples(&self.dav.db, owner, &model, &sha).await?;
        let guesses = tokio::task::spawn_blocking(move || vote(&vec, &examples)).await.map_err(|e| e.to_string())?;
        let me = self.clone();
        let o = owner.to_owned();
        tokio::spawn(async move { me.catch_up(&o).await });
        Ok(json!({ "guesses": guesses, "status": self.status(owner).await? }))
    }

    /// Apprend de la fiche de la photo `path` après que le membre l'a enregistrée : espèce confirmée → exemple gardé (et
    /// partagé s'il l'a choisi) ; plus d'espèce → exemple oublié (et retiré du cercle). La première confirmation note aussi
    /// ce qu'uPl@ntNet aurait dit.
    pub async fn learn(&self, owner: &str, path: &str) -> Result<(), String> {
        if self.seer().is_err() {
            return Ok(()); // pas de modèle ici : rien à apprendre, rien d'anormal
        }
        let (sha, _, _) = plantnet::photo(&self.dav.db, owner, path).await?;
        let fiche = plant_fiche::find(&self.dav.db, owner, &sha, path).await?.unwrap_or_default();
        self.learn_fiche(owner, path, &sha, &fiche, true).await
    }

    async fn learn_fiche(&self, owner: &str, path: &str, sha: &str, fiche: &Fiche, trial: bool) -> Result<(), String> {
        let d = d_of(owner, sha);
        let Some(sp) = fiche.species.as_ref().filter(|s| !s.scientific.trim().is_empty()) else {
            let (o, s) = (owner.to_owned(), sha.to_owned());
            let gone = self.dav.db.writer().execute("DELETE FROM plant_seen WHERE owner_hex = ?1 AND sha = ?2", vec![Sql::Text(o), Sql::Text(s)]).await.map_err(|e| e.to_string())?.changes;
            if gone > 0 && Self::sharing(&self.dav.db, owner).await {
                self.publish(owner, event(&d, None)).await?;
            }
            return Ok(());
        };
        let common = sp.common.first().cloned().unwrap_or_default();
        let (o, s, sci) = (owner.to_owned(), sha.to_owned(), sp.scientific.clone());
        let known: bool = self
            .dav
            .db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM plant_seen WHERE owner_hex = ?1 AND sha = ?2 AND scientific = ?3)", [&o, &s, &sci], |r| r.get(0))?))
            .await
            .map_err(|e| e.to_string())?;
        if known {
            return Ok(()); // déjà appris tel quel (le membre n'a changé que ses notes)
        }
        let (sha2, model, vec) = self.look(owner, path, fiche.crop).await?;
        if trial {
            let before = Self::examples(&self.dav.db, owner, &model, &sha2).await?;
            let v = vec.clone();
            let guess = tokio::task::spawn_blocking(move || vote(&v, &before)).await.map_err(|e| e.to_string())?.into_iter().next().map(|g| g.scientific).unwrap_or_default();
            self.dav
                .db
                .writer()
                .execute("INSERT OR IGNORE INTO plant_trials(owner_hex, sha, guess, chosen, at) VALUES (?1, ?2, ?3, ?4, ?5)", vec![Sql::Text(owner.to_owned()), Sql::Text(sha2.clone()), Sql::Text(guess), Sql::Text(sp.scientific.clone()), Sql::Integer(now())])
                .await
                .map_err(|e| e.to_string())?;
        }
        self.dav
            .db
            .writer()
            .execute(
                "INSERT OR REPLACE INTO plant_seen(owner_hex, sha, scientific, common, model, vec, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                vec![Sql::Text(owner.to_owned()), Sql::Text(sha2), Sql::Text(sp.scientific.clone()), Sql::Text(common.clone()), Sql::Text(model.clone()), Sql::Blob(vec.clone()), Sql::Integer(now())],
            )
            .await
            .map_err(|e| e.to_string())?;
        if Self::sharing(&self.dav.db, owner).await {
            self.publish(owner, event(&d, Some((&sp.scientific, &common, &model, &vec)))).await?;
        }
        Ok(())
    }

    async fn publish(&self, owner: &str, ev: Value) -> Result<(), String> {
        let publish = self.publish.as_ref().ok_or("partage avec le cercle indisponible sur cette station")?;
        publish(owner.to_owned(), ev).await
    }

    /// Apprend des fiches confirmées que la station ne connaît pas encore (fiches d'avant uPl@ntNet, base rejouée, autre
    /// modèle), quelques-unes à la fois. Une erreur est dite au membre, sans arrêter les autres fiches.
    pub async fn catch_up(&self, owner: &str) {
        if self.seer().is_err() {
            return;
        }
        if let Err(e) = plant_fiche::sync(&self.dav, owner).await {
            self.say(owner, format!("uPl@ntNet : fiches illisibles ({e})"));
            return;
        }
        let o = owner.to_owned();
        let todo: Vec<(String, String)> = match self
            .dav
            .db
            .readers()
            .read(move |c| {
                let mut st = c.prepare(&format!(
                    "SELECT f.photo, f.fiche FROM plant_fiches f WHERE f.owner_hex = ?1 AND json_extract(f.fiche, '$.species.scientific') != '' \
                     AND NOT EXISTS (SELECT 1 FROM plant_seen s WHERE s.owner_hex = f.owner_hex AND s.sha = f.sha) \
                     AND EXISTS (SELECT 1 FROM ucloud_entries e WHERE e.owner_hex = f.owner_hex AND e.path = f.photo AND e.type = 'file') LIMIT {CATCH_UP}"
                ))?;
                let rows = st.query_map([&o], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
        {
            Ok(t) => t,
            Err(e) => {
                self.say(owner, format!("uPl@ntNet : {e}"));
                return;
            }
        };
        for (photo, raw) in todo {
            let Ok(fiche) = serde_json::from_str::<Fiche>(&raw) else { continue };
            if let Err(e) = self.learn_fiche(owner, &photo, &fiche.sha, &fiche, false).await {
                self.say(owner, format!("uPl@ntNet n'a pas pu apprendre de {photo} ({e})"));
            }
        }
    }

    /// Le membre choisit d'apprendre avec son cercle, ou plus : ses exemples sont publiés, ou retirés, tous.
    pub async fn set_sharing(&self, owner: &str, share: bool) -> Result<Value, String> {
        let o = owner.to_owned();
        let w = self.dav.db.writer();
        if share {
            self.publish.as_ref().ok_or("partage avec le cercle indisponible sur cette station")?;
            w.execute("INSERT OR REPLACE INTO kv(scope, key, value) VALUES (?1, ?2, '1')", vec![Sql::Text(SHARE_SCOPE.into()), Sql::Text(o.clone())]).await.map_err(|e| e.to_string())?;
        } else {
            w.execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![Sql::Text(SHARE_SCOPE.into()), Sql::Text(o.clone())]).await.map_err(|e| e.to_string())?;
        }
        let rows: Vec<(String, String, String, String, Vec<u8>)> = self
            .dav
            .db
            .readers()
            .read(move |c| {
                let mut st = c.prepare(&format!("SELECT sha, scientific, common, model, vec FROM plant_seen WHERE owner_hex = ?1 ORDER BY at DESC LIMIT {MAX_SHARE}"))?;
                let rows = st.query_map([&o], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .map_err(|e| e.to_string())?;
        let mut done = 0usize;
        for (sha, sci, common, model, vec) in &rows {
            let d = d_of(owner, sha);
            let ev = if share { event(&d, Some((sci, common, model, vec))) } else { event(&d, None) };
            self.publish(owner, ev).await?;
            done += 1;
        }
        Ok(json!({ "share": share, "published": done }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(seed: u32) -> Vec<f32> {
        let mut x = seed.wrapping_mul(2_654_435_761).max(1);
        let v: Vec<f32> = (0..PLANT_DIM)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                #[allow(clippy::cast_precision_loss)]
                let f = (x % 2000) as f32 / 1000.0 - 1.0;
                f
            })
            .collect();
        let n = v.iter().map(|a| a * a).sum::<f32>().sqrt();
        v.into_iter().map(|a| a / n).collect()
    }

    fn mix(a: &[f32], b: &[f32], t: f32) -> Vec<f32> {
        let v: Vec<f32> = a.iter().zip(b).map(|(x, y)| x * (1.0 - t) + y * t).collect();
        let n = v.iter().map(|a| a * a).sum::<f32>().sqrt();
        v.into_iter().map(|a| a / n).collect()
    }

    fn ex(name: &str, v: &[f32], mine: bool) -> Example {
        Example { scientific: name.into(), common: String::new(), vec: quantize(v).unwrap(), mine }
    }

    #[test]
    fn quantized_vectors_keep_their_resemblance() {
        let (a, b) = (unit(1), unit(2));
        let exact: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
        let q = cosine(&quantize(&a).unwrap(), &quantize(&b).unwrap());
        assert!((exact - q).abs() < 0.02, "{exact} ≠ {q}");
        assert!((cosine(&quantize(&a).unwrap(), &quantize(&a).unwrap()) - 1.0).abs() < 1e-4);
        // Hostile : mauvaise taille, vecteur nul, valeur non finie.
        assert!(quantize(&a[..767]).is_none() && quantize(&vec![0.0; PLANT_DIM]).is_none());
        let mut nan = a.clone();
        nan[3] = f32::NAN;
        assert!(quantize(&nan).is_none());
        assert!(cosine(&[1u8; 10], &quantize(&a).unwrap()).abs() < f32::EPSILON);
    }

    #[test]
    fn the_nearest_examples_vote_and_what_looks_like_nothing_gets_no_answer() {
        let (ail, muguet, other) = (unit(10), unit(20), unit(30));
        let examples = vec![
            ex("Allium ursinum", &mix(&ail, &unit(11), 0.2), true),
            ex("Allium ursinum", &mix(&ail, &unit(12), 0.25), false),
            ex("allium ursinum", &mix(&ail, &unit(13), 0.3), false),
            ex("Convallaria majalis", &mix(&muguet, &unit(21), 0.2), false),
        ];
        let q = quantize(&mix(&ail, &unit(14), 0.2)).unwrap();
        let g = vote(&q, &examples);
        assert_eq!(g[0].scientific, "Allium ursinum");
        assert_eq!(g[0].votes, 3, "la casse ne sépare pas une espèce");
        assert!(g[0].circle && g[0].score > 90 && g[0].near > 60, "{g:?}");
        assert!(g.iter().all(|x| x.scientific != "Convallaria majalis"), "le muguet ne ressemble pas assez : il ne vote pas");
        assert!(vote(&quantize(&other).unwrap(), &examples).is_empty(), "rien de semblable : pas de réponse plutôt qu'une mauvaise");
        assert!(vote(&q, &[]).is_empty());
    }

    #[test]
    fn only_the_k_nearest_vote() {
        let base = unit(40);
        let mut examples: Vec<Example> = (0..20).map(|i| ex("Urtica dioica", &mix(&base, &unit(100 + i), 0.45), false)).collect();
        examples.extend((0..K as u32).map(|i| ex("Lamium album", &mix(&base, &unit(200 + i), 0.05), true)));
        let g = vote(&quantize(&base).unwrap(), &examples);
        assert_eq!((g[0].scientific.as_str(), g[0].votes, g.len()), ("Lamium album", u32::try_from(K).unwrap(), 1), "{g:?}");
    }

    #[test]
    fn the_shared_example_carries_no_photo_print_and_no_place() {
        let d = d_of("aa", "photo-sha");
        assert_eq!(d.len(), 32);
        assert_ne!(d, d_of("bb", "photo-sha"), "propre à chaque membre");
        let v = quantize(&unit(1)).unwrap();
        let ev = event(&d, Some(("Allium ursinum", "Ail des ours", "siglip2:abc", &v)));
        let s = ev.to_string();
        assert!(!s.contains("photo-sha") && !s.contains("lat") && !s.contains("umap"), "{s}");
        assert_eq!(ev["content"].as_str().unwrap().len(), PLANT_DIM * 2);
        let gone = event(&d, None);
        assert_eq!(gone["tags"], json!([["d", d]]));
    }
}
