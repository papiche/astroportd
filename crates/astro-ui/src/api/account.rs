//! Compte : profil, site, clés, jetons, appareils, restauration, retour d'usage.
//!
//! Routes et gestionnaires de ce domaine ; le trait [`Backend`] et les types partagés restent dans `api/mod.rs`.

use super::*;

/// Compte : profil, site, clés, jetons, appareils, restauration, retour d'usage.
pub trait AccountApi: Auth {
    /// Carte de secours du titulaire après nouvelle vérification du PASS.
    fn recovery_card(&self, _who: &Principal, _ip: Option<std::net::IpAddr>, _pass: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("carte non disponible")) }
    }
    /// Empreinte du compte sur les communs : disque utilisé et quota de sa formule, Opex et Capex.
    fn footprint(&self, who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send;
    /// Comptes hébergés : disque, cycle de vie (Capitaine).
    fn accounts(&self, who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send;
    /// Jeton de secours d'un compte hébergé (Capitaine).
    fn account_token(&self, who: &Principal, hex: String) -> impl Future<Output = Result<Value, ApiError>> + Send;
    /// Fixe (ou retire, avec `None`) le quota d'un compte hébergé (Capitaine) : il remplace celui de la formule du compte.
    fn account_quota(&self, _who: &Principal, _hex: String, _quota_bytes: Option<u64>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("quota non réglable sur cette station")) }
    }
    /// Appareils du compte : un jeton WebDAV chacun, confiné à un dossier du uCloud.
    fn devices_list(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("appareils non disponibles sur cette station")) }
    }
    /// Ajoute un appareil (corps JSON : `label`, `root`, `mode`) ; rend son jeton, montré une seule fois.
    fn devices_add(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("appareils non disponibles sur cette station")) }
    }
    /// Révoque un appareil.
    fn devices_revoke(&self, _who: &Principal, _id: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("appareils non disponibles sur cette station")) }
    }
    /// « Mon compte » : identité, profil, accès WebDAV, relais annoncés.
    fn account(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Mon compte n'est pas disponible sur cette station")) }
    }
    /// Site public du compte (dossier `/Public`) : nom, adresses, état.
    fn account_site(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("site public non disponible sur cette station")) }
    }
    /// Dépose le site d'exemple dans `/Public` (`force` : écrase la page d'accueil existante).
    fn account_site_example(&self, _who: &Principal, _force: bool) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("site public non disponible sur cette station")) }
    }
    /// Modèles de site (`astroportd::site_templates`) : `list` (modèles livrés, galerie Nostr avec ses « J'aime », modèle installé,
    /// dossiers de Public que le membre peut proposer), `install` (`{cid}`), `remove`, `propose` (`{folder}` : signe et publie le
    /// kind 30857), `like` (`{cid}`), `preview` (`{cid}` : image d'aperçu vérifiée, en base64).
    fn site_templates(&self, _who: &Principal, _op: &'static str, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("modèles de site non disponibles sur cette station")) }
    }
    /// Reçoit l'image de profil du compte : `{ kind: "picture" | "banner", data: base64, origin? }`.
    fn account_image(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("images de profil non disponibles sur cette station")) }
    }
    /// Images publiques du compte (avatar, bandeau, envois NIP-96) : `{ images: [{ cid, mime, size, added_at, in_use }], used, quota }`.
    fn public_images(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("images publiques non disponibles sur cette station")) }
    }
    /// Retire une image publique du compte : libère son quota. Refusée tant qu'elle sert d'image ou de bandeau de profil.
    fn public_image_delete(&self, _who: &Principal, _cid: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("images publiques non disponibles sur cette station")) }
    }
    /// Position du membre (arrondie par la station à la maille UMAP de 0,01°) : la station la plus proche tient ses
    /// informations de quartier. `{lat, lon}`, ou `{}` pour l'effacer.
    fn account_position(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("position non disponible sur cette station")) }
    }
    /// Modifie le profil (`name`, `about`, `picture`, `banner`, `lang`).
    fn account_profile(&self, _who: &Principal, _patch: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Mon compte n'est pas disponible sur cette station")) }
    }
    /// Connexion par code PASS (public) : rend le jeton de session. `ip` : limite de débit par adresse.
    fn account_unlock(&self, _ip: Option<std::net::IpAddr>, _email: String, _pass: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("connexion par PASS non disponible sur cette station")) }
    }
    /// Mon blog : `list` (articles, brouillons, groupes, thème), `friends` (articles de mes amis réciproques, publics ou qu'ils m'ont
    /// réservés), `publish` (note, article, brouillon, suppression, signés ici), `preview`
    /// (Markdown rendu comme sur le site), `image` (image d'article rangée dans Public), `settings` (thème du site).
    fn blog(&self, _who: &Principal, _op: &'static str, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("blog non disponible sur cette station")) }
    }
    /// Recherche transversale (hors fichiers) : conversations, notes et articles du membre et de ses amis, carnet d'adresses.
    fn find(&self, _who: &Principal, _q: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Ok(json!({ "messages": [], "notes": [], "contacts": [] })) }
    }
    /// Recherche unifiée : fiches de la Médiathèque, messages, carnet, noms du coffre, notes des cercles N¹ et N². `q` accepte des champs
    /// (`acteur:miyazaki`), `scopes` restreint les étendues (vide : toutes). Rend `{ items, counts, terms }`.
    fn search_all(&self, _who: &Principal, _q: String, _scopes: Vec<String>, _limit: usize) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Ok(json!({ "items": [], "counts": {}, "terms": [] })) }
    }
    /// Signe un événement avec la clé du compte (signataire distant : la clé ne quitte jamais la station).
    fn account_sign(&self, _who: &Principal, _event: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("signature non disponible sur cette station")) }
    }
    /// Le Capitaine lève le verrouillage du PASS d'un compte.
    fn pass_unlock(&self, _who: &Principal, _hex: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("connexion par PASS non disponible sur cette station")) }
    }
    /// Le Capitaine éjecte un MULTIPASS créé ici qui ne s'est jamais connecté en 24 h (aucune Ğ1 reçue).
    fn account_eject(&self, _who: &Principal, _hex: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("éjection non disponible sur cette station")) }
    }
    /// Le Capitaine crée un MULTIPASS (même si les inscriptions sont fermées). Rend ce qu'il doit remettre au titulaire, une seule fois :
    /// identifiant, code PASS, jeton et clé de secours (P1, texte et QR).
    fn account_create(&self, _who: &Principal, _email: String, _lang: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("création de comptes non disponible sur cette station")) }
    }
    /// Le Capitaine choisit qui règle l'hébergement d'un compte : ce plan (`plane` absent), ou le compte de **la même personne**
    /// dans une UPlanet voisine servie par la station, créé s'il n'existe pas (la réponse porte alors ses codes, une seule fois).
    /// Les fichiers, les amis et les accès du compte ne bougent pas : seule la facture change de portefeuille.
    fn account_payer(&self, _who: &Principal, _hex: String, _plane: Option<String>, _lang: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("cette station ne sert qu'une UPlanet")) }
    }
    /// Le membre choisit lui-même qui règle son hébergement : cette UPlanet (`plane` absent), ou son compte dans une UPlanet
    /// voisine qui encaisse l'hébergement (Â…), ouvert s'il n'existe pas (la réponse porte alors ses codes, une seule fois).
    fn my_payer(&self, _who: &Principal, _plane: Option<String>, _lang: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("cette station ne sert qu'une UPlanet")) }
    }
    /// Offres de portefeuille en cours et portefeuilles ouverts (Capitaine).
    fn wallet_offers(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("portefeuilles offerts non disponibles sur cette station")) }
    }
    /// Le Capitaine offre un portefeuille d'une UPlanet Ẑen de la station : un lien et un QR à usage unique.
    fn wallet_offer_create(&self, _who: &Principal, _plane: String, _label: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("portefeuilles offerts non disponibles sur cette station")) }
    }
    /// Le Capitaine retire une offre pas encore prise.
    fn wallet_offer_revoke(&self, _who: &Principal, _token: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("portefeuilles offerts non disponibles sur cette station")) }
    }
    /// Portefeuilles du membre ouverts dans d'autres UPlanet, avec leur solde.
    fn my_wallets(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("portefeuilles non disponibles sur cette station")) }
    }
    /// Le membre regarde (`confirm` faux), puis accepte, le portefeuille offert par un lien `https://<station>/wallet/<jeton>`.
    fn my_wallet_join(&self, _who: &Principal, _url: String, _confirm: bool, _lang: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("portefeuilles non disponibles sur cette station")) }
    }
    /// Le membre agit sur un portefeuille qu'il détient sur **une autre station** (`g1pub`, `op` : `history`, `recipients`, `preview`
    /// ou `send`, et le corps de l'opération) : sa station le signe et l'envoie à celle qui tient le portefeuille.
    fn my_wallet_remote(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("portefeuilles non disponibles sur cette station")) }
    }
    /// Le membre retire un portefeuille de sa liste.
    fn my_wallet_forget(&self, _who: &Principal, _g1pub: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("portefeuilles non disponibles sur cette station")) }
    }
    /// Le Capitaine désigne un autre MULTIPASS hébergé ici comme Capitaine de la station (l'ancien reste un MULTIPASS ordinaire).
    /// Le démon relit son Capitaine au démarrage : la réponse dit si le redémarrage peut se faire depuis l'interface.
    fn captain_set(&self, _who: &Principal, _hex: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("changement de Capitaine non disponible sur cette station")) }
    }
    /// Le Capitaine retire un MULTIPASS resté sans activité plus d'un mois : clés mises à la corbeille (30 jours), compte
    /// plus hébergé ici. Réversible pendant 30 jours.
    fn account_remove(&self, _who: &Principal, _hex: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("retrait des comptes non disponible sur cette station")) }
    }
    /// Le Capitaine **supprime complètement** un MULTIPASS (hébergé ou déjà retiré, sans attente ; jamais le Capitaine) : Ğ1 reversées, adieu
    /// Nostr signé de sa clé (profil vidé, suppressions), données, blobs et clés effacés. Sans retour : `confirm` doit
    /// redonner l'adresse du compte.
    fn account_delete(&self, _who: &Principal, _hex: String, _confirm: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("suppression des comptes non disponible sur cette station")) }
    }
    /// Montre le jeton WebDAV en vigueur, sans le changer.
    fn account_token_show(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Mon compte n'est pas disponible sur cette station")) }
    }
    /// Change le jeton WebDAV : l'ancien cesse de fonctionner.
    fn account_token_rotate(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Mon compte n'est pas disponible sur cette station")) }
    }
    /// Exporte les clés secrètes du compte (confirmation explicite). `pass` : le PASS retapé, vérifié s'il est donné (l'écran
    /// Sauvegarde le demande toujours ; une application qui s'authentifie par jeton peut s'en passer).
    fn account_export_keys(&self, _who: &Principal, _confirm: bool, _ip: Option<std::net::IpAddr>, _pass: Option<String>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Mon compte n'est pas disponible sur cette station")) }
    }
    /// Retour d'un utilisateur (`POST /api/v1/feedback`) : issue Git de la coopérative, ou gardé sur la station.
    fn feedback(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("retours non activés sur cette station")) }
    }
    /// Les fiches plantes sont-elles proposées ? (clé Pl@ntNet de la coopérative, ou fiches déjà écrites) Sans cela, pas de
    /// rubrique « Plantes » à côté de la Médiathèque.
    fn plants_offered(&self, _who: &Principal) -> impl Future<Output = bool> + Send {
        async { false }
    }
    /// Le MULTIPASS a-t-il déclaré une IA (Ollama ou clé d'API) ? Sans cela, l'onglet BRO n'apparaît pas.
    fn ai_declared(&self, _who: &Principal) -> impl Future<Output = bool> + Send {
        async { false }
    }
    /// Le compte peut-il créer des Ğ1Billets ? (le Capitaine, ou un MULTIPASS qu'il a autorisé)
    fn billet_issuer(&self, _who: &Principal) -> impl Future<Output = bool> + Send {
        async { false }
    }
    /// La station sert-elle l'UPlanet Â ? Elle dévoile au Capitaine le partage de services entre stations (Réseau › Partages)
    /// et aux membres le choix de régler leur hébergement en Â.
    fn astro_active(&self) -> bool {
        false
    }
}

