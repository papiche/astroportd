//! Niveaux de proximité : chaque membre range ses proches en cinq cercles, **en privé**.
//!
//! | Niveau | Nom | Par défaut |
//! |---|---|---|
//! | 5 | Famille | — |
//! | 4 | Proche | — |
//! | 3 | Ami | ami réciproque (double suivi) |
//! | 2 | Connaissance | — |
//! | 1 | Contact | suivi sans retour |
//!
//! Source de vérité : **un** événement kind 30078 (`d` = [`D_TAG`]) signé par le membre, contenu chiffré pour lui seul
//! (NIP-44 vers soi-même) : `{ "<clé>": niveau }`, seulement les exceptions au niveau par défaut. Jamais dans la liste de
//! contacts (kind 3) : personne, ni le relai ni la personne rangée, ne sait où elle l'est. L'événement voyage avec les autres
//! événements du membre (rejouable). On ne range que des personnes que l'on suit.
//!
//! Usages branchés : avertissement au moment de payer (`m-pay.js`) ; ordre des gardiens conseillés, après « sur un autre
//! Astroport » (`private_backup`) ; **portes réglables** ([`RIGHTS`], [`may`]) : écrire, sonner, recevoir un fichier — chacune a un
//! cercle minimum choisi par le membre pour lui seul (événement chiffré distinct, [`RIGHTS_D_TAG`]).

use std::collections::BTreeMap;

use astro_crypto::KeySource;
use astro_db::Db;
use astro_nostr_proto::{Event, UnsignedEvent, is_hex64, kind};
use rusqlite::OptionalExtension;

/// Identifiant (`d`) de l'événement des niveaux.
pub const D_TAG: &str = "uplanet/proximity";
/// Personnes rangées au plus (exceptions au niveau par défaut).
pub const MAX_RANKED: usize = 2000;
/// Niveaux, du plus proche au plus lointain.
pub const LEVELS: [(u8, &str); 5] = [(5, "Famille"), (4, "Proche"), (3, "Ami"), (2, "Connaissance"), (1, "Contact")];

/// Niveaux rangés à la main : clé → niveau (1 à 5).
pub type Ranks = BTreeMap<String, u8>;

/// Niveau par défaut : Ami pour un ami réciproque, Contact sinon.
pub fn default_level(friends: bool) -> u8 {
    if friends { 3 } else { 1 }
}

/// Lit le contenu déchiffré ; ignore toute entrée invalide (clé, niveau hors 1..=5).
pub fn parse(plain: &str) -> Ranks {
    serde_json::from_str::<BTreeMap<String, serde_json::Value>>(plain)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| {
            let l = u8::try_from(v.as_u64()?).ok()?;
            (is_hex64(&k) && (1..=5).contains(&l)).then(|| (k.to_ascii_lowercase(), l))
        })
        .take(MAX_RANKED)
        .collect()
}

/// Range `target` au niveau `level` (`None` : retour au niveau par défaut). Un niveau égal au défaut n'est pas gardé.
pub fn set(ranks: &mut Ranks, target: &str, level: Option<u8>, friends: bool) -> Result<(), &'static str> {
    match level {
        Some(l) if !(1..=5).contains(&l) => Err("niveau de 1 (Contact) à 5 (Famille)"),
        Some(l) if l != default_level(friends) => {
            if !ranks.contains_key(target) && ranks.len() >= MAX_RANKED {
                return Err("trop de personnes rangées");
            }
            ranks.insert(target.to_owned(), l);
            Ok(())
        }
        _ => {
            ranks.remove(target);
            Ok(())
        }
    }
}

/// Dernier événement des niveaux du membre `who`, s'il existe.
pub async fn latest(db: &Db, who: &str) -> Result<Option<(String, u64)>, String> {
    latest_d(db, who, D_TAG).await
}

/// Dernier événement 30078 de `who` portant `d = d_tag`.
async fn latest_d(db: &Db, who: &str, d_tag: &'static str) -> Result<Option<(String, u64)>, String> {
    let w = who.to_owned();
    db.readers()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT e.content, e.created_at FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq WHERE e.kind = ?1 AND e.pubkey = ?2 AND t.name = 'd' AND t.value = ?3 ORDER BY e.created_at DESC LIMIT 1",
                rusqlite::params![kind::APP_DATA, w, d_tag],
                |r| Ok((r.get::<_, String>(0)?, u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0))),
            )
            .optional()?)
        })
        .await
        .map_err(|e| e.to_string())
}

