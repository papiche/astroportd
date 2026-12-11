//! **Miroir Kubo d'ORIGIN** : « le disque d'abord, Kubo en miroir », et **seulement pour ce qui a quitté son propriétaire**.
//!
//! Chaque fichier de la station s'écrit sur son disque ([`astro_dav::AutoBlobStore`]), qui reste sa vérité : vérifiable, et
//! lisible même quand Kubo est arrêté. Ce miroir **publie** dans Kubo, pour qu'ils soient trouvables sur le **réseau IPFS des
//! stations ORIGIN** (le Kubo d'ORIGIN porte la swarm.key à zéros : ce n'est pas l'IPFS mondial), les seuls blobs **publics
//! ou partagés** ([`published_set`]) : avatars et bandeaux, `/Public`, `/Partages`, fichiers envoyés, liens, invitations,
//! partages FaceCloud. Un fichier **privé** reste sur le disque : sa copie de secours est la sauvegarde k-sur-n chez les amis
//! ([`crate::private_backup`]), qui passe par le maillage, jamais par Kubo. La table `kubo_mirror` (état local) dit ce qui est
//! publié. Un passage :
//!
//! 1. **publie** les blobs publics ou partagés pas encore publiés : par **référence** au fichier quand Kubo l'autorise
//!    (*filestore*, aucune place en plus), sinon par copie ; une référence que Kubo ne sait pas relire (droits) est retirée
//!    et remplacée par une copie ; un blob qui ne vit que dans Kubo (rangé là avant le disque) est d'abord **rapatrié** :
//!    un CID `raw` est vérifié par son empreinte, une racine `dag-pb` en la faisant recalculer par Kubo sans rien garder ;
//! 2. **retire** du réseau ce qui est redevenu privé (après s'être assuré qu'il est sur le disque) et **désépingle** ce que
//!    plus rien ne référence ;
//! 3. **parcourt** peu à peu les blobs privés ([`SWEEP_BUDGET`] par passage, curseur dans `kv`) : un ancien blob qui ne vit
//!    que dans Kubo est rapatrié sur le disque, puis désépinglé.
//!
//! Jamais en ẐEN : `serve` refuse `--kubo` avec une `swarm.key` (les CID d'une UPlanet privée ne sortent pas de son essaim).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use astro_db::Db;
use astro_dav::blob::{BlobError, BlobStore, BlobWriter, FsBlobStore, KuboBlobStore, is_cid};
use astro_dav::kubo::AddMode;
use rusqlite::OptionalExtension;
use tokio::io::AsyncWriteExt;

/// Blobs traités au plus par passage (rapatriés ou publiés) : le reste attend le passage suivant.
pub const PASS_BUDGET: usize = 500;
/// Scope `kv` (état local) des blobs introuvables au dernier essai : clé = CID, `updated_at` = date de l'échec.
pub const MISSING_SCOPE: &str = "kubo_mirror_missing";
/// Délai avant de rechercher un blob introuvable.
pub const MISSING_RETRY_SECS: i64 = 24 * 3600;
/// Blobs privés examinés au plus par passage (leur seule présence sur le disque) : voir l'étape 3 du module.
pub const SWEEP_BUDGET: usize = 2000;
/// Scope `kv` (état local) du curseur de ce parcours : clé [`SWEEP_KEY`], valeur = dernier CID examiné (vide : depuis le début).
pub const SWEEP_SCOPE: &str = "kubo_mirror_sweep";
/// Clé du curseur dans [`SWEEP_SCOPE`].
pub const SWEEP_KEY: &str = "cursor";

/// Fichier du uCloud qui a quitté son propriétaire : `/Public`, `/Partages` (reçu d'un proche), envoyé à un ami ou par lien
/// (`ucloud_sharing`), partagé par FaceCloud, ou dans une invitation encore valable. Même règle, à l'envers, que la
/// sauvegarde privée ([`crate::private_backup`]) et que « Mon espace » ([`crate::spread`]).
const SHARED_ENTRY: &str = "e.type = 'file' AND ( \
    e.path = '/Public' OR (e.path >= '/Public/' AND e.path < '/Public0') \
    OR (e.path >= '/Partages/' AND e.path < '/Partages0') \
    OR EXISTS (SELECT 1 FROM ucloud_sharing s WHERE s.owner_hex = e.owner_hex AND s.cid = e.cid) \
    OR EXISTS (SELECT 1 FROM face_shares f WHERE f.owner_hex = e.owner_hex AND f.cid = e.cid) \
    OR EXISTS (SELECT 1 FROM invites i WHERE i.owner_hex = e.owner_hex AND i.revoked_at IS NULL AND instr(i.items, e.cid) > 0))";

