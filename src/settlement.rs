//! Règlement hebdomadaire du **compte technique d'hébergement** ([`crate::coop_wallets`]), une fois la semaine clôturée
//! par la nuit de 20h12 ([`crate::solar_cron`]) : ce que les MULTIPASS ont payé pour leur hébergement est redistribué
//! **sur la Ğ1**, dans cet ordre et seulement **si le montant reçu le permet** :
//!
//! 1. **niveau ARMATEUR** ([`crate::levels`]) : le coût de la machine **reste dans le compte technique** (aucun virement :
//!    une ligne `armateur` du journal `settlement` et un marqueur le disent) ; le NODE, lui, ne reçoit plus rien ;
//! 2. **niveau CAPITAINE** : les jambes du programme du Capitaine (par défaut 2×PAF vers son MULTIPASS), en montants fixes ;
//! 3. le surplus, tel que la clôture l'a ventilé (règle 3×1/3, [`astro_economy::split`]) : provision d'impôt
//!    (`IMPOT`), prime de gestion (1 % → MULTIPASS du Capitaine), puis `TREASURY`, `RND` et `ASSETS`.
//!
//! La charge hebdomadaire totale est celle des niveaux en vigueur la semaine réglée ([`crate::levels::for_week`]) ; tant
//! que le Capitaine n'en a pas fixé, c'est la PAF de la station (`weekly_costs` = 3×PAF). Comme dans les scripts
//! d'Astroport.ONE, une charge de 0 désactive l'économie : rien n'est viré.
//!
//! Garde-fous :
//! - on ne vire jamais plus que les recettes de la semaine (loyers constatés, vue `rents`) **ni** plus que ce que le
//!   compte technique détient au-dessus de sa réserve **et de la part Armateur déjà gardée les semaines précédentes**
//!   (une semaine déficitaire ne peut pas y puiser pour payer le Capitaine ou la coopérative) ;
//! - une semaine n'est réglée qu'une fois : **chaque virement est noté AVANT l'envoi** (`kv('settle', '<semaine>:<étape>')`),
//!   une issue inconnue n'est JAMAIS rejouée (le Capitaine est prévenu) ;
//! - le déficit éventuel (recettes < charges) est celui de la clôture : trésorerie ou bénévolat actif (Love Ledger), jamais un
//!   prélèvement sur `TREASURY`, `RND` ou `ASSETS` ;
//! - une jambe vers un destinataire que la station ne reconnaît plus reste dans le compte technique, et le Capitaine est prévenu.

use std::sync::Arc;
use std::time::Duration;

use astro_core::week::{iso_week, week_start};
use astro_core::{ActivityBus, Amount as Cents, Audience};
use astro_db::Db;
use astro_duniter::{Account, Amount, Chain, ChainError, TransferMode};
use serde_json::json;
use tokio::sync::watch;

use crate::coop_wallets::Wallets;
use crate::station::{RESERVE_G1_CENTS, ZEN_PER_G1};

/// Espace des marqueurs de règlement.
const SCOPE: &str = "settle";
/// Intervalle entre deux passages.
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// Semaines rattrapées au plus (comme la clôture).
const CATCH_UP_WEEKS: u64 = 4;
const DAY: u64 = 86_400;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Bilan d'un passage.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Virements partis.
    pub paid: u32,
    /// Parts gardées dans le compte technique (niveau ARMATEUR).
    pub kept: u32,
    /// Étapes sans rien à virer (recettes ou solde épuisés).
    pub empty: u32,
    /// Issues inconnues après envoi (jamais rejouées).
    pub unknown: u32,
    /// Nœud Duniter injoignable : au prochain passage.
    pub retry: u32,
    /// Semaines réglées jusqu'au bout.
    pub weeks: u32,
}

/// Ce que fait une étape : garder la somme dans le compte technique, ou la virer.
enum Action {
    Keep,
    Pay(Account),
}