pub(super) fn routes<B: AccountApi>() -> Router<Arc<UiState<B>>> {
    Router::new()
        .route("/api/v1/me", get(me::<B>))
        .route("/api/v1/devices", get(devices_list::<B>).post(devices_add::<B>))
        .route("/api/v1/devices/revoke", post(devices_revoke::<B>))
        .route("/api/v1/devices/apple.mobileconfig", get(super::apple_profile::profile))
        .route("/api/v1/me/footprint", get(footprint::<B>))
        .route("/api/v1/feedback", post(feedback::<B>).options(cors_preflight))
        .route("/api/v1/account", get(account::<B>))
        .route("/api/v1/account/profile", post(account_profile::<B>))
        .route("/api/v1/account/position", post(account_position::<B>))
        .route("/api/v1/account/image", post(account_image::<B>))
        .route("/api/v1/account/images", get(public_images::<B>))
        .route("/api/v1/account/images/{cid}", axum::routing::delete(public_image_delete::<B>))
        .route("/api/v1/account/site", get(account_site::<B>))
        .route("/api/v1/account/site/example", post(account_site_example::<B>))
        .route("/api/v1/account/site/templates", get(site_templates_list::<B>))
        .route("/api/v1/account/site/templates/install", post(site_templates_op::<B, 0>))
        .route("/api/v1/account/site/templates/remove", post(site_templates_op::<B, 1>))
        .route("/api/v1/account/site/templates/propose", post(site_templates_op::<B, 2>))
        .route("/api/v1/account/site/templates/like", post(site_templates_op::<B, 3>))
        .route("/api/v1/account/site/templates/preview", post(site_templates_op::<B, 4>))
        .route("/api/v1/account/token", post(account_token_rotate::<B>))
        .route("/api/v1/account/token/show", post(account_token_show::<B>))
        .route("/api/v1/account/card", post(recovery_card::<B>))
        .route("/api/v1/account/unlock", post(account_unlock::<B>).options(cors_preflight))
        .route("/api/v1/account/sign", post(account_sign::<B>))
        .route("/api/v1/me/blog", get(blog_list::<B>))
        .route("/api/v1/me/blog/friends", get(blog_friends::<B>))
        .route("/api/v1/me/find", get(find::<B>))
        .route("/api/v1/me/search", get(search_all::<B>))
        .route("/api/v1/me/blog/publish", post(blog_op::<B, 0>))
        .route("/api/v1/me/blog/preview", post(blog_op::<B, 1>))
        .route("/api/v1/me/blog/image", post(blog_op::<B, 2>).layer(axum::extract::DefaultBodyLimit::max(24 * 1024 * 1024)))
        .route("/api/v1/me/blog/settings", post(blog_op::<B, 3>))
        .route("/api/v1/station/accounts/{hex}/unlock-pass", post(pass_unlock::<B>))
        .route("/api/v1/station/accounts/{hex}/eject", post(account_eject::<B>))
        .route("/api/v1/station/accounts/{hex}/captain", post(captain_set::<B>))
        .route("/api/v1/station/accounts/{hex}/remove", post(account_remove::<B>))
        .route("/api/v1/station/accounts/{hex}/delete", post(account_delete::<B>))
        .route("/api/v1/account/keys", post(account_keys::<B>).options(cors_preflight))
        .route("/api/v1/station/accounts", get(accounts::<B>).post(account_create::<B>))
        .route("/api/v1/station/accounts/{hex}/token", post(account_token::<B>))
        .route("/api/v1/station/accounts/{hex}/quota", post(account_quota::<B>))
        .route("/api/v1/station/accounts/{hex}/payer", post(account_payer::<B>))
        .route("/api/v1/station/wallet-offers", get(wallet_offers::<B>).post(wallet_offer_create::<B>))
        .route("/api/v1/station/wallet-offers/{token}/revoke", post(wallet_offer_revoke::<B>))
        .route("/api/v1/me/wallets", get(my_wallets::<B>).post(my_wallet_join::<B>))
        .route("/api/v1/me/wallets/forget", post(my_wallet_forget::<B>))
        .route("/api/v1/me/wallets/remote", post(my_wallet_remote::<B>))
        .route("/api/v1/me/payer", post(my_payer::<B>))
}