/// Blobs que Kubo publie : publics (`public_blobs` : avatars, bandeaux) ou partagés (voir [`SHARED_ENTRY`]), avec leur
/// miniature. Tout le reste est privé.
pub fn published_set(c: &rusqlite::Connection) -> rusqlite::Result<HashSet<String>> {
    let sql = format!(
        "SELECT cid FROM public_blobs \
         UNION SELECT e.cid FROM ucloud_entries e WHERE e.cid IS NOT NULL AND {SHARED_ENTRY} \
         UNION SELECT json_extract(e.data, '$.thumb.cid') FROM ucloud_entries e WHERE json_valid(e.data) AND json_extract(e.data, '$.thumb.cid') IS NOT NULL AND {SHARED_ENTRY}"
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    rows.collect()
}

/// `cid` est-il dans [`published_set`] ? Même règle, pour un seul CID (relu juste avant chaque publication).
pub fn published(c: &rusqlite::Connection, cid: &str) -> rusqlite::Result<bool> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM public_blobs WHERE cid = ?1) \
             OR EXISTS (SELECT 1 FROM ucloud_entries e WHERE e.cid = ?1 AND {SHARED_ENTRY}) \
             OR EXISTS (SELECT 1 FROM ucloud_entries e WHERE json_valid(e.data) AND json_extract(e.data, '$.thumb.cid') = ?1 AND {SHARED_ENTRY})"
    );
    c.query_row(&sql, [cid], |r| r.get(0))
}

/// Ce qu'un passage a fait.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Pass {
    /// Kubo ne répondait pas : rien n'a été tenté.
    pub kubo_down: bool,
    /// Publiés par référence au fichier du disque.
    pub by_reference: usize,
    /// Publiés par copie.
    pub copied: usize,
    /// Rapatriés de Kubo sur le disque.
    pub brought_back: usize,
    /// Référencés par la base, absents du disque comme de Kubo.
    pub missing: usize,
    /// Désépinglés : plus rien ne les référence.
    pub unpinned: usize,
    /// Retirés du réseau : redevenus privés (ou anciens blobs privés rangés dans Kubo), ils restent sur le disque.
    pub withdrawn: usize,
    /// Restent à traiter (budget du passage atteint).
    pub waiting: usize,
    /// Échecs, une phrase chacun.
    pub failures: Vec<String>,
}

impl Pass {
    /// Le passage a-t-il changé quelque chose ?
    pub fn did_something(&self) -> bool {
        self.by_reference + self.copied + self.brought_back + self.unpinned + self.withdrawn > 0
    }

    /// Résumé lisible par le Capitaine.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.by_reference + self.copied > 0 {
            parts.push(format!("{} fichier(s) publié(s) sur le réseau IPFS d'ORIGIN ({} par référence, {} par copie)", self.by_reference + self.copied, self.by_reference, self.copied));
        }
        if self.brought_back > 0 {
            parts.push(format!("{} rapatrié(s) de Kubo sur le disque", self.brought_back));
        }
        if self.unpinned > 0 {
            parts.push(format!("{} désépinglé(s)", self.unpinned));
        }
        if self.withdrawn > 0 {
            parts.push(format!("{} privé(s) retiré(s) du réseau (gardé(s) sur le disque)", self.withdrawn));
        }
        if self.missing > 0 {
            parts.push(format!("{} introuvable(s) ni sur le disque ni dans Kubo", self.missing));
        }
        if self.waiting > 0 {
            parts.push(format!("{} en attente du passage suivant", self.waiting));
        }
        format!("miroir IPFS : {}", parts.join(", "))
    }
}

/// Le miroir : la base de la station (ce qu'elle référence), son disque, son Kubo.
pub struct Mirror {
    db: Arc<Db>,
    fs: FsBlobStore,
    kubo: KuboBlobStore,
    /// Les références au disque sont-elles relues par Kubo ? Mis à `false` au premier refus (droits) : copies ensuite.
    by_reference: AtomicBool,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

impl Mirror {
    /// Miroir de `fs` dans `kubo`, pour ce que `db` référence.
    pub fn new(db: Arc<Db>, fs: FsBlobStore, kubo: KuboBlobStore) -> Self {
        Self { db, fs, kubo, by_reference: AtomicBool::new(true) }
    }

