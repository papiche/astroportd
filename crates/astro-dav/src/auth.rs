//! Comptes WebDAV : jeton Basic dérivé du compte, recherche de l'identité hébergée.

use astro_db::Db;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Formule d'abonnement : détermine les plafonds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// MULTIPASS standard.
    Multipass,
    /// ZenCard (sociétaire).
    ZenCard,
    /// Capitaine de la station : quota illimité, le disque de la station est la seule limite (réserve de sécurité comprise).
    Captain,
}

/// Compte authentifié.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Clé Nostr du propriétaire (64 hex).
    pub owner: String,
    /// Formule.
    pub tier: Tier,
    /// Quota fixé par le Capitaine pour ce compte (`identities.quota_bytes`) : il remplace celui de la formule.
    pub quota_override: Option<u64>,
}

/// Jeton Basic d'un compte : `base64url(HMAC-SHA256(secret_station, "ucloud-dav:" ‖ hex))[..32]`.
///
/// Dérivé, donc jamais stocké ; il change si le secret de la station change.
pub fn derive_dav_token(station_secret: &[u8], owner_hex: &str) -> String {
    // HMAC accepte toute longueur de clé : `new_from_slice` ne peut échouer, la valeur vide en dernier recours.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(station_secret) else { return String::new() };
    mac.update(b"ucloud-dav:");
    mac.update(owner_hex.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())[..32].to_owned()
}

/// Génération du jeton d'un compte : 0 tant qu'il n'a jamais été changé.
pub async fn token_epoch(db: &Db, owner_hex: &str) -> u32 {
    let owner = owner_hex.to_owned();
    db.readers()
        .read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT CAST(value AS INTEGER) FROM kv WHERE scope = 'token_epoch' AND key = ?1", [&owner], |r| r.get::<_, i64>(0)))?))
        .await
        .ok()
        .flatten()
        .map_or(0, |n| u32::try_from(n).unwrap_or(0))
}

/// Jeton Basic en vigueur : [`derive_dav_token`] de la génération courante (un changement de jeton invalide l'ancien).
pub async fn account_token(db: &Db, station_secret: &[u8], owner_hex: &str) -> String {
    match token_epoch(db, owner_hex).await {
        0 => derive_dav_token(station_secret, owner_hex),
        n => derive_dav_token(station_secret, &format!("{owner_hex}#{n}")),
    }
}

/// Instruction qui fait **monter** la génération du jeton de `owner_hex` (jamais redescendre ni repartir de 0) : tout jeton déjà
/// remis cesse de fonctionner. À joindre à une transaction quand le changement doit aller avec d'autres écritures.
pub fn bump_token_epoch(owner_hex: &str) -> astro_db::Statement {
    astro_db::Statement::new(
        "INSERT INTO kv(scope, key, value, updated_at) VALUES ('token_epoch', ?1, '1', strftime('%s','now')) \
         ON CONFLICT(scope, key) DO UPDATE SET value = CAST(value AS INTEGER) + 1, updated_at = excluded.updated_at",
        vec![owner_hex.to_owned().into()],
    )
}

/// Change le jeton d'un compte : l'ancien cesse de fonctionner tout de suite. Rend le nouveau.
pub async fn rotate_token(db: &Db, station_secret: &[u8], owner_hex: &str) -> Result<String, astro_db::DbError> {
    let bump = bump_token_epoch(owner_hex);
    db.writer().execute(bump.sql, bump.params).await?;
    Ok(account_token(db, station_secret, owner_hex).await)
}

/// Comparaison en temps constant.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

/// `Authorization: Basic …` → `(utilisateur, mot de passe)`.
pub fn parse_basic(header: &str) -> Option<(String, String)> {
    let (scheme, rest) = header.trim().split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = String::from_utf8(STANDARD.decode(rest.trim()).ok()?).ok()?;
    let (user, pass) = decoded.split_once(':')?;
    Some((user.to_owned(), pass.to_owned()))
}

fn account_from_row(owner: String, role: &str, contract: Option<&str>, quota: Option<i64>) -> Account {
    let zen = role == "zencard" || contract == Some("cooperative_member");
    let tier = if role == "captain" {
        Tier::Captain
    } else if zen {
        Tier::ZenCard
    } else {
        Tier::Multipass
    };
    Account { owner, tier, quota_override: quota.and_then(|q| u64::try_from(q).ok()) }
}

// Palier gratuit du Capitaine : `kv('hosting', 'default_quota')` (octets) s'applique aux MULTIPASS sans quota propre.