async fn footprint<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.footprint(&p).await)
}

async fn accounts<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.accounts(&p).await)
}

async fn account_token<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => reply(st.backend.account_token(&p, hex.to_ascii_lowercase()).await),
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct QuotaBody {
    /// Octets ; absent ou `null` : retire le quota propre au compte (retour à celui de sa formule).
    quota_bytes: Option<u64>,
}

async fn account_quota<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>, Json(body): Json<QuotaBody>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => reply(st.backend.account_quota(&p, hex.to_ascii_lowercase(), body.quota_bytes).await),
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct PayerBody {
    /// UPlanet voisine qui règle la facture ; absent ou `null` : ce plan.
    plane: Option<String>,
    #[serde(default)]
    lang: String,
}

async fn account_payer<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>, Json(body): Json<PayerBody>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                let lang = if body.lang.is_empty() { "fr".into() } else { body.lang };
                // Un compte payeur créé ici rend ses codes une seule fois : jamais en cache.
                let mut r = reply(st.backend.account_payer(&p, hex.to_ascii_lowercase(), body.plane.filter(|s| !s.is_empty()), lang).await);
                r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
                r
            }
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct OfferBody {
    plane: String,
    #[serde(default)]
    label: String,
}

async fn wallet_offers<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.wallet_offers(&p).await)
}