/// Niveaux rangés par `who` (déchiffrés avec sa clé, détenue par la station). Vide s'il n'a rien rangé.
pub async fn load(db: &Db, keys: &dyn KeySource, who: &str) -> Result<(Ranks, u64), String> {
    let Some((content, at)) = latest(db, who).await? else { return Ok((Ranks::new(), 0)) };
    let secret = keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
    let plain = astro_crypto::nip44::decrypt_from_self(&secret, who, &content).map_err(|e| format!("niveaux illisibles : {e}"))?;
    Ok((parse(&plain), at))
}

/// Nouvel événement des niveaux de `who`, chiffré pour lui seul, daté après le précédent (`previous`).
pub fn event(keys: &dyn KeySource, who: &str, ranks: &Ranks, now: u64, previous: u64) -> Result<Event, String> {
    let secret = keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
    let plain = serde_json::to_string(ranks).map_err(|e| e.to_string())?;
    let content = astro_crypto::nip44::encrypt_to_self(&secret, who, &plain).map_err(|e| e.to_string())?;
    UnsignedEvent { created_at: now.max(previous + 1), kind: kind::APP_DATA, tags: vec![vec!["d".into(), D_TAG.into()]], content }.sign(&secret).map_err(|e| e.to_string())
}

/// Identifiant (`d`) de l'événement des seuils par droit.
pub const RIGHTS_D_TAG: &str = "uplanet/proximity-rights";

/// Droits que chaque membre règle pour **lui-même** : (clé, libellé, cercle minimum par défaut). Le défaut reproduit ce
/// que la station faisait avant les cercles : écrire (tout suivi, amis d'amis compris), sonner (Connaissance), recevoir un
/// fichier (Ami).
pub const RIGHTS: [(&str, &str, u8); 3] = [("chat", "Me écrire", 1), ("call", "Me faire sonner", 2), ("files", "Me envoyer des fichiers", 3)];

/// Seuils choisis : droit → cercle minimum (1 à 5), seulement les exceptions au défaut.
pub type Rights = BTreeMap<String, u8>;

/// Cercle minimum par défaut d'un droit ; `None` si le droit n'existe pas.
pub fn right_default(right: &str) -> Option<u8> {
    RIGHTS.iter().find(|r| r.0 == right).map(|r| r.2)
}

/// Cercle minimum en vigueur pour `right` (le choix du membre, sinon le défaut).
pub fn min_level(rights: &Rights, right: &str) -> u8 {
    rights.get(right).copied().or_else(|| right_default(right)).unwrap_or(5).clamp(1, 5)
}

/// Lit le contenu déchiffré des seuils ; ignore un droit inconnu ou un niveau hors 1..=5.
pub fn parse_rights(plain: &str) -> Rights {
    serde_json::from_str::<BTreeMap<String, serde_json::Value>>(plain)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| {
            let l = u8::try_from(v.as_u64()?).ok()?;
            (right_default(&k).is_some() && (1..=5).contains(&l)).then_some((k, l))
        })
        .collect()
}

/// Fixe le seuil de `right` (`None` : retour au défaut ; un seuil égal au défaut n'est pas gardé).
pub fn set_right(rights: &mut Rights, right: &str, min: Option<u8>) -> Result<(), &'static str> {
    let default = right_default(right).ok_or("droit inconnu")?;
    match min {
        Some(l) if !(1..=5).contains(&l) => Err("cercle de 1 (Contact) à 5 (Famille)"),
        Some(l) if l != default => {
            rights.insert(right.to_owned(), l);
            Ok(())
        }
        _ => {
            rights.remove(right);
            Ok(())
        }
    }
}

/// Seuils de `who` (chiffrés pour lui seul, comme ses cercles) et date de leur dernier événement.
pub async fn load_rights(db: &Db, keys: &dyn KeySource, who: &str) -> Result<(Rights, u64), String> {
    let Some((content, at)) = latest_d(db, who, RIGHTS_D_TAG).await? else { return Ok((Rights::new(), 0)) };
    let secret = keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
    let plain = astro_crypto::nip44::decrypt_from_self(&secret, who, &content).map_err(|e| format!("seuils illisibles : {e}"))?;
    Ok((parse_rights(&plain), at))
}

/// Nouvel événement des seuils de `who`, chiffré pour lui seul, daté après le précédent.
pub fn rights_event(keys: &dyn KeySource, who: &str, rights: &Rights, now: u64, previous: u64) -> Result<Event, String> {
    let secret = keys.secret(who).ok_or("clé du compte introuvable sur cette station")?;
    let plain = serde_json::to_string(rights).map_err(|e| e.to_string())?;
    let content = astro_crypto::nip44::encrypt_to_self(&secret, who, &plain).map_err(|e| e.to_string())?;
    UnsignedEvent { created_at: now.max(previous + 1), kind: kind::APP_DATA, tags: vec![vec!["d".into(), RIGHTS_D_TAG.into()]], content }.sign(&secret).map_err(|e| e.to_string())
}