/// Une étape du règlement : nom, action, montant voulu (centimes de ẑ).
struct Step {
    name: String,
    action: Action,
    wanted: u64,
}

impl Step {
    fn pay(name: &str, to: Account, wanted: u64) -> Self {
        Self { name: name.to_owned(), action: Action::Pay(to), wanted }
    }
}

/// Règlement hebdomadaire.
pub struct Settlement<C: Chain> {
    db: Arc<Db>,
    chain: Arc<C>,
    wallets: Arc<Wallets>,
    activity: ActivityBus,
    weekly_costs: Cents,
    plane: String,
}

impl<C: Chain> Settlement<C> {
    /// `weekly_costs` : charge hebdomadaire totale (3×PAF), en centimes de ẑ, qui commande tant que le Capitaine n'a pas
    /// fixé de niveaux ([`crate::levels`]).
    pub fn new(db: Arc<Db>, chain: Arc<C>, wallets: Arc<Wallets>, activity: ActivityBus, weekly_costs: Cents) -> Self {
        Self { db, chain, wallets, activity, weekly_costs, plane: String::new() }
    }

    /// Nom de l'UPlanet réglée : il figure dans le mémo des virements (plusieurs plans, plusieurs monnaies).
    #[must_use]
    pub fn with_plane(mut self, plane: String) -> Self {
        self.plane = plane;
        self
    }

    fn alert(&self, text: String) {
        self.activity.publish_to(Audience::Captain, "alert", "settlement", text, None);
    }

