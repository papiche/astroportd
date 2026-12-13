//! Amitié réciproque (N¹) et nom affiché d'un compte : une seule règle pour toute la station.
//!
//! Deux comptes sont **amis réciproques** quand le premier suit le second (`social_graph`, niveau 1, tenu par la synchro depuis
//! sa liste kind 3) **et** que la liste kind 3 du second contient le premier. C'est la règle de l'écran Contacts
//! ([`crate::public_blog::reciprocal`]) : le serveur la vérifie lui-même, il ne croit jamais l'écran.

use astro_db::Db;
use rusqlite::OptionalExtension;

/// `a` et `b` sont-ils amis réciproques ? Faux si la base ne répond pas (on refuse plutôt que d'ouvrir).
pub async fn mutual(db: &Db, a: &str, b: &str) -> bool {
    if a == b {
        return false;
    }
    let (a, b) = (a.to_owned(), b.to_owned());
    db.readers()
        .read(move |c| {
            let follows = c.query_row("SELECT 1 FROM social_graph WHERE owner_hex = ?1 AND pubkey = ?2 AND level = 1", [&a, &b], |r| r.get::<_, i64>(0)).optional()?.is_some();
            let back = follows
                && c.query_row("SELECT 1 FROM nostr_events e JOIN nostr_tags t ON t.event_id = e.seq WHERE e.kind = 3 AND e.pubkey = ?1 AND t.name = 'p' AND t.value = ?2 LIMIT 1", [&b, &a], |r| r.get::<_, i64>(0)).optional()?.is_some();
            Ok(back)
        })
        .await
        .unwrap_or(false)
}

/// Nom sous lequel un compte se présente : le nom de son profil (`display_name`, sinon `name`), à défaut `fallback`
/// (par exemple le début de son e-mail, entre amis seulement), à défaut la fin de sa clé.
pub async fn display_name(db: &Db, hex: &str, fallback: Option<&str>) -> String {
    let h = hex.to_owned();
    let name: Option<String> = db
        .readers()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT COALESCE(NULLIF(trim(json_extract(content, '$.display_name')), ''), NULLIF(trim(json_extract(content, '$.name')), '')) \
                 FROM nostr_events WHERE pubkey = ?1 AND kind = 0 AND json_valid(content) ORDER BY created_at DESC LIMIT 1",
                [&h],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
        })
        .await
        .ok()
        .flatten();
    let clean = |s: &str| -> String { s.chars().filter(|c| !c.is_control()).take(60).collect::<String>().trim().to_owned() };
    name.map(|n| clean(&n))
        .filter(|n| !n.is_empty())
        .or_else(|| fallback.map(clean).filter(|n| !n.is_empty()))
        .unwrap_or_else(|| format!("…{}", hex.get(hex.len().saturating_sub(8)..).unwrap_or(hex)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use astro_nostr_proto::{Event, UnsignedEvent};

    async fn give(db: &Db, event: Event) {
        db.writer()
            .transaction(move |tx| {
                astro_db::events::insert_event(tx, &event)?;
                astro_db::apply_statements(tx, &astro_sync::Projector::plan(&event).map_err(|e| astro_db::DbError::Corrupt(e.to_string()))?)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn only_both_ways_makes_friends_and_names_come_from_the_profile() {
        let dir = std::env::temp_dir().join(format!("astroportd-friends-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 2).unwrap();
        let (sa, sb, sc) = ([21u8; 32], [22u8; 32], [23u8; 32]);
        let (a, b, c) = (astro_nostr_proto::pubkey_of(&sa).unwrap(), astro_nostr_proto::pubkey_of(&sb).unwrap(), astro_nostr_proto::pubkey_of(&sc).unwrap());
        let follows = |s: &[u8; 32], who: &[&str]| UnsignedEvent { created_at: 100, kind: 3, tags: who.iter().map(|w| vec!["p".to_owned(), (*w).to_owned()]).collect(), content: String::new() }.sign(s).unwrap();
        // A suit B et C ; seul B suit A en retour.
        db.writer().execute("INSERT INTO social_graph(owner_hex, pubkey, level, updated_at) VALUES (?1, ?2, 1, 0), (?1, ?3, 1, 0)", vec![a.clone().into(), b.clone().into(), c.clone().into()]).await.unwrap();
        give(&db, follows(&sb, &[&a])).await;
        assert!(mutual(&db, &a, &b).await);
        assert!(!mutual(&db, &a, &c).await, "suivre ne suffit pas");
        assert!(!mutual(&db, &c, &a).await, "être suivi non plus");
        assert!(!mutual(&db, &a, &a).await);

        assert_eq!(display_name(&db, &b, Some("paul")).await, "paul", "sans profil : le repli");
        give(&db, UnsignedEvent { created_at: 200, kind: 0, tags: vec![], content: r#"{"name":"paul_b","display_name":" Paul\u0007 B. "}"#.into() }.sign(&sb).unwrap()).await;
        assert_eq!(display_name(&db, &b, Some("paul")).await, "Paul B.");
        assert!(display_name(&db, &c, None).await.starts_with('…'));
        let _ = std::fs::remove_dir_all(dir);
    }
}