/// `other` peut-il exercer `right` auprès de `owner` ? Chaque membre ne règle que **ses** portes : on ne contrôle pas
/// les cercles des autres. Règle : `owner` doit suivre `other` et l'avoir rangé (ou laissé par défaut) au cercle minimum du
/// droit. Exceptions : un compte hébergé ici écrit et sonne toujours ; les amis d'amis (N²) peuvent écrire tant que le
/// seuil d'écriture reste « Contact ». Cercles ou seuils illisibles : les défauts s'appliquent.
pub async fn may(db: &Db, keys: &dyn KeySource, owner: &str, other: &str, right: &str) -> bool {
    if right_default(right).is_none() {
        return false;
    }
    let (o, p) = (owner.to_owned(), other.to_owned());
    let facts = db
        .readers()
        .read(move |c| {
            let has = |sql: &str| -> rusqlite::Result<bool> { Ok(c.query_row(sql, [&o, &p], |r| r.get::<_, i64>(0)).optional()?.is_some()) };
            Ok((
                has("SELECT 1 FROM identities WHERE ?1 IS NOT NULL AND hex = ?2 AND hosted = 1")?,
                has("SELECT 1 FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level = 1")?,
                has("SELECT 1 FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level IN (1, 2)")?,
                has("SELECT 1 FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq WHERE e.kind = 3 AND e.pubkey = ?2 AND t.name = 'p' AND t.value = ?1 LIMIT 1")?,
            ))
        })
        .await;
    let Ok((hosted, followed, near, back)) = facts else { return false };
    if hosted && right != "files" {
        return true;
    }
    let min = min_level(&load_rights(db, keys, owner).await.map(|r| r.0).unwrap_or_default(), right);
    if !followed {
        return right == "chat" && near && min <= 1;
    }
    let level = load(db, keys, owner).await.ok().and_then(|(r, _)| r.get(other).copied()).unwrap_or_else(|| default_level(back));
    level >= min
}

/// Ce que le membre coche pour **un** article ou une note : des étages, des personnes nommées, des groupes, et des exceptions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    /// Étages (1 à 5) dont tout le monde lit.
    pub circles: Vec<u8>,
    /// Personnes nommées (de son N¹ ou N²).
    pub people: Vec<String>,
    /// Groupes de discussion UPlanet (identifiants).
    pub groups: Vec<String>,
    /// Personnes écartées, même si leur étage est coché.
    pub except: Vec<String>,
}

impl Spec {
    /// Lit `{ circles, people, groups, except }` ; ignore tout ce qui n'est pas un niveau 1..=5, une clé valide ou un texte.
    pub fn parse(v: &serde_json::Value) -> Self {
        let keys = |k: &str| -> Vec<String> { v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).filter(|x| is_hex64(x)).map(str::to_ascii_lowercase).take(MAX_RANKED).collect()).unwrap_or_default() };
        Self {
            circles: v["circles"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().and_then(|l| u8::try_from(l).ok())).filter(|l| (1..=5).contains(l)).collect()).unwrap_or_default(),
            people: keys("people"),
            groups: v["groups"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).filter(|g| g.len() <= 64).map(str::to_owned).take(50).collect()).unwrap_or_default(),
            except: keys("except"),
        }
    }

    /// Rien de coché ?
    pub fn is_empty(&self) -> bool {
        self.circles.is_empty() && self.people.is_empty() && self.groups.is_empty()
    }
}

/// Lecteurs d'un article : `placed` (personnes suivies et leur étage), `near` (N¹ ∪ N², où l'on choisit des noms),
/// `groups` (groupe → membres). Un nom hors de `near` est ignoré ; `owner` n'est jamais dans la liste ; au plus 400.
pub fn recipients(owner: &str, spec: &Spec, placed: &Ranks, near: &std::collections::BTreeSet<String>, groups: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut out: std::collections::BTreeSet<String> = placed.iter().filter(|(_, l)| spec.circles.contains(l)).map(|(k, _)| k.clone()).collect();
    out.extend(spec.people.iter().filter(|k| near.contains(*k)).cloned());
    for g in &spec.groups {
        out.extend(groups.get(g).into_iter().flatten().filter(|k| is_hex64(k)).cloned());
    }
    out.retain(|k| k != owner && !spec.except.contains(k));
    out.into_iter().take(400).collect()
}