/// Compte hébergé ici pour une clé publique.
pub async fn lookup_by_hex(db: &Db, hex: &str) -> Option<Account> {
    let hex = hex.to_owned();
    db.readers()
        .read(move |c| {
            let row: Option<(String, Option<String>, Option<i64>)> = rusqlite::OptionalExtension::optional(
                c.query_row("SELECT role, contract, COALESCE(quota_bytes, CASE WHEN role = 'multipass' THEN (SELECT CAST(value AS INTEGER) FROM kv WHERE scope = 'hosting' AND key = 'default_quota') END) FROM identities WHERE hex = ?1 AND hosted = 1", [&hex], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))),
            )?;
            Ok(row.map(|(role, contract, quota)| account_from_row(hex, &role, contract.as_deref(), quota)))
        })
        .await
        .ok()
        .flatten()
}

/// Compte hébergé ici pour un identifiant de connexion : clé publique (64 hex) ou email.
pub async fn lookup_by_login(db: &Db, login: &str) -> Option<Account> {
    let login = login.to_owned();
    db.readers()
        .read(move |c| {
            let row: Option<(String, String, Option<String>, Option<i64>)> = rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT hex, role, contract, COALESCE(quota_bytes, CASE WHEN role = 'multipass' THEN (SELECT CAST(value AS INTEGER) FROM kv WHERE scope = 'hosting' AND key = 'default_quota') END) FROM identities WHERE hosted = 1 AND (hex = ?1 OR email = ?1) ORDER BY hex LIMIT 1",
                [&login],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            ))?;
            Ok(row.map(|(hex, role, contract, quota)| account_from_row(hex, &role, contract.as_deref(), quota)))
        })
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_deterministic_per_account_and_secret() {
        let (s1, s2) = (b"secret-station-1", b"secret-station-2");
        let t = derive_dav_token(s1, "aa");
        assert_eq!(t.len(), 32);
        assert_eq!(t, derive_dav_token(s1, "aa"));
        assert_ne!(t, derive_dav_token(s1, "bb"));
        assert_ne!(t, derive_dav_token(s2, "aa"));
    }

    #[tokio::test]
    async fn rotating_the_token_invalidates_the_previous_one() {
        let dir = std::env::temp_dir().join(format!("astro-dav-rotate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 1).unwrap();
        let secret = b"secret-station";
        let first = account_token(&db, secret, "aa").await;
        assert_eq!(first, derive_dav_token(secret, "aa"), "génération 0 : jeton historique inchangé");
        let second = rotate_token(&db, secret, "aa").await.unwrap();
        let third = rotate_token(&db, secret, "aa").await.unwrap();
        assert!(first != second && second != third && first != third);
        assert_eq!(account_token(&db, secret, "aa").await, third);
        assert_eq!(account_token(&db, secret, "bb").await, derive_dav_token(secret, "bb"), "les autres comptes ne bougent pas");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn basic_header_parsing_and_constant_time_compare() {
        let h = format!("Basic {}", STANDARD.encode("alice@example.org:p:ass"));
        assert_eq!(parse_basic(&h), Some(("alice@example.org".into(), "p:ass".into())));
        assert_eq!(parse_basic("Bearer abc"), None);
        assert_eq!(parse_basic("Basic !!!"), None);
        assert_eq!(parse_basic(&format!("Basic {}", STANDARD.encode("sans-deux-points"))), None);
        assert!(ct_eq(b"abc", b"abc") && !ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"abcd") && !ct_eq(b"", b"a"));
    }

    #[tokio::test]
    async fn only_hosted_identities_can_log_in_and_tier_follows_the_contract() {
        let dir = std::env::temp_dir().join(format!("astro-dav-auth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("u.db"), 1).unwrap();
        for (hex, role, email, contract, hosted) in [
            ("aa", "multipass", "a@x.org", None, 1),
            ("bb", "multipass", "b@x.org", Some("cooperative_member"), 1),
            ("cc", "zencard", "c@x.org", None, 1),
            ("dd", "multipass", "d@x.org", None, 0),
        ] {
            db.writer()
                .execute(
                    "INSERT INTO identities(hex, role, email, contract, hosted) VALUES (?1, ?2, ?3, ?4, ?5)",
                    vec![hex.to_owned().into(), role.to_owned().into(), email.to_owned().into(), contract.map_or(rusqlite::types::Value::Null, |c: &str| c.to_owned().into()), i64::from(hosted).into()],
                )
                .await
                .unwrap();
        }
        assert_eq!(lookup_by_hex(&db, "aa").await, Some(Account { owner: "aa".into(), tier: Tier::Multipass, quota_override: None }));
        assert_eq!(lookup_by_hex(&db, "bb").await.unwrap().tier, Tier::ZenCard);
        assert_eq!(lookup_by_login(&db, "c@x.org").await.unwrap().tier, Tier::ZenCard);
        assert_eq!(lookup_by_login(&db, "a@x.org").await.unwrap().owner, "aa");
        assert!(lookup_by_hex(&db, "dd").await.is_none(), "identité non hébergée");
        assert!(lookup_by_login(&db, "inconnu@x.org").await.is_none());
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
