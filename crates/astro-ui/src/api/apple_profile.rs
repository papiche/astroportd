//! Profil de configuration Apple (`.mobileconfig`) : contacts (CardDAV) et agenda (CalDAV) d'un iPhone, d'un iPad ou d'un Mac en
//! un geste, depuis l'assistant « 📲 Connecter mon appareil » (`web/m-devices-start.js`).
//!
//! Le profil ne porte **aucun secret** : iOS demande le mot de passe pendant l'installation, et le membre y colle le jeton de
//! l'appareil. L'adresse n'a donc pas besoin d'être protégée : elle ne dit rien de plus que ce qu'on lui donne (l'identifiant),
//! ne vérifie pas qu'un compte existe (rien à énumérer) et ne touche à aucune donnée. Serveur et port viennent de l'en-tête `Host`
//! de la requête : l'adresse même par laquelle l'appareil a joint la station. Identifiants de charge stables (empreinte de
//! l'hôte et de l'identifiant) : réinstaller le profil remplace l'ancien au lieu d'en ajouter un second.

use sha2::{Digest, Sha256};

use super::*;

#[derive(Deserialize)]
pub(super) struct ProfileQuery {
    login: String,
}

/// Échappement XML d'une valeur de chaîne du plist.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Hexadécimal minuscule.
fn hexa(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// UUID (forme 8-4-4-4-12) stable, tiré de l'empreinte de `seed`.
fn uuid(seed: &str) -> String {
    let h = hexa(&Sha256::digest(seed.as_bytes()));
    format!("{}-{}-4{}-a{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32]).to_ascii_uppercase()
}

/// Hôte accepté : nom ou adresse, port facultatif, rien d'autre (il est recopié dans le profil).
fn split_host(host: &str) -> Option<(String, u16)> {
    let host = host.trim();
    if host.is_empty() || host.len() > 253 || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']')) {
        return None;
    }
    // `[::1]:8443`, `station.example:8443`, `station.example`.
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) if !n.is_empty() && (!n.contains(':') || n.ends_with(']')) => (n, Some(p.parse::<u16>().ok()?)),
        _ => (host, None),
    };
    let local = name == "localhost" || name.starts_with("127.") || name == "[::1]";
    Some((name.to_owned(), port.unwrap_or(if local { 80 } else { 443 })))
}

/// Le profil : un compte CardDAV et un compte CalDAV, chiffrés (TLS) sauf en boucle locale.
#[must_use]
pub fn render(host: &str, port: u16, login: &str) -> String {
    let ssl = !(host == "localhost" || host.starts_with("127.") || host == "[::1]");
    let (h, l) = (esc(host), esc(login));
    let id = format!("one.astroport.ucloud.{}", hexa(&Sha256::digest(format!("{host}|{login}").as_bytes())[..6]));
    let account = |kind: &str, prefix: &str, what: &str| {
        format!(
            "<dict>\n<key>PayloadType</key><string>com.apple.{kind}.account</string>\n<key>PayloadVersion</key><integer>1</integer>\n\
             <key>PayloadIdentifier</key><string>{id}.{kind}</string>\n<key>PayloadUUID</key><string>{uuid}</string>\n\
             <key>PayloadDisplayName</key><string>{what}</string>\n<key>{prefix}AccountDescription</key><string>{what} · {h}</string>\n\
             <key>{prefix}HostName</key><string>{h}</string>\n<key>{prefix}Port</key><integer>{port}</integer>\n\
             <key>{prefix}UseSSL</key><{ssl}/>\n<key>{prefix}Username</key><string>{l}</string>\n</dict>\n",
            uuid = uuid(&format!("{id}.{kind}")),
        )
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n<key>PayloadContent</key>\n<array>\n{card}{cal}</array>\n\
         <key>PayloadDisplayName</key><string>uCloud · {h}</string>\n\
         <key>PayloadDescription</key><string>Vos contacts et votre agenda sur votre station. Au moment d'installer, collez le jeton de l'appareil comme mot de passe.</string>\n\
         <key>PayloadIdentifier</key><string>{id}</string>\n<key>PayloadUUID</key><string>{uuid}</string>\n\
         <key>PayloadType</key><string>Configuration</string>\n<key>PayloadVersion</key><integer>1</integer>\n\
         <key>PayloadRemovalDisallowed</key><false/>\n</dict>\n</plist>\n",
        card = account("carddav", "CardDAV", "Contacts"),
        cal = account("caldav", "CalDAV", "Agenda"),
        uuid = uuid(&id),
    )
}

