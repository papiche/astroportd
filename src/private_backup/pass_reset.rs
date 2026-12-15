//! **PASS oublié** : « Scannez votre carte et appelez un ami. »
//!
//! Un membre qui a oublié son code PASS le renouvelle **sur sa propre station**, sans changer aucune clé :
//!
//! 1. il scanne sa carte de secours imprimée (part **P1**) sur la page publique `/pass` ;
//! 2. la station réunit P1 et la part **P2** qu'elle garde dans le dossier du compte, et vérifie que les deux redonnent bien la clé
//!    publique du compte ([`astro_lifecycle::multipass::card_hex`]) ; une carte qui ne correspond pas n'ouvre rien ;
//! 3. il choisit qui confirmera son identité : un **gardien** (ami qui héberge sa sauvegarde et à qui sa part P3 a été confiée
//!    **avant** la demande) ou le **Capitaine** de la station. Personne d'autre : ni un ami sans mandat, ni un ami ajouté pendant la
//!    procédure, ni un Capitaine quelconque, ni le demandeur lui-même ;
//! 4. le validateur reçoit une demande privée (« appelez-la avant de confirmer ») : sur cette station elle est rangée en base, ailleurs
//!    elle part de la clé NODE (message NIP-59 `pass-reset-request`, lié à un identifiant de demande et au compte). Il confirme ou
//!    refuse d'un geste ; sa réponse (`pass-reset-approved` / `pass-reset-denied`), signée de **sa** clé, ne porte **aucune part** :
//!    P2 est déjà sur la station, P3 reste chez lui, et le nouveau PASS ne lui est jamais montré ;
//! 5. dans les 10 minutes qui suivent la confirmation, le membre choisit son nouveau PASS. La station l'écrit à la place de l'ancien
//!    (les UPlanet dérivées, dont le `.pass` est un lien vers celui-ci, suivent, et leurs connexions tombent aussi), fait **monter** la génération du jeton (toutes les
//!    anciennes connexions tombent), lève un éventuel verrouillage du PASS, et prévient le titulaire.
//!
//! Aucune clé ne change : mêmes clés Nostr, portefeuilles Ğ1, espace IPNS, SALT/PEPPER, amis, fichiers et trousseau uCloud.
//!
//! **Le Capitaine** qui oublie son propre PASS ne peut pas se confirmer lui-même : il lui faut **deux gardiens distincts**.
//!
//! Bornes : demande valable 30 minutes, confirmation utilisable 10 minutes et une seule fois, 3 demandes par jour et par compte,
//! 3 demandes par jour reçues par un gardien pour un même compte, vérifications complètes de carte bornées par minute. Une session
//! encore ouverte peut annuler la demande (Moi › Sauvegarde). Un refus (« ce n'est pas elle ») alerte le Capitaine. La carte P1
//! n'est jamais gardée ni journalisée : seule son empreinte sert à reconnaître la même carte d'une interrogation à l'autre.

use astro_core::Audience;
use astro_dav::BlobStore;
use astro_facecloud::Outbox;
use astro_lifecycle::share::{self, SecretShare};
use astro_nostr_proto::kind;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{PrivateBackup, SHARE_HELD, SHARE_SENT, is_hex64, now, tag};
use astro_crypto::nip59::Rumor;

/// Côté station du membre : la demande en cours, `kv(pass_reset, <compte>)` ([`PassReset`] en JSON).
pub(super) const PASS_OUT: &str = "pass_reset";
/// Côté validateur : demande à confirmer, `kv(pass_reset_in, "<validateur>:<compte>")`.
pub(super) const PASS_IN: &str = "pass_reset_in";
/// Côté station du membre : dates d'ouverture des demandes d'un compte (débit sur 24 h).
const PASS_ASKS: &str = "pass_reset_asks";
/// Côté gardien distant : dates des demandes reçues pour un compte (débit sur 24 h).
const PASS_ASKED: &str = "pass_reset_asked";
/// Côté station du membre : changement **consommé mais pas terminé**, `kv(pass_reset_apply, <compte>)` = `{tmp, target}`.
/// Écrite dans la transaction qui consomme la confirmation, effacée seulement quand le code préparé est en place et les
/// connexions des UPlanet dérivées coupées : une panne entre les deux est reprise par `pass_gc`. Le PASS n'y figure jamais.
const PASS_APPLY: &str = "pass_reset_apply";
/// Préfixe du code préparé à côté de `.pass` ; un fichier orphelin (sans entrée [`PASS_APPLY`]) est supprimé par `pass_gc`.
const STAGED: &str = ".pass.nouveau-";
/// Une demande vaut 30 minutes.
pub const PASS_REQUEST_SECS: i64 = 30 * 60;
/// Une confirmation s'utilise dans les 10 minutes, une seule fois.
pub const PASS_APPROVAL_SECS: i64 = 10 * 60;
/// Demandes ouvertes au plus par compte et par jour (et reçues au plus par un gardien pour un compte).
const PASS_MAX_ASKS: usize = 3;
/// Vérifications complètes de carte (dérivation de clé) au plus par minute, toute la station : la page publique ne peut pas
/// servir à faire tourner le processeur.
const PASS_CHECKS_PER_MIN: usize = 20;
/// Origine d'une demande rangée en base (validateur hébergé sur cette même station).
const LOCAL: &str = "local";

/// Demande « PASS oublié » suivie par la station du membre.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
struct PassReset {
    /// Identifiant de la demande (32 hexadécimaux aléatoires) : une réponse ne vaut que pour lui.
    id: String,
    /// Ouverture.
    at: i64,
    /// Empreinte de la carte P1 vérifiée (jamais la carte).
    card: String,
    /// Confirmations nécessaires : 1, ou 2 gardiens distincts pour le Capitaine.
    need: usize,
    /// Validateurs sollicités.
    to: Vec<String>,
    /// Confirmations reçues : `(validateur, date)`.
    ok: Vec<(String, i64)>,
    /// Validateurs qui n'ont pas reconnu la demande.
    denied: Vec<String>,
}

/// Validateur possible d'un compte.
struct Validator {
    hex: String,
    captain: bool,
    here: bool,
    recent: bool,
}

/// Empreinte courte (16 octets de SHA-256) : carte, identifiant opaque d'un validateur.
fn digest(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0]);
    }
    hex::encode(&h.finalize()[..16])
}

/// Un PASS de 4 à 6 chiffres, qui ne soit ni une répétition (`0000`) ni une suite (`123456`, `9876`).
fn check_pass(pass: &str) -> Result<(), String> {
    let d = pass.as_bytes();
    if !(4..=6).contains(&d.len()) || !d.iter().all(u8::is_ascii_digit) {
        return Err("code PASS : 4 à 6 chiffres".into());
    }
    let steps: Vec<i16> = d.windows(2).map(|w| i16::from(w[1]) - i16::from(w[0])).collect();
    if steps.iter().all(|s| *s == steps[0]) && matches!(steps[0], -1..=1) {
        return Err("code PASS trop facile à deviner (chiffres répétés ou qui se suivent) : choisissez-en un autre".into());
    }
    Ok(())
}