    /// Un passage (voir le module), `budget` blobs au plus à publier ou rapatrier.
    pub async fn pass(&self, budget: usize) -> Result<Pass, String> {
        let mut p = Pass::default();
        if !self.kubo.ping().await {
            p.kubo_down = true;
            return Ok(p);
        }
        let since = now() - MISSING_RETRY_SECS;
        type Seen = (HashSet<String>, HashSet<String>, HashMap<String, String>, HashSet<String>, String);
        let (referenced, published, mirrored, set_aside, cursor): Seen = self
            .db
            .readers()
            .read(move |c| {
                // Les caches du catalogue des amis ne sont pas à nous : leurs films restent chez eux.
                let all: HashSet<String> = astro_dav::pool::referenced_set_except(c, astro_dav::pool::FOREIGN_CACHES).map_err(astro_db::DbError::Corrupt)?.into_iter().filter(|c| is_cid(c)).collect();
                let published = published_set(c)?.into_iter().filter(|c| all.contains(c)).collect();
                let mut stmt = c.prepare("SELECT blob, root FROM kubo_mirror")?;
                let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<HashMap<_, _>, _>>()?;
                let mut stmt = c.prepare("SELECT key FROM kv WHERE scope = ?1 AND updated_at > ?2")?;
                let aside = stmt.query_map(rusqlite::params![MISSING_SCOPE, since], |r| r.get::<_, String>(0))?.collect::<Result<HashSet<_>, _>>()?;
                let cursor = c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", [SWEEP_SCOPE, SWEEP_KEY], |r| r.get::<_, String>(0)).optional()?.unwrap_or_default();
                Ok((all, published, rows, aside, cursor))
            })
            .await
            .map_err(|e| format!("lecture de la base : {e}"))?;
        let nocopy = self.by_reference.load(Ordering::Relaxed) && self.kubo.filestore_enabled().await;
        // 1. Publier. Un blob introuvable au passage précédent (ni disque ni Kubo) est écarté 24 h : il ne bloque plus la file.
        let mut todo: Vec<&String> = published.iter().filter(|c| !mirrored.contains_key(*c) && !set_aside.contains(*c)).collect();
        todo.sort();
        p.waiting = todo.len().saturating_sub(budget);
        let mut spent = todo.len().min(budget);
        for cid in todo.into_iter().take(budget) {
            if let Err(why) = self.one(cid, nocopy, &mut p).await {
                p.failures.push(format!("{cid} : {why}"));
            }
        }
        // 2. Retirer ce qui n'est plus publié : redevenu privé (gardé sur le disque), ou plus référencé du tout.
        for (blob, root) in mirrored.iter().filter(|(b, _)| !published.contains(*b)) {
            let private = referenced.contains(blob);
            if private {
                match self.on_disk_or_back(blob, &mut p).await {
                    Ok(true) => {}
                    Ok(false) => {
                        p.failures.push(format!("{blob} : redevenu privé mais absent du disque et de Kubo : épingle gardée"));
                        continue;
                    }
                    Err(why) => {
                        p.failures.push(format!("{blob} : redevenu privé, rapatriement impossible ({why}) : épingle gardée"));
                        continue;
                    }
                }
            }
            // Désépinglé ET blocs effacés : un blob redevenu privé ne doit plus être servi par Kubo à quiconque le demande.
            match self.kubo.withdraw(root).await.map(|_| ()) {
                Ok(()) | Err(BlobError::NotFound) => {
                    // L'épingle est retirée ; la ligne de miroir doit partir aussi. Si la base refuse (étranger à la
                    // commande, disque plein), on le dit : le prochain balayage réessaiera, mais l'échec n'est pas muet.
                    if let Err(e) = self.db.writer().execute("DELETE FROM kubo_mirror WHERE blob = ?1", vec![blob.clone().into()]).await {
                        p.failures.push(format!("{blob} : épingle retirée mais ligne kubo_mirror non supprimée : {e}"));
                        continue;
                    }
                    if private {
                        p.withdrawn += 1;
                    } else {
                        p.unpinned += 1;
                    }
                }
                Err(e) => p.failures.push(format!("{root} : désépinglage impossible : {e}")),
            }
        }
        // 3. Parcourir les blobs privés : un ancien blob rangé dans Kubo seul revient sur le disque et quitte le réseau.
        let mut private: Vec<&String> = referenced.iter().filter(|c| !published.contains(*c) && !mirrored.contains_key(*c) && !set_aside.contains(*c) && c.as_str() > cursor.as_str()).collect();
        private.sort();
        let mut last: Option<&String> = None;
        let mut stopped = false;
        for cid in private.iter().take(SWEEP_BUDGET) {
            let path = self.fs.blob_path(cid).map_err(|e| e.to_string())?;
            if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
                if spent >= budget {
                    stopped = true;
                    break;
                }
                spent += 1;
                match self.bring_back(cid).await {
                    Ok(true) => {
                        p.brought_back += 1;
                        if self.kubo.is_pinned(cid).await {
                            match self.kubo.withdraw(cid).await.map(|_| ()) {
                                Ok(()) | Err(BlobError::NotFound) => p.withdrawn += 1,
                                Err(e) => p.failures.push(format!("{cid} : désépinglage impossible : {e}")),
                            }
                        }
                    }
                    Ok(false) => {
                        p.missing += 1;
                        self.set_aside(cid).await?;
                    }
                    Err(why) => p.failures.push(format!("{cid} : {why}")),
                }
            }
            last = Some(cid);
        }
        // Le curseur avance ; le parcours fini, il repart du début au passage suivant.
        let done = !stopped && private.len() <= SWEEP_BUDGET;
        let next = if done { String::new() } else { last.cloned().unwrap_or(cursor) };
        self.db
            .writer()
            .execute(
                "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                vec![SWEEP_SCOPE.to_owned().into(), SWEEP_KEY.to_owned().into(), next.into(), now().into()],
            )
            .await
            .map_err(|e| format!("écriture de la base : {e}"))?;
        if stopped {
            p.waiting += 1;
        }
        Ok(p)
    }