/// `GET /api/v1/devices/apple.mobileconfig?login=<identifiant>` : le profil à installer.
pub(super) async fn profile(headers: HeaderMap, Query(q): Query<ProfileQuery>) -> Response {
    let login = q.login.trim();
    if login.is_empty() || login.chars().count() > 254 || login.chars().any(char::is_control) {
        return reply(Err(ApiError::bad_request("identifiant attendu")));
    }
    let Some((host, port)) = headers.get(header::HOST).and_then(|v| v.to_str().ok()).and_then(split_host) else {
        return reply(Err(ApiError::bad_request("hôte de la station illisible")));
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-apple-aspen-config"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"uCloud.mobileconfig\""),
            (header::CACHE_CONTROL, "no-store"),
        ],
        render(&host, port, login),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_profile_names_the_station_and_the_login_but_carries_no_secret() {
        let p = render("qo-op.com", 443, "léa&co@qo-op.com");
        for want in ["com.apple.carddav.account", "com.apple.caldav.account", "<key>CardDAVHostName</key><string>qo-op.com</string>",
            "<key>CalDAVPort</key><integer>443</integer>", "<key>CardDAVUseSSL</key><true/>", "léa&amp;co@qo-op.com"] {
            assert!(p.contains(want), "{want} absent :\n{p}");
        }
        assert!(!p.contains("Password"), "aucun mot de passe dans le profil");
        assert_eq!(p, render("qo-op.com", 443, "léa&co@qo-op.com"), "stable : réinstaller remplace");
        assert_ne!(uuid("a"), uuid("b"));
        assert_eq!(uuid("a").len(), 36);
    }

    #[tokio::test]
    async fn the_station_serves_it_as_a_profile_for_the_host_the_phone_used() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("station.example:8443"));
        let r = profile(h.clone(), Query(ProfileQuery { login: "lea@qo-op.com".into() })).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/x-apple-aspen-config");
        let body = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        assert!(body.contains("<string>station.example</string>") && body.contains("<integer>8443</integer>") && body.contains("lea@qo-op.com"));
        assert_eq!(profile(h, Query(ProfileQuery { login: " ".into() })).await.status(), StatusCode::BAD_REQUEST);
        let mut bad = HeaderMap::new();
        bad.insert(header::HOST, HeaderValue::from_static("evil</string>"));
        assert_eq!(profile(bad, Query(ProfileQuery { login: "a".into() })).await.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn hosts_are_parsed_and_hostile_ones_refused() {
        assert_eq!(split_host("qo-op.com"), Some(("qo-op.com".into(), 443)));
        assert_eq!(split_host("station.example:8443"), Some(("station.example".into(), 8443)));
        assert_eq!(split_host("127.0.0.1:8090"), Some(("127.0.0.1".into(), 8090)));
        assert_eq!(split_host("localhost"), Some(("localhost".into(), 80)));
        assert_eq!(split_host("[::1]:8090"), Some(("[::1]".into(), 8090)));
        for bad in ["", "a b", "x</string>", "h:99999", "h:abc", "a\"b"] {
            assert!(split_host(bad).is_none(), "{bad}");
        }
        assert!(render("127.0.0.1", 8090, "a").contains("<key>CardDAVUseSSL</key><false/>"));
    }
}
