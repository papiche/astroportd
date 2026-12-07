//! Économie coopérative : vision de la constellation, portefeuilles, charte, Ğ1Billet, hébergement.
//!
//! Routes et gestionnaires de ce domaine ; le trait [`Backend`] et les types partagés restent dans `api/mod.rs`.

use super::*;

/// Économie coopérative : vision de la constellation, portefeuilles, charte, Ğ1Billet, hébergement.
pub trait CoopApi: Auth {
    /// Constellation : nœuds de l'essaim, Power-Score, distance, statut, services (Capitaine).
    fn constellation(&self, who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send;
    /// Régie coopérative : parts 3×1/3 de la dernière semaine, provision fiscale, Love Ledger (Capitaine).
    fn economy(&self, who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send;
    /// Carburant de la station : portefeuille maître à créditer pour ouvrir les portefeuilles coopératifs (Capitaine).
    /// `{ enabled: false }` sans transaction primale ; sinon `{ master, needed_g1_cents, spendable_g1_cents, waiting, ready, total, at }`.
    fn fuel(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Ok(json!({ "enabled": false })) }
    }
    /// Fixe le quota ET le prix hebdomadaire (ẑ) d'un compte hébergé (Capitaine) ; `None` retire le réglage propre au
    /// compte (retour au palier par défaut du Capitaine).
    fn account_hosting(&self, _who: &Principal, _hex: String, _quota_bytes: Option<u64>, _weekly_zen: Option<u64>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("hébergement non réglable sur cette station")) }
    }
    /// Palier par défaut du Capitaine (quota et prix hebdomadaire des MULTIPASS sans réglage propre) : lecture.
    fn hosting_defaults(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("hébergement non réglable sur cette station")) }
    }
    /// Palier par défaut du Capitaine : écriture (`None` retire le réglage).
    fn set_hosting_defaults(&self, _who: &Principal, _quota_bytes: Option<u64>, _weekly_zen: Option<u64>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("hébergement non réglable sur cette station")) }
    }
    /// Île « Ğ1 en différé » : `me` et `pay` pour le membre, `status`, `open`, `close` pour le Capitaine.
    fn island(&self, _who: &Principal, _op: &'static str, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("île (Ğ1 en différé) non activée sur cette station")) }
    }
    /// Ventilation et niveaux (`docs/design/VENTILATION.md` §10) : `get`, `set`, `trigger`, `people` pour le membre ;
    /// `hosting_get`, `hosting_set`, `hosting_trigger`, `levels_get`, `levels_set` pour le Capitaine.
    fn ventilation(&self, _who: &Principal, _op: &'static str, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("ventilation non activée sur cette station")) }
    }
    /// Configuration coopérative de la constellation (Capitaine) : sections, valeurs en clair, secrets masqués.
    fn coop_config(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("configuration coopérative non disponible sur cette station")) }
    }
    /// Modifie la configuration coopérative : `{ clé: valeur | null }` (Capitaine).
    fn coop_config_set(&self, _who: &Principal, _patch: std::collections::BTreeMap<String, Option<String>>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("configuration coopérative non disponible sur cette station")) }
    }
    /// Historique des virements du membre connecté (Mes Ẑen), le plus récent d'abord : `{ items, next, indexer }` ; `after` est
    /// le curseur `next` de la page précédente.
    fn member_history(&self, _who: &Principal, _after: Option<String>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("historique des virements non disponible sur cette station")) }
    }
    /// Historique des virements du membre dans **son compte d'une autre UPlanet** de la station (`plane`) : comme
    /// [`CoopApi::member_history`], lu sur l'adresse Ğ1 de ce compte.
    fn member_history_in(&self, _who: &Principal, _plane: String, _after: Option<String>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("UPlanet voisines non disponibles sur cette station")) }
    }
    /// Clé du compte du membre dans une autre UPlanet de la station : `{ hex, plane }` (pour son QR « Recevoir »).
    fn member_plane_account(&self, _who: &Principal, _plane: String) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("UPlanet voisines non disponibles sur cette station")) }
    }
    /// Vision de la constellation d'une **autre** UPlanet de la station (`plane`), pour le Capitaine qui en tient la barre : la
    /// même que [`CoopApi::cooperative_view`], rendue par le guichet de ce plan et vue par la clé du Capitaine là-bas.
    fn cooperative_view_of(&self, _who: &Principal, _plane: String, _ledger: Option<(u64, usize)>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("cette station ne sert qu'une UPlanet")) }
    }
    /// Vision de la constellation, pour tout membre : `None` = portefeuilles, soldes, nom, charte et état de l'historique ;
    /// `Some((depuis, au plus))` = historique des virements de la coopérative pour la carte animée.
    fn cooperative_view(&self, _who: &Principal, _ledger: Option<(u64, usize)>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("vision de la constellation non disponible sur cette station")) }
    }
    /// Le Capitaine signe la charte d'empreinte `sha256` (la version courante) : `{ version, sha256, at }`.
    fn charter_accept(&self, _who: &Principal, _sha256: &str) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("acceptation de la charte non disponible sur cette station")) }
    }
    /// Dépenses de la coopérative (publiques) : `{ expenses, pending, captains, i_am_captain, section, wallets }`.
    fn expenses(&self, _who: &Principal, _plane: Option<String>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("dépenses non disponibles sur cette station")) }
    }
    /// Un membre dépose une demande de dépense : `{ wallet, zen_cents, motive, doc }`.
    fn expense_submit(&self, _who: &Principal, _plane: Option<String>, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("dépenses non disponibles sur cette station")) }
    }
    /// Un Capitaine approuve (`true`) ou refuse (`false`) la demande `id`.
    fn expense_vote(&self, _who: &Principal, _plane: Option<String>, _id: String, _approve: bool) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("dépenses non disponibles sur cette station")) }
    }
    /// Versement de Ẑen par le Capitaine : `op` = `recipients`, `preview` (devis) ou `send` (confirmé) ; réservé au Capitaine.
    fn zen_credit(&self, _who: &Principal, _op: &'static str, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("versement de Ẑen non disponible sur cette station")) }
    }
    /// Alertes ouvertes de la station et opérations restées en suspens (Capitaine) : `{ alerts: [...], pending: [...] }`.
    fn captain_alerts(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("alertes non disponibles sur cette station")) }
    }
    /// Le Capitaine marque une alerte traitée.
    fn captain_alert_done(&self, _who: &Principal, _id: i64) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("alertes non disponibles sur cette station")) }
    }
    /// Le Capitaine efface une alerte (`Some(id)`) ou toutes (`None`).
    fn captain_alert_delete(&self, _who: &Principal, _id: Option<i64>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("alertes non disponibles sur cette station")) }
    }
    /// Autorise (ou retire) un MULTIPASS hébergé à créer des Ğ1Billets (Capitaine).
    fn account_billet_issuer(&self, _who: &Principal, _hex: String, _allowed: bool) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Crée des Ğ1Billets (émetteurs autorisés) : `{ count, amount_zen, valid_days?, return_to_issuer?, origin? }`.
    fn billet_issue(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Finance un billet créé par l'appelant : `{ g1pub }`.
    fn billet_fund(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Supprime un billet créé par l'appelant qui n'est pas encore financé (retiré de Nostr) : `{ g1pub }`.
    fn billet_delete(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Retire une étape du carnet d'un billet de l'appelant : `{ g1pub, id }`.
    fn billet_hide_step(&self, _who: &Principal, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Les billets créés par l'appelant, avec leur état (`plane` : dans une autre UPlanet de la station, pour son Capitaine).
    fn billet_issued(&self, _who: &Principal, _plane: Option<String>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Les habillages disponibles (profil, coopérative, Eugro, Astroport) pour le concepteur visuel de planche.
    fn billet_styles(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Statistiques des Ğ1Billets d'une UPlanet (Capitaine) ; `plane` : une autre UPlanet de la station.
    fn billet_stats(&self, _who: &Principal, _plane: Option<String>) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Ğ1Billet (public : le billet est un titre au porteur) : `op` = `check` (adresse), `identify` (deux parts), `destination` ou
    /// `redeem` ; `ip` : limite de débit. L'erreur est rangée par nature : refus, trop de demandes, service incomplet…
    fn billet(&self, _ip: Option<std::net::IpAddr>, _op: &'static str, _body: Value) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("Ğ1Billets non disponibles sur cette station")) }
    }
    /// Le compte est-il inscrit sur OpenCollective ? (`GET /api/v1/account/oc`) : seulement pour l'adresse du compte appelant.
    fn account_oc(&self, _who: &Principal) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("vérification OpenCollective non activée sur cette station")) }
    }
    /// Solde d'une adresse Ğ1 (`GET /check_balance?g1pub=`, public) : `{ g1pub, balance, g1_cents, zen, zen_cents }`.
    fn check_balance(&self, _g1pub: &str) -> impl Future<Output = Result<Value, ApiError>> + Send {
        async { Err(ApiError::unavailable("solde indisponible sur cette station")) }
    }
    /// Clé Nostr publique de l'UPlanet (`GET /UPLANET/HEX`, ou `/UPLANET/G1HEX` si `g1`), en hexadécimal.
    fn uplanet_hex(&self, _g1: bool) -> impl Future<Output = Result<String, ApiError>> + Send {
        async { Err(ApiError::unavailable("clé de l'UPlanet non disponible")) }
    }
}

pub(super) fn routes<B: CoopApi>() -> Router<Arc<UiState<B>>> {
    Router::new()
        // Compatibilité des clients historiques (zelkova, coracle) : mêmes noms qu'Astroport.ONE, sur le port unique.
        .route("/check_balance", get(check_balance::<B>))
        .route("/api/v1/account/oc", get(account_oc::<B>).options(cors_preflight))
        .route("/UPLANET/HEX", get(uplanet_hex::<B>))
        .route("/UPLANET/G1HEX", get(uplanet_g1hex::<B>))
        .route("/api/v1/station/coop", get(coop_get::<B>).post(coop_set::<B>))
        .route("/api/v1/me/ventilation", get(vent_get::<B>).post(vent_set::<B>))
        .route("/api/v1/me/ventilation/trigger", post(vent_trigger::<B>))
        .route("/api/v1/me/ventilation/people", get(vent_people::<B>))
        .route("/api/v1/station/hosting/ventilation", get(vent_hosting_get::<B>).post(vent_hosting_set::<B>))
        .route("/api/v1/station/hosting/ventilation/trigger", post(vent_hosting_trigger::<B>))
        .route("/api/v1/station/hosting/levels", get(levels_get::<B>).post(levels_set::<B>))
        .route("/api/v1/station/hosting/price", get(hosting_price_get::<B>).post(hosting_price_set::<B>))
        .route("/api/v1/island", get(island_me::<B>))
        .route("/api/v1/island/pay", post(island_pay::<B>))
        .route("/api/v1/station/island", get(island_status::<B>))
        .route("/api/v1/station/island/open", post(island_open::<B>))
        .route("/api/v1/station/island/close", post(island_close::<B>))
        .route("/api/v1/station/island/auto", post(island_auto::<B>))
.route("/api/v1/station/alerts", get(alerts_get::<B>))
.route("/api/v1/station/alerts/{id}/done", post(alert_done::<B>))
.route("/api/v1/station/alerts/{id}/delete", post(alert_delete::<B>))
.route("/api/v1/station/alerts/clear", post(alerts_clear::<B>))
        .route("/api/v1/constellation", get(constellation_get::<B>))
        .route("/api/v1/constellation/ledger", get(constellation_ledger::<B>))
        .route("/api/v1/constellation/charter/accept", post(charter_accept::<B>))
        .route("/api/v1/expenses", get(expenses_get::<B>).post(expense_submit::<B>))
        .route("/api/v1/expenses/{id}/vote", post(expense_vote::<B>))
        .route("/api/v1/billet/check", get(billet_check::<B>))
        .route("/api/v1/billet/destination", get(billet_destination::<B>))
        .route("/api/v1/billet/identify", post(billet_identify::<B>))
        .route("/api/v1/billet/redeem", post(billet_redeem::<B>))
        .route("/api/v1/billet/carnet", get(billet_carnet::<B>))
        .route("/api/v1/billet/step", post(billet_step::<B>))
        .route("/api/v1/billet/step/hide", post(billet_hide_step::<B>))
        .route("/api/v1/billet/issue", post(billet_issue::<B>))
        .route("/api/v1/billet/fund", post(billet_fund::<B>))
        .route("/api/v1/billet/delete", post(billet_delete::<B>))
        .route("/api/v1/billet/issued", get(billet_issued::<B>))
        .route("/api/v1/billet/styles", get(billet_styles::<B>))
        .route("/api/v1/billet/stats", get(billet_stats::<B>))
        .route("/api/v1/station/zen-credit/recipients", post(zen_credit_recipients::<B>))
        .route("/api/v1/station/zen-credit/preview", post(zen_credit_preview::<B>))
        .route("/api/v1/station/zen-credit/send", post(zen_credit_send::<B>))
        .route("/api/v1/me/zen/recipients", post(member_zen_recipients::<B>))
        .route("/api/v1/me/zen/preview", post(member_zen_preview::<B>))
        .route("/api/v1/me/zen/send", post(member_zen_send::<B>))
        .route("/api/v1/me/zen/receive", get(member_zen_receive::<B>))
        .route("/api/v1/me/zen/history", get(member_zen_history::<B>))
        .route("/api/v1/station/oc/donations", get(oc_donations::<B>))
        .route("/api/v1/station/oc/peek", get(oc_peek::<B>))
        .route("/api/v1/station/oc/sync", post(oc_sync::<B>))
        .route("/api/v1/station/constellation", get(constellation::<B>))
        .route("/api/v1/station/economy", get(economy::<B>))
        .route("/api/v1/station/fuel", get(fuel::<B>))
        .route("/api/v1/station/accounts/{hex}/hosting", post(account_hosting::<B>))
        .route("/api/v1/station/hosting", get(hosting_defaults::<B>).post(set_hosting_defaults::<B>))
}

/// Règle de ventilation du membre : lecture.
async fn vent_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    no_store(reply(st.backend.ventilation(&p, "get", Value::Null).await))
}

/// Règle de ventilation du membre : création, remplacement ou suppression (`legs` vide).
async fn vent_set<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "set", body).await))
}

