//! **Dépenses de la coopérative** : payer avec `TREASURY`, `RND`, `ASSETS` ou `IMPOT`, c'est **brûler des Ẑen** — la somme
//! revient à `UPLANETNAME_G1` (la coopérative règle la facture en euros par ailleurs : pour Âstro, c'est la dépense « Approuvée »
//! d'OpenCollective). Rien n'est brûlé sans justification, sans pièce justificative et sans l'approbation d'un quorum de Capitaines.
//!
//! **Tout est sur Nostr** (la vérité n'est pas dans la base : un `replay` retrouve tout ; la demande, les votes et la preuve sont publics, la **pièce justificative n'est lue que par les Capitaines**) : des événements kind 31903
//! (paramètres d'application, remplaçables), tous marqués de la clé de la coopérative (`u`), comme l'acceptation de la charte :
//! - `d = expense:<id>` — la **demande**, signée de son auteur (un membre ou un Capitaine) : portefeuille (`wallet`), montant en
//!   centimes de Ẑen (`cents`), justification (contenu) et **document réservé aux Capitaines** (`a` = `30023:<auteur>:<d>` ou
//!   `note:<id>` : facture, ticket de caisse…) ;
//! - `d = expense-vote:<id>` — le **vote** d'un Capitaine (`vote` = `approve` | `reject`), qui porte l'empreinte `x` de la demande
//!   qu'il a lue : si l'auteur modifie la demande après coup, les votes ne comptent plus ;
//! - `d = expense-paid:<id>` — la **preuve de brûlage**, signée de la clé de la coopérative (elle est suivie par le crawl : toutes
//!   les stations la voient, c'est ce qui empêche un second brûlage).
//!
//! **Quorum** : sous trois Capitaines, un seul suffit ; à partir de trois, la majorité, avec **au moins trois** approbations. Dès
//! que trois Capitaines votent, l'auteur de la demande ne vote pas (sous trois, il peut : sinon un Capitaine seul serait bloqué).
//! Une demande est rejetée quand les refus rendent le quorum impossible.
//!
//! **Brûlage** : par la station de tour du rôle [`ROLE_EXPENSES`] ([`crate::roles`] : titulaire le lundi, suppléantes mardi et
//! mercredi). Les garde-fous sont ceux des autres virements : jamais la réserve de 1 Ğ1, une marque écrite **avant** la signature,
//! une issue inconnue jamais rejouée, un solde insuffisant laisse la dépense approuvée en attente (le Capitaine est prévenu). Le
//! brûlage n'est pas définitif : `UPLANETNAME_G1` reste sous la garde de la coopérative (si OpenCollective rejette ensuite la
//! dépense, le maître renvoie la somme).
//!
//! Tout montant est un entier de centimes de Ẑen, multiple de [`ZEN_PER_G1`] (1 Ẑ = 0,1 Ğ1 : un centime de Ğ1 vaut dix centimes de Ẑ).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use astro_core::week::iso_week;
use astro_core::{ActivityBus, Audience};
use astro_crypto::KeySource;
use astro_db::Db;
use astro_duniter::{Amount, Chain, ChainError, TransferMode};
use astro_nostr_proto::{UnsignedEvent, kind};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::coop_config;
use crate::coop_wallets::Wallets;
use crate::register::PublishFn;
use crate::roles::Roles;
use crate::station::{RESERVE_G1_CENTS, ZEN_PER_G1};

/// Préfixes des `d-tag`.
pub const D_REQUEST: &str = "expense:";
/// Vote d'un Capitaine.
pub const D_VOTE: &str = "expense-vote:";
/// Preuve de brûlage.
pub const D_PAID: &str = "expense-paid:";
/// Section du blog où vit le document d'une demande (étiquette `t` de l'article).
pub const BLOG_SECTION: &str = "depenses";
/// Document sous forme de note (kind 1) avec un lien : `note:<id de l'événement>`.
pub const NOTE_PREFIX: &str = "note:";
/// Portefeuilles qui peuvent payer.
pub const WALLETS: [&str; 4] = ["TREASURY", "RND", "ASSETS", "IMPOT"];
/// Rôle de la station qui brûle.
pub const ROLE_EXPENSES: &str = "EXPENSES";
/// Stations qui ont un tour de service (lundi, mardi, mercredi), comme [`crate::intrusion_sweep`].
pub const TURNS: usize = 3;
/// Justification : longueur maximale.
pub const MOTIVE_MAX: usize = 2_000;
/// Espace `kv` des marques de brûlage.
pub const SCOPE: &str = "expense_pay";
const EVERY: Duration = Duration::from_secs(15 * 60);

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Approbations nécessaires pour `eligible` Capitaines : un seul sous trois, sinon la majorité, trois au moins.
pub fn quorum(eligible: usize) -> usize {
    if eligible < 3 { 1 } else { (eligible / 2 + 1).max(3) }
}

/// État d'une dépense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// En attente de votes.
    Pending,
    /// Le quorum a approuvé ; le brûlage n'est pas encore fait.
    Approved,
    /// Les refus rendent le quorum impossible.
    Rejected,
    /// Brûlée : la preuve est publiée.
    Paid,
}

impl Status {
    /// Mot de l'API.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Paid => "paid",
        }
    }
}

/// Une dépense, avec le décompte de ses votes.
#[derive(Debug, Clone)]
pub struct Expense {
    /// Identifiant (16 hexadécimaux).
    pub id: String,
    /// Clé de l'auteur de la demande.
    pub requester: String,
    /// Portefeuille débité.
    pub wallet: String,
    /// Montant en centimes de Ẑen.
    pub zen_cents: u64,
    /// Justification.
    pub motive: String,
    /// Document justificatif (réservé aux Capitaines) : `30023:<auteur>:<d>` ou `note:<id>`.
    pub doc: String,
    /// Date de la demande.
    pub at: u64,
    /// Empreinte de la demande (ce que les votes ont lu).
    pub hash: String,
    /// Capitaines qui peuvent voter.
    pub eligible: usize,
    /// Approbations nécessaires.
    pub quorum: usize,
    /// Capitaines qui approuvent.
    pub approvals: Vec<String>,
    /// Capitaines qui refusent.
    pub rejections: Vec<String>,
    /// État.
    pub status: Status,
    /// Bloc du brûlage, quand la preuve est publiée.
    pub block: Option<String>,
}