async fn wallet_offer_create<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<OfferBody>) -> Response {
    reply(st.backend.wallet_offer_create(&p, body.plane, body.label).await)
}

async fn wallet_offer_revoke<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Path(token): Path<String>) -> Response {
    reply(st.backend.wallet_offer_revoke(&p, token).await)
}

async fn my_payer<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<PayerBody>) -> Response {
    let lang = if body.lang.is_empty() { "fr".into() } else { body.lang };
    // Un compte ouvert ici rend ses codes une seule fois : jamais en cache.
    let mut r = reply(st.backend.my_payer(&p, body.plane.filter(|s| !s.is_empty()), lang).await);
    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

async fn my_wallets<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.my_wallets(&p).await)
}

#[derive(Deserialize)]
struct JoinBody {
    url: String,
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    lang: String,
}

async fn my_wallet_join<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<JoinBody>) -> Response {
    let lang = if body.lang.is_empty() { "fr".into() } else { body.lang };
    // Les codes du portefeuille ne sont rendus qu'une fois : jamais en cache.
    let mut r = reply(st.backend.my_wallet_join(&p, body.url, body.confirm, lang).await);
    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

#[derive(Deserialize)]
struct ForgetBody {
    g1pub: String,
}

async fn my_wallet_remote<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    crate::api::coop::no_store(reply(st.backend.my_wallet_remote(&p, body).await))
}