/// Ventilation à la main : `{ zen_cents, nonce, confirm: true }`.
async fn vent_trigger<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "trigger", body).await))
}

/// Cercle N¹ ∪ N² dont la station connaît le portefeuille.
async fn vent_people<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    no_store(reply(st.backend.ventilation(&p, "people", Value::Null).await))
}

/// `?plane=<nom>` d'une lecture : l'UPlanet voisine que le Capitaine pilote, rendue au service dans le corps (`{ "plane": … }`).
fn plane_body(q: PlaneQuery) -> Value {
    match q.plane.filter(|n| !n.is_empty() && n.len() <= 64) {
        Some(plane) => json!({ "plane": plane }),
        None => Value::Null,
    }
}

async fn vent_hosting_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Query(q): Query<PlaneQuery>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "hosting_get", plane_body(q)).await))
}

async fn vent_hosting_set<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "hosting_set", body).await))
}

async fn vent_hosting_trigger<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "hosting_trigger", body).await))
}

/// Niveaux ARMATEUR / CAPITAINE de cette UPlanet (ou de la voisine `?plane=`) : lecture.
async fn levels_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Query(q): Query<PlaneQuery>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "levels_get", plane_body(q)).await))
}

/// Prix hebdomadaire par défaut des loyers de ce plan (ou de la voisine `?plane=`) : lecture.
async fn hosting_price_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Query(q): Query<PlaneQuery>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "hosting_price_get", plane_body(q)).await))
}