impl Expense {
    /// Vue publique : la demande, les votes et la preuve sont publics ; le document n'est que désigné (son lien est ajouté par
    /// [`Expenses::handle`] pour un Capitaine ou pour l'auteur seulement).
    pub fn to_json(&self) -> Value {
        json!({ "id": self.id, "requester": self.requester, "wallet": self.wallet, "zen_cents": self.zen_cents, "motive": self.motive, "doc": self.doc,
                "at": self.at, "eligible": self.eligible, "quorum": self.quorum, "approvals": self.approvals, "rejections": self.rejections,
                "status": self.status.label(), "block": self.block })
    }
}

/// Empreinte de ce que les Capitaines lisent : changer l'un de ces champs invalide les votes déjà donnés.
fn hash_of(wallet: &str, zen_cents: u64, doc: &str, motive: &str) -> String {
    let mut h = Sha256::new();
    for part in [wallet, &zen_cents.to_string(), doc, motive] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    hex::encode(h.finalize())
}

fn tag<'a>(tags: &'a [Vec<String>], name: &str) -> Option<&'a str> {
    tags.iter().find(|t| t.first().map(String::as_str) == Some(name)).and_then(|t| t.get(1)).map(String::as_str)
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

struct Raw {
    pubkey: String,
    at: u64,
    d: String,
    tags: Vec<Vec<String>>,
    content: String,
}

