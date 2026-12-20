//! **Équipage** : le Capitaine et les MULTIPASS de sa station deviennent **amis réciproques**, et chacun a la fiche de l'autre
//! dans son carnet.
//!
//! À sa naissance, un MULTIPASS suit le Capitaine (kind 3, règle « les passagers suivent le Capitaine ») ; sans retour, chacun
//! reste « Contact » pour l'autre : ni publications privées, ni dossier « Ensemble », ni fiche au carnet. Ce module referme le
//! lien, pour chaque membre hébergé qui **suit encore** le Capitaine :
//! - le Capitaine le suit en retour (une seule liste de contacts signée pour tout un lot) : amis réciproques, donc « Ami »
//!   par défaut dans les cercles ([`crate::proximity::default_level`]) et cercle N¹ ;
//! - le carnet du membre reçoit la fiche du Capitaine, remplie de ce que sa « Ma fiche » publie, dans le groupe [`GROUP_CAPTAIN`] ;
//! - le carnet du Capitaine reçoit la fiche du membre, dans le groupe [`GROUP_MEMBERS`].
//!
//! **Une seule fois par couple** (état local `kv(scope = 'crew', key = '<capitaine>:<membre>')`) : qui défait ensuite le lien
//! (ne plus suivre, effacer la fiche) n'est jamais repris. Les invités (pseudo seul, `kv guest`) attendent d'être devenus membres.
//! Déclenché à chaque inscription et au démarrage (ce qui rattrape les membres inscrits avant ce module).

use std::sync::Arc;

use astro_core::{ActivityBus, Audience};
use astro_dav::BlobStore;
use astro_db::Db;
use rusqlite::OptionalExtension;
use tokio::sync::{Notify, watch};

use crate::address_book::AddressBook;
use crate::invites::Invites;

/// Groupe de la fiche du Capitaine dans le carnet d'un membre.
pub const GROUP_CAPTAIN: &str = "Ma station";
/// Groupe des fiches des membres dans le carnet du Capitaine.
pub const GROUP_MEMBERS: &str = "Membres de ma station";
const SCOPE: &str = "crew";
/// Membres traités au plus par passage (le suivant reprend la suite).
const BATCH: i64 = 200;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Membre à relier : clé et email.
type Member = (String, Option<String>);

/// L'équipage de la station.
pub struct Crew<B: BlobStore> {
    db: Arc<Db>,
    invites: Arc<Invites<B>>,
    book: Option<Arc<AddressBook<B>>>,
    activity: Option<ActivityBus>,
}

/// Bilan d'un passage.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Membres reliés au Capitaine.
    pub linked: usize,
    /// Membres dont une fiche n'a pas pu être écrite (repris au passage suivant).
    pub failed: usize,
}

impl<B: BlobStore> Crew<B> {
    /// `book` : carnets d'adresses (absent sur une UPlanet Ẑen, qui n'héberge pas de fichiers : l'amitié seule y est nouée).
    pub fn new(db: Arc<Db>, invites: Arc<Invites<B>>, book: Option<Arc<AddressBook<B>>>, activity: Option<ActivityBus>) -> Self {
        Self { db, invites, book, activity }
    }