/// Prix hebdomadaire par défaut des loyers : `{ price_zen_cents, plane? }`, en Ẑ entiers.
async fn hosting_price_set<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "hosting_price_set", body).await))
}

/// Niveaux ARMATEUR / CAPITAINE : écriture (en vigueur la semaine suivante).
async fn levels_set<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.ventilation(&p, "levels_set", body).await))
}

/// Île « Ğ1 en différé » du membre : crédit disponible, promesses envoyées et reçues.
async fn island_me<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    no_store(reply(st.backend.island(&p, "me", Value::Null).await))
}

/// Promesse de Ğ1 pendant une coupure : `{ to, g1, amount }`.
async fn island_pay<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.island(&p, "pay", body).await))
}

async fn island_status<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.island(&p, "status", Value::Null).await)
}

async fn island_open<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.island(&p, "open", Value::Null).await)
}

async fn island_close<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.island(&p, "close", Value::Null).await)
}

/// Ouverture automatique de l'île : `{ minutes: 1..1440 | null }` (null : seulement à la main).
async fn island_auto<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    reply(st.backend.island(&p, "auto", body).await)
}

async fn constellation<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.constellation(&p).await)
}

async fn economy<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.economy(&p).await)
}

/// Carburant de la station, avec le QR de l'adresse à créditer (lu par Cesium, Ğecko…).
async fn fuel<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.fuel(&p).await.map(|mut v| {
        if let Some(svg) = v["master"].as_str().and_then(crate::qr::svg) {
            v["qr_svg"] = Value::String(svg);
        }
        v
    }))
}