/// Écrit le nouveau PASS **à la place** de l'ancien fichier (renommage par-dessus) : les liens des UPlanet dérivées, qui visent ce
/// chemin, voient aussitôt le nouveau code. Le fichier reste en 0600 ; jamais de compte sans PASS.
/// Prépare le nouveau `.pass` **avant** la transaction qui consomme la confirmation : écrit et synchronisé (`0600`) à côté du fichier
/// réel (celui d'ORIGIN quand `.pass` est un lien). Rend (temporaire, fichier réel). Après la transaction, il ne reste qu'un
/// `rename`, qui n'échoue presque jamais ; si la transaction échoue, le temporaire est supprimé et rien n'a changé.
fn stage_pass(dir: &std::path::Path, pass: &str, id: &str) -> std::io::Result<(std::path::PathBuf, std::path::PathBuf, String)> {
    use std::io::Write as _;
    let path = dir.join(".pass");
    let target = std::fs::canonicalize(&path).unwrap_or(path);
    let tmp = target.with_file_name(format!("{STAGED}{id}"));
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|mut f| {
        f.write_all(format!("{pass}\n").as_bytes())?;
        #[cfg(target_os = "linux")]
        {
            let mut generation = [0_u8; 16];
            getrandom::fill(&mut generation).map_err(|e| std::io::Error::other(e.to_string()))?;
            rustix::fs::fsetxattr(&f, GENERATION, &generation, rustix::fs::XattrFlags::CREATE)?;
        }
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let Some(fid) = file_id(&tmp).filter(|id| !cfg!(target_os = "linux") || id.contains(":gen=")) else {
        let _ = std::fs::remove_file(&tmp);
        return Err(std::io::Error::other("identité du fichier préparé illisible"));
    };
    Ok((tmp, target, fid))
}

// Sur Linux le marqueur suit le renommage. Si le volume refuse les attributs, on s'arrête
// avant la transaction, en conservant l'ancien PASS et la confirmation.
#[cfg(target_os = "linux")]
const GENERATION: &str = "user.astroport.pass_generation";

#[cfg(unix)]
fn file_id(path: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt as _;
    let m = std::fs::symlink_metadata(path).ok().filter(std::fs::Metadata::is_file)?;
    let id = format!("{}:{}:{}.{:09}:{}", m.dev(), m.ino(), m.mtime(), m.mtime_nsec(), m.size());
    #[cfg(target_os = "linux")]
    {
        let mut generation = [0_u8; 16];
        match rustix::fs::lgetxattr(path, GENERATION, &mut generation[..]) {
            Ok(16) => return Some(format!("{id}:gen={}", hex::encode(generation))),
            Err(rustix::io::Errno::NODATA) => {} // reprise d'une transaction de l'ancienne version
            _ => return None,
        }
    }
    Some(id)
}

/// Sans Unix, pas d'identité de fichier : une reprise sans le fichier préparé est alors toujours tenue pour perdue.
#[cfg(not(unix))]
fn file_id(_: &std::path::Path) -> Option<String> {
    None
}

/// Met en place le code préparé `tmp` (identité `fid`) à la place de `target`. Le fichier préparé absent n'est **pas** pris pour
/// un succès : seul un `target` qui porte l'identité `fid` prouve l'installation ; sinon le code est perdu ([`Unfinished::Lost`]).
fn place_staged(tmp: &std::path::Path, target: &std::path::Path, fid: &str) -> Result<(), Unfinished> {
    let known = !fid.is_empty();
    if std::fs::symlink_metadata(tmp).is_ok() {
        if !known || file_id(tmp).as_deref() != Some(fid) {
            return Err(Unfinished::Lost("le fichier préparé a été remplacé".into()));
        }
        return std::fs::rename(tmp, target).map_err(|e| Unfinished::Pass(e.to_string()));
    }
    if known && file_id(target).as_deref() == Some(fid) {
        return Ok(()); // déjà renommé avant l'interruption
    }
    Err(Unfinished::Lost("le fichier préparé a disparu avant d'être mis en place".into()))
}

/// Coupe les connexions des comptes des autres plans dont le `.pass` est lié à `target`. Une recherche incomplète (dossier
/// illisible, compte lié sans `HEX`, tâche interrompue) ou une base qui refuse est une **erreur** : jamais une liste vide.
async fn finish_derived(roots: Vec<(std::sync::Arc<astro_db::Db>, std::path::PathBuf)>, target: &std::path::Path) -> Result<usize, String> {
    let t = target.to_owned();
    let linked = tokio::task::spawn_blocking(move || linked_accounts(&roots, &t)).await.map_err(|e| format!("recherche interrompue : {e}"))?.map_err(|e| format!("recherche incomplète : {e}"))?;
    let mut failed = Vec::new();
    for (db, hex) in &linked {
        if let Err(e) = close_sessions(db, hex).await {
            failed.push(format!("{}… : {e}", &hex[..8]));
        }
    }
    if failed.is_empty() { Ok(linked.len()) } else { Err(format!("connexions non coupées pour {}", failed.join(", "))) }
}

/// Ce qui reste à faire après la consommation d'une confirmation.
#[derive(Debug)]
enum Unfinished {
    /// Le nouveau code n'est pas encore en place ; le fichier préparé est là, on réessaiera.
    Pass(String),
    /// Le code est en place, mais des connexions d'une UPlanet dérivée restent ouvertes (ou la recherche est incomplète).
    Derived(String),
    /// Le fichier préparé a disparu sans être installé : le nouveau code est perdu, il faut une nouvelle confirmation.
    Lost(String),
}

/// Comptes des **autres** plans du processus (UPlanet Ẑen dérivées) dont le `.pass` est un lien vers `target` : leur PASS change
/// avec celui d'ORIGIN, leurs anciennes connexions doivent tomber aussi. `roots` : (base du plan, dossier de ses comptes).
///
/// Un plan sans dossier de comptes n'a aucun compte (liste vide légitime) ; toute autre erreur rend la recherche incomplète.
///
/// # Errors
/// Dossier ou entrée illisible, lien illisible, compte lié sans `HEX` valable.
fn linked_accounts(roots: &[(std::sync::Arc<astro_db::Db>, std::path::PathBuf)], target: &std::path::Path) -> Result<Vec<(std::sync::Arc<astro_db::Db>, String)>, String> {
    let not_found = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let mut found = Vec::new();
    for (db, root) in roots {
        let entries = match std::fs::read_dir(root) {
            Ok(e) => e,
            Err(e) if not_found(&e) => continue,
            Err(e) => return Err(format!("{} : {e}", root.display())),
        };
        for entry in entries {
            let dir = entry.map_err(|e| format!("{} : {e}", root.display()))?.path();
            let pass = dir.join(".pass");
            let linked = match std::fs::canonicalize(&pass) {
                Ok(t) => t == target,
                Err(e) if not_found(&e) => false, // pas de PASS, ou lien vers un fichier disparu : pas lié à celui-ci
                Err(e) => return Err(format!("{} : {e}", pass.display())),
            };
            if !linked {
                continue;
            }
            let hex = std::fs::read_to_string(dir.join("HEX")).map_err(|e| format!("{} : {e}", dir.join("HEX").display()))?.trim().to_ascii_lowercase();
            if !is_hex64(&hex) {
                return Err(format!("{} : clé illisible", dir.join("HEX").display()));
            }
            found.push((db.clone(), hex));
        }
    }
    Ok(found)
}

/// Fait monter la génération du jeton et lève le verrouillage du PASS d'un compte, dans la base de son plan.
async fn close_sessions(db: &astro_db::Db, hex: &str) -> Result<(), String> {
    let (bump, h) = (astro_dav::auth::bump_token_epoch(hex), hex.to_owned());
    db.writer()
        .transaction(move |tx| {
            tx.execute(&bump.sql, rusqlite::params_from_iter(bump.params.iter()))?;
            tx.execute("DELETE FROM kv WHERE scope = 'pass_guard' AND key = ?1", [&h])?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())
}

impl<O: Outbox, B: BlobStore> PrivateBackup<O, B> {
    /// Toutes les opérations « PASS oublié » : `op` = `check`, `ask`, `status`, `set` (publiques, la carte P1 est le justificatif),
    /// `answer` et `cancel` (compte authentifié `me` : un validateur qui répond, le titulaire qui annule).
    ///
    /// # Errors
    /// Message pour l'utilisateur : carte non reconnue, validateur non autorisé, débit dépassé, demande expirée…
    pub async fn pass_reset(&self, me: Option<&str>, body: &Value, at: i64) -> Result<Value, String> {
        let text = |k: &str| body[k].as_str().unwrap_or("").trim().to_owned();
        match body["op"].as_str().unwrap_or("") {
            "check" | "status" => {
                let (owner, _, _) = self.pass_card(&text("card"), at).await?;
                Ok(self.pass_view(&owner, at).await)
            }
            "ask" => self.pass_ask(&text("card"), &text("to"), at).await,
            "set" => self.pass_set(&text("card"), &text("pass"), at).await,
            "guardian" => {
                let me = me.ok_or("connexion requise")?;
                let owner = text("owner");
                if !is_hex64(&owner) || me == owner || self.pact_quota(&owner, me).await == 0 {
                    return Err("accord de sauvegarde absent".into());
                }
                let (held, _) = self.kv_get(SHARE_HELD, &format!("{me}:{owner}")).await.ok_or("part absente")?;
                let fp = super::share_fingerprint(&held);
                if fp != text("fp") {
                    return Err("part modifiée, rechargez la page".into());
                }
                if self.hosted_here(&owner).await {
                    let key = format!("{owner}:{me}");
                    if self.kv_get(SHARE_SENT, &key).await.is_none_or(|(v, _)| v != fp) {
                        return Err("part remplacée".into());
                    }
                    self.kv_put(super::GUARDIAN_ROLE, &key, &fp, at).await;
                } else {
                    self.control(me, &owner, "share-ack", vec![vec!["fp".into(), fp], vec!["role".into(), "guardian".into()]]).await?;
                }
                self.status(me).await
            }
            "card-seen" => {
                let me = me.ok_or("connexion requise")?;
                let card = text("card");
                if !SecretShare::parse(&card).is_ok_and(|s| s.hex == me && s.index == 1) {
                    return Err("carte différente de celle du compte".into());
                }
                let (_, email, fp) = self.pass_card(&card, at).await?;
                let dir = self.accounts_dir.as_ref().ok_or("compte absent")?.join(email);
                if share::read_share(&dir, 1).is_none_or(|s| digest(&["pass-card", &s.to_text()]) != fp) {
                    return Err("carte remplacée".into());
                }
                self.kv_put("card_seen", me, "1", at).await;
                self.status(me).await
            }
            "answer" => {
                let me = me.ok_or("connexion requise")?;
                let owner = text("owner").to_ascii_lowercase();
                if !is_hex64(&owner) {
                    return Err("compte : 64 caractères hexadécimaux attendus".into());
                }
                self.pass_answer(me, &owner, body["accept"].as_bool().unwrap_or(false), at).await
            }
            "cancel" => {
                let me = me.ok_or("connexion requise")?;
                self.pass_cancel(me).await;
                self.status(me).await
            }
            _ => Err("opération inconnue : check, ask, status, set, answer ou cancel".into()),
        }
    }

    /// Vérifie une carte P1 : compte hébergé ici sous cet email, P1 + P2 (gardée par la station) redonnent sa clé publique.
    /// Rend `(compte, email, empreinte de la carte)`. Une carte déjà vérifiée pour la demande en cours ne repasse pas par la
    /// dérivation (coûteuse) : son empreinte suffit.
    async fn pass_card(&self, card: &str, at: i64) -> Result<(String, String, String), String> {
        const UNKNOWN: &str = "carte de secours non reconnue pour un compte de cette station : scannez le QR imprimé à la création du compte";
        let p1 = SecretShare::parse(card).map_err(|_| "carte de secours illisible : scannez le QR imprimé, ou collez sa ligne".to_owned())?;
        if p1.index != 1 {
            return Err("c'est la carte imprimée (part 1) qu'il faut ici".into());
        }
        let h = p1.hex.clone();
        let email: Option<String> = self
            .db
            .readers()
            .read(move |c| Ok(c.query_row("SELECT email FROM identities WHERE hex = ?1 AND hosted = 1 AND role IN ('multipass', 'captain')", [h], |r| r.get::<_, Option<String>>(0)).optional()?.flatten()))
            .await
            .map_err(|e| e.to_string())?;
        let Some(email) = email.filter(|e| e.eq_ignore_ascii_case(&p1.email)) else { return Err(UNKNOWN.into()) };
        let fp = digest(&["pass-card", &p1.to_text()]);
        let dir = self.accounts_dir.as_ref().ok_or("cette station ne garde pas les parts de secours de ses comptes")?.join(&email);
        let current = share::read_share(&dir, 1);
        if current.as_ref().is_some_and(|s| digest(&["pass-card", &s.to_text()]) != fp) {
            return Err(UNKNOWN.into());
        }
        if current.is_some() && self.pass_session(&p1.hex).await.is_some_and(|s| s.card == fp && at - s.at < PASS_REQUEST_SECS + PASS_APPROVAL_SECS) {
            return Ok((p1.hex, email, fp));
        }
        {
            let mut checks = self.pass_checks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            checks.retain(|t| at - t < 60);
            if checks.len() >= PASS_CHECKS_PER_MIN {
                return Err("trop de vérifications de cartes sur cette station en ce moment : réessayez dans une minute".into());
            }
            checks.push(at);
        }
        let uplanet = self.uplanet.clone().unwrap_or_default();
        let (hex, p1_text) = (p1.hex.clone(), p1.to_text());
        let checked = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let p2 = share::read_share(&dir, 2).ok_or("cette station ne garde pas la part de secours de ce compte : demandez de l'aide à votre Capitaine")?;
            let p1 = SecretShare::parse(&p1_text).map_err(|_| UNKNOWN.to_owned())?;
            let card = share::combine(&[p1, p2]).map_err(|_| UNKNOWN.to_owned())?;
            match astro_lifecycle::multipass::card_hex(&card, &uplanet) {
                Ok(derived) if derived == hex && card.hex == hex => Ok(()),
                _ => Err(UNKNOWN.to_owned()),
            }
        })
        .await
        .map_err(|e| e.to_string())?;
        checked?;
        Ok((p1.hex, email, fp))
    }

    /// Qui peut confirmer pour `owner` : ses gardiens (accord accepté et part P3 confiée avant `before`), puis le Capitaine de la
    /// station, sauf si c'est lui qui demande. Rend aussi le nombre de confirmations nécessaires.
    async fn pass_validators(&self, owner: &str, before: i64, at: i64) -> (Vec<Validator>, usize) {
        let (o, today) = (owner.to_owned(), at / 86_400);
        let rows: (Vec<(String, bool, bool)>, Option<String>, bool) = self
            .db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare(
                    "SELECT p.host_hex, EXISTS (SELECT 1 FROM identities i WHERE i.hex = p.host_hex AND i.hosted = 1), \
                            EXISTS (SELECT 1 FROM guardian_presence g WHERE g.hex = p.host_hex AND g.day >= ?3 - 1) \
                     FROM backup_pacts p JOIN kv k ON k.scope = ?4 AND k.key = p.owner_hex || ':' || p.host_hex \
                     JOIN kv ack ON ack.scope = ?5 AND ack.key = k.key AND ack.value = k.value AND ack.updated_at BETWEEN COALESCE(p.decided_at, p.asked_at) AND ?2 \
                     WHERE p.owner_hex = ?1 AND p.status = 'accepted' AND p.host_hex <> ?1 AND COALESCE(p.decided_at, p.asked_at) <= ?2 \
                     ORDER BY COALESCE(p.decided_at, p.asked_at)",
                )?;
                let guardians = stmt.query_map(rusqlite::params![o, before, today, SHARE_SENT, super::GUARDIAN_ROLE], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, bool>(2)?)))?.collect::<Result<Vec<_>, _>>()?;
                let captain = c.query_row("SELECT hex FROM identities WHERE role = 'captain' AND hosted = 1 ORDER BY hex LIMIT 1", [], |r| r.get::<_, String>(0)).optional()?;
                let is_captain = c.query_row("SELECT 1 FROM identities WHERE hex = ?1 AND role = 'captain'", [&o], |r| r.get::<_, i64>(0)).optional()?.is_some();
                Ok((guardians, captain, is_captain))
            })
            .await
            .unwrap_or_default();
        let (guardians, captain, owner_is_captain) = rows;
        let mut out: Vec<Validator> = guardians.into_iter().map(|(hex, here, recent)| Validator { hex, captain: false, here, recent: here || recent }).collect();
        if let Some(c) = captain.filter(|c| !owner_is_captain && c != owner) {
            out.retain(|v| v.hex != c);
            out.push(Validator { hex: c, captain: true, here: true, recent: true });
        }
        (out, if owner_is_captain { 2 } else { 1 })
    }

    async fn pass_session(&self, owner: &str) -> Option<PassReset> {
        let (v, _) = self.kv_get(PASS_OUT, owner).await?;
        serde_json::from_str(&v).ok()
    }

    /// Confirmations encore utilisables (10 minutes), d'auteurs distincts.
    fn pass_valid(s: &PassReset, at: i64) -> usize {
        let mut who: Vec<&str> = s.ok.iter().filter(|(_, t)| at - t < PASS_APPROVAL_SECS).map(|(h, _)| h.as_str()).collect();
        who.sort_unstable();
        who.dedup();
        who.len()
    }

    /// État pour la page publique : les validateurs possibles (nom public seulement, identifiant opaque), ce que chacun a fait, et
    /// où en est la demande. Ni adresse ni clé.
    async fn pass_view(&self, owner: &str, at: i64) -> Value {
        let session = self.pass_session(owner).await.filter(|s| at - s.at < PASS_REQUEST_SECS + PASS_APPROVAL_SECS);
        let before = session.as_ref().map_or(at, |s| s.at);
        let (validators, need) = self.pass_validators(owner, before, at).await;
        let mut list = Vec::new();
        for v in &validators {
            let state = match &session {
                Some(s) if s.ok.iter().any(|(h, _)| *h == v.hex) => "confirmed",
                Some(s) if s.denied.contains(&v.hex) => "denied",
                Some(s) if s.to.contains(&v.hex) => "asked",
                _ => "available",
            };
            list.push(json!({ "id": digest(&["pass-validator", owner, &v.hex]), "name": self.public_name(&v.hex).await, "role": if v.captain { "captain" } else { "guardian" }, "online": v.recent, "state": state }));
        }
        let asks: Vec<i64> = self.kv_get(PASS_ASKS, owner).await.and_then(|(v, _)| serde_json::from_str(&v).ok()).unwrap_or_default();
        let asks_left = PASS_MAX_ASKS.saturating_sub(asks.iter().filter(|t| at - **t < 86_400).count());
        let status = match &session {
            None => "none",
            Some(s) if Self::pass_valid(s, at) >= s.need => "approved",
            Some(s) if at - s.at >= PASS_REQUEST_SECS => "expired",
            Some(_) => "waiting",
        };
        json!({
            "status": status, "need": need, "validators": list, "asks_left": asks_left,
            "got": session.as_ref().map_or(0, |s| Self::pass_valid(s, at)),
            "expires_at": session.as_ref().map(|s| s.at + PASS_REQUEST_SECS),
            "set_before": session.as_ref().and_then(|s| s.ok.iter().map(|(_, t)| *t).max()).map(|t| t + PASS_APPROVAL_SECS),
        })
    }

    /// Le membre demande à un validateur de confirmer (`to` : identifiant opaque donné par [`Self::pass_view`]).
    async fn pass_ask(&self, card: &str, to: &str, at: i64) -> Result<Value, String> {
        let (owner, _, fp) = self.pass_card(card, at).await?;
        let mut session = self.pass_session(&owner).await.filter(|s| s.card == fp && at - s.at < PASS_REQUEST_SECS && Self::pass_valid(s, at) < s.need);
        let before = session.as_ref().map_or(at, |s| s.at);
        let (validators, need) = self.pass_validators(&owner, before, at).await;
        let Some(v) = validators.into_iter().find(|v| digest(&["pass-validator", &owner, &v.hex]) == to) else {
            return Err("cette personne ne peut pas confirmer pour vous : choisissez un de vos gardiens, ou le Capitaine".into());
        };
        if session.as_ref().is_some_and(|s| s.to.contains(&v.hex)) {
            return Err("cette personne est déjà prévenue : appelez-la pour qu'elle confirme".into());
        }
        let fresh = session.is_none();
        if fresh {
            let mut asks: Vec<i64> = self.kv_get(PASS_ASKS, &owner).await.and_then(|(v, _)| serde_json::from_str(&v).ok()).unwrap_or_default();
            asks.retain(|t| at - t < 86_400);
            if asks.len() >= PASS_MAX_ASKS {
                return Err("trois demandes par jour au plus : réessayez demain, ou appelez directement votre Capitaine".into());
            }
            asks.push(at);
            self.kv_put(PASS_ASKS, &owner, &json!(asks).to_string(), at).await;
            let mut raw = [0u8; 16];
            getrandom::fill(&mut raw).map_err(|e| format!("aléa du système indisponible : {e}"))?;
            session = Some(PassReset { id: hex::encode(raw), at, card: fp.clone(), need, ..PassReset::default() });
        }
        let Some(mut s) = session else { return Err("demande introuvable".into()) };
        s.card = fp;
        let label = self.label_of(&owner).await;
        if v.here {
            let req = json!({ "from": LOCAL, "id": s.id, "at": at, "station": self.label.clone().unwrap_or_default(), "captain": v.captain });
            self.kv_put(PASS_IN, &format!("{}:{owner}", v.hex), &req.to_string(), at).await;
            self.tell(&v.hex, format!("🆘 {label} a oublié son code PASS et vous demande de confirmer son identité. Appelez-la (ou voyez-la) avant de répondre : Moi › Sauvegarde.")).await;
        } else {
            let (node_hex, node_secret) = self.node.clone().ok_or("cette station ne peut pas joindre ce gardien (clé NODE absente) : choisissez le Capitaine")?;
            let mut tags = vec![vec!["op".to_owned(), "pass-reset-request".to_owned()], vec!["owner".into(), owner.clone()], vec!["id".into(), s.id.clone()]];
            if let Some(l) = &self.label {
                tags.push(vec!["station".into(), l.clone()]);
            }
            self.send_with(&node_secret, &node_hex, &v.hex, kind::CHAT, tags, "PASS oublié").await.map_err(|e| format!("la station de ce gardien est injoignable pour l'instant ({e}) : réessayez, ou choisissez quelqu'un d'autre"))?;
        }
        s.to.push(v.hex.clone());
        self.kv_put(PASS_OUT, &owner, &json!(s).to_string(), at).await;
        if fresh {
            // Une session encore ouverte (téléphone…) voit la demande et peut l'annuler.
            self.tell(&owner, "🔐 Votre carte de secours vient d'être utilisée pour demander un nouveau code PASS. Si ce n'est pas vous, annulez tout de suite : Moi › Sauvegarde.".to_owned()).await;
            self.activity.publish_to(Audience::Captain, "system", "pass", format!("PASS oublié : {label} demande à renouveler son code PASS (confirmation par {}).", if v.captain { "vous" } else { "un de ses gardiens" }), None);
        }
        Ok(self.pass_view(&owner, at).await)
    }

    /// Le validateur `me` répond à la demande de `owner` (après l'avoir appelé).
    async fn pass_answer(&self, me: &str, owner: &str, accept: bool, at: i64) -> Result<Value, String> {
        let key = format!("{me}:{owner}");
        let req: Value = self.kv_get(PASS_IN, &key).await.and_then(|(v, _)| serde_json::from_str(&v).ok()).ok_or("aucune demande en attente pour ce compte")?;
        if at - req["at"].as_i64().unwrap_or(0) >= PASS_REQUEST_SECS {
            self.kv_del(PASS_IN, &key).await;
            return Err("cette demande a expiré (30 minutes) : votre ami doit en refaire une".into());
        }
        let (from, id) = (req["from"].as_str().unwrap_or("").to_owned(), req["id"].as_str().unwrap_or("").to_owned());
        self.kv_del(PASS_IN, &key).await;
        if from == LOCAL {
            self.pass_apply(owner, me, &id, accept, at).await;
        } else if is_hex64(&from) {
            let op = if accept { "pass-reset-approved" } else { "pass-reset-denied" };
            let tags = vec![vec!["op".to_owned(), op.to_owned()], vec!["owner".into(), owner.to_owned()], vec!["id".into(), id]];
            self.send_to(me, &from, kind::CHAT, tags, "").await.map_err(|e| format!("réponse non transmise ({e}) : la station de votre ami est injoignable, il devra refaire sa demande"))?;
        }
        if !accept {
            let (who, me_label) = (self.label_of(owner).await, self.label_of(me).await);
            self.activity.publish_to(Audience::Captain, "alert", "pass", format!("🆘 {me_label} n'a pas reconnu une demande de nouveau code PASS pour le compte de {who} (station « {} ») : tentative d'usurpation possible.", req["station"].as_str().unwrap_or("?")), None);
        }
        self.status(me).await
    }

    /// Station du membre : la réponse de `from` à la demande `id` de `owner`. N'est retenue que d'un validateur sollicité, pour la
    /// demande en cours, avant son expiration.
    async fn pass_apply(&self, owner: &str, from: &str, id: &str, accept: bool, at: i64) {
        let Some(mut s) = self.pass_session(owner).await else { return };
        if s.id != id || at - s.at >= PASS_REQUEST_SECS || !s.to.iter().any(|h| h == from) || s.ok.iter().any(|(h, _)| h == from) || s.denied.iter().any(|h| h == from) {
            return;
        }
        if accept {
            s.ok.push((from.to_owned(), at));
        } else {
            s.denied.push(from.to_owned());
            let who = self.label_of(owner).await;
            self.activity.publish_to(Audience::Captain, "alert", "pass", format!("🆘 Un validateur n'a pas reconnu la demande de nouveau code PASS de {who} : tentative d'usurpation possible."), None);
            self.tell(owner, "⛔ Une personne sollicitée n'a pas reconnu votre demande de nouveau code PASS. Si ce n'était pas vous, prévenez votre Capitaine.".to_owned()).await;
        }
        self.kv_put(PASS_OUT, owner, &json!(s).to_string(), at).await;
    }

    /// Nouveau PASS, après confirmation : écrit à la place de l'ancien, anciennes connexions coupées, titulaire prévenu.
    async fn pass_set(&self, card: &str, pass: &str, at: i64) -> Result<Value, String> {
        check_pass(pass)?;
        let _one = self.pass_gate.lock().await;
        let (owner, email, fp) = self.pass_card(card, at).await?;
        let s = self.pass_session(&owner).await.filter(|s| s.card == fp).ok_or("aucune demande en cours : demandez d'abord une confirmation")?;
        if Self::pass_valid(&s, at) < s.need {
            return Err(if s.need > 1 { "il faut la confirmation de deux gardiens différents, données depuis moins de 10 minutes".into() } else { "pas encore de confirmation valable (elle se donne après un appel, et sert 10 minutes)".into() });
        }
        // Le nouveau code est prêt sur le disque avant de consommer la confirmation : après, il ne reste qu'un renommage.
        let dir = self.accounts_dir.as_ref().ok_or("dossier des comptes inconnu")?.join(&email);
        let (p, sid) = (pass.to_owned(), s.id.clone());
        let (tmp, target, fid) = tokio::task::spawn_blocking(move || stage_pass(&dir, &p, &sid)).await.map_err(|e| e.to_string())?.map_err(|e| {
            self.activity.publish_to(Audience::Captain, "alert", "pass", format!("PASS oublié : nouveau code de {email} non préparé ({e})"), None);
            "le nouveau code PASS n'a pas pu être enregistré : réessayez, ou prévenez votre Capitaine".to_owned()
        })?;
        // Consommée ensuite, dans la même transaction que la coupure des connexions : une confirmation ne sert qu'une fois.
        let (o, by) = (owner.clone(), s.ok.iter().map(|(h, _)| h.clone()).collect::<Vec<_>>());
        let bump = astro_dav::auth::bump_token_epoch(&owner);
        let audit = json!({ "hex": owner, "by": by, "id": s.id }).to_string();
        let apply = json!({ "tmp": tmp, "target": target, "fid": fid }).to_string();
        let consumed = self
            .db
            .writer()
            .transaction(move |tx| {
                let gone = tx.execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![PASS_OUT, o])?;
                if gone == 0 {
                    return Ok(false);
                }
                tx.execute(&bump.sql, rusqlite::params_from_iter(bump.params.iter()))?;
                tx.execute("DELETE FROM kv WHERE scope = 'pass_guard' AND key = ?1", [&o])?;
                tx.execute("INSERT INTO journal(stream, at, data) VALUES ('audit.pass_reset', ?1, ?2)", rusqlite::params![at, audit])?;
                tx.execute(
                    "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    rusqlite::params![PASS_APPLY, o, apply, at],
                )?;
                Ok(true)
            })
            .await;
        if !matches!(consumed, Ok(true)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(match consumed {
                Err(e) => format!("station indisponible : {e}"),
                _ => "cette confirmation a déjà servi : demandez-en une nouvelle".into(),
            });
        }
        #[cfg(test)]
        if target.with_file_name(".test-stop-after-commit").exists() {
            return Err("interruption de test après transaction".into());
        }
        match self.pass_finish(&owner, &tmp, &target, &fid).await {
            Ok(()) => {}
            Err(Unfinished::Pass(e)) => {
                // Le code préparé reste sur le disque, l'entrée aussi : `pass_gc` réessaiera ; aucun succès n'est annoncé.
                self.activity.publish_to(Audience::Captain, "alert", "pass", format!("PASS oublié : nouveau code de {email} pas encore en place ({e}), nouvel essai automatique"), None);
                return Err("le nouveau code PASS n'a pas pu être mis en place : la station réessaie seule ; prévenez votre Capitaine".into());
            }
            Err(Unfinished::Derived(e)) => {
                self.activity.publish_to(Audience::Captain, "alert", "pass", format!("PASS oublié : connexions d'une UPlanet dérivée de {email} non coupées ({e}), nouvel essai automatique"), None);
            }
            Err(Unfinished::Lost(e)) => {
                self.activity.publish_to(Audience::Captain, "alert", "pass", format!("PASS oublié : nouveau code de {email} perdu ({e}) ; l'ancien reste valable"), None);
                return Err("le nouveau code PASS n'a pas pu être installé : refaites une demande de confirmation".into());
            }
        }
        // Les autres validateurs sollicités n'ont plus rien à faire.
        for v in s.to.iter().filter(|h| !s.ok.iter().any(|(o, _)| o == *h)) {
            self.pass_close(&owner, v, &s.id).await;
        }
        let mut names = Vec::new();
        for (h, _) in &s.ok {
            names.push(self.label_of(h).await);
        }
        self.tell(&owner, format!("🔐 Votre code PASS a été changé grâce à votre carte de secours, confirmé par {}. Vos autres connexions ont été fermées. Si ce n'est pas vous, prévenez votre Capitaine tout de suite.", names.join(" et "))).await;
        self.activity.publish_to(Audience::Captain, "system", "pass", format!("PASS oublié : {} a un nouveau code PASS (confirmé par {}).", self.label_of(&owner).await, names.join(" et ")), None);
        Ok(json!({ "done": true, "email": email }))
    }

    /// Retire la demande chez un validateur qui n'a plus à répondre.
    async fn pass_close(&self, owner: &str, validator: &str, id: &str) {
        let key = format!("{validator}:{owner}");
        if self.kv_get(PASS_IN, &key).await.and_then(|(v, _)| serde_json::from_str::<Value>(&v).ok()).is_some_and(|r| r["from"] == LOCAL) {
            self.kv_del(PASS_IN, &key).await;
        } else if let Some((node_hex, node_secret)) = self.node.clone() {
            let tags = vec![vec!["op".to_owned(), "pass-reset-cancelled".to_owned()], vec!["owner".into(), owner.to_owned()], vec!["id".into(), id.to_owned()]];
            let _ = self.send_with(&node_secret, &node_hex, validator, kind::CHAT, tags, "").await;
        }
    }

    /// Le titulaire, encore connecté, annule une demande qu'il n'a pas faite (ou plus besoin).
    async fn pass_cancel(&self, owner: &str) {
        let Some(s) = self.pass_session(owner).await else { return };
        for v in &s.to {
            self.pass_close(owner, v, &s.id).await;
        }
        self.kv_del(PASS_OUT, owner).await;
        let label = self.label_of(owner).await;
        self.activity.publish_to(Audience::Captain, "system", "pass", format!("PASS oublié : {label} a annulé une demande de nouveau code PASS faite avec sa carte de secours."), None);
    }

    /// Côté validateur distant : une demande (ou son retrait) arrive d'une station NODE. Rien n'est retenu si `me` ne garde pas déjà
    /// une part P3 de ce compte : seul un gardien désigné avant la demande peut confirmer.
    pub(super) async fn pass_in(&self, me: &str, from: &str, op: &str, rumor: &Rumor, at: i64) {
        let Some(owner) = tag(&rumor.tags, "owner").filter(|h| is_hex64(h)).map(str::to_ascii_lowercase) else { return };
        let Some(id) = tag(&rumor.tags, "id").filter(|i| i.len() == 32 && i.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_owned) else { return };
        let key = format!("{me}:{owner}");
        if op == "pass-reset-cancelled" {
            if self.kv_get(PASS_IN, &key).await.and_then(|(v, _)| serde_json::from_str::<Value>(&v).ok()).is_some_and(|r| r["from"] == from && r["id"] == id.as_str()) {
                self.kv_del(PASS_IN, &key).await;
            }
            return;
        }
        if self.kv_get(SHARE_HELD, &key).await.is_none() {
            return;
        }
        let mut asked: Vec<i64> = self.kv_get(PASS_ASKED, &key).await.and_then(|(v, _)| serde_json::from_str(&v).ok()).unwrap_or_default();
        asked.retain(|t| at - t < 86_400);
        if asked.len() >= PASS_MAX_ASKS {
            return;
        }
        asked.push(at);
        self.kv_put(PASS_ASKED, &key, &json!(asked).to_string(), at).await;
        let station: String = tag(&rumor.tags, "station").unwrap_or("une autre station").chars().filter(|c| !c.is_control()).take(80).collect();
        self.kv_put(PASS_IN, &key, &json!({ "from": from, "id": id, "at": at, "station": station, "captain": false }).to_string(), at).await;
        let label = self.label_of(&owner).await;
        self.tell(me, format!("🆘 {label} a oublié son code PASS et vous demande de confirmer son identité (station « {station} »). Appelez-la avant de répondre : Moi › Sauvegarde.")).await;
    }

    /// Station du membre : réponse d'un validateur distant, reçue sur la clé NODE.
    pub(super) async fn pass_reply(&self, from: &str, op: &str, rumor: &Rumor) {
        let Some(owner) = tag(&rumor.tags, "owner").filter(|h| is_hex64(h)).map(str::to_ascii_lowercase) else { return };
        let Some(id) = tag(&rumor.tags, "id") else { return };
        self.pass_apply(&owner, from, id, op == "pass-reset-approved", now()).await;
    }

    /// Pour l'écran Moi › Sauvegarde : la demande en cours du compte (qu'il peut annuler) et celles qu'il doit confirmer.
    pub(super) async fn pass_status(&self, me: &str, at: i64) -> (Value, Vec<Value>) {
        let mine = match self.pass_session(me).await.filter(|s| at - s.at < PASS_REQUEST_SECS + PASS_APPROVAL_SECS) {
            Some(s) => {
                let mut asked = Vec::new();
                for h in &s.to {
                    asked.push(self.label_of(h).await);
                }
                json!({ "at": s.at, "expires_at": s.at + PASS_REQUEST_SECS, "asked": asked, "confirmed": Self::pass_valid(&s, at), "need": s.need })
            }
            None => Value::Null,
        };
        let prefix = format!("{me}:");
        let rows: Vec<(String, String)> = self
            .db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare("SELECT key, value FROM kv WHERE scope = ?1 AND substr(key, 1, length(?2)) = ?2")?;
                Ok(stmt.query_map(rusqlite::params![PASS_IN, prefix], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?)
            })
            .await
            .unwrap_or_default();
        let mut confirm = Vec::new();
        for (key, value) in rows {
            let Some(owner) = key.split_once(':').map(|(_, o)| o.to_owned()) else { continue };
            let Ok(req) = serde_json::from_str::<Value>(&value) else { continue };
            if at - req["at"].as_i64().unwrap_or(0) >= PASS_REQUEST_SECS {
                continue;
            }
            confirm.push(json!({ "owner": owner, "label": self.label_of(&owner).await, "station": req["station"], "at": req["at"], "captain": req["captain"] }));
        }
        (mine, confirm)
    }

    /// Ménage : demandes et compteurs de plus de deux jours.
    /// Termine un changement de PASS dont la confirmation est consommée : met en place le code préparé, vérifié par son identité de
    /// fichier ([`place_staged`]), puis coupe les connexions des comptes liés des UPlanet dérivées ([`finish_derived`]) — même si le
    /// code est perdu : on coupe plutôt deux fois que pas assez. L'entrée [`PASS_APPLY`] n'est effacée que si tout a réussi ; un code
    /// perdu la garde, marquée `lost` (plus de nouvel essai, mais la trace reste jusqu'à une nouvelle demande ou 30 jours).
    async fn pass_finish(&self, owner: &str, tmp: &std::path::Path, target: &std::path::Path, fid: &str) -> Result<(), Unfinished> {
        let (t1, t2, f) = (tmp.to_owned(), target.to_owned(), fid.to_owned());
        let placed = tokio::task::spawn_blocking(move || place_staged(&t1, &t2, &f)).await.unwrap_or_else(|e| Err(Unfinished::Pass(e.to_string())));
        if let Err(Unfinished::Pass(e)) = placed {
            return Err(Unfinished::Pass(e));
        }
        let roots: Vec<_> = crate::hosting_payer::others(&self.db).into_iter().map(|(_, g)| (g.db().clone(), g.registrar().nostr_root().to_owned())).collect();
        let derived = finish_derived(roots, target).await;
        if let Err(Unfinished::Lost(e)) = placed {
            let lost = json!({ "tmp": tmp, "target": target, "fid": fid, "lost": e }).to_string();
            self.kv_put(PASS_APPLY, owner, &lost, now()).await;
            return Err(Unfinished::Lost(e));
        }
        derived.map_err(Unfinished::Derived)?;
        self.kv_del(PASS_APPLY, owner).await;
        Ok(())
    }

    /// Reprend les changements de PASS interrompus (panne entre la transaction et la fin), puis supprime les codes préparés
    /// orphelins de plus de 10 minutes : sans entrée [`PASS_APPLY`], leur confirmation n'a jamais été consommée.
    async fn pass_resume(&self) {
        let pending: Vec<(String, String)> = self
            .db
            .readers()
            .read(|c| {
                let mut st = c.prepare("SELECT key, value FROM kv WHERE scope = ?1")?;
                let rows = st.query_map([PASS_APPLY], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .unwrap_or_default();
        let mut kept = Vec::new();
        for (owner, v) in pending {
            let Ok(v) = serde_json::from_str::<Value>(&v) else {
                self.kv_del(PASS_APPLY, &owner).await;
                continue;
            };
            let (Some(tmp), Some(target)) = (v["tmp"].as_str(), v["target"].as_str()) else {
                self.kv_del(PASS_APPLY, &owner).await;
                continue;
            };
            let (tmp, target) = (std::path::PathBuf::from(tmp), std::path::PathBuf::from(target));
            if v.get("lost").is_some() {
                kept.push(tmp); // déjà signalé : on attend une nouvelle demande
                continue;
            }
            match self.pass_finish(&owner, &tmp, &target, v["fid"].as_str().unwrap_or("")).await {
                Ok(()) => {}
                Err(Unfinished::Lost(e)) => {
                    let label = self.label_of(&owner).await;
                    self.activity.publish_to(Audience::Captain, "alert", "pass", format!("PASS oublié : nouveau code de {label} perdu pendant une interruption ({e}) ; l'ancien reste valable"), None);
                    self.tell(&owner, "🔐 Votre nouveau code PASS n'a pas pu être installé après une interruption de la station : votre ancien code reste valable. Refaites une demande avec votre carte de secours si besoin.".to_owned()).await;
                    kept.push(tmp);
                }
                Err(_) => kept.push(tmp),
            }
        }
        let Some(root) = self.accounts_dir.clone() else { return };
        let _ = tokio::task::spawn_blocking(move || {
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(PASS_APPROVAL_SECS.unsigned_abs());
            for dir in std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()) {
                for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                    let path = f.path();
                    let staged = f.file_name().to_string_lossy().starts_with(STAGED);
                    let stale = f.metadata().and_then(|m| m.modified()).is_ok_and(|m| m < old);
                    if staged && stale && !kept.contains(&path) {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
        })
        .await;
    }

    pub(super) async fn pass_gc(&self, at: i64) {
        self.pass_resume().await;
        let _ = self
            .db
            .writer()
            .execute("DELETE FROM kv WHERE scope = ?1 AND updated_at < ?2 AND json_extract(value, '$.lost') IS NOT NULL", vec![PASS_APPLY.to_owned().into(), (at - 30 * 86_400).into()])
            .await;
        let _ = self
            .db
            .writer()
            .execute("DELETE FROM kv WHERE scope IN (?1, ?2, ?3, ?4) AND updated_at < ?5", vec![PASS_OUT.to_owned().into(), PASS_IN.to_owned().into(), PASS_ASKS.to_owned().into(), PASS_ASKED.to_owned().into(), (at - 2 * 86_400).into()])
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ALICE, BOB, CAROL, NODE_NEW, Node, accept_pact, hex, inject, node, pump, rescue_rumor};
    use super::*;
    use astro_crypto::nip59;

    #[test]
    fn a_pass_is_four_to_six_digits_and_not_trivial() {
        for ok in ["4821", "73916", "250814"] {
            assert!(check_pass(ok).is_ok(), "{ok}");
        }
        for bad in ["123", "1234567", "12a4", "0000", "999999", "1234", "456789", "9876", "654321", ""] {
            assert!(check_pass(bad).is_err(), "{bad}");
        }
    }

    /// Carte « raw » d'essai dont la clé publique est **vraiment** dérivée des secrets (la station la recalcule).
    fn real_card(email: &str) -> (String, Vec<SecretShare>) {
        let mut card = astro_lifecycle::multipass::SecretCard::parse(&format!("astro-secret:v1|{email}|Sel123|Poivre456|raw||{}", "00".repeat(32))).unwrap();
        card.hex = astro_lifecycle::multipass::card_hex(&card, "").unwrap();
        let shares = share::split_card(&card).unwrap();
        (card.hex.clone(), shares)
    }

    /// Station de test où Alice (clé réellement dérivée) est hébergée, ses parts rangées, Bob hébergé, Carol ailleurs.
    async fn station(tag: &str, captain: bool) -> (Node, String, Vec<SecretShare>) {
        let mut n = node(tag, &[(&BOB, "bob@example.org")], &[(&CAROL, "carol@example.org")], "12D3KooWPass", None, None).await;
        n.backup = n.backup.with_rescue(Some(NODE_NEW), Some("station du village".into()), None);
        let (alice, shares) = real_card("alice@example.org");
        let role = if captain { "captain" } else { "multipass" };
        n.db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, ?2, 'alice@example.org', 1)", vec![alice.clone().into(), role.to_owned().into()]).await.unwrap();
        let dir = n.dir.join("nostr").join("alice@example.org");
        std::fs::create_dir_all(&dir).unwrap();
        share::write_shares(&dir, &shares).unwrap();
        std::fs::write(dir.join(".pass"), "482193\n").unwrap();
        std::fs::write(dir.join(".secret.nostr"), "NSEC=nsec1test\n").unwrap();
        (n, alice, shares)
    }

    /// `host` garde la part P3 d'`owner` depuis avant toute demande.
    async fn guardian(n: &Node, owner: &str, host: &[u8; 32]) {
        n.db.writer().execute("INSERT OR REPLACE INTO backup_pacts(owner_hex, host_hex, status, quota_bytes, enabled, asked_at, decided_at) VALUES (?1, ?2, 'accepted', 1000, 1, 1, 1)", vec![owner.to_owned().into(), hex(host).into()]).await.unwrap();
        n.backup.kv_put(SHARE_SENT, &format!("{owner}:{}", hex(host)), "fp", 1).await;
        n.backup.kv_put(crate::private_backup::GUARDIAN_ROLE, &format!("{owner}:{}", hex(host)), "fp", 1).await;
    }

    #[tokio::test]
    async fn card_seen_is_bound_to_the_authenticated_owner_and_guardian_to_the_current_share() {
        let (n, alice, shares) = station("pass-card-seen", false).await;
        let body = json!({"op":"card-seen","card":shares[0].to_text()});
        assert!(call(&n, None, body.clone()).await.is_err());
        assert!(call(&n, Some(&hex(&BOB)), body.clone()).await.is_err());
        call(&n, Some(&alice), body).await.unwrap();
        assert_eq!(n.backup.kv_get("card_seen", &alice).await.unwrap().0, "1");
        guardian(&n, &alice, &BOB).await;
        assert_eq!(n.backup.pass_validators(&alice, now(), now()).await.0.len(), 1);
        n.backup.kv_put(SHARE_SENT, &format!("{alice}:{}", hex(&BOB)), "new", now()).await;
        assert!(n.backup.pass_validators(&alice, now(), now()).await.0.is_empty());
    }

    async fn call(n: &Node, me: Option<&str>, body: Value) -> Result<Value, String> {
        n.backup.pass_reset(me, &body, now()).await
    }

    fn id_of(view: &Value, role: &str) -> String {
        view["validators"].as_array().unwrap().iter().find(|v| v["role"] == role).unwrap()["id"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn a_member_who_forgot_her_pass_gets_a_new_one_after_her_guardian_confirms_and_nothing_else_changes() {
        let (n, alice, shares) = station("pass-local", false).await;
        let bob = hex(&BOB);
        guardian(&n, &alice, &BOB).await;
        n.db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'cap@example.org', 1)", vec!["cd".repeat(32).into()]).await.unwrap();
        let (p1, p3) = (shares[0].to_text(), shares[2].to_text());
        let dir = n.dir.join("nostr").join("alice@example.org");
        // Une UPlanet dérivée : son `.pass` est un lien vers celui d'ORIGIN.
        let derived = n.dir.join("zen1");
        std::fs::create_dir_all(&derived).unwrap();
        std::os::unix::fs::symlink(std::fs::canonicalize(dir.join(".pass")).unwrap(), derived.join(".pass")).unwrap();

        // Ni une autre part, ni n'importe quoi : seule la carte imprimée.
        assert!(call(&n, None, json!({ "op": "check", "card": p3 })).await.is_err());
        assert!(call(&n, None, json!({ "op": "check", "card": "astro-share:v1|x" })).await.is_err());
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        assert_eq!((view["status"].as_str(), view["need"].as_u64()), (Some("none"), Some(1)));
        assert_eq!(view["validators"].as_array().unwrap().len(), 2, "Bob (gardien) et le Capitaine");
        assert!(!view.to_string().contains("example.org") && !view.to_string().contains(&bob), "ni adresse ni clé sur la page publique");

        // Avant toute confirmation, pas de nouveau PASS.
        assert!(call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })).await.is_err());
        let asked = call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.unwrap();
        assert_eq!(asked["status"], "waiting");
        assert!(call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.is_err(), "déjà prévenu");
        assert!(n.outbox.0.lock().unwrap().is_empty(), "Bob est sur cette station : rien ne part sur le réseau");
        // Bob voit la demande ; Carol (qui ne garde rien) ne peut pas répondre à sa place.
        let (_, confirm) = n.backup.pass_status(&bob, now()).await;
        assert_eq!(confirm.len(), 1);
        assert!(call(&n, Some(&hex(&CAROL)), json!({ "op": "answer", "owner": alice, "accept": true })).await.is_err());
        // Alice, connectée sur son téléphone, voit la demande en cours.
        assert!(!n.backup.pass_status(&alice, now()).await.0.is_null());

        call(&n, Some(&bob), json!({ "op": "answer", "owner": alice, "accept": true })).await.unwrap();
        assert_eq!(call(&n, None, json!({ "op": "status", "card": p1 })).await.unwrap()["status"], "approved");
        assert!(call(&n, None, json!({ "op": "set", "card": p1, "pass": "1234" })).await.is_err(), "PASS trop facile");
        let token_before = astro_dav::auth::token_epoch(&n.db, &alice).await;
        n.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('pass_guard', ?1, '{\"fails\":5}', 1)", vec![alice.clone().into()]).await.unwrap();
        let done = call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })).await.unwrap();
        assert_eq!(done["email"], "alice@example.org");

        // Le PASS a changé, ici et dans l'UPlanet dérivée ; rien d'autre.
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "730518\n");
        assert_eq!(std::fs::read_to_string(derived.join(".pass")).unwrap(), "730518\n", "le lien suit");
        assert_eq!(std::fs::read_to_string(dir.join(".secret.nostr")).unwrap(), "NSEC=nsec1test\n");
        assert_eq!(share::read_share(&dir, 2).unwrap().to_text(), shares[1].to_text(), "les parts ne changent pas");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join(".pass")).unwrap().permissions()) & 0o777, 0o600);
        assert_eq!(astro_dav::auth::token_epoch(&n.db, &alice).await, token_before + 1, "anciennes connexions coupées");
        assert!(n.backup.kv_get("pass_guard", &alice).await.is_none(), "verrouillage levé");
        // Rejeu : la confirmation a servi.
        assert!(call(&n, None, json!({ "op": "set", "card": p1, "pass": "604172" })).await.is_err());
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "730518\n");
        let leftovers = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".pass.nouveau")).count();
        assert_eq!(leftovers, 0, "le code préparé pour un rejeu refusé est supprimé");
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    /// Alice, gardée par Bob, a une confirmation valable : il ne reste qu'à choisir le nouveau code.
    async fn approved(tag: &str) -> (Node, String, String, std::path::PathBuf) {
        let (n, alice, shares) = station(tag, false).await;
        guardian(&n, &alice, &BOB).await;
        let p1 = shares[0].to_text();
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.unwrap();
        call(&n, Some(&hex(&BOB)), json!({ "op": "answer", "owner": alice, "accept": true })).await.unwrap();
        let dir = n.dir.join("nostr").join("alice@example.org");
        (n, alice, p1, dir)
    }

    #[tokio::test]
    async fn a_pass_that_cannot_be_prepared_keeps_the_old_one_and_the_confirmation() {
        use std::os::unix::fs::PermissionsExt as _;
        let (n, alice, p1, dir) = approved("pass-stage-fail").await;
        let epoch = astro_dav::auth::token_epoch(&n.db, &alice).await;
        // Disque plein ou en lecture seule : impossible d'écrire le code préparé.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let failed = call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })).await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(failed.is_err());
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "482193\n", "ancien PASS conservé");
        assert_eq!(astro_dav::auth::token_epoch(&n.db, &alice).await, epoch, "aucune connexion coupée");
        assert_eq!(call(&n, None, json!({ "op": "status", "card": p1 })).await.unwrap()["status"], "approved", "confirmation pas consommée");
        // Une fois le disque revenu, la même confirmation sert.
        call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "730518\n");
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.is_none(), "rien en suspens");
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    #[tokio::test]
    async fn two_simultaneous_requests_consume_the_confirmation_only_once() {
        let (n, alice, p1, dir) = approved("pass-race").await;
        let epoch = astro_dav::auth::token_epoch(&n.db, &alice).await;
        let (a, b) = tokio::join!(call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })), call(&n, None, json!({ "op": "set", "card": p1, "pass": "604172" })));
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1, "un seul changement");
        let kept = std::fs::read_to_string(dir.join(".pass")).unwrap();
        assert_eq!(kept, if a.is_ok() { "730518\n" } else { "604172\n" }, "le code annoncé est celui en place");
        assert_eq!(astro_dav::auth::token_epoch(&n.db, &alice).await, epoch + 1);
        let staged = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(STAGED)).count();
        assert_eq!(staged, 0);
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    #[tokio::test]
    async fn pass_set_interrupted_after_real_commit_recovers_once() {
        let (n, alice, p1, dir) = approved("pass-real-commit").await;
        let marker = dir.join(".test-stop-after-commit");
        std::fs::write(&marker, []).unwrap();
        let body = json!({"op":"set", "card":p1, "pass":"730518"});
        let error = call(&n, None, body.clone()).await.unwrap_err();
        assert_eq!(error, "interruption de test après transaction");
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.is_some());
        assert!(n.backup.pass_session(&alice).await.is_none());
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "482193\n");
        std::fs::remove_file(marker).unwrap();
        let epoch = astro_dav::auth::token_epoch(&n.db, &alice).await;
        n.backup.pass_gc(now()).await;
        n.backup.pass_gc(now()).await;
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "730518\n");
        assert_eq!(astro_dav::auth::token_epoch(&n.db, &alice).await, epoch);
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.is_none());
        assert!(call(&n, None, body).await.is_err());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn changed_generation_rejects_the_same_inode() {
        let (n, _, _) = station("pass-generation", false).await;
        let dir = n.dir.join("nostr/alice@example.org");
        let (tmp, target, fid) = stage_pass(&dir, "604172", &"dd".repeat(16)).unwrap();
        let file = std::fs::File::open(&tmp).unwrap();
        rustix::fs::fsetxattr(&file, GENERATION, &[0; 16], rustix::fs::XattrFlags::REPLACE).unwrap();
        assert!(matches!(place_staged(&tmp, &target, &fid), Err(Unfinished::Lost(_))));
        assert_eq!(std::fs::read_to_string(target).unwrap(), "482193\n");
    }

    #[tokio::test]
    async fn replaced_card_invalidates_an_approved_reset() {
        let (n, alice, p1, dir) = approved("pass-new-shares").await;
        let (same, fresh) = real_card("alice@example.org");
        assert_eq!(same, alice);
        // Nouvelle carte : ses parts remplacent les anciennes (les parts s'écrivent sans jamais écraser un fichier).
        std::fs::remove_dir_all(dir.join(".ssss")).unwrap();
        share::write_shares(&dir, &fresh).unwrap();
        for card in [p1, fresh[0].to_text()] {
            assert!(call(&n, None, json!({"op":"set", "card":card, "pass":"730518"})).await.is_err());
        }
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "482193\n");
    }

    async fn pending(n: &Node, owner: &str, tmp: &std::path::Path, target: &std::path::Path, fid: &str) {
        n.backup.kv_put(PASS_APPLY, owner, &json!({ "tmp": tmp, "target": target, "fid": fid }).to_string(), now()).await;
    }

    #[tokio::test]
    async fn a_change_interrupted_after_the_transaction_is_finished_on_restart_and_orphans_are_removed() {
        let (n, alice, _) = station("pass-resume", false).await;
        let dir = n.dir.join("nostr").join("alice@example.org");
        // Panne simulée : confirmation consommée (entrée écrite), code préparé, pas encore renommé.
        let (tmp, target, fid) = stage_pass(&dir, "730518", "aa".repeat(16).as_str()).unwrap();
        pending(&n, &alice, &tmp, &target, &fid).await;
        n.backup.pass_gc(now()).await;
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "730518\n", "repris au redémarrage");
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.is_none());
        assert!(!tmp.exists());
        // Déjà renommé avant la panne : le `.pass` en place porte l'identité du fichier préparé, la reprise ne fait que terminer.
        pending(&n, &alice, &tmp, &target, &fid).await;
        n.backup.pass_gc(now()).await;
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.is_none());
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "730518\n");
        // Renommage impossible : rien n'est perdu, l'entrée et le code préparé restent pour un nouvel essai.
        let blocked = n.dir.join("bloque");
        std::fs::create_dir_all(blocked.join("plein")).unwrap();
        let (tmp2, _, fid2) = stage_pass(&dir, "604172", "bb".repeat(16).as_str()).unwrap();
        pending(&n, &alice, &tmp2, &blocked, &fid2).await;
        n.backup.pass_gc(now()).await;
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.is_some(), "nouvel essai au prochain passage");
        assert!(tmp2.exists());
        // Orphelins : un code préparé sans entrée est supprimé après 10 minutes, pas avant.
        n.backup.kv_del(PASS_APPLY, &alice).await;
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(11 * 60);
        std::fs::File::options().write(true).open(&tmp2).unwrap().set_modified(old).unwrap();
        let (fresh, _, _) = stage_pass(&dir, "604172", "cc".repeat(16).as_str()).unwrap();
        n.backup.pass_gc(now()).await;
        assert!(!tmp2.exists(), "orphelin ancien supprimé");
        assert!(fresh.exists(), "un code en cours de préparation n'est pas touché");
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    #[tokio::test]
    async fn a_prepared_pass_that_vanished_is_never_taken_for_an_installed_one() {
        let (n, alice, _) = station("pass-lost", false).await;
        let dir = n.dir.join("nostr").join("alice@example.org");
        let epoch = astro_dav::auth::token_epoch(&n.db, &alice).await;
        // Le fichier préparé disparaît avant le renommage : le `.pass` en place n'a pas son identité.
        let (tmp, target, fid) = stage_pass(&dir, "730518", "dd".repeat(16).as_str()).unwrap();
        std::fs::remove_file(&tmp).unwrap();
        pending(&n, &alice, &tmp, &target, &fid).await;
        n.backup.pass_gc(now()).await;
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "482193\n", "ancien PASS, rien d'annoncé à tort");
        let (v, _) = n.backup.kv_get(PASS_APPLY, &alice).await.unwrap(); // opération gardée
        assert!(v.contains("lost"), "{v}");
        assert_eq!(astro_dav::auth::token_epoch(&n.db, &alice).await, epoch, "la reprise ne rejoue pas la transaction");
        // Signalé une fois : les passages suivants ne réessaient pas.
        let (_, at) = n.backup.kv_get(PASS_APPLY, &alice).await.unwrap();
        n.backup.pass_gc(now() + 5).await;
        assert_eq!(n.backup.kv_get(PASS_APPLY, &alice).await.unwrap().1, at);
        // Après 30 jours, la trace est effacée.
        n.backup.pass_gc(now() + 31 * 86_400).await;
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.is_none());

        // Ancienne entrée sans identité de fichier, préparé absent : perdu aussi, jamais « déjà installé ».
        pending(&n, &alice, &tmp, &target, "").await;
        n.backup.pass_gc(now()).await;
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.unwrap().0.contains("lost"));
        n.backup.kv_del(PASS_APPLY, &alice).await;
        // Fichier préparé remplacé par un autre (autre identité) : jamais installé.
        let (tmp3, target3, fid3) = stage_pass(&dir, "730518", "ee".repeat(16).as_str()).unwrap();
        std::fs::remove_file(&tmp3).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50)); // recréé plus tard, au-delà de la granularité des dates
        std::fs::write(&tmp3, "111111\n").unwrap();
        pending(&n, &alice, &tmp3, &target3, &fid3).await;
        n.backup.pass_gc(now()).await;
        assert_eq!(std::fs::read_to_string(dir.join(".pass")).unwrap(), "482193\n");
        assert!(n.backup.kv_get(PASS_APPLY, &alice).await.unwrap().0.contains("lost"));
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    #[tokio::test]
    async fn an_incomplete_search_or_a_failing_derived_base_is_never_taken_for_done() {
        use std::os::unix::fs::PermissionsExt as _;
        let base = std::env::temp_dir().join(format!("astro-pass-derived-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let origin = base.join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::write(origin.join(".pass"), "482193\n").unwrap();
        let target = std::fs::canonicalize(origin.join(".pass")).unwrap();
        let root = base.join("zen1/nostr");
        let acc = root.join("alice@example.org");
        std::fs::create_dir_all(&acc).unwrap();
        std::os::unix::fs::symlink(&target, acc.join(".pass")).unwrap();
        std::fs::write(acc.join("HEX"), format!("{}\n", "a1".repeat(32))).unwrap();
        let db = std::sync::Arc::new(astro_db::Db::open(&base.join("zen1.db"), 2).unwrap());

        // Plan sans dossier de comptes : rien à couper, c'est un succès légitime.
        assert_eq!(finish_derived(vec![(db.clone(), base.join("absent"))], &target).await, Ok(0));
        // Tout va bien : un compte coupé.
        assert_eq!(finish_derived(vec![(db.clone(), root.clone())], &target).await, Ok(1));
        // Dossier de comptes illisible : recherche incomplète, pas « aucun compte ».
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = finish_derived(vec![(db.clone(), root.clone())], &target).await;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(unreadable.unwrap_err().starts_with("recherche incomplète"));
        // Compte lié sans clé lisible : incomplet aussi.
        std::fs::remove_file(acc.join("HEX")).unwrap();
        assert!(finish_derived(vec![(db.clone(), root.clone())], &target).await.is_err());
        std::fs::write(acc.join("HEX"), format!("{}\n", "a1".repeat(32))).unwrap();
        // Base dérivée qui refuse d'écrire (injection : table des générations retirée).
        db.writer().execute("DROP TABLE kv", vec![]).await.unwrap();
        let refused = finish_derived(vec![(db.clone(), root.clone())], &target).await;
        assert!(refused.unwrap_err().starts_with("connexions non coupées"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn the_accounts_of_a_derived_uplanet_that_share_the_pass_lose_their_old_sessions_too() {
        let base = std::env::temp_dir().join(format!("astro-pass-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let origin = base.join("origin").join("alice@example.org");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::write(origin.join(".pass"), "482193\n").unwrap();
        let target = std::fs::canonicalize(origin.join(".pass")).unwrap();
        // UPlanet Ẑen dérivée : Alice (`.pass` lié) et Bob (son propre `.pass`).
        let root = base.join("zen1").join("nostr");
        let (alice, bob) = ("a1".repeat(32), "b0".repeat(32));
        for (who, hex, linked) in [("alice@example.org", &alice, true), ("bob@example.org", &bob, false)] {
            let d = root.join(who);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("HEX"), format!("{hex}\n")).unwrap();
            if linked {
                std::os::unix::fs::symlink(&target, d.join(".pass")).unwrap();
            } else {
                std::fs::write(d.join(".pass"), "482193\n").unwrap();
            }
        }
        let db = std::sync::Arc::new(astro_db::Db::open(&base.join("zen1.db"), 2).unwrap());
        let found = linked_accounts(&[(db.clone(), root)], &target).unwrap();
        assert_eq!(found.iter().map(|(_, h)| h.as_str()).collect::<Vec<_>>(), vec![alice.as_str()], "seul le compte lié, même PASS identique ailleurs");
        let before = astro_dav::auth::token_epoch(&db, &alice).await;
        db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('pass_guard', ?1, '{\"fails\":5}', 1)", vec![alice.clone().into()]).await.unwrap();
        close_sessions(&db, &alice).await.unwrap();
        assert_eq!(astro_dav::auth::token_epoch(&db, &alice).await, before + 1);
        assert_eq!(astro_dav::auth::token_epoch(&db, &bob).await, 0, "Bob n'est pas touché");
        let a = alice.clone();
        let guard = db.readers().read(move |c| Ok(c.query_row("SELECT value FROM kv WHERE scope = 'pass_guard' AND key = ?1", [&a], |r| r.get::<_, String>(0)).optional()?)).await.unwrap();
        assert!(guard.is_none(), "verrouillage levé dans le plan dérivé");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn only_a_guardian_named_before_the_request_or_the_captain_may_confirm() {
        let (n, alice, shares) = station("pass-who", false).await;
        let p1 = shares[0].to_text();
        // Pas de gardien, pas de Capitaine : personne.
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        assert!(view["validators"].as_array().unwrap().is_empty());
        assert!(call(&n, None, json!({ "op": "ask", "card": p1, "to": "00".repeat(16) })).await.is_err());
        // Un ami réciproque sans mandat (accord sans part confiée) ne compte pas.
        n.db.writer().execute("INSERT INTO backup_pacts(owner_hex, host_hex, status, quota_bytes, enabled, asked_at) VALUES (?1, ?2, 'accepted', 1, 1, 1)", vec![alice.clone().into(), hex(&BOB).into()]).await.unwrap();
        assert!(call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap()["validators"].as_array().unwrap().is_empty());
        // Un Capitaine arrive : il peut confirmer pour un membre.
        n.db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'cap@example.org', 1)", vec!["cd".repeat(32).into()]).await.unwrap();
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "captain") })).await.unwrap();
        // Un gardien désigné PENDANT la demande n'est pas proposé.
        n.db.writer().execute("UPDATE backup_pacts SET decided_at = ?1 WHERE host_hex = ?2", vec![(now() + 5).into(), hex(&BOB).into()]).await.unwrap();
        n.backup.kv_put(SHARE_SENT, &format!("{alice}:{}", hex(&BOB)), "fp", now()).await;
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        assert!(view["validators"].as_array().unwrap().iter().all(|v| v["role"] == "captain"), "nouveau gardien écarté : {view}");
        // Le Capitaine confirme depuis son espace.
        call(&n, Some(&"cd".repeat(32)), json!({ "op": "answer", "owner": alice, "accept": true })).await.unwrap();
        assert_eq!(call(&n, None, json!({ "op": "status", "card": p1 })).await.unwrap()["status"], "approved");
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    #[tokio::test]
    async fn a_captain_needs_two_distinct_guardians_and_cannot_confirm_for_himself() {
        let (n, alice, shares) = station("pass-captain", true).await;
        let p1 = shares[0].to_text();
        guardian(&n, &alice, &BOB).await;
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        assert_eq!(view["need"], 2);
        assert!(view["validators"].as_array().unwrap().iter().all(|v| v["role"] == "guardian"), "le Capitaine ne se confirme pas lui-même");
        call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.unwrap();
        call(&n, Some(&hex(&BOB)), json!({ "op": "answer", "owner": alice, "accept": true })).await.unwrap();
        // Une seule confirmation : insuffisant ; la même deux fois ne compte qu'une fois.
        assert_eq!(call(&n, None, json!({ "op": "status", "card": p1 })).await.unwrap()["status"], "waiting");
        let id = n.backup.pass_session(&alice).await.unwrap().id;
        n.backup.pass_apply(&alice, &hex(&BOB), &id, true, now()).await;
        assert!(call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })).await.is_err());
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    #[tokio::test]
    async fn expired_requests_and_late_or_foreign_answers_do_nothing_and_the_owner_can_cancel() {
        let (n, alice, shares) = station("pass-expire", false).await;
        let p1 = shares[0].to_text();
        guardian(&n, &alice, &BOB).await;
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.unwrap();
        let s = n.backup.pass_session(&alice).await.unwrap();
        // Mauvais identifiant de demande, validateur non sollicité : ignorés.
        n.backup.pass_apply(&alice, &hex(&BOB), &"ff".repeat(16), true, now()).await;
        n.backup.pass_apply(&alice, &hex(&CAROL), &s.id, true, now()).await;
        assert_eq!(call(&n, None, json!({ "op": "status", "card": p1 })).await.unwrap()["status"], "waiting");
        // Réponse après 30 minutes : refusée.
        n.backup.pass_apply(&alice, &hex(&BOB), &s.id, true, now() + PASS_REQUEST_SECS).await;
        assert_eq!(n.backup.pass_session(&alice).await.unwrap().ok.len(), 0);
        // Confirmation donnée, mais PASS choisi après 10 minutes : refusé.
        n.backup.pass_apply(&alice, &hex(&BOB), &s.id, true, now()).await;
        assert!(n.backup.pass_reset(None, &json!({ "op": "set", "card": p1, "pass": "730518" }), now() + PASS_APPROVAL_SECS + 1).await.is_err());
        // Le titulaire, connecté, annule : la demande disparaît chez Bob aussi.
        call(&n, Some(&alice), json!({ "op": "cancel" })).await.unwrap();
        assert!(n.backup.pass_session(&alice).await.is_none());
        assert!(n.backup.pass_status(&hex(&BOB), now()).await.1.is_empty());
        assert!(call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })).await.is_err());
        // Trois demandes par jour au plus.
        for _ in 0..2 {
            call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.unwrap();
            call(&n, Some(&alice), json!({ "op": "cancel" })).await.unwrap();
        }
        assert!(call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.is_err());
        let _ = std::fs::remove_dir_all(&n.dir);
    }

    #[tokio::test]
    async fn a_guardian_on_another_station_confirms_without_any_share_leaving_and_a_refusal_warns_the_captain() {
        let (n, alice, shares) = station("pass-remote", false).await;
        let (carol, node_hex, p1) = (hex(&CAROL), hex(&NODE_NEW), shares[0].to_text());
        guardian(&n, &alice, &CAROL).await;
        let host = node("pass-remote-h", &[(&CAROL, "carol@example.org")], &[], "12D3KooWPassHost", None, None).await;
        accept_pact(&host.db, &ALICE, &CAROL).await;
        host.backup.kv_put(SHARE_HELD, &format!("{carol}:{alice}"), &shares[2].to_text(), now()).await;

        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.unwrap();
        let sent = n.outbox.0.lock().unwrap().clone();
        let opened = nip59::unwrap(&CAROL, &sent[0].1).unwrap();
        assert_eq!((opened.sender.as_str(), tag(&opened.rumor.tags, "op")), (node_hex.as_str(), Some("pass-reset-request")));
        assert!(!opened.rumor.content.contains("astro-share") && !opened.rumor.tags.iter().flatten().any(|t| t.contains("astro-share")), "la carte ne quitte pas la station");

        // Chez Carol : la demande attend. Une demande pour un compte dont elle ne garde rien reste muette.
        pump(&n, &host).await;
        host.backup.poll_once(now()).await;
        assert_eq!(host.backup.pass_status(&carol, now()).await.1.len(), 1);
        let forged = rescue_rumor(&NODE_NEW, &carol, vec![vec!["op".into(), "pass-reset-request".into()], vec!["owner".into(), "ee".repeat(32)], vec!["id".into(), "ab".repeat(16)]], "");
        inject(&host, forged).await;
        host.backup.poll_once(now()).await;
        assert_eq!(host.backup.pass_status(&carol, now()).await.1.len(), 1);

        // Un inconnu ne peut pas confirmer à la place de Carol.
        let id = n.backup.pass_session(&alice).await.unwrap().id;
        inject(&n, rescue_rumor(&BOB, &node_hex, vec![vec!["op".into(), "pass-reset-approved".into()], vec!["owner".into(), alice.clone()], vec!["id".into(), id.clone()]], "")).await;
        n.backup.poll_once(now()).await;
        assert_eq!(call(&n, None, json!({ "op": "status", "card": p1 })).await.unwrap()["status"], "waiting");

        // Carol confirme : sa réponse ne porte aucune part.
        host.backup.pass_reset(Some(&carol), &json!({ "op": "answer", "owner": alice, "accept": true }), now()).await.unwrap();
        let reply = host.outbox.0.lock().unwrap()[0].clone();
        assert_eq!(reply.0, node_hex);
        let r = nip59::unwrap(&NODE_NEW, &reply.1).unwrap().rumor;
        assert_eq!((tag(&r.tags, "op"), r.content.as_str()), (Some("pass-reset-approved"), ""));
        pump(&host, &n).await;
        n.backup.poll_once(now()).await;
        assert_eq!(call(&n, None, json!({ "op": "status", "card": p1 })).await.unwrap()["status"], "approved");
        call(&n, None, json!({ "op": "set", "card": p1, "pass": "730518" })).await.unwrap();

        // Une autre fois, Carol ne reconnaît pas l'appel : refus, Capitaine de Carol alerté, aucun PASS possible.
        let view = call(&n, None, json!({ "op": "check", "card": p1 })).await.unwrap();
        call(&n, None, json!({ "op": "ask", "card": p1, "to": id_of(&view, "guardian") })).await.unwrap();
        pump(&n, &host).await;
        host.backup.poll_once(now()).await;
        host.backup.pass_reset(Some(&carol), &json!({ "op": "answer", "owner": alice, "accept": false }), now()).await.unwrap();
        let (log, _) = host.backup.activity.subscribe(0);
        assert!(log.iter().any(|a| a.message.contains("usurpation") && a.audience == Audience::Captain));
        pump(&host, &n).await;
        n.backup.poll_once(now()).await;
        assert!(call(&n, None, json!({ "op": "set", "card": p1, "pass": "604172" })).await.is_err());
        for d in [n.dir, host.dir] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
