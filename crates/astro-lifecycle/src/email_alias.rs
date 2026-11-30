//! Sous-adresses des MULTIPASS : `fred+nexus@qwantic.com` et `fred+sagittarius@qwantic.com` sont deux comptes distincts
//! (donc un compte par station) qui arrivent dans la même boîte aux lettres.
//!
//! Quand l'adresse demandée existe déjà ailleurs dans la constellation, la station propose d'y ajouter `+<texte>` ; le texte
//! est **choisi par le titulaire** (le nom de la machine n'est que la suggestion par défaut).

use crate::multipass::{MultipassError, normalize_email};

/// Plus long texte accepté après le `+`.
pub const TAG_MAX: usize = 32;

/// Adresse sans sa sous-adresse : `Fred+Nexus@Qwantic.com` → `fred@qwantic.com`.
pub fn base_email(email: &str) -> String {
    let email = email.trim().to_ascii_lowercase();
    match email.split_once('@') {
        Some((local, domain)) => format!("{}@{domain}", local.split('+').next().unwrap_or(local)),
        None => email,
    }
}

/// Texte après le `+` de l'adresse, s'il y en a un.
pub fn tag_of(email: &str) -> Option<String> {
    let (local, _) = email.trim().split_once('@')?;
    local.split_once('+').map(|(_, t)| t.to_ascii_lowercase()).filter(|t| !t.is_empty())
}

/// Texte de sous-adresse utilisable : minuscules, lettres, chiffres, `.`, `_`, `-` ; les autres caractères deviennent `-`.
/// `None` si rien ne reste.
pub fn clean_tag(raw: &str) -> Option<String> {
    let mut out = String::new();
    for c in raw.trim().to_ascii_lowercase().chars() {
        match c {
            'a'..='z' | '0'..='9' | '_' => out.push(c),
            '.' | '-' if !out.is_empty() && !out.ends_with(['.', '-']) => out.push(c),
            _ if !out.is_empty() && !out.ends_with(['.', '-']) => out.push('-'),
            _ => {}
        }
        if out.len() >= TAG_MAX {
            break;
        }
    }
    let out = out.trim_end_matches(['.', '-']).to_owned();
    (!out.is_empty()).then_some(out)
}

/// `base+tag@domaine` : le texte choisi remplace une éventuelle sous-adresse déjà présente. Le résultat est validé comme
/// n'importe quel email (il sert de nom de dossier).
pub fn with_tag(email: &str, tag: &str) -> Result<String, MultipassError> {
    let tag = clean_tag(tag).ok_or(MultipassError::BadEmail("texte après le + vide"))?;
    let base = base_email(email);
    let (local, domain) = base.split_once('@').ok_or(MultipassError::BadEmail("@ manquant"))?;
    normalize_email(&format!("{local}+{tag}@{domain}"))
}

/// Première adresse libre `base+<tag>@domaine`, puis `base+<tag>2`, `3`… `taken` dit si une adresse est déjà prise.
/// `tag` est le choix par défaut (nom de la machine) ; vide, on prend `station`.
pub fn suggest(email: &str, tag: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let tag = clean_tag(tag).unwrap_or_else(|| "station".to_owned());
    let candidate = |t: &str| with_tag(email, t).ok();
    if let Some(first) = candidate(&tag).filter(|c| !taken(c)) {
        return first;
    }
    for n in 2..100 {
        let short: String = tag.chars().take(TAG_MAX - 3).collect();
        if let Some(c) = candidate(&format!("{short}{n}")).filter(|c| !taken(c)) {
            return c;
        }
    }
    candidate(&tag).unwrap_or_else(|| base_email(email))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_base_ignore_la_casse_et_la_sous_adresse() {
        assert_eq!(base_email("Fred+Nexus@Qwantic.com"), "fred@qwantic.com");
        assert_eq!(base_email("fred@qwantic.com"), "fred@qwantic.com");
        assert_eq!(base_email("fred+a+b@qwantic.com"), "fred@qwantic.com");
        assert_eq!(tag_of("fred+nexus@qwantic.com").as_deref(), Some("nexus"));
        assert_eq!(tag_of("fred@qwantic.com"), None);
        assert_eq!(tag_of("fred+@qwantic.com"), None);
    }

    #[test]
    fn le_texte_choisi_est_nettoye() {
        assert_eq!(clean_tag("Nexus").as_deref(), Some("nexus"));
        assert_eq!(clean_tag("  mon pc / maison ").as_deref(), Some("mon-pc-maison"));
        assert_eq!(clean_tag("+++").as_deref(), None);
        assert_eq!(clean_tag("-a-").as_deref(), Some("a"));
        assert_eq!(clean_tag("a..b").as_deref(), Some("a.b"));
        assert!(clean_tag(&"x".repeat(100)).unwrap().len() <= TAG_MAX);
    }

    #[test]
    fn with_tag_remplace_la_sous_adresse_existante() {
        assert_eq!(with_tag("fred@qwantic.com", "nexus").unwrap(), "fred+nexus@qwantic.com");
        assert_eq!(with_tag("Fred+vieux@qwantic.com", "Sagittarius").unwrap(), "fred+sagittarius@qwantic.com");
        assert!(with_tag("fred@qwantic.com", "+++").is_err());
        assert!(with_tag("pas-un-email", "x").is_err());
    }

    #[test]
    fn la_suggestion_evite_les_adresses_prises() {
        let none = |_: &str| false;
        assert_eq!(suggest("fred@q.com", "Nexus", &none), "fred+nexus@q.com");
        assert_eq!(suggest("fred@q.com", "", &none), "fred+station@q.com");
        let taken = |a: &str| a == "fred+nexus@q.com" || a == "fred+nexus2@q.com";
        assert_eq!(suggest("fred@q.com", "nexus", &taken), "fred+nexus3@q.com");
    }
}