/// Personnes que `owner` suit, avec leur étage : celui qu'il a choisi, sinon le défaut (Ami si elles le suivent aussi, Contact sinon).
pub async fn placed(db: &Db, keys: &dyn KeySource, owner: &str) -> Ranks {
    let o = owner.to_owned();
    let rows: Vec<(String, bool)> = db
        .readers()
        .read(move |c| {
            let mut st = c.prepare(
                "SELECT g.pubkey, EXISTS (SELECT 1 FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq WHERE e.kind = 3 AND e.pubkey = g.pubkey AND t.name = 'p' AND t.value = ?1) \
                 FROM social_graph g WHERE g.owner_hex = ?1 AND g.level = 1 AND g.pubkey <> ?1 LIMIT 2000",
            )?;
            Ok(st.query_map([&o], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? == 1)))?.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap_or_default();
    let ranks = load(db, keys, owner).await.map(|r| r.0).unwrap_or_default();
    rows.into_iter().map(|(k, back)| { let l = ranks.get(&k).copied().unwrap_or_else(|| default_level(back)); (k, l) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use astro_crypto::StaticKeySource;
    use astro_nostr_proto::pubkey_of;

    const ALICE: [u8; 32] = [0xA1; 32];

    #[test]
    fn levels_are_private_and_only_exceptions_are_kept() {
        let keys = StaticKeySource::new().with(ALICE);
        let alice = pubkey_of(&ALICE).unwrap();
        let (lea, paul) = ("ab".repeat(32), "cd".repeat(32));
        let mut r = Ranks::new();
        set(&mut r, &lea, Some(5), true).unwrap();
        set(&mut r, &paul, Some(3), true).unwrap(); // Ami = défaut d'un ami réciproque : rien à garder
        assert_eq!(r.len(), 1);
        let e = event(&keys, &alice, &r, 100, 0).unwrap();
        assert!(e.verify().is_ok() && e.kind == kind::APP_DATA);
        assert!(!e.content.contains(&lea) && !e.tags.iter().flatten().any(|t| t == &lea), "rien ne dit qui est rangé");
        let plain = astro_crypto::nip44::decrypt_from_self(&keys.secret(&alice).unwrap(), &alice, &e.content).unwrap();
        assert_eq!(parse(&plain), r);
        assert_eq!(event(&keys, &alice, &r, 50, 100).unwrap().created_at, 101, "toujours après le précédent");
        set(&mut r, &lea, None, true).unwrap();
        assert!(r.is_empty(), "retour au défaut");
    }

    #[test]
    fn bad_entries_and_levels_are_refused() {
        assert!(set(&mut Ranks::new(), &"ab".repeat(32), Some(6), true).is_err());
        assert!(set(&mut Ranks::new(), &"ab".repeat(32), Some(0), true).is_err());
        let r = parse(&format!(r#"{{"{}": 4, "abc": 5, "{}": 9, "{}": "5"}}"#, "ab".repeat(32), "cd".repeat(32), "ef".repeat(32)));
        assert_eq!(r.len(), 1);
        assert_eq!(parse("pas du json"), Ranks::new());
        assert_eq!((default_level(true), default_level(false)), (3, 1));
    }

    #[test]
    fn rights_default_to_todays_behaviour_and_keep_only_exceptions() {
        let mut r = Rights::new();
        assert_eq!((min_level(&r, "chat"), min_level(&r, "call"), min_level(&r, "files")), (1, 2, 3));
        set_right(&mut r, "call", Some(4)).unwrap();
        set_right(&mut r, "chat", Some(1)).unwrap(); // = défaut : rien à garder
        assert_eq!(r.len(), 1);
        assert_eq!(parse_rights(&serde_json::to_string(&r).unwrap()), r);
        assert!(set_right(&mut r, "nope", Some(2)).is_err() && set_right(&mut r, "call", Some(9)).is_err());
        assert_eq!(parse_rights(r#"{"call": 7, "zzz": 2, "files": 5}"#).len(), 1);
        set_right(&mut r, "call", None).unwrap();
        assert!(r.is_empty());
    }

    #[tokio::test]
    async fn doors_follow_the_circle_the_member_chose() {
        use astro_nostr_proto::UnsignedEvent;
        let dir = std::env::temp_dir().join(format!("astroportd-doors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 2).unwrap();
        let keys = StaticKeySource::new().with(ALICE);
        let alice = pubkey_of(&ALICE).unwrap();
        let bob = pubkey_of(&[0xB0; 32]).unwrap();
        let (eve, zoe, nobody) = ("e0".repeat(32), "20".repeat(32), "99".repeat(32));
        // Alice suit Bob et Eve (N¹) ; Zoé est un ami d'ami (N²). Bob suit Alice en retour, Eve non.
        for (who, level) in [(&bob, 1), (&eve, 1), (&zoe, 2)] {
            db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, ?3, 0)", vec![alice.clone().into(), who.clone().into(), i64::from(level).into()]).await.unwrap();
        }
        let follows = UnsignedEvent { created_at: 100, kind: 3, tags: vec![vec!["p".into(), alice.clone()]], content: String::new() }.sign(&[0xB0; 32]).unwrap();
        db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &follows).map(|_| ())).await.unwrap();
        let may = |who: &str, right: &str| {
            let (who, right) = (who.to_owned(), right.to_owned());
            let (db, keys, alice) = (&db, &keys, alice.clone());
            async move { super::may(db, keys, &alice, &who, &right).await }
        };
        // Défauts = comportement d'avant les cercles.
        assert!(may(&bob, "chat").await && may(&bob, "call").await && may(&bob, "files").await, "ami réciproque : tout");
        assert!(may(&eve, "chat").await && !may(&eve, "call").await && !may(&eve, "files").await, "suivi sans retour : écrire seulement");
        assert!(may(&zoe, "chat").await && !may(&zoe, "call").await, "ami d'ami : écrire seulement");
        assert!(!may(&nobody, "chat").await, "inconnu : rien");
        assert!(!may(&bob, "inconnu").await);
        // Alice range Eve en Proche : elle peut sonner et envoyer des fichiers (cercle ≥ seuils).
        let mut r = Ranks::new();
        set(&mut r, &eve, Some(4), false).unwrap();
        let e = event(&keys, &alice, &r, 200, 0).unwrap();
        db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.unwrap();
        assert!(may(&eve, "call").await && may(&eve, "files").await);
        // Alice exige Famille pour sonner : Eve (Proche) n'entre plus, Bob (Ami) non plus.
        let mut rt = Rights::new();
        set_right(&mut rt, "call", Some(5)).unwrap();
        let e = rights_event(&keys, &alice, &rt, 300, 0).unwrap();
        db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.unwrap();
        assert!(!may(&eve, "call").await && !may(&bob, "call").await && may(&bob, "chat").await);
        // Exiger Ami pour écrire : l'ami d'ami et le suivi sans retour (Contact) n'écrivent plus.
        set_right(&mut rt, "chat", Some(3)).unwrap();
        let e = rights_event(&keys, &alice, &rt, 400, 300).unwrap();
        db.writer().transaction(move |tx| astro_db::events::insert_event(tx, &e).map(|_| ())).await.unwrap();
        assert!(!may(&zoe, "chat").await && may(&bob, "chat").await && may(&eve, "chat").await, "Eve est Proche (rangée), donc écrit encore");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_audience_is_the_floors_ticked_plus_names_and_groups_minus_exceptions() {
        let k = |c: &str| c.repeat(32);
        let (me, lea, paul, zoe, ana, eve) = (k("a1"), k("b1"), k("c1"), k("d1"), k("e1"), k("f1"));
        let placed: Ranks = [(lea.clone(), 5), (paul.clone(), 3), (ana.clone(), 3), (eve.clone(), 1)].into_iter().collect();
        let near: std::collections::BTreeSet<String> = [lea.clone(), paul.clone(), ana.clone(), eve.clone(), zoe.clone()].into_iter().collect();
        let groups: BTreeMap<String, Vec<String>> = [("g1".to_owned(), vec![eve.clone(), me.clone(), "pas-une-cle".into()])].into_iter().collect();
        let spec = Spec::parse(&serde_json::json!({ "circles": [5, 3, 9, "x"], "people": [zoe.clone(), k("99"), "zzz"], "groups": ["g1", "inconnu"], "except": [paul.clone()] }));
        assert_eq!(spec.circles, vec![5, 3]);
        let to = recipients(&me, &spec, &placed, &near, &groups);
        let want: std::collections::BTreeSet<_> = [lea.clone(), ana, zoe, eve].into_iter().collect();
        assert_eq!(to.iter().cloned().collect::<std::collections::BTreeSet<_>>(), want, "Famille + Ami − Paul + Zoé nommée + groupe ; ni moi, ni l'inconnu hors N¹/N²");
        assert!(Spec::parse(&serde_json::json!({})).is_empty() && recipients(&me, &Spec::default(), &placed, &near, &groups).is_empty());
    }
}