/// Les opérations de l'interface : `(clé du compte, opération, corps)` → réponse ([`Expenses::handle`]).
pub type ExpensesFn = Arc<dyn Fn(String, &'static str, Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send>> + Send + Sync>;

/// Emplacement rempli quand le service est construit (le démon l'assemble avant l'interface, qui le lit à la demande).
pub type ExpensesSlot = Arc<std::sync::OnceLock<ExpensesFn>>;

/// Les dépenses de la coopérative `uplanet_name`, lues dans les événements.
pub struct Expenses<C: Chain> {
    db: Arc<Db>,
    uplanet_name: String,
    keys: Arc<dyn KeySource>,
    publish: PublishFn,
    chain: Arc<C>,
    wallets: Arc<Wallets>,
    roles: Arc<Roles>,
    activity: ActivityBus,
}

impl<C: Chain> Expenses<C> {
    /// Service signant les demandes et les votes avec `keys`, publiant par `publish`, brûlant avec `wallets` sur `chain`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(db: Arc<Db>, uplanet_name: String, keys: Arc<dyn KeySource>, publish: PublishFn, chain: Arc<C>, wallets: Arc<Wallets>, roles: Arc<Roles>, activity: ActivityBus) -> Self {
        Self { db, uplanet_name, keys, publish, chain, wallets, roles, activity }
    }

    fn alert(&self, text: String) {
        self.activity.publish_to(Audience::Captain, "alert", "expenses", text, None);
    }

    async fn raw(&self, prefix: &'static str) -> Result<Vec<Raw>, String> {
        self.db
            .readers()
            .read(move |c| {
                let mut st = c.prepare("SELECT pubkey, created_at, d_tag, tags, content FROM nostr_events WHERE kind = ?1 AND d_tag LIKE ?2 ORDER BY created_at")?;
                let rows = st
                    .query_map(rusqlite::params![kind::APP_PARAMS, format!("{prefix}%")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .map_err(|e| e.to_string())
            .map(|rows| rows.into_iter().map(|(pubkey, at, d, tags, content)| Raw { pubkey, at: u64::try_from(at).unwrap_or(0), d, tags: serde_json::from_str(&tags).unwrap_or_default(), content }).collect())
    }

    /// (Capitaines connus, membres connus) : seules leurs signatures comptent.
    async fn people(&self) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
        self.db
            .readers()
            .read(|c| {
                let mut st = c.prepare("SELECT hex, role FROM identities WHERE role IN ('captain', 'multipass')")?;
                let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .map_err(|e| e.to_string())
            .map(|rows| {
                let captains: BTreeSet<String> = rows.iter().filter(|(_, r)| r == "captain").map(|(h, _)| h.clone()).collect();
                let known = rows.into_iter().map(|(h, _)| h).collect();
                (captains, known)
            })
    }

    /// Toutes les dépenses de la coopérative, la plus récente d'abord, avec leurs votes comptés.
    pub async fn list(&self) -> Result<Vec<Expense>, String> {
        let (_, coop_hex) = coop_config::coop_keys(&self.uplanet_name)?;
        let (captains, known) = self.people().await?;
        let votes = self.raw(D_VOTE).await?;
        let paid = self.raw(D_PAID).await?;
        let mut out: Vec<Expense> = Vec::new();
        for r in self.raw(D_REQUEST).await? {
            let Some(id) = r.d.strip_prefix(D_REQUEST).filter(|i| valid_id(i)) else { continue };
            let (Some(wallet), Some(cents), Some(doc)) = (tag(&r.tags, "wallet").filter(|w| WALLETS.contains(w)), tag(&r.tags, "cents").and_then(|c| c.parse::<u64>().ok()).filter(|c| *c > 0 && c % ZEN_PER_G1 == 0), tag(&r.tags, "a").filter(|a| a.starts_with("30023:") || a.starts_with(NOTE_PREFIX))) else { continue };
            if tag(&r.tags, "u") != Some(coop_hex.as_str()) || !known.contains(&r.pubkey) {
                continue;
            }
            let hash = hash_of(wallet, cents, doc, &r.content);
            // Dès que trois Capitaines votent, l'auteur ne vote pas ; sous trois, il le peut (un Capitaine seul n'est pas bloqué).
            let eligible: BTreeSet<&String> = if captains.len() >= 3 { captains.iter().filter(|c| **c != r.pubkey).collect() } else { captains.iter().collect() };
            let (mut approvals, mut rejections) = (Vec::new(), Vec::new());
            for v in votes.iter().filter(|v| v.d == format!("{D_VOTE}{id}") && eligible.contains(&v.pubkey) && tag(&v.tags, "u") == Some(coop_hex.as_str()) && tag(&v.tags, "x") == Some(hash.as_str())) {
                match tag(&v.tags, "vote") {
                    Some("approve") => approvals.push(v.pubkey.clone()),
                    Some("reject") => rejections.push(v.pubkey.clone()),
                    _ => {}
                }
            }
            let (n, q) = (eligible.len(), quorum(eligible.len()));
            let burnt = paid.iter().find(|p| p.d == format!("{D_PAID}{id}") && p.pubkey == coop_hex && tag(&p.tags, "x") == Some(hash.as_str()));
            let status = if burnt.is_some() {
                Status::Paid
            } else if approvals.len() >= q {
                Status::Approved
            } else if n > 0 && rejections.len() > n.saturating_sub(q) {
                Status::Rejected
            } else {
                Status::Pending
            };
            out.push(Expense { id: id.to_owned(), requester: r.pubkey.clone(), wallet: wallet.to_owned(), zen_cents: cents, motive: r.content.clone(), doc: doc.to_owned(), at: r.at, hash, eligible: n, quorum: q, approvals, rejections, status, block: burnt.and_then(|p| tag(&p.tags, "block").map(str::to_owned)) });
        }
        out.sort_by(|a, b| b.at.cmp(&a.at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn latest_at(&self, pubkey: &str, d: &str) -> u64 {
        let (p, d) = (pubkey.to_owned(), d.to_owned());
        self.db.readers().read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT created_at FROM nostr_events WHERE kind = ?1 AND pubkey = ?2 AND d_tag = ?3", rusqlite::params![kind::APP_PARAMS, p, d], |r| r.get::<_, i64>(0)))?)).await.ok().flatten().map_or(0, |v| u64::try_from(v).unwrap_or(0))
    }

    /// Le document existe-t-il, est-il de `author` et **réservé** (NIP-70 `["-"]` : le relai ne le livre qu'à ceux que l'auteur
    /// désigne, le site public ne le montre jamais) ? Deux formes :
    /// - `30023:<auteur>:<d>` : un **article** du blog, réservé (par exemple « À la carte » ou « Mes amis ») ;
    /// - `note:<id>` : une **note** (kind 1) de l'auteur, réservée, avec un lien (`https://…`) vers la pièce.
    async fn document_exists(&self, author: &str, doc: &str) -> bool {
        let a = author.to_owned();
        if let Some(id) = doc.strip_prefix(NOTE_PREFIX) {
            let id = id.to_owned();
            return self
                .db
                .readers()
                .read(move |c| {
                    Ok(c.query_row(
                        "SELECT COUNT(*) FROM nostr_events e WHERE e.kind = ?1 AND e.pubkey = ?2 AND e.id = ?3 AND e.content LIKE '%https://%' AND e.tags LIKE '%[\"-\"]%'",
                        rusqlite::params![kind::TEXT_NOTE, a, id],
                        |r| r.get::<_, i64>(0),
                    )?)
                })
                .await
                .unwrap_or(0)
                > 0;
        }
        let mut parts = doc.splitn(3, ':');
        let (Some("30023"), Some(pubkey), Some(d)) = (parts.next(), parts.next(), parts.next()) else { return false };
        if pubkey != author {
            return false;
        }
        let d = d.to_owned();
        self.db
            .readers()
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM nostr_events e WHERE e.kind = ?1 AND e.pubkey = ?2 AND e.d_tag = ?3 AND e.tags LIKE '%[\"-\"]%'",
                    rusqlite::params![kind::LONG_FORM, a, d],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap_or(0)
            > 0
    }

    /// Le lien (`https://…`) d'un document sous forme de note, pour l'afficher ; `None` pour un article du blog.
    async fn note_link(&self, doc: &str) -> Option<String> {
        let id = doc.strip_prefix(NOTE_PREFIX)?.to_owned();
        let content: String = self.db.readers().read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT content FROM nostr_events WHERE id = ?1 AND kind = ?2", rusqlite::params![id, kind::TEXT_NOTE], |r| r.get::<_, String>(0)))?)).await.ok().flatten()?;
        content.split_whitespace().find(|w| w.starts_with("https://")).map(|w| w.chars().take(500).collect())
    }

    /// Publie, au nom de `author`, la note **réservée aux Capitaines** qui porte le lien de la pièce ; rend `note:<id>`. Réservée =
    /// NIP-70 `["-"]` et un `p` par Capitaine : le relai ne la livre qu'à eux (et à l'auteur), le site public ne la montre jamais.
    async fn publish_note(&self, author: &str, motive: &str, link: &str) -> Result<String, String> {
        if !link.starts_with("https://") || link.chars().count() > 500 || link.chars().any(char::is_whitespace) {
            return Err("le lien vers la pièce doit commencer par https:// (sans espace)".into());
        }
        let secret = self.keys.secret(author).ok_or("clé de l'auteur absente de cette station")?;
        let (captains, _) = self.people().await?;
        let mut tags = vec![vec!["-".to_owned()], vec!["t".into(), BLOG_SECTION.into()]];
        tags.extend(captains.iter().filter(|c| c.as_str() != author).map(|c| vec!["p".to_owned(), c.clone()]));
        let event = UnsignedEvent { created_at: now(), kind: kind::TEXT_NOTE, tags, content: format!("Justificatif de dépense : {}\n{link}", motive.trim()) }.sign(&secret).map_err(|e| e.to_string())?;
        let id = event.id.clone();
        (self.publish)(event).await.map_err(|e| format!("pièce non publiée : {e}"))?;
        Ok(format!("{NOTE_PREFIX}{id}"))
    }

    /// Dépose une demande, signée de `requester` (dont la clé est tenue ici). `doc` : `30023:<requester>:<d>` (article réservé) ou
    /// `note:<id>` (note réservée avec un lien).
    pub async fn submit(&self, requester: &str, wallet: &str, zen_cents: u64, motive: &str, doc: &str) -> Result<Value, String> {
        let motive = motive.trim();
        if !WALLETS.contains(&wallet) {
            return Err(format!("portefeuille inconnu : {wallet} (TREASURY, RND, ASSETS ou IMPOT)"));
        }
        if zen_cents == 0 || zen_cents % ZEN_PER_G1 != 0 {
            return Err("le montant doit être positif et un multiple de 0,10 Ẑ (un centime de Ğ1)".into());
        }
        if motive.is_empty() || motive.chars().count() > MOTIVE_MAX {
            return Err(format!("la justification est obligatoire ({MOTIVE_MAX} caractères au plus)"));
        }
        let (_, known) = self.people().await?;
        if !known.contains(requester) {
            return Err("auteur inconnu de cette UPlanet".into());
        }
        if !self.document_exists(requester, doc).await {
            return Err("le document justificatif est obligatoire et doit être réservé (jamais public) : un article ou une note de votre blog, ou un lien vers la facture ou le ticket de caisse".into());
        }
        let secret = self.keys.secret(requester).ok_or("clé de l'auteur absente de cette station")?;
        let (_, coop_hex) = coop_config::coop_keys(&self.uplanet_name)?;
        let at = now();
        let id: String = hex::encode(Sha256::digest(format!("{requester}|{wallet}|{zen_cents}|{doc}|{motive}|{at}").as_bytes())).chars().take(16).collect();
        let tags = vec![vec!["d".into(), format!("{D_REQUEST}{id}")], vec!["u".into(), coop_hex], vec!["wallet".into(), wallet.into()], vec!["cents".into(), zen_cents.to_string()], vec!["a".into(), doc.into()]];
        let event = UnsignedEvent { created_at: at, kind: kind::APP_PARAMS, tags, content: motive.to_owned() }.sign(&secret).map_err(|e| e.to_string())?;
        (self.publish)(event).await.map_err(|e| format!("demande non publiée : {e}"))?;
        Ok(json!({ "id": id, "wallet": wallet, "zen_cents": zen_cents }))
    }

    /// Un Capitaine (dont la clé est tenue ici) approuve ou refuse la demande `id`, telle qu'elle est lue maintenant.
    pub async fn vote(&self, captain: &str, id: &str, approve: bool) -> Result<Value, String> {
        let expense = self.list().await?.into_iter().find(|e| e.id == id).ok_or("demande inconnue")?;
        if expense.status == Status::Paid {
            return Err("dépense déjà brûlée".into());
        }
        let (captains, _) = self.people().await?;
        if !captains.contains(captain) || (captains.len() >= 3 && captain == expense.requester) {
            return Err("seuls les Capitaines votent, et l'auteur d'une demande ne vote pas la sienne (dès trois Capitaines)".into());
        }
        let secret = self.keys.secret(captain).ok_or("clé du Capitaine absente de cette station")?;
        let (_, coop_hex) = coop_config::coop_keys(&self.uplanet_name)?;
        let d = format!("{D_VOTE}{id}");
        let at = now().max(self.latest_at(captain, &d).await + 1);
        let tags = vec![vec!["d".into(), d], vec!["u".into(), coop_hex], vec!["x".into(), expense.hash.clone()], vec!["vote".into(), if approve { "approve" } else { "reject" }.into()]];
        let event = UnsignedEvent { created_at: at, kind: kind::APP_PARAMS, tags, content: String::new() }.sign(&secret).map_err(|e| e.to_string())?;
        (self.publish)(event).await.map_err(|e| format!("vote non publié : {e}"))?;
        Ok(json!({ "id": id, "vote": if approve { "approve" } else { "reject" } }))
    }

    async fn mark(&self, id: &str) -> Option<String> {
        let k = id.to_owned();
        self.db.readers().read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![SCOPE, k], |r| r.get::<_, String>(0)))?)).await.ok().flatten()
    }

    async fn set_mark(&self, id: &str, value: Option<&str>) {
        let w = self.db.writer();
        let r = match value {
            Some(v) => w.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![SCOPE.to_owned().into(), id.to_owned().into(), v.to_owned().into(), i64::try_from(now()).unwrap_or(0).into()]).await,
            None => w.execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![SCOPE.to_owned().into(), id.to_owned().into()]).await,
        };
        if let Err(e) = r {
            self.alert(format!("dépense {id} : marque non écrite ({e})"));
        }
    }

    /// Publie la preuve de brûlage, signée de la clé de la coopérative.
    async fn publish_paid(&self, e: &Expense, block: &str) -> Result<(), String> {
        let (secret, coop_hex) = coop_config::coop_keys(&self.uplanet_name)?;
        let d = format!("{D_PAID}{}", e.id);
        let at = now().max(self.latest_at(&coop_hex, &d).await + 1);
        let tags = vec![vec!["d".into(), d], vec!["u".into(), coop_hex], vec!["x".into(), e.hash.clone()], vec!["wallet".into(), e.wallet.clone()], vec!["cents".into(), e.zen_cents.to_string()], vec!["block".into(), block.to_owned()]];
        let event = UnsignedEvent { created_at: at, kind: kind::APP_PARAMS, tags, content: String::new() }.sign(&secret).map_err(|x| x.to_string())?;
        (self.publish)(event).await
    }

    /// Un passage à l'instant `at` : si c'est le tour de cette station, brûle les dépenses approuvées pas encore brûlées. Rend le
    /// nombre de dépenses brûlées.
    pub async fn pay_due(&self, at: u64) -> Result<usize, String> {
        if !self.roles.my_turn(ROLE_EXPENSES, at, TURNS).await {
            return Ok(0);
        }
        let due: Vec<Expense> = self.list().await?.into_iter().filter(|e| e.status == Status::Approved).collect();
        if due.is_empty() {
            return Ok(0);
        }
        let master = self.wallets.master().await?.account();
        let mut done = 0;
        for e in due {
            match self.mark(&e.id).await.as_deref() {
                // Virement fait, preuve non publiée (publication échouée) : on republie, on ne vire jamais deux fois.
                Some(m) if m.starts_with("done:") => {
                    if let Err(why) = self.publish_paid(&e, &m["done:".len()..]).await {
                        self.alert(format!("dépense {} : brûlée mais preuve non publiée ({why}), à refaire", e.id));
                    }
                    continue;
                }
                Some(_) => continue, // `sending` ou `unknown` : le Capitaine vérifie avant de rejouer
                None => {}
            }
            let g1 = e.zen_cents / ZEN_PER_G1;
            let signer = self.wallets.signer_of(&e.wallet).await?;
            let spendable = match self.chain.balance(&signer.account()).await {
                Ok(b) => b.spendable(Amount(RESERVE_G1_CENTS)).0,
                Err(why) => return Err(format!("solde de {} illisible : {why}", e.wallet)),
            };
            if spendable < g1 {
                self.alert(format!("dépense {} approuvée mais {} ne détient que {} Ğ1 au-dessus de sa réserve : {} Ğ1 manquent, elle reste en attente", e.id, e.wallet, Amount(spendable), Amount(g1 - spendable)));
                continue;
            }
            self.set_mark(&e.id, Some("sending")).await;
            let memo = format!("UPLANET:EXPENSE>G1:{}:{}", e.id, iso_week(at));
            match self.chain.transfer(&signer, &master, Amount(g1), TransferMode::KeepAlive, Some(&memo)).await {
                Ok(out) => {
                    let block = hex::encode(out.block_hash);
                    self.set_mark(&e.id, Some(&format!("done:{block}"))).await;
                    let record = json!({ "id": e.id, "wallet": e.wallet, "zen_cents": e.zen_cents, "sent_cents": g1, "block": block });
                    let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('expense', ?1, ?2)", vec![i64::try_from(at).unwrap_or(0).into(), record.to_string().into()]).await;
                    if let Err(why) = self.publish_paid(&e, &block).await {
                        self.alert(format!("dépense {} : brûlée mais preuve non publiée ({why}), à refaire", e.id));
                    }
                    self.alert(format!("🔥 dépense approuvée brûlée : {} Ẑ de {} renvoyés vers UPLANETNAME_G1", Amount(e.zen_cents), e.wallet));
                    done += 1;
                }
                Err(ChainError::Connection(why)) => {
                    self.set_mark(&e.id, None).await; // perdu avant l'envoi : réessayable
                    return Err(format!("nœud injoignable ({why}) : brûlage de la dépense {} à refaire", e.id));
                }
                Err(ChainError::UnknownOutcome(why)) => {
                    self.set_mark(&e.id, Some("unknown")).await;
                    self.alert(format!("dépense {} : issue du brûlage inconnue ({why}) — vérifier le solde de {} avant de rejouer", e.id, e.wallet));
                }
                Err(other) => {
                    self.set_mark(&e.id, None).await;
                    return Err(format!("brûlage de la dépense {} refusé : {other}", e.id));
                }
            }
        }
        Ok(done)
    }

    /// Boucle de fond : un passage peu après le démarrage, puis toutes les 15 minutes.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut wait = Duration::from_secs(150);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            wait = EVERY;
            match self.pay_due(now()).await {
                Ok(0) => {}
                Ok(n) => println!("dépenses : {n} brûlée(s) vers UPLANETNAME_G1"),
                Err(why) => self.alert(why),
            }
        }
    }

    /// Opérations de l'interface, au nom du compte `who` (clé hexadécimale) : `list` (tout le monde : la liste est publique),
    /// `submit` (un membre dépose une demande), `vote` (un Capitaine approuve ou refuse).
    pub async fn handle(&self, who: &str, op: &str, body: &Value) -> Result<Value, String> {
        match op {
            "list" => {
                let (captains, _) = self.people().await?;
                let list = self.list().await?;
                let mut pending: BTreeMap<&str, usize> = BTreeMap::new();
                for e in list.iter().filter(|e| matches!(e.status, Status::Pending | Status::Approved)) {
                    *pending.entry(e.wallet.as_str()).or_default() += 1;
                }
                let mut rows: Vec<Value> = Vec::new();
                for e in &list {
                    let mut row = e.to_json();
                    // La pièce n'est lue que des Capitaines (et de son auteur) : aux autres, la liste dit seulement qu'elle existe.
                    row["link"] = if captains.contains(who) || who == e.requester { json!(self.note_link(&e.doc).await) } else { Value::Null };
                    rows.push(row);
                }
                Ok(json!({
                    "expenses": rows,
                    "pending": pending,
                    "captains": captains.len(),
                    // Capitaines qui manquent à la règle complète (trois approbations au moins) : sous trois, une approbation suffit.
                    "missing_captains": 3usize.saturating_sub(captains.len()),
                    // La règle telle qu'elle s'applique aujourd'hui, pour l'expliquer aux Capitaines : approbations nécessaires pour la
                    // demande d'un membre, et pour celle d'un Capitaine (qui ne vote pas la sienne dès trois Capitaines).
                    "quorum": quorum(captains.len()),
                    "quorum_own": quorum(if captains.len() >= 3 { captains.len() - 1 } else { captains.len() }),
                    "i_am_captain": captains.contains(who),
                    "section": BLOG_SECTION,
                    "wallets": WALLETS,
                }))
            }
            "submit" => {
                let wallet = body["wallet"].as_str().ok_or("portefeuille manquant")?;
                let cents = body["zen_cents"].as_u64().ok_or("montant manquant (entier de centimes de Ẑ)")?;
                let motive = body["motive"].as_str().ok_or("justification manquante")?;
                // Le document : un article du blog déjà réservé (`doc`), ou un simple lien vers la pièce (`link`), que la station
                // range alors dans une note réservée, signée du demandeur et lue des seuls Capitaines.
                let doc = match (body["doc"].as_str().filter(|d| !d.is_empty()), body["link"].as_str().filter(|l| !l.is_empty())) {
                    (Some(d), _) => d.to_owned(),
                    (None, Some(link)) => self.publish_note(who, motive, link).await?,
                    (None, None) => return Err("document justificatif manquant : un lien vers la facture ou le ticket de caisse".into()),
                };
                self.submit(who, wallet, cents, motive, &doc).await
            }
            "vote" => {
                let id = body["id"].as_str().ok_or("demande manquante")?;
                let approve = body["approve"].as_bool().ok_or("vote manquant (approve : true ou false)")?;
                self.vote(who, id, approve).await
            }
            _ => Err("opération inconnue".into()),
        }
    }

    /// L'opération [`Self::handle`] sous la forme que l'interface attend ([`ExpensesFn`]).
    pub fn port(self: Arc<Self>) -> ExpensesFn
    where
        C: 'static,
    {
        Arc::new(move |who, op, body| {
            let me = self.clone();
            Box::pin(async move { me.handle(&who, op, &body).await })
        })
    }

    /// Dépenses en attente par portefeuille : `{ TREASURY: n, … }` (pour les tuiles de la page Constellation).
    pub async fn pending_by_wallet(&self) -> BTreeMap<String, usize> {
        let mut out: BTreeMap<String, usize> = BTreeMap::new();
        for e in self.list().await.unwrap_or_default().into_iter().filter(|e| matches!(e.status, Status::Pending | Status::Approved)) {
            *out.entry(e.wallet).or_default() += 1;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astro_crypto::StaticKeySource;
    use astro_nostr_proto::Event;

    use super::*;
    use crate::hosting_fee::tests::Node;

    const UP: &str = "UPlanetTestName";
    // Lundi 2026-12-07 00:00 UTC.
    const MONDAY: u64 = 1_796_601_600;

    fn secret(n: u8) -> [u8; 32] {
        [n; 32]
    }

    fn hex_of(n: u8) -> String {
        astro_nostr_proto::pubkey_of(&secret(n)).unwrap()
    }

    struct Rig {
        dir: std::path::PathBuf,
        db: Arc<Db>,
        chain: Arc<Node>,
        svc: Expenses<Node>,
    }

    /// `captains` : clés (octets) des Capitaines ; 100 = un membre ordinaire.
    async fn rig(tag: &str, captains: &[u8]) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-expenses-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        for n in captains {
            db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', ?2, 1)", vec![hex_of(*n).into(), format!("cap{n}@ex.org").into()]).await.unwrap();
        }
        db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'membre@ex.org', 1)", vec![hex_of(100).into()]).await.unwrap();
        let mut keys = StaticKeySource::new();
        for n in captains.iter().chain([100u8].iter()) {
            keys = keys.with(secret(*n));
        }
        let db2 = db.clone();
        let publish: PublishFn = Arc::new(move |e: Event| {
            let db = db2.clone();
            Box::pin(async move { db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.map_err(|x| x.to_string()) })
        });
        let chain = Arc::new(Node { total: Mutex::new(100 + 5_000), sent: Mutex::new(Vec::new()), fail: Mutex::new(None) });
        let wallets = Arc::new(Wallets::new(UP.to_owned(), db.clone()));
        let roles = Arc::new(Roles::alone(UP.into(), "12D3KooWsolo".into()));
        let svc = Expenses::new(db.clone(), UP.into(), Arc::new(keys), publish, chain.clone(), wallets, roles, ActivityBus::new());
        Rig { dir, db, chain, svc }
    }

    /// Article du blog de `author`, réservé (NIP-70) ou public ; rend sa coordonnée.
    async fn article(r: &Rig, author: u8, d: &str, reserved: bool) -> String {
        let mut tags = vec![vec!["d".to_owned(), d.to_owned()]];
        if reserved {
            tags.push(vec!["-".to_owned()]);
        }
        let ev = UnsignedEvent { created_at: 10, kind: 30023, tags, content: "Facture n° 42".into() }.sign(&secret(author)).unwrap();
        r.db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &ev).map(|_| ())).await.unwrap();
        format!("30023:{}:{d}", hex_of(author))
    }

    /// Note (kind 1) de `author` ; rend le document `note:<id>`.
    async fn note(r: &Rig, author: u8, content: &str, reserved: bool) -> String {
        let tags: Vec<Vec<String>> = if reserved { vec![vec!["-".to_owned()]] } else { Vec::new() };
        let ev = UnsignedEvent { created_at: 11, kind: 1, tags, content: content.into() }.sign(&secret(author)).unwrap();
        let id = ev.id.clone();
        r.db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &ev).map(|_| ())).await.unwrap();
        format!("{NOTE_PREFIX}{id}")
    }

    #[tokio::test]
    async fn a_reserved_note_with_a_link_is_a_valid_document_too_and_a_public_one_is_refused() {
        let r = rig("note", &[1, 2, 3, 4]).await;
        let me = hex_of(100);
        let good = note(&r, 100, "Ticket de caisse du 3 décembre : https://exemple.org/ticket-4521.pdf", true).await;
        let no_link = note(&r, 100, "Ticket de caisse perdu", true).await;
        let public_note = note(&r, 100, "https://exemple.org/ticket.pdf", false).await;
        let theirs = note(&r, 1, "https://exemple.org/autre.pdf", true).await;
        for bad in [&no_link, &public_note, &theirs] {
            assert!(r.svc.submit(&me, "TREASURY", 1_000, "Frais", bad).await.unwrap_err().contains("document justificatif"), "{bad}");
        }
        let ok = r.svc.submit(&me, "TREASURY", 1_000, "Frais de caisse", &good).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].doc, good, "{ok}");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_interface_turns_a_link_into_a_note_for_the_captains_only_and_shows_the_link_to_them_alone() {
        let r = rig("handle", &[1, 2, 3, 4]).await;
        let me = hex_of(100);
        let bad = json!({ "wallet": "RND", "zen_cents": 1_000, "motive": "Un disque", "link": "ftp://x" });
        assert!(r.svc.handle(&me, "submit", &bad).await.unwrap_err().contains("https://"));
        assert!(r.svc.handle(&me, "submit", &json!({ "wallet": "RND", "zen_cents": 1_000, "motive": "Un disque" })).await.unwrap_err().contains("document justificatif"));
        let body = json!({ "wallet": "RND", "zen_cents": 1_000, "motive": "Un disque", "link": "https://exemple.org/facture-12.pdf" });
        let out = r.svc.handle(&me, "submit", &body).await.unwrap();
        let list = r.svc.handle(&hex_of(2), "list", &Value::Null).await.unwrap();
        assert_eq!(list["expenses"][0]["id"], out["id"]);
        assert_eq!(list["expenses"][0]["link"], "https://exemple.org/facture-12.pdf", "un Capitaine lit la pièce");
        assert_eq!(r.svc.handle(&me, "list", &Value::Null).await.unwrap()["expenses"][0]["link"], "https://exemple.org/facture-12.pdf", "son auteur aussi");
        let stranger = r.svc.handle(&hex_of(77), "list", &Value::Null).await.unwrap();
        assert!(stranger["expenses"][0]["link"].is_null() && stranger["expenses"][0]["motive"] == "Un disque", "aux autres : la demande est publique, la pièce non");
        // La note est réservée : protégée (NIP-70) et adressée à chaque Capitaine, jamais publique.
        let stored: (String, String) = r.db.readers().read(|c| Ok(c.query_row("SELECT tags, content FROM nostr_events WHERE kind = 1", [], |x| Ok((x.get(0)?, x.get(1)?)))?)).await.unwrap();
        let tags: Vec<Vec<String>> = serde_json::from_str(&stored.0).unwrap();
        assert!(tags.contains(&vec!["-".to_owned()]), "{tags:?}");
        assert_eq!(tags.iter().filter(|t| t[0] == "p").count(), 4, "un destinataire par Capitaine : {tags:?}");
        assert_eq!((list["pending"]["RND"].as_u64(), list["i_am_captain"].as_bool(), list["captains"].as_u64(), list["missing_captains"].as_u64()), (Some(1), Some(true), Some(4), Some(0)));
        assert_eq!(r.svc.handle(&me, "list", &Value::Null).await.unwrap()["i_am_captain"], false);
        r.svc.handle(&hex_of(2), "vote", &json!({ "id": out["id"], "approve": true })).await.unwrap();
        assert!(r.svc.handle(&me, "vote", &json!({ "id": out["id"], "approve": true })).await.is_err(), "un membre ne vote pas");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_list_says_how_many_captains_are_missing_below_three() {
        for (n, missing) in [(0usize, 3u64), (1, 2), (2, 1), (3, 0)] {
            let caps: Vec<u8> = (1..=n as u8).collect();
            let r = rig(&format!("missing{n}"), &caps).await;
            let list = r.svc.handle(&hex_of(100), "list", &Value::Null).await.unwrap();
            assert_eq!((list["captains"].as_u64(), list["missing_captains"].as_u64()), (Some(n as u64), Some(missing)), "{n} Capitaine(s)");
            let _ = std::fs::remove_dir_all(&r.dir);
        }
    }

    #[test]
    fn the_quorum_is_one_below_three_captains_then_the_majority_with_three_at_least() {
        assert_eq!((quorum(0), quorum(1), quorum(2)), (1, 1, 1));
        assert_eq!((quorum(3), quorum(4), quorum(5)), (3, 3, 3));
        assert_eq!((quorum(6), quorum(7), quorum(8), quorum(9)), (4, 4, 5, 5));
    }

    #[tokio::test]
    async fn a_request_needs_a_reserved_document_of_its_author_and_a_valid_amount() {
        let r = rig("doc", &[1, 2, 3, 4]).await;
        let good = article(&r, 100, "facture-42", true).await;
        let public_article = article(&r, 100, "recette", false).await;
        let theirs = article(&r, 1, "facture-du-capitaine", true).await;
        let me = hex_of(100);
        assert!(r.svc.submit(&me, "TREASURY", 1_000, "Nom de domaine", &public_article).await.unwrap_err().contains("document justificatif"), "un article public ne peut pas porter une pièce");
        assert!(r.svc.submit(&me, "TREASURY", 1_000, "Nom de domaine", &theirs).await.unwrap_err().contains("document justificatif"), "l'article d'un autre ne prouve rien");
        assert!(r.svc.submit(&me, "TREASURY", 1_000, "Nom de domaine", "30023:abc:inconnu").await.is_err());
        assert!(r.svc.submit(&me, "TREASURY", 1_005, "Nom de domaine", &good).await.unwrap_err().contains("multiple"), "un centime de Ğ1 vaut dix centimes de Ẑ");
        assert!(r.svc.submit(&me, "TREASURY", 0, "x", &good).await.is_err());
        assert!(r.svc.submit(&me, "HOSTING", 1_000, "x", &good).await.unwrap_err().contains("inconnu"));
        assert!(r.svc.submit(&me, "TREASURY", 1_000, "  ", &good).await.unwrap_err().contains("justification"));
        assert!(r.svc.submit(&hex_of(77), "TREASURY", 1_000, "x", &good).await.is_err(), "auteur inconnu");
        let ok = r.svc.submit(&me, "TREASURY", 1_000, "Nom de domaine", &good).await.unwrap();
        let list = r.svc.list().await.unwrap();
        assert_eq!((list.len(), list[0].id.as_str(), list[0].status), (1, ok["id"].as_str().unwrap(), Status::Pending));
        assert_eq!((list[0].eligible, list[0].quorum), (4, 3), "quatre Capitaines : trois approbations au moins");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn three_captains_approve_then_the_station_burns_once_and_the_proof_is_public() {
        let r = rig("burn", &[1, 2, 3, 4]).await;
        let doc = article(&r, 100, "facture-42", true).await;
        let id = r.svc.submit(&hex_of(100), "TREASURY", 2_000, "Hébergement du relai", &doc).await.unwrap()["id"].as_str().unwrap().to_owned();
        r.svc.vote(&hex_of(1), &id, true).await.unwrap();
        r.svc.vote(&hex_of(2), &id, true).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Pending, "deux approbations ne suffisent pas avec quatre Capitaines");
        assert_eq!(r.svc.pay_due(MONDAY + 60).await.unwrap(), 0, "rien n'est brûlé avant le quorum");
        assert!(r.chain.sent.lock().unwrap().is_empty());
        r.svc.vote(&hex_of(3), &id, true).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Approved);
        assert_eq!(r.svc.pay_due(MONDAY + 60).await.unwrap(), 1);
        let sent = r.chain.sent.lock().unwrap().clone();
        assert_eq!((sent.len(), sent[0].1), (1, 200), "2 000 centimes de Ẑ = 200 centimes de Ğ1");
        assert!(sent[0].2.starts_with(&format!("UPLANET:EXPENSE>G1:{id}:")), "{}", sent[0].2);
        let after = r.svc.list().await.unwrap();
        assert_eq!(after[0].status, Status::Paid);
        assert!(after[0].block.is_some());
        assert_eq!(r.svc.pay_due(MONDAY + 120).await.unwrap(), 0, "jamais deux fois");
        assert_eq!(r.chain.sent.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_requester_does_not_vote_with_three_captains_but_a_lone_captain_can() {
        let r = rig("own", &[1, 2, 3]).await;
        let doc = article(&r, 1, "facture", true).await;
        let id = r.svc.submit(&hex_of(1), "RND", 1_000, "Une carte Raspberry", &doc).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert!(r.svc.vote(&hex_of(1), &id, true).await.unwrap_err().contains("ne vote pas la sienne"));
        let e = &r.svc.list().await.unwrap()[0];
        assert_eq!((e.eligible, e.quorum), (2, 1), "l'auteur est exclu du décompte : deux votants, un seul suffit sous trois");
        r.svc.vote(&hex_of(2), &id, true).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Approved);
        let _ = std::fs::remove_dir_all(&r.dir);

        let solo = rig("solo", &[1]).await;
        let doc = article(&solo, 1, "facture", true).await;
        let id = solo.svc.submit(&hex_of(1), "ASSETS", 1_000, "Un disque", &doc).await.unwrap()["id"].as_str().unwrap().to_owned();
        solo.svc.vote(&hex_of(1), &id, true).await.unwrap();
        assert_eq!(solo.svc.list().await.unwrap()[0].status, Status::Approved, "un Capitaine seul : son approbation suffit");
        let _ = std::fs::remove_dir_all(&solo.dir);
    }

    #[tokio::test]
    async fn refusals_that_make_the_quorum_impossible_reject_and_a_changed_request_voids_the_votes() {
        let r = rig("reject", &[1, 2, 3, 4]).await;
        let doc = article(&r, 100, "facture", true).await;
        let id = r.svc.submit(&hex_of(100), "TREASURY", 1_000, "Dépense A", &doc).await.unwrap()["id"].as_str().unwrap().to_owned();
        r.svc.vote(&hex_of(1), &id, false).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Pending, "un refus sur quatre n'empêche pas trois approbations");
        r.svc.vote(&hex_of(2), &id, false).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Rejected, "deux refus sur quatre : trois approbations deviennent impossibles");
        // Un Capitaine change d'avis : son dernier vote compte.
        r.svc.vote(&hex_of(2), &id, true).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Pending);
        // L'auteur modifie sa demande (même identifiant, autre montant) : les votes portent l'ancienne empreinte et ne comptent plus.
        r.svc.vote(&hex_of(3), &id, true).await.unwrap();
        r.svc.vote(&hex_of(4), &id, true).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Approved);
        let (_, coop_hex) = coop_config::coop_keys(UP).unwrap();
        let tampered = UnsignedEvent {
            created_at: now() + 5,
            kind: kind::APP_PARAMS,
            tags: vec![vec!["d".into(), format!("{D_REQUEST}{id}")], vec!["u".into(), coop_hex], vec!["wallet".into(), "TREASURY".into()], vec!["cents".into(), "4000".into()], vec!["a".into(), doc]],
            content: "Dépense A".into(),
        }
        .sign(&secret(100))
        .unwrap();
        r.db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &tampered).map(|_| ())).await.unwrap();
        let e = &r.svc.list().await.unwrap()[0];
        assert_eq!((e.zen_cents, e.status, e.approvals.len()), (4_000, Status::Pending, 0), "montant changé : tout est à revoter");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn only_known_captains_count_and_an_underfunded_wallet_keeps_the_expense_waiting() {
        let r = rig("funds", &[1, 2, 3, 4]).await;
        let doc = article(&r, 100, "facture", true).await;
        let id = r.svc.submit(&hex_of(100), "ASSETS", 100_000, "Un serveur", &doc).await.unwrap()["id"].as_str().unwrap().to_owned();
        assert!(r.svc.vote(&hex_of(100), &id, true).await.is_err(), "un membre ne vote pas");
        // Une signature d'un inconnu publiée à la main ne compte pas non plus.
        let (_, coop_hex) = coop_config::coop_keys(UP).unwrap();
        let hash = r.svc.list().await.unwrap()[0].hash.clone();
        let stranger = UnsignedEvent { created_at: 50, kind: kind::APP_PARAMS, tags: vec![vec!["d".into(), format!("{D_VOTE}{id}")], vec!["u".into(), coop_hex], vec!["x".into(), hash], vec!["vote".into(), "approve".into()]], content: String::new() }.sign(&secret(55)).unwrap();
        r.db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &stranger).map(|_| ())).await.unwrap();
        assert_eq!(r.svc.list().await.unwrap()[0].approvals.len(), 0);
        for n in [1, 2, 3] {
            r.svc.vote(&hex_of(n), &id, true).await.unwrap();
        }
        // Le portefeuille ne détient que 50 Ğ1 au-dessus de sa réserve : 100 000 Ẑ-centimes = 10 000 centimes de Ğ1 manquent.
        assert_eq!(r.svc.pay_due(MONDAY + 60).await.unwrap(), 0);
        assert!(r.chain.sent.lock().unwrap().is_empty());
        assert_eq!(r.svc.list().await.unwrap()[0].status, Status::Approved, "approuvée, en attente de fonds");
        assert_eq!(r.svc.pending_by_wallet().await.get("ASSETS"), Some(&1));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn an_unknown_outcome_is_never_replayed_and_a_lost_proof_is_republished_without_a_second_transfer() {
        let r = rig("unknown", &[1]).await;
        let doc = article(&r, 1, "facture", true).await;
        let id = r.svc.submit(&hex_of(1), "TREASURY", 1_000, "Frais", &doc).await.unwrap()["id"].as_str().unwrap().to_owned();
        r.svc.vote(&hex_of(1), &id, true).await.unwrap();
        *r.chain.fail.lock().unwrap() = Some(ChainError::UnknownOutcome("délai".into()));
        assert_eq!(r.svc.pay_due(MONDAY + 60).await.unwrap(), 0);
        *r.chain.fail.lock().unwrap() = None;
        assert_eq!(r.svc.pay_due(MONDAY + 120).await.unwrap(), 0, "issue inconnue : jamais rejoué tant que le Capitaine n'a pas vérifié");
        assert!(r.chain.sent.lock().unwrap().is_empty());
        // Virement fait mais preuve perdue : la marque `done:` est là, on republie sans virer.
        r.svc.set_mark(&id, Some("done:abcd")).await;
        assert_eq!(r.svc.pay_due(MONDAY + 180).await.unwrap(), 0);
        assert!(r.chain.sent.lock().unwrap().is_empty(), "aucun second virement");
        let e = &r.svc.list().await.unwrap()[0];
        assert_eq!((e.status, e.block.as_deref()), (Status::Paid, Some("abcd")));
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