#[derive(Deserialize)]
struct HostingBody {
    /// Octets ; absent ou `null` : pas de quota propre (palier par défaut).
    quota_bytes: Option<u64>,
    /// ẑ par semaine ; absent ou `null` : pas de prix propre (prix par défaut).
    weekly_zen: Option<u64>,
    /// Autorise (`true`) ou retire (`false`) la création de Ğ1Billets ; absent : inchangé.
    #[serde(default)]
    billet_issuer: Option<bool>,
}

async fn account_hosting<B: CoopApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Path(hex): Path<String>, Json(body): Json<HostingBody>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                let hex = hex.to_ascii_lowercase();
                // Une seule action du Capitaine règle l'hébergement et le droit de créer des Ğ1Billets.
                if let Some(allowed) = body.billet_issuer {
                    if let Err(e) = st.backend.account_billet_issuer(&p, hex.clone(), allowed).await {
                        return reply(Err(e));
                    }
                }
                reply(st.backend.account_hosting(&p, hex, body.quota_bytes, body.weekly_zen).await)
            }
            Ok(()) => reply(Err(ApiError::bad_request("clé de compte invalide (64 hexadécimaux)"))),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

async fn hosting_defaults<B: CoopApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) => reply(st.backend.hosting_defaults(&p).await),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