async fn my_wallet_forget<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<ForgetBody>) -> Response {
    reply(st.backend.my_wallet_forget(&p, body.g1pub).await)
}

async fn devices_list<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.devices_list(&p).await)
}

async fn devices_add<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    reply(st.backend.devices_add(&p, body).await)
}

async fn devices_revoke<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<AgentIdBody>) -> Response {
    reply(st.backend.devices_revoke(&p, body.id).await)
}

async fn account<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.account(&p).await)
}

async fn account_site<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.account_site(&p).await)
}

#[derive(Deserialize, Default)]
struct SiteExampleBody {
    #[serde(default)]
    force: bool,
}

async fn account_site_example<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, body: Option<Json<SiteExampleBody>>) -> Response {
    reply(st.backend.account_site_example(&p, body.map(|b| b.0.force).unwrap_or(false)).await)
}

async fn site_templates_list<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.site_templates(&p, "list", Value::Null).await)
}

async fn site_templates_op<B: AccountApi, const OP: u8>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    let op = match OP {
        0 => "install",
        1 => "remove",
        2 => "propose",
        3 => "like",
        _ => "preview",
    };
    reply(st.backend.site_templates(&p, op, body).await)
}

async fn account_image<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    reply(st.backend.account_image(&p, body).await)
}

async fn public_images<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.public_images(&p).await)
}