    /// Capitaine hébergé ici, s'il y en a un.
    async fn captain(&self) -> Result<Option<(String, Option<String>)>, String> {
        self.db
            .readers()
            .read(|c| Ok(c.query_row("SELECT hex, email FROM identities WHERE role = 'captain' AND hosted = 1 LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
            .await
            .map_err(|e| e.to_string())
    }

    /// Membres hébergés qui suivent `captain`, pas encore reliés, invités exclus.
    async fn pending(&self, captain: &str) -> Result<Vec<Member>, String> {
        let cap = captain.to_owned();
        self.db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare(
                    "SELECT i.hex, i.email FROM identities i \
                     JOIN social_graph g ON g.owner_hex = i.hex AND g.pubkey = ?1 AND g.level = 1 \
                     WHERE i.hosted = 1 AND i.role = 'multipass' AND i.hex <> ?1 \
                       AND NOT EXISTS (SELECT 1 FROM kv WHERE scope = 'guest' AND key = i.hex) \
                       AND NOT EXISTS (SELECT 1 FROM kv WHERE scope = ?2 AND key = ?1 || ':' || i.hex) \
                     ORDER BY i.hex LIMIT ?3",
                )?;
                Ok(stmt.query_map(rusqlite::params![cap, SCOPE, BATCH], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?)
            })
            .await
            .map_err(|e| e.to_string())
    }

    /// Relie au Capitaine les membres qui l'attendent. Les erreurs sont dites au Capitaine, jamais tues.
    pub async fn sweep(&self) -> Result<Report, String> {
        let Some((captain, captain_email)) = self.captain().await? else {
            return Ok(Report::default());
        };
        // Sans la clé du Capitaine ici, rien à faire (elle peut revenir : on réessaiera au prochain passage).
        if self.invites.keys().secret(&captain).is_none() {
            return Ok(Report::default());
        }
        let mut report = Report::default();
        loop {
            let members = self.pending(&captain).await?;
            if members.is_empty() {
                break;
            }
            let keys: Vec<String> = members.iter().map(|(h, _)| h.clone()).collect();
            self.invites.follow_many(&captain, &keys).await.map_err(|e| format!("le Capitaine ne peut pas suivre ses membres : {e}"))?;
            let captain_name = self.invites.display_name(&captain).await;
            let mut done = Vec::new();
            for (member, email) in &members {
                match self.cards(&captain, &captain_name, captain_email.as_deref(), member, email.as_deref()).await {
                    Ok(()) => done.push(member.clone()),
                    Err(e) => {
                        report.failed += 1;
                        self.say("alert", format!("équipage : fiche de {} non écrite ({e})", email.as_deref().unwrap_or(&member[..8])));
                    }
                }
            }
            if done.is_empty() {
                break; // tout le lot a échoué : on n'insiste pas avant le prochain passage
            }
            report.linked += done.len();
            let at = now();
            let cap = captain.clone();
            self.db
                .writer()
                .transaction(move |tx| {
                    for m in &done {
                        tx.execute("INSERT OR IGNORE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, '1', ?3)", rusqlite::params![SCOPE, format!("{cap}:{m}"), at])?;
                    }
                    Ok(())
                })
                .await
                .map_err(|e| e.to_string())?;
        }
        if report.linked > 0 {
            self.say("system", format!("équipage : {} membre(s) devenu(s) ami(s) réciproque(s) du Capitaine, fiches ajoutées aux carnets", report.linked));
        }
        Ok(report)
    }

    /// Les deux fiches : le Capitaine chez le membre, le membre chez le Capitaine.
    async fn cards(&self, captain: &str, captain_name: &str, captain_email: Option<&str>, member: &str, email: Option<&str>) -> Result<(), String> {
        let Some(book) = &self.book else {
            return Ok(());
        };
        book.crew_card(member, captain, captain_name, captain_email, GROUP_CAPTAIN).await.map_err(|e| format!("{e:?}"))?;
        let name = self.invites.display_name(member).await;
        book.crew_card(captain, member, &name, email, GROUP_MEMBERS).await.map_err(|e| format!("{e:?}"))?;
        Ok(())
    }

    fn say(&self, level: &str, msg: String) {
        match &self.activity {
            Some(bus) => drop(bus.publish_to(Audience::Captain, level, "crew", msg, None)),
            None => eprintln!("{msg}"),
        }
    }

    /// Tâche de fond : un passage au démarrage, puis à chaque réveil (`wake` : une inscription vient d'avoir lieu).
    pub async fn run(self: Arc<Self>, wake: Arc<Notify>, mut stop: watch::Receiver<bool>) {
        loop {
            if let Err(e) = self.sweep().await {
                self.say("alert", format!("équipage : {e}"));
            }
            tokio::select! {
                () = wake.notified() => {}
                _ = stop.changed() => return,
            }
        }
    }
}