async fn set_hosting_defaults<B: CoopApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, method: Method, uri: Uri, Json(body): Json<HostingBody>) -> Response {
    match who(&st, &headers, &method, &uri).await {
        Ok(p) => match captain_only(&p) {
            Ok(()) => reply(st.backend.set_hosting_defaults(&p, body.quota_bytes, body.weekly_zen).await),
            Err(r) => r,
        },
        Err(r) => r,
    }
}

async fn alerts_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.captain_alerts(&p).await)
}

async fn alert_done<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Path(id): Path<i64>) -> Response {
    reply(st.backend.captain_alert_done(&p, id).await)
}

async fn alert_delete<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Path(id): Path<i64>) -> Response {
    reply(st.backend.captain_alert_delete(&p, Some(id)).await)
}

async fn alerts_clear<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.captain_alert_delete(&p, None).await)
}

async fn coop_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    reply(st.backend.coop_config(&p).await)
}

async fn constellation_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(q): Query<PlaneQuery>) -> Response {
    match q.plane.filter(|n| !n.is_empty() && n.len() <= 64) {
        Some(plane) => reply(st.backend.cooperative_view_of(&p, plane, None).await),
        None => reply(st.backend.cooperative_view(&p, None).await),
    }
}

#[derive(serde::Deserialize)]
struct LedgerQuery {
    since: Option<u64>,
    limit: Option<usize>,
    plane: Option<String>,
}