async fn public_image_delete<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Path(cid): Path<String>) -> Response {
    reply(st.backend.public_image_delete(&p, cid).await)
}

async fn account_profile<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    reply(st.backend.account_profile(&p, body).await)
}

async fn account_position<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    reply(st.backend.account_position(&p, body).await)
}

async fn account_token_show<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.account_token_show(&p).await)
}

async fn account_token_rotate<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.account_token_rotate(&p).await)
}

async fn recovery_card<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, req: axum::extract::Request) -> Response {
    #[derive(Deserialize)]
    struct CardBody { pass: String }
    let ip = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 1024).await else { return reply(Err(ApiError::bad_request("requête trop grande"))) };
    let Ok(body) = serde_json::from_slice::<CardBody>(&bytes) else { return reply(Err(ApiError::bad_request("PASS requis"))) };
    let mut r = reply(st.backend.recovery_card(&p, ip, body.pass).await);
    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

#[derive(Deserialize)]
struct UnlockBody {
    email: String,
    pass: String,
}

/// Connexion par code PASS : publique (c'est la porte d'entrée). Le jeton rendu n'est jamais mis en cache.
async fn account_unlock<B: AccountApi>(State(st): State<Arc<UiState<B>>>, req: axum::extract::Request) -> Response {
    let ip = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 1024).await else { return reply(Err(ApiError::bad_request("requête trop grande"))) };
    let Ok(body) = serde_json::from_slice::<UnlockBody>(&bytes) else { return reply(Err(ApiError::bad_request("JSON attendu : { \"email\": \"…\", \"pass\": \"123456\" }"))) };
    any_origin(reply(st.backend.account_unlock(ip, body.email, body.pass).await))
}

async fn blog_list<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.blog(&p, "list", Value::Null).await)
}

#[derive(Deserialize)]
struct FindQuery {
    q: String,
}

/// `GET /api/v1/me/find?q=` : 200 caractères au plus.
async fn find<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(f): Query<FindQuery>) -> Response {
    if f.q.len() > 200 {
        return reply(Err(ApiError::bad_request("recherche : 200 caractères au plus")));
    }
    reply(st.backend.find(&p, f.q).await)
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    /// Étendues séparées par des virgules (`media,messages,contacts,coffre,n1,n2`) ; absent : toutes.
    scope: Option<String>,
    limit: Option<usize>,
}

/// `GET /api/v1/me/search?q=&scope=&limit=` : 200 caractères au plus, 100 résultats au plus.
async fn search_all<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(f): Query<SearchQuery>) -> Response {
    if f.q.len() > 200 {
        return reply(Err(ApiError::bad_request("recherche : 200 caractères au plus")));
    }
    let scopes = f.scope.unwrap_or_default().split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).take(8).collect();
    reply(st.backend.search_all(&p, f.q, scopes, f.limit.unwrap_or(30)).await)
}