    /// `cid` est-il sur le disque, au besoin rapatrié de Kubo ? `false` : ni l'un ni l'autre.
    async fn on_disk_or_back(&self, cid: &str, p: &mut Pass) -> Result<bool, String> {
        let path = self.fs.blob_path(cid).map_err(|e| e.to_string())?;
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            return Ok(true);
        }
        let back = self.bring_back(cid).await?;
        if back {
            p.brought_back += 1;
        }
        Ok(back)
    }

    /// Rapatrie `cid` si besoin, puis le publie.
    async fn one(&self, cid: &str, nocopy: bool, p: &mut Pass) -> Result<(), String> {
        let path = self.fs.blob_path(cid).map_err(|e| e.to_string())?;
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            if !self.bring_back(cid).await? {
                p.missing += 1;
                return self.set_aside(cid).await;
            }
            p.brought_back += 1;
            // Rangé dans Kubo par copie avant ce choix, et toujours épinglé : déjà publié.
            if self.kubo.is_pinned(cid).await {
                return self.record(cid, cid, false).await;
            }
        }
        // Le fichier a pu redevenir privé depuis la lecture de l'ensemble publié (course) : on relit juste avant de publier.
        if !self.still_published(cid).await? {
            return Ok(());
        }
        if nocopy && self.by_reference.load(Ordering::Relaxed) {
            match self.kubo.add_file(&path, AddMode::NoCopy).await {
                Ok(root) if self.kubo.readable(&root).await => {
                    p.by_reference += 1;
                    return self.record(cid, &root, true).await;
                }
                Ok(root) => {
                    // Kubo a pris la référence mais ne peut pas relire le fichier (il tourne sous un autre utilisateur ?) :
                    // la référence est retirée, et la suite se fait par copie.
                    let remove = self.kubo.withdraw(&root).await;
                    self.by_reference.store(false, Ordering::Relaxed);
                    let mut why = String::from(
                        "Kubo ne peut pas relire les fichiers du disque : publication par copie (vérifiez que le service ipfs tourne sous le même utilisateur qu'astroportd)",
                    );
                    if let Err(e) = remove {
                        // La référence reste épinglée : on le dit, elle sera revue au prochain balayage.
                        why.push_str(&format!(" ; la référence {root} n'a pu être retirée ({e})"));
                    }
                    p.failures.push(format!("{why} ({})", path.display()));
                }
                Err(e) => p.failures.push(format!("{cid} : référence refusée par Kubo ({e}) : copie")),
            }
        }
        if !self.still_published(cid).await? {
            return Ok(());
        }
        let root = self.kubo.add_file(&path, AddMode::Copy).await.map_err(|e| format!("publication impossible : {e}"))?;
        p.copied += 1;
        self.record(cid, &root, false).await
    }

    /// `cid` est-il toujours public ou partagé, à l'instant (voir [`published`]) ?
    async fn still_published(&self, cid: &str) -> Result<bool, String> {
        let c = cid.to_owned();
        self.db.readers().read(move |db| Ok(published(db, &c)?)).await.map_err(|e| format!("lecture de la base : {e}"))
    }

    /// Copie sur le disque un blob qui ne vit que dans Kubo, après vérification. `false` : Kubo ne l'a pas.
    async fn bring_back(&self, cid: &str) -> Result<bool, String> {
        let mut reader = match self.kubo.open(cid).await {
            Ok((r, _)) => r,
            Err(BlobError::NotFound) => return Ok(false),
            Err(e) => return Err(format!("lecture dans Kubo : {e}")),
        };
        let mut w = self.fs.begin_named(cid).await.map_err(|e| e.to_string())?;
        tokio::io::copy(&mut reader, &mut w).await.map_err(|e| format!("rapatriement interrompu : {e}"))?;
        w.flush().await.map_err(|e| e.to_string())?;
        // Une racine `dag-pb` ne se recalcule pas ici : Kubo la recalcule sur ce qui vient d'être reçu, sans rien garder.
        if cid.starts_with("bafybei") {
            let again = self.kubo.add_file(w.tmp_path(), AddMode::OnlyHash).await.map_err(|e| format!("vérification impossible : {e}"))?;
            if again != cid {
                return Err(format!("le contenu relu de Kubo donne {again} : rapatriement refusé (découpage différent, ou contenu altéré)"));
            }
        }
        w.commit().await.map_err(|e| e.to_string())?;
        Ok(true)
    }

    async fn record(&self, blob: &str, root: &str, nocopy: bool) -> Result<(), String> {
        self.db
            .writer()
            .batch(vec![
                astro_db::Statement::new(
                    "INSERT INTO kubo_mirror(blob, root, nocopy, at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(blob) DO UPDATE SET root = excluded.root, nocopy = excluded.nocopy, at = excluded.at",
                    vec![blob.to_owned().into(), root.to_owned().into(), i64::from(nocopy).into(), now().into()],
                ),
                astro_db::Statement::new("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![MISSING_SCOPE.to_owned().into(), blob.to_owned().into()]),
            ])
            .await
            .map(|_| ())
            .map_err(|e| format!("écriture de la base : {e}"))
    }

    /// Note qu'un blob référencé n'est ni sur le disque ni dans Kubo (état local, `kv`) : écarté [`MISSING_RETRY_SECS`].
    async fn set_aside(&self, cid: &str) -> Result<(), String> {
        self.db
            .writer()
            .execute(
                "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, 'introuvable', ?3) ON CONFLICT(scope, key) DO UPDATE SET updated_at = excluded.updated_at",
                vec![MISSING_SCOPE.to_owned().into(), cid.to_owned().into(), now().into()],
            )
            .await
            .map(|_| ())
            .map_err(|e| format!("écriture de la base : {e}"))
    }

    /// Passages en boucle : le premier après `first`, puis toutes les `every`, jusqu'à l'arrêt. Ce qui change est dit au
    /// Capitaine sur le bus d'activité ; un échec aussi (jamais avalé). Kubo arrêté : la publication attend, sans bruit
    /// (dit une fois, puis à son retour).
    pub async fn run_forever(self: Arc<Self>, first: Duration, every: Duration, bus: astro_core::ActivityBus, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut wait = first;
        let mut was_down = false;
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        return;
                    }
                    continue;
                }
            }
            wait = every;
            match self.pass(PASS_BUDGET).await {
                Ok(p) if p.kubo_down => {
                    if !was_down {
                        bus.publish_to(astro_core::Audience::Captain, "alert", "kubo", "miroir IPFS en pause : Kubo ne répond pas (les fichiers restent lisibles sur le disque ; la publication reprendra à son retour)", None);
                    }
                    was_down = true;
                }
                Ok(p) => {
                    if was_down {
                        bus.publish_to(astro_core::Audience::Captain, "info", "kubo", "miroir IPFS : Kubo est de retour, la publication reprend", None);
                    }
                    was_down = false;
                    if p.did_something() || p.missing > 0 {
                        bus.publish_to(astro_core::Audience::Captain, "info", "kubo", p.summary(), None);
                    }
                    if let Some(first) = p.failures.first() {
                        bus.publish_to(astro_core::Audience::Captain, "alert", "kubo", format!("miroir IPFS : {} échec(s), par exemple {first}", p.failures.len()), None);
                    }
                    // Du travail en attente, et ce passage a avancé : le suivant vient vite. Sans progrès, le rythme normal.
                    if p.waiting > 0 && p.did_something() {
                        wait = Duration::from_secs(5);
                    }
                }
                Err(e) => {
                    bus.publish_to(astro_core::Audience::Captain, "alert", "kubo", format!("miroir IPFS interrompu : {e}"), None);
                }
            }
        }
    }
}