async fn constellation_ledger<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(q): Query<LedgerQuery>) -> Response {
    let window = Some((q.since.unwrap_or(0), q.limit.unwrap_or(5000).clamp(1, 20_000)));
    match q.plane.filter(|n| !n.is_empty() && n.len() <= 64) {
        Some(plane) => reply(st.backend.cooperative_view_of(&p, plane, window).await),
        None => reply(st.backend.cooperative_view(&p, window).await),
    }
}

#[derive(serde::Deserialize)]
struct BilletQuery {
    g1pub: String,
    /// UPlanet de la station dont le billet relève (page `/scan?plane=…`).
    #[serde(default)]
    plane: Option<String>,
}

/// Lectures publiques d'un billet (valeur, origine, validité) et d'un destinataire. Jamais mises en cache.
async fn billet_check<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Query(q): Query<BilletQuery>, req: axum::extract::Request) -> Response {
    no_store(reply(st.backend.billet(client_ip(&req), "check", serde_json::json!({ "g1pub": q.g1pub, "plane": q.plane })).await))
}

async fn billet_destination<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Query(q): Query<BilletQuery>, req: axum::extract::Request) -> Response {
    no_store(reply(st.backend.billet(client_ip(&req), "destination", serde_json::json!({ "g1pub": q.g1pub, "plane": q.plane })).await))
}

/// Le carnet de route d'un billet traçant : public (une carte le lit sans compte), position arrondie.
async fn billet_carnet<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Query(q): Query<BilletQuery>, req: axum::extract::Request) -> Response {
    no_store(reply(st.backend.billet(client_ip(&req), "carnet", serde_json::json!({ "g1pub": q.g1pub, "plane": q.plane })).await))
}

/// Ajoute une étape au carnet : deux parts (preuve que le billet est en main), note, lien, photo réduite, position facultative.
async fn billet_step<B: CoopApi>(State(st): State<Arc<UiState<B>>>, req: axum::extract::Request) -> Response {
    billet_post_sized(st, "step", req, 128 * 1024).await
}

async fn billet_hide_step<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.billet_hide_step(&p, body).await))
}

/// Deux parts : reconnaître le billet sans y toucher.
async fn billet_identify<B: CoopApi>(State(st): State<Arc<UiState<B>>>, req: axum::extract::Request) -> Response {
    billet_post(st, "identify", req).await
}

/// Encaisse : deux parts et un destinataire. Les parts ne transitent qu'ici, en HTTPS, et ne sont jamais journalisées.
async fn billet_redeem<B: CoopApi>(State(st): State<Arc<UiState<B>>>, req: axum::extract::Request) -> Response {
    billet_post(st, "redeem", req).await
}

/// Création de billets : réservée aux émetteurs que le Capitaine a choisis. Les parts ne sont rendues qu'ici, une fois : `no-store`.
async fn billet_issue<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.billet_issue(&p, body).await))
}

async fn billet_delete<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.billet_delete(&p, body).await))
}

async fn billet_fund<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.billet_fund(&p, body).await))
}

async fn zen_credit_recipients<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "recipients", Value::Null).await))
}

async fn zen_credit_preview<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "preview", body).await))
}

async fn zen_credit_send<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "send", body).await))
}

#[derive(Deserialize)]
struct RecipientsQuery {
    /// Compte du membre dans une autre UPlanet de la station (son nom) ; absent : ORIGIN.
    plane: Option<String>,
}

async fn member_zen_recipients<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(q): Query<RecipientsQuery>) -> Response {
    let body = q.plane.filter(|n| !n.is_empty()).map_or(Value::Null, |n| json!({ "plane": n }));
    no_store(reply(st.backend.zen_credit(&p, "member_recipients", body).await))
}

/// Montant demandé dans un QR « Recevoir » : 1 à 1 000 000 Ẑen entiers, ou rien (le payeur choisit).
#[derive(Deserialize)]
struct ReceiveQuery {
    amount: Option<u32>,
    /// Compte du membre dans une autre UPlanet de la station (son nom) ; absent : ORIGIN.
    plane: Option<String>,
}