async fn blog_friends<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    reply(st.backend.blog(&p, "friends", Value::Null).await)
}

async fn blog_op<B: AccountApi, const OP: u8>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    let op = match OP {
        0 => "publish",
        1 => "preview",
        2 => "image",
        _ => "settings",
    };
    reply(st.backend.blog(&p, op, body).await)
}

async fn account_sign<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    reply(st.backend.account_sign(&p, body).await)
}

async fn pass_unlock<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => reply(st.backend.pass_unlock(&p, hex.to_ascii_lowercase()).await),
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

async fn account_eject<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => reply(st.backend.account_eject(&p, hex.to_ascii_lowercase()).await),
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

/// Corps de `POST /api/v1/station/accounts`.
#[derive(serde::Deserialize)]
struct CreateBody {
    email: String,
    #[serde(default)]
    lang: String,
}

async fn account_create<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, body: axum::body::Bytes) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) => match serde_json::from_slice::<CreateBody>(&body) {
                Ok(b) => {
                    // Les secrets de la réponse ne sont jamais remis une seconde fois.
                    let mut r = reply(st.backend.account_create(&p, b.email, if b.lang.is_empty() { "fr".into() } else { b.lang }).await);
                    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
                    r
                }
                Err(_) => reply(Err(ApiError::bad_request("JSON attendu : { \"email\": \"membre@exemple.org\", \"lang\": \"fr\" }"))),
            },
            Err(r) => r,
        },
        Err(r) => r,
    }
}

async fn captain_set<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => reply(st.backend.captain_set(&p, hex.to_ascii_lowercase()).await),
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

async fn account_remove<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => reply(st.backend.account_remove(&p, hex.to_ascii_lowercase()).await),
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct DeleteBody {
    /// L'adresse du compte, retapée par le Capitaine.
    #[serde(default)]
    confirm: String,
}

async fn account_delete<B: AccountApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>, Json(body): Json<DeleteBody>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) && body.confirm.len() <= 320 => reply(st.backend.account_delete(&p, hex.to_ascii_lowercase(), body.confirm).await),
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux) ou confirmation trop longue"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

#[derive(serde::Deserialize)]
struct KeysBody {
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    pass: Option<String>,
}

async fn account_keys<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, req: axum::extract::Request) -> Response {
    let ip = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 1024).await else { return any_origin(reply(Err(ApiError::bad_request("requête trop grande")))) };
    let Ok(body) = serde_json::from_slice::<KeysBody>(&bytes) else { return any_origin(reply(Err(ApiError::bad_request("JSON attendu : { \"confirm\": true }")))) };
    let mut r = any_origin(reply(st.backend.account_export_keys(&p, body.confirm, ip, body.pass).await));
    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

/// Retour d'un utilisateur : authentifié (le jeton Git de la coopérative n'est jamais offert à un anonyme).
async fn feedback<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if body.len() > 32 * 1024 {
        return any_origin(reply(Err(ApiError::bad_request("retour trop long (32 Ko au plus)"))));
    }
    let _ = headers;
    let Ok(v) = serde_json::from_slice::<Value>(&body) else { return any_origin(reply(Err(ApiError::bad_request("JSON attendu : { \"title\", \"description\", \"source\", \"category\"? }")))) };
    any_origin(reply(st.backend.feedback(&p, v).await))
}

async fn me<B: AccountApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    private(Json(json!({ "hex": p.hex, "email": p.email, "captain": p.captain, "ai": st.backend.ai_declared(&p).await, "plants": st.backend.plants_offered(&p).await, "billet_issuer": st.backend.billet_issuer(&p).await, "astro": st.backend.astro_active() })).into_response())
}