    async fn marker(&self, key: &str) -> Option<String> {
        let k = key.to_owned();
        self.db.readers().read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![SCOPE, k], |r| r.get::<_, String>(0)))?)).await.ok().flatten()
    }

    async fn set_marker(&self, key: &str, value: &str) {
        let _ = self.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)", vec![SCOPE.to_owned().into(), key.to_owned().into(), value.to_owned().into(), now().into()]).await;
    }

    async fn clear_marker(&self, key: &str) {
        let _ = self.db.writer().execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![SCOPE.to_owned().into(), key.to_owned().into()]).await;
    }

    /// Montants déjà engagés pour `week` (virements partis ou d'issue inconnue), en centimes de ẑ.
    async fn spent(&self, week: &str) -> u64 {
        let like = format!("{week}:%");
        self.db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare("SELECT value FROM kv WHERE scope = ?1 AND key LIKE ?2")?;
                let values = stmt.query_map(rusqlite::params![SCOPE, like], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                Ok(values.iter().filter_map(|v| v.split_once(':').and_then(|(s, n)| (s != "skipped").then(|| n.parse::<u64>().ok()).flatten())).sum())
            })
            .await
            .unwrap_or(0)
    }

    /// Part Armateur gardée dans le compte technique les semaines **autres que** `week`, en centimes de ẑ : elle n'est jamais
    /// une ressource du règlement.
    async fn retained(&self, week: &str) -> u64 {
        let this = format!("{week}:%");
        self.db
            .readers()
            .read(move |c| {
                let mut stmt = c.prepare("SELECT value FROM kv WHERE scope = ?1 AND key LIKE '%:armateur' AND key NOT LIKE ?2")?;
                let values = stmt.query_map(rusqlite::params![SCOPE, this], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                Ok(values.iter().filter_map(|v| v.strip_prefix("kept:").and_then(|n| n.parse::<u64>().ok())).sum())
            })
            .await
            .unwrap_or(0)
    }

    fn memo(&self, week: &str, step: &str) -> String {
        if self.plane.is_empty() { format!("UPLANET:SETTLE:{week}:{step}") } else { format!("UPLANET:SETTLE:{}:{week}:{step}", self.plane) }
    }

    /// Règle les semaines clôturées pas encore réglées (les plus anciennes d'abord).
    pub async fn run_weeks(&self, at: u64) -> Result<Report, String> {
        let mut report = Report::default();
        for back in (1..=CATCH_UP_WEEKS).rev() {
            let start = week_start(at).saturating_sub(back * 7 * DAY);
            let week = iso_week(start);
            let close = astro_economy::store::week_key(&week);
            let status: Option<String> = self.db.readers().read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM done WHERE key = ?1", [close], |r| r.get::<_, String>(0)))?)).await.map_err(|e| e.to_string())?;
            let Some(status) = status else { continue }; // pas encore clôturée
            if self.marker(&week).await.as_deref() == Some("done") {
                continue;
            }
            self.settle_week(&week, start, &status, &mut report).await?;
        }
        Ok(report)
    }

    async fn settle_week(&self, week: &str, start: u64, status: &str, report: &mut Report) -> Result<(), String> {
        let levels = crate::levels::for_week(&self.db, start, self.weekly_costs.0).await;
        if levels.total() == 0 {
            return Ok(()); // économie désactivée pour cette semaine : rien n'est viré
        }
        let coop = self.wallets.coop().await?;
        let signer = self.wallets.tech().await?;
        let (w, from, to) = (week.to_owned(), i64::try_from(start).unwrap_or(0), i64::try_from(start + 7 * DAY).unwrap_or(i64::MAX));
        let (revenue, allocation): (i64, Option<serde_json::Value>) = self
            .db
            .readers()
            .read(move |c| {
                let revenue = c.query_row("SELECT COALESCE(SUM(amount_cents), 0) FROM rents WHERE at >= ?1 AND at < ?2", [from, to], |r| r.get::<_, i64>(0))?;
                let mut stmt = c.prepare("SELECT data FROM journal WHERE stream = 'economy.3x13' ORDER BY id DESC")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                let allocation = rows.iter().filter_map(|d| serde_json::from_str::<serde_json::Value>(d).ok()).find(|v| v.get("week").and_then(|x| x.as_str()) == Some(&w));
                Ok((revenue, allocation))
            })
            .await
            .map_err(|e| e.to_string())?;
        let dec = |k: &str| allocation.as_ref().and_then(|v| v.get(k)).and_then(|x| x.as_str()).and_then(|x| x.parse::<Cents>().ok()).map_or(0, |a| a.0);
        // Niveau ARMATEUR (gardé), puis les jambes du Capitaine ; un destinataire devenu inconnu garde sa jambe ici.
        let mut steps = vec![Step { name: "armateur".to_owned(), action: Action::Keep, wanted: levels.armateur }];
        for (n, leg) in levels.captain.iter().enumerate() {
            let name = format!("captain{}", n + 1);
            let to = if leg.to == crate::levels::CAPTAIN { Some(coop.captain) } else { std::str::FromStr::from_str(&leg.to).ok() };
            match to {
                Some(a) if crate::levels::is_known_destination(&self.db, &coop, &a).await => steps.push(Step::pay(&name, a, leg.zen_cents)),
                _ => self.alert(format!("Règlement {week}, jambe « {name} » : destinataire « {} » non reconnu, la somme reste dans le compte technique", leg.to)),
            }
        }
        if status == "split" {
            steps.extend([
                Step::pay("impot", coop.impot, dec("is_provision")),
                Step::pay("bonus", coop.captain, dec("captain_bonus")),
                Step::pay("treasury", coop.treasury, dec("cash")),
                Step::pay("rnd", coop.rnd, dec("rnd")),
                Step::pay("assets", coop.assets, dec("assets")),
            ]);
        }
        let balance = match self.chain.balance(&signer.account()).await {
            Ok(b) => b.spendable(Amount(RESERVE_G1_CENTS)).0.saturating_mul(ZEN_PER_G1),
            Err(_) => {
                report.retry += 1;
                return Ok(());
            }
        };
        let spent = self.spent(week).await;
        // Ce que les semaines passées ont gardé pour l'Armateur n'est pas à disposition de celle-ci.
        let free = balance.saturating_sub(self.retained(week).await);
        let mut avail = u64::try_from(revenue).unwrap_or(0).saturating_sub(spent).min(free);
        let mut complete = true;
        for step in &steps {
            let key = format!("{week}:{}", step.name);
            if self.marker(&key).await.is_some() {
                continue;
            }
            let amount = step.wanted.min(avail);
            let g1_cents = amount / ZEN_PER_G1;
            if g1_cents == 0 {
                self.set_marker(&key, "skipped:0").await;
                if step.wanted > 0 {
                    report.empty += 1;
                    self.alert(format!("Règlement {week} : rien à virer à « {} » ({} ẑ voulus) : recettes ou solde du compte technique épuisés", step.name, step.wanted as f64 / 100.0));
                }
                continue;
            }
            let Action::Pay(dest) = &step.action else {
                // Part Armateur : elle reste ici. Le marqueur la compte comme engagée pour la semaine, le journal la trace.
                self.set_marker(&key, &format!("kept:{amount}")).await;
                avail -= amount;
                report.kept += 1;
                let record = json!({ "week": week, "step": step.name, "plane": self.plane, "to": signer.account().ss58(), "zen_cents": amount, "g1_cents": 0, "kept": true });
                let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('settlement', ?1, ?2)", vec![now().into(), record.to_string().into()]).await;
                continue;
            };
            self.set_marker(&key, &format!("sending:{amount}")).await;
            let memo = self.memo(week, &step.name);
            match self.chain.transfer(&signer, dest, Amount(g1_cents), TransferMode::KeepAlive, Some(&memo)).await {
                Ok(out) => {
                    self.set_marker(&key, &format!("paid:{amount}")).await;
                    avail -= amount;
                    report.paid += 1;
                    let record = json!({ "week": week, "step": step.name, "plane": self.plane, "to": dest.ss58(), "zen_cents": amount, "g1_cents": g1_cents, "block": hex::encode(out.block_hash) });
                    let _ = self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('settlement', ?1, ?2)", vec![now().into(), record.to_string().into()]).await;
                }
                Err(ChainError::Connection(_)) => {
                    self.clear_marker(&key).await; // perdu AVANT l'envoi : réessayer est sans danger
                    report.retry += 1;
                    return Ok(());
                }
                Err(ChainError::UnknownOutcome(why)) => {
                    avail = avail.saturating_sub(amount);
                    report.unknown += 1;
                    complete = false;
                    self.alert(format!("Règlement {week}, étape « {} » : issue du virement inconnue ({why}) — vérifier le compte technique avant de rejouer", step.name));
                }
                Err(other) => {
                    self.clear_marker(&key).await;
                    report.retry += 1;
                    self.alert(format!("Règlement {week}, étape « {} » : virement refusé ({other})", step.name));
                    return Ok(());
                }
            }
        }
        if complete {
            self.set_marker(week, "done").await;
            report.weeks += 1;
            self.activity.publish_to(Audience::Captain, "economy", "settlement", format!("Semaine {week} réglée : part Armateur gardée au compte d'hébergement, niveaux du Capitaine versés{}", if status == "split" { ", surplus à la coopérative" } else { "" }), None);
        }
        Ok(())
    }

    /// Boucle de fond : un passage peu après le démarrage, puis toutes les 6 h.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut wait = Duration::from_secs(300);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            wait = EVERY;
            let Ok(at) = astro_core::solar::system_now_checked() else { continue };
            match self.run_weeks(at).await {
                Ok(r) if r != Report::default() => println!("Règlement hebdomadaire : {} virement(s), {} part(s) Armateur gardée(s), {} étape(s) à vide, {} incertain(s), {} à retenter, {} semaine(s) réglée(s)", r.paid, r.kept, r.empty, r.unknown, r.retry, r.weeks),
                Ok(_) => {}
                Err(why) => self.alert(why),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use astro_duniter::Ed25519Signer;
    use astro_economy::split::SplitConfig;

    use super::*;
    use crate::coop_wallets::Coop;
    use crate::hosting_fee::tests::Node;

    const NOW: u64 = 1_800_000_000;

    struct Rig {
        dir: std::path::PathBuf,
        db: Arc<Db>,
        node: Arc<Node>,
        coop: Coop,
        week: String,
        week_at: i64,
    }

    async fn rig(tag: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("astroportd-settle-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
        let node = Arc::new(Node { total: Mutex::new(100 + 50_000), sent: Mutex::new(Vec::new()), fail: Mutex::new(None) });
        let coop = Coop { node: Account([1; 32]), captain: Account([2; 32]), impot: Account([3; 32]), treasury: Account([4; 32]), rnd: Account([5; 32]), assets: Account([6; 32]) };
        let start = week_start(NOW) - 7 * DAY;
        Rig { dir, db, node, coop, week: iso_week(start), week_at: i64::try_from(start + 3_600).unwrap() }
    }

    impl Rig {
        fn settlement(&self, costs: u64) -> Settlement<Node> {
            let wallets = Arc::new(Wallets::fixed(self.db.clone(), Ed25519Signer::from_seed([0x44; 32]), self.coop.clone()));
            Settlement::new(self.db.clone(), self.node.clone(), wallets, ActivityBus::new(), Cents(costs))
        }

        /// Loyers de la semaine : des virements d'hébergement (en ẑ entiers) reçus dans la semaine.
        async fn rent(&self, zen: u64) {
            self.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('hosting_fee', ?1, ?2)", vec![self.week_at.into(), json!({ "owner": "aa", "zen": zen }).to_string().into()]).await.unwrap();
        }

        /// Clôture de la semaine telle que la nuit de 20h12 l'acte.
        async fn close(&self, costs: u64, revenue: u64) -> &'static str {
            let input = astro_economy::love::WeekInput { week: self.week.clone(), revenue: Cents(revenue), costs: Cents(costs), cash_balance: Cents(0), ytd_profit: Cents(0) };
            let outcome = astro_economy::love::close_week(&SplitConfig::default(), &input).unwrap();
            let stmts = astro_economy::store::close_statements(&self.week, &outcome, "cc", NOW);
            self.db.writer().batch(stmts).await.unwrap();
            match outcome {
                astro_economy::love::WeekOutcome::Split(_) => "split",
                astro_economy::love::WeekOutcome::Drawdown { .. } => "drawdown",
                astro_economy::love::WeekOutcome::Volunteer(_) => "volunteer",
            }
        }

        fn sent(&self) -> Vec<(Account, u64, String)> {
            self.node.sent.lock().unwrap().clone()
        }

        fn wallets(&self) -> Wallets {
            Wallets::fixed(self.db.clone(), Ed25519Signer::from_seed([0x44; 32]), self.coop.clone())
        }

        /// Lignes `armateur` du journal `settlement` (part gardée, sans virement).
        async fn kept_lines(&self) -> Vec<serde_json::Value> {
            self.db
                .readers()
                .read(|c| {
                    let mut st = c.prepare("SELECT data FROM journal WHERE stream = 'settlement' ORDER BY id")?;
                    let rows = st.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                    Ok(rows.iter().filter_map(|d| serde_json::from_str::<serde_json::Value>(d).ok()).filter(|v| v["kept"] == true).collect())
                })
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn a_surplus_week_keeps_the_armateur_share_pays_the_captain_then_the_cooperative_wallets_once() {
        let r = rig("split").await;
        r.rent(100).await; // 100 ẑ reçus ; PAF = 14 ẑ (3×PAF = 42 ẑ)
        assert_eq!(r.close(4_200, 10_000).await, "split");
        let s = r.settlement(4_200);
        let first = s.run_weeks(NOW).await.unwrap();
        assert_eq!((first.paid, first.kept, first.weeks), (6, 1, 1));
        let sent = r.sent();
        assert_eq!((sent[0].0, sent[0].1), (r.coop.captain, 280), "2×PAF = 28 ẑ = 2,8 Ğ1 = 280 centimes de Ğ1");
        let order: Vec<Account> = sent.iter().map(|t| t.0).collect();
        assert_eq!(order, [r.coop.captain, r.coop.impot, r.coop.captain, r.coop.treasury, r.coop.rnd, r.coop.assets], "Capitaine, IMPOT, prime, TREASURY, RND, ASSETS");
        assert!(sent.iter().all(|t| t.0 != r.coop.node), "le NODE ne reçoit plus rien : le 1×PAF reste dans le compte technique");
        assert!(sent.iter().all(|t| t.2.starts_with("UPLANET:SETTLE:")));
        let total: u64 = sent.iter().map(|t| t.1).sum();
        assert!(total <= 860, "jamais plus que les 100 ẑ reçus moins la part Armateur gardée ({total} centimes de Ğ1)");
        let kept = r.kept_lines().await;
        assert_eq!(kept.len(), 1, "une ligne `armateur` au journal");
        assert_eq!((kept[0]["step"].as_str(), kept[0]["zen_cents"].as_u64()), (Some("armateur"), Some(1_400)));
        // Une semaine ne se règle qu'une fois.
        assert_eq!(s.run_weeks(NOW + 3_600).await.unwrap(), Report::default());
        assert_eq!(r.sent().len(), 6);
        assert_eq!(r.kept_lines().await.len(), 1);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn when_the_money_received_is_short_the_armateur_comes_first_and_nothing_else_is_taken() {
        let r = rig("short").await;
        r.rent(20).await; // 20 ẑ pour 42 ẑ de charges
        let status = r.close(4_200, 2_000).await;
        assert_ne!(status, "split");
        let s = r.settlement(4_200).run_weeks(NOW).await.unwrap();
        assert_eq!((s.paid, s.kept), (1, 1));
        let sent = r.sent();
        assert_eq!((sent[0].0, sent[0].1), (r.coop.captain, 60), "le Capitaine reçoit le reste (6 ẑ sur 28) : l'Armateur a gardé ses 14 ẑ");
        assert_eq!(sent.len(), 1, "aucun surplus, aucun prélèvement sur la coopérative");
        assert_eq!(r.kept_lines().await[0]["zen_cents"].as_u64(), Some(1_400));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_captain_levels_set_the_amounts_the_legs_and_the_plane_in_the_memo() {
        let r = rig("levels").await;
        let member = Account([0x77; 32]);
        r.db.writer().execute("INSERT INTO identities(hex, role, email, g1pub_nostr, hosted) VALUES ('aa', 'multipass', 'a@example.org', ?1, 1)", vec![member.ss58().into()]).await.unwrap();
        // Niveaux fixés deux semaines plus tôt : en vigueur pour la semaine réglée.
        let levels = crate::levels::Levels { armateur: 600, captain: vec![crate::levels::Leg { to: "captain".into(), zen_cents: 1_000 }, crate::levels::Leg { to: member.ss58(), zen_cents: 500 }] };
        crate::levels::save(&r.db, &r.wallets(), levels, NOW - 14 * DAY, 4_200).await.unwrap();
        r.rent(100).await;
        r.close(2_100, 10_000).await; // la clôture lit les mêmes niveaux : 6 + 10 + 5 = 21 ẑ
        assert_eq!(crate::levels::costs_at(&r.db, week_start(NOW) - 7 * DAY, 4_200).await, 2_100);
        let s = r.settlement(4_200).with_plane("zen1".into()).run_weeks(NOW).await.unwrap();
        assert_eq!(s.kept, 1);
        let sent = r.sent();
        assert_eq!((sent[0].0, sent[0].1), (r.coop.captain, 100), "10 ẑ au Capitaine");
        assert_eq!((sent[1].0, sent[1].1), (member, 50), "5 ẑ à un compte hébergé ici");
        assert!(sent[0].2.starts_with("UPLANET:SETTLE:zen1:") && sent[0].2.ends_with(":captain1"), "{}", sent[0].2);
        assert!(sent[1].2.ends_with(":captain2"));
        assert_eq!(r.kept_lines().await[0]["plane"].as_str(), Some("zen1"));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn a_leg_to_an_unknown_destination_stays_in_the_technical_account() {
        let r = rig("unknown-leg").await;
        let stranger = Account([0x66; 32]);
        // Écrit sans passer par `save` (qui le refuserait) : un compte hébergé retiré depuis.
        let stored = json!({ "since": 0, "current": { "armateur": 600, "captain": [{ "to": stranger.ss58(), "zen_cents": 500 }] }, "previous": null });
        r.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('hosting_levels', 'levels', ?1, 0)", vec![stored.to_string().into()]).await.unwrap();
        r.rent(100).await;
        r.close(1_100, 10_000).await;
        let s = r.settlement(4_200).run_weeks(NOW).await.unwrap();
        assert_eq!(s.weeks, 1);
        assert!(r.sent().iter().all(|t| t.0 != stranger), "rien n'est viré à un destinataire inconnu");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_armateur_share_kept_in_past_weeks_is_not_available_to_this_one() {
        let r = rig("reserve").await;
        r.rent(100).await;
        r.close(4_200, 10_000).await;
        // 40 ẑ gardés les semaines passées pour l'Armateur ; le compte ne détient que ces 40 ẑ au-dessus de sa réserve.
        r.db.writer().execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('settle', '2025-W40:armateur', 'kept:4000', 0)", vec![]).await.unwrap();
        *r.node.total.lock().unwrap() = 100 + 400;
        let s = r.settlement(4_200).run_weeks(NOW).await.unwrap();
        assert_eq!((s.paid, s.kept), (0, 0), "les recettes ne sont pas arrivées : on ne paie pas avec la part de l'Armateur");
        assert!(r.sent().is_empty());
        // Les recettes de la semaine sont là : le règlement reprend.
        r.db.writer().execute("DELETE FROM kv WHERE scope = 'settle' AND key NOT LIKE '%2025-W40%'", vec![]).await.unwrap();
        *r.node.total.lock().unwrap() = 100 + 2_000;
        assert!(r.settlement(4_200).run_weeks(NOW).await.unwrap().paid > 0);
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn the_account_never_pays_out_more_than_it_holds_and_never_without_a_closed_week() {
        let r = rig("empty").await;
        r.rent(100).await;
        // Semaine pas clôturée : rien.
        assert_eq!(r.settlement(4_200).run_weeks(NOW).await.unwrap(), Report::default());
        r.close(4_200, 10_000).await;
        // Compte technique vide (réserve seule) : rien n'est viré.
        *r.node.total.lock().unwrap() = 100;
        let s = r.settlement(4_200).run_weeks(NOW).await.unwrap();
        assert_eq!(s.paid, 0);
        assert!(r.sent().is_empty());
        // Économie désactivée (PAF = 0) : rien non plus, même avec des fonds.
        *r.node.total.lock().unwrap() = 100_000;
        r.db.writer().execute("DELETE FROM kv WHERE scope = 'settle'", vec![]).await.unwrap();
        assert_eq!(r.settlement(0).run_weeks(NOW).await.unwrap(), Report::default());
        assert!(r.sent().is_empty());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[tokio::test]
    async fn an_unknown_outcome_is_never_replayed() {
        let r = rig("unknown").await;
        r.rent(100).await;
        r.close(4_200, 10_000).await;
        *r.node.fail.lock().unwrap() = Some(ChainError::UnknownOutcome("délai".into()));
        let s = r.settlement(4_200);
        let first = s.run_weeks(NOW).await.unwrap();
        assert_eq!((first.paid, first.unknown), (0, 6));
        *r.node.fail.lock().unwrap() = None;
        assert_eq!(s.run_weeks(NOW + 3_600).await.unwrap().paid, 0, "jamais rejoué : le Capitaine vérifie le compte technique");
        assert!(r.sent().is_empty());
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