/// « Recevoir » : l'adresse `<station>/#/payer?to=<clé>[&a=<Ẑen>]` du membre et son QR. Le payeur la scanne depuis son
/// application (seules la clé et le montant comptent, quelle que soit sa station) ; l'appareil photo d'un téléphone l'ouvre
/// sur cette station. Aucun nom dans le QR : le payeur voit celui que SA station connaît, jamais un nom choisi par le QR.
async fn member_zen_receive<B: CoopApi>(State(st): State<Arc<UiState<B>>>, headers: HeaderMap, Authed(p): Authed, Query(q): Query<ReceiveQuery>) -> Response {
    let amount = match q.amount {
        None | Some(0) => None,
        Some(a @ 1..=1_000_000) => Some(a),
        Some(_) => return reply(Err(ApiError::bad_request("montant de 1 à 1 000 000 Ẑen"))),
    };
    // Dans une autre UPlanet de la station : la clé du compte de ce plan, et le nom du plan (`p`) pour que le payeur règle depuis le sien.
    let plane = q.plane.filter(|n| !n.is_empty());
    let hex = match &plane {
        Some(n) => match st.backend.member_plane_account(&p, n.clone()).await {
            Ok(v) => v["hex"].as_str().unwrap_or_default().to_owned(),
            Err(e) => return reply(Err(e)),
        },
        None => p.hex.clone(),
    };
    let mut url = format!("{}/#/payer?to={}", origin_of(&st, &headers).trim_end_matches('/'), hex);
    if let Some(n) = &plane {
        url.push_str(&format!("&p={n}"));
    }
    if let Some(a) = amount {
        url.push_str(&format!("&a={a}"));
    }
    let Some(svg) = crate::qr::svg(&url) else { return reply(Err(ApiError::unavailable("QR impossible pour cette adresse"))) };
    private(Json(json!({ "url": url, "qr_svg": svg, "hex": hex, "plane": plane, "amount_zen": amount })).into_response())
}

#[derive(serde::Deserialize)]
struct HistoryQuery {
    after: Option<String>,
    /// Compte du membre dans une autre UPlanet de la station (son nom) ; absent : ORIGIN.
    plane: Option<String>,
}

/// « Mes Ẑen » : historique des virements du membre connecté. Le curseur vient de la page précédente : borné et sans
/// caractère qui sortirait d'une variable GraphQL.
async fn member_zen_history<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(q): Query<HistoryQuery>) -> Response {
    let after = q.after.filter(|a| !a.is_empty());
    if after.as_ref().is_some_and(|a| a.len() > 256 || !a.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'=' | b'+' | b'/' | b'-' | b'_'))) {
        return reply(Err(ApiError::bad_request("curseur invalide")));
    }
    match q.plane.filter(|n| !n.is_empty()) {
        Some(plane) => no_store(reply(st.backend.member_history_in(&p, plane, after).await)),
        None => no_store(reply(st.backend.member_history(&p, after).await)),
    }
}

async fn member_zen_preview<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "member_preview", body).await))
}

async fn member_zen_send<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "member_send", body).await))
}

async fn oc_donations<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "oc_status", Value::Null).await))
}

/// État des dons sans aucun crédit (dernier bilan) : pour l'écran de configuration, qui montre sans agir.
async fn oc_peek<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "oc_peek", Value::Null).await))
}

async fn oc_sync<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<Value>) -> Response {
    no_store(reply(st.backend.zen_credit(&p, "oc_sync", body).await))
}

#[derive(serde::Deserialize)]
struct PlaneQuery {
    #[serde(default)]
    plane: Option<String>,
}

async fn billet_issued<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(q): Query<PlaneQuery>) -> Response {
    no_store(reply(st.backend.billet_issued(&p, q.plane).await))
}

async fn billet_styles<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    no_store(reply(st.backend.billet_styles(&p).await))
}

async fn billet_stats<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Query(q): Query<PlaneQuery>) -> Response {
    no_store(reply(st.backend.billet_stats(&p, q.plane).await))
}

async fn billet_post<B: CoopApi>(st: Arc<UiState<B>>, op: &'static str, req: axum::extract::Request) -> Response {
    billet_post_sized(st, op, req, 1024).await
}

/// Comme `billet_post`, avec une taille de corps bornée à `max` octets (la photo d'une étape en demande plus que deux parts).
async fn billet_post_sized<B: CoopApi>(st: Arc<UiState<B>>, op: &'static str, req: axum::extract::Request, max: usize) -> Response {
    let ip = client_ip(&req);
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), max).await else { return reply(Err(ApiError::bad_request("requête trop grande"))) };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else { return reply(Err(ApiError::bad_request("JSON attendu"))) };
    no_store(reply(st.backend.billet(ip, op, body).await))
}

pub(super) fn no_store(mut r: Response) -> Response {
    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

#[derive(serde::Deserialize)]
struct CharterBody {
    sha256: String,
}

async fn charter_accept<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<CharterBody>) -> Response {
    reply(st.backend.charter_accept(&p, &body.sha256).await)
}

fn plane_of(q: PlaneQuery) -> Option<String> {
    q.plane.filter(|n| !n.is_empty() && n.len() <= 64)
}

async fn expenses_get<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(q): Query<PlaneQuery>) -> Response {
    reply(st.backend.expenses(&p, plane_of(q)).await)
}

async fn expense_submit<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed, Query(q): Query<PlaneQuery>, Json(body): Json<Value>) -> Response {
    reply(st.backend.expense_submit(&p, plane_of(q), body).await)
}

#[derive(serde::Deserialize)]
struct VoteBody {
    approve: bool,
}

async fn expense_vote<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Path(id): Path<String>, Query(q): Query<PlaneQuery>, Json(body): Json<VoteBody>) -> Response {
    reply(st.backend.expense_vote(&p, plane_of(q), id, body.approve).await)
}

#[derive(serde::Deserialize)]
struct CoopBody {
    values: std::collections::BTreeMap<String, Option<String>>,
}

async fn coop_set<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Captain(p): Captain, Json(body): Json<CoopBody>) -> Response {
    if body.values.is_empty() || body.values.len() > 64 || body.values.keys().any(|k| k.len() > 64 || !k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')) {
        return reply(Err(ApiError::bad_request("1 à 64 clés en majuscules attendues")));
    }
    reply(st.backend.coop_config_set(&p, body.values).await)
}

async fn account_oc<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Authed(p): Authed) -> Response {
    any_origin(reply(st.backend.account_oc(&p).await))
}

#[derive(Deserialize)]
struct BalanceQuery {
    g1pub: String,
}

/// Solde d'une adresse Ğ1, au format de l'ancien UPassport. Une adresse seulement : jamais d'e-mail (ce serait un moyen de
/// retrouver le portefeuille d'une personne à partir de son adresse).
async fn check_balance<B: CoopApi>(State(st): State<Arc<UiState<B>>>, Query(q): Query<BalanceQuery>) -> Response {
    if q.g1pub.contains('@') || q.g1pub.len() > 64 {
        return any_origin(reply(Err(ApiError::bad_request("une adresse Ğ1 est attendue (pas d'adresse e-mail)"))));
    }
    any_origin(reply(st.backend.check_balance(&q.g1pub).await))
}

async fn uplanet_hex_text<B: CoopApi>(st: &UiState<B>, g1: bool) -> Response {
    any_origin(match st.backend.uplanet_hex(g1).await {
        Ok(hex) => private(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], hex).into_response()),
        Err(e) => reply(Err(e)),
    })
}

async fn uplanet_hex<B: CoopApi>(State(st): State<Arc<UiState<B>>>) -> Response {
    uplanet_hex_text(&st, false).await
}

async fn uplanet_g1hex<B: CoopApi>(State(st): State<Arc<UiState<B>>>) -> Response {
    uplanet_hex_text(&st, true).await
}
