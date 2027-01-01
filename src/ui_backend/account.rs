//! Compte : profil, site, clés, jetons, appareils, retour d'usage.
//!
//! La structure ne porte que les champs que ce domaine utilise ; elle est assemblée par `StationUi::into_router`.

use super::*;

/// État du domaine « account ».
pub struct AccountBackend<B: BlobStore> {
    /// Services partagés.
    pub(super) services: Arc<StationServices>,
    /// Authentification et WebDAV.
    pub(super) dav: Arc<DavState<B>>,
    pub(super) billet: Option<BilletFn>,
    pub(super) site: Option<Arc<crate::public_site::Site<B>>>,
    pub(super) account: Option<Arc<crate::account::AccountService>>,
    pub(super) registrar: Option<Arc<crate::register::Registrar>>,
    pub(super) feedback: Option<Arc<crate::feedback::Feedback>>,
    pub(super) ai: Option<Arc<crate::member_ai::MemberAi>>,
    /// Plans voisins de la station (payeur de l'hébergement dans une autre UPlanet).
    pub(super) people: Option<Arc<crate::person_keys::PersonKeys>>,
    /// Portefeuilles offerts (Capitaine) et portefeuilles des membres ouverts ailleurs.
    pub(super) wallets: Option<Arc<crate::wallet_offer::WalletOffers>>,
    /// Clés des membres (cercles chiffrés) et noms affichés.
    pub(super) invites: Option<Arc<crate::invites::Invites<B>>>,
    /// Clés d'étage : sceller et lire les textes réservés.
    pub(super) floor_keys: Option<Arc<crate::floor_keys::FloorKeys>>,
}

impl_auth!(AccountBackend);

impl<B: BlobStore> AccountBackend<B> {
    fn wallet_service(&self) -> Result<&Arc<crate::wallet_offer::WalletOffers>, ApiError> {
        self.wallets.as_ref().ok_or_else(|| ApiError::unavailable("portefeuilles non disponibles sur cette station"))
    }

    /// Un texte scellé relu pour `reader` : `(contenu, tags)` comme s'ils n'avaient jamais été chiffrés (titre, chapeau, image et étiquettes
    /// remis dans les tags). `None` si `reader` n'a aucune clé qui convienne.
    async fn unsealed(&self, reader: &str, author: &str, content: &str, tags_json: &str) -> Option<(String, String)> {
        let plain = self.floor_keys.as_ref()?.unseal(reader, author, content, tags_json).await?;
        let v: Value = serde_json::from_str(&plain).ok()?;
        let mut tags: Vec<Vec<String>> = serde_json::from_str(tags_json).ok()?;
        tags.retain(|t| t.first().map(String::as_str) != Some("title"));
        for (name, key) in [("title", "title"), ("summary", "summary"), ("image", "image")] {
            if let Some(x) = v[key].as_str().filter(|x| !x.is_empty()) {
                tags.push(vec![name.to_owned(), x.to_owned()]);
            }
        }
        tags.extend(v["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|t| vec!["t".to_owned(), t.to_owned()]));
        Some((v["content"].as_str().unwrap_or_default().to_owned(), serde_json::to_string(&tags).ok()?))
    }

    /// Adresse publique de la station (`https://…`), pour un lien à donner ou à mettre en QR.
    fn public_base(&self) -> Option<String> {
        self.dav.config.public_base_url.clone().map(|b| b.trim_end_matches('/').to_owned()).or_else(|| self.services.info.domain.as_ref().map(|d| format!("https://{d}")))
    }

    /// Plans voisins qui peuvent régler la facture d'un compte d'ici : les UPlanet Ẑen servies par la station dont l'empreinte
    /// est inscrite dans le code ([`crate::coop_config::takes_hosting`] : Â, et celles que la coopérative y ajoute).
    fn payer_siblings(&self) -> Vec<crate::person_keys::Sibling> {
        let takes = |name: &str| crate::hosting_payer::guichet(name).is_some_and(|g| crate::coop_config::takes_hosting(g.registrar().uplanet_name()));
        self.people.as_ref().map(|p| p.siblings().iter().filter(|s| !s.origin && takes(&s.name)).cloned().collect()).unwrap_or_default()
    }

    /// Qui règle l'hébergement du compte `hex` : ce plan (`plane` absent), ou le compte de la même personne dans une UPlanet
    /// voisine qui encaisse l'hébergement, créé s'il n'existe pas. `captain` : le Capitaine qui le décide pour un membre (il
    /// doit tenir la barre de l'UPlanet pour y créer un compte) ; `None` : le membre lui-même, pour son propre compte.
    async fn set_payer(&self, captain: Option<&Principal>, hex: String, plane: Option<String>, lang: String) -> Result<Value, ApiError> {
        let siblings = self.payer_siblings();
        if siblings.is_empty() {
            return Err(ApiError::unavailable("aucune UPlanet de cette station n'encaisse l'hébergement (Â, ou une UPlanet inscrite par la coopérative)"));
        }
        let h = hex.clone();
        let email: String = self
            .services
            .db
            .readers()
            .read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT email FROM identities WHERE hex = ?1 AND hosted = 1 AND role = 'multipass'", [h], |r| r.get::<_, Option<String>>(0)))?.flatten()))
            .await
            .map_err(db_err)?
            .ok_or_else(|| ApiError::not_found("MULTIPASS hébergé ici introuvable (le Capitaine ne paie pas d'hébergement)"))?;
        let short = email.split('@').next().unwrap_or(&email).to_owned();
        let w = self.services.db.writer();
        let Some(plane) = plane else {
            w.execute("DELETE FROM kv WHERE scope = ?1 AND key = ?2", vec![crate::hosting_payer::SCOPE.to_owned().into(), hex.clone().into()]).await.map_err(db_err)?;
            self.services.activity.publish_to(astro_core::Audience::Captain, "quota", "hosting", format!("Hébergement de {short} : de nouveau réglé dans cette UPlanet (premier prélèvement dans une semaine)"), None);
            return Ok(json!({ "hex": hex, "payer": null }));
        };
        let sibling = siblings.into_iter().find(|s| s.name == plane).ok_or_else(|| ApiError::not_found(format!("« {plane} » n'est pas une UPlanet Ẑen servie par cette station")))?;
        let (s, e) = (sibling.clone(), email.clone());
        let found = tokio::task::spawn_blocking(move || crate::hosting_payer::hosted_by_email(&s, &e)).await.ok().flatten();
        let mut created = Value::Null;
        let mut derived = false;
        let payer = match found {
            Some(h) => h,
            None => {
                // Le compte payeur est créé par le registre de SON plan (son écrivain, sa base) et par le même Capitaine.
                let g = crate::hosting_payer::guichet(&plane).ok_or_else(|| ApiError::unavailable(format!("{short} n'a pas encore de compte dans « {plane} », et ce plan ne tourne pas dans le même processus : démarrez la station avec « astroportd planes », ou créez le compte depuis « {plane} »")))?;
                if let Some(who) = captain {
                    let mine = who.email.as_deref().map(str::to_ascii_lowercase);
                    if mine.is_none() || g.captain_email().await.map(|e| e.to_ascii_lowercase()) != mine {
                        return Err(ApiError::forbidden(format!("seul le Capitaine de « {plane} » peut y créer un compte")));
                    }
                }
                let reg = g.registrar().register_for_captain(&email, &lang).await.map_err(register_error)?;
                if !reg.account.email.eq_ignore_ascii_case(&email) {
                    return Err(ApiError::conflict(format!("le compte créé dans « {plane} » ({}) n'a pas la même adresse : lien refusé", reg.account.email)));
                }
                // Dérivé de son MULTIPASS ORIGIN : même PASS, même clé de secours, rien de neuf à lui remettre.
                derived = reg.derived;
                if !reg.derived {
                    created = json!({ "email": reg.account.email, "pass": reg.account.pass, "token": reg.token, "card": reg.card, "card_svg": astro_ui::qr::svg(&reg.card), "constellation": reg.constellation });
                }
                reg.account.hex.clone()
            }
        };
        // Choisir de nouveau le même payeur ne repousse pas la première facture.
        w.execute(
            "INSERT INTO kv(scope, key, value, updated_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at WHERE kv.value IS NOT excluded.value",
            vec![crate::hosting_payer::SCOPE.to_owned().into(), hex.clone().into(), crate::hosting_payer::encode(&plane, &payer).into(), now_secs().into()],
        )
        .await
        .map_err(db_err)?;
        let look = Self::plane_look(&plane).await;
        let name = look["name"].as_str().unwrap_or(&plane).to_owned();
        self.services.activity.publish_to(astro_core::Audience::Captain, "quota", "hosting", format!("Hébergement de {short} : réglé par son compte {name} (premier prélèvement là-bas dans une semaine)"), None);
        Ok(json!({ "hex": hex, "payer": { "plane": plane, "hex": payer, "look": look }, "created": created, "derived": derived }))
    }

    /// Nom, monnaie et symbole d'un plan voisin (par son guichet) ; à défaut, son nom de plan.
    async fn plane_look(plane: &str) -> Value {
        match crate::hosting_payer::guichet(plane) {
            Some(g) => g.look().await,
            None => json!({ "name": plane, "currency": "Ẑen", "symbol": "Ẑ", "origin": false }),
        }
    }

    /// Payeur voisin de `hex` pour l'affichage : `{ plane, hex, since, look, lifecycle }`, ou `null` s'il paie ici.
    async fn payer_view(&self, hex: &str) -> Value {
        let h = hex.to_owned();
        let Ok(Some(p)) = self.services.db.readers().read(move |c| Ok(crate::hosting_payer::payer_of(c, &h)?)).await else { return Value::Null };
        let Some(sibling) = self.payer_siblings().into_iter().find(|s| s.name == p.plane) else {
            return json!({ "plane": p.plane, "hex": p.hex, "since": p.since, "missing": true });
        };
        let payer = p.hex.clone();
        let lifecycle = tokio::task::spawn_blocking(move || crate::hosting_payer::payer_lifecycle(&sibling, &payer)).await.ok().flatten();
        json!({ "plane": p.plane, "hex": p.hex, "since": p.since, "look": Self::plane_look(&p.plane).await, "lifecycle": lifecycle })
    }

    /// Ğ1 éventuelles d'un MULTIPASS (reçues d'un ami, d'un don…) reversées au portefeuille primal UPLANETNAME_G1 avant
    /// qu'il quitte la station (éjection, retrait), comme le « CASH-BACK » de nostr_DESTROY_TW.sh ; elles seront restituées
    /// si le membre revient. Solde illisible = rien ne se fait. Rend les centimes reversés.
    async fn cash_back(&self, r: &crate::register::Registrar, hex: &str, email: &str, dir: &std::path::Path, (later, cancelled): (&str, &str)) -> Result<u64, ApiError> {
        use astro_duniter::Chain;
        let dunikey = dir.join(".secret.dunikey");
        let Ok(text) = std::fs::read_to_string(&dunikey) else { return Ok(0) };
        let chain = self.services.chain.clone().ok_or_else(|| ApiError::unavailable(format!("station non reliée à la Ğ1 : impossible de vérifier le solde du compte ({later})")))?;
        let key = astro_lifecycle::dunikey::Dunikey::parse(&text).map_err(|e| ApiError::internal(format!("portefeuille du compte illisible : {e}")))?;
        let signer = astro_duniter::Ed25519Signer::from_seed(*key.ed25519_seed());
        let balance = chain.balance(&signer.account()).await.map_err(|e| ApiError::unavailable(format!("solde du compte illisible ({e}) : {later}")))?;
        if balance.total.0 == 0 {
            return Ok(0);
        }
        let master = crate::coop_wallets::Wallets::new(r.uplanet_name().to_owned(), self.services.db.clone()).master().await.map_err(ApiError::internal)?;
        let user = email.split('@').next().unwrap_or(email);
        let memo = format!("MULTIPASS:{user}:PRIMAL:CASH-BACK");
        match chain.transfer(&signer, &master.account(), balance.total, astro_duniter::TransferMode::AllowDeath, Some(&memo)).await {
            Ok(out) => {
                let record = json!({ "hex": hex, "email": email, "from": signer.account().ss58(), "to": master.account().ss58(), "g1_cents": balance.total.0, "block": hex::encode(out.block_hash) });
                let _ = self.services.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('eject_cashback', ?1, ?2)", vec![now_secs().into(), record.to_string().into()]).await;
                Ok(balance.total.0)
            }
            Err(e) => Err(ApiError::unavailable(format!("reversement des {} Ğ1 du compte impossible ({e}) : {cancelled}, rien n'a changé", balance.total))),
        }
    }
    fn account_service(&self) -> Result<&Arc<crate::account::AccountService>, ApiError> {
        self.account.as_ref().ok_or_else(|| ApiError::unavailable("Mon compte n'est pas disponible sur cette station"))
    }

    /// Écran MULTIPASS : redevances courantes d'usage (**Opex**) distinctes des parts d'investissement matériel
    /// (**Capex**, ZenCard). Les parts de matériel sont comptées à part des loyers.
    async fn opex_capex(&self, owner: &str, account: &astro_dav::auth::Account) -> Result<(Value, Value), ApiError> {
        let (owner, now) = (owner.to_owned(), now_secs());
        let tier = format!("{:?}", account.tier);
        let weekly_rent = self.services.weekly_rent_cents;
        let (opex, capex) = self
            .services
            .db
            .readers()
            .read(move |c| {
                let since = now - 28 * 86_400;
                let (rent_28, rent_total): (i64, i64) = c.query_row(
                    "SELECT COALESCE(SUM(CASE WHEN at >= ?2 THEN amount_cents END), 0), COALESCE(SUM(amount_cents), 0) FROM rents WHERE owner_hex = ?1",
                    rusqlite::params![owner, since],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let (contract, email): (Option<String>, Option<String>) = c.query_row("SELECT contract, email FROM identities WHERE hex = ?1", [&owner], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let mut assets = Vec::new();
                let (mut value, mut amortized) = (0i64, 0i64);
                if let Some(email) = email {
                    let mut stmt = c.prepare("SELECT id, label, asset_type, COALESCE(value_zen, 0), COALESCE(amortized_zen, 0), status FROM capital_assets WHERE lower(email) = lower(?1) ORDER BY date, id")?;
                    for row in stmt.query_map([&email], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, f64>(3)?, r.get::<_, f64>(4)?, r.get::<_, Option<String>>(5)?)))? {
                        let (id, label, kind, v, a, status) = row?;
                        let (v, a) = ((v * 100.0).round() as i64, (a * 100.0).round() as i64);
                        value += v;
                        amortized += a;
                        assets.push(json!({ "id": id, "label": label, "asset_type": kind, "value_cents": v, "amortized_cents": a, "net_cents": (v - a).max(0), "status": status }));
                    }
                }
                let opex = json!({
                    "weekly_rent_cents": weekly_rent, "rent_28d_cents": rent_28, "rent_total_cents": rent_total, "total_28d_cents": rent_28,
                });
                Ok((opex, contract, assets, value, amortized))
            })
            .await
            .map_err(db_err)
            .map(|(opex, contract, assets, value, amortized)| {
                let zencard = tier == "ZenCard";
                (opex, json!({ "zencard": zencard, "tier": tier, "contract": contract, "assets": assets, "value_cents": value, "amortized_cents": amortized, "net_cents": (value - amortized).max(0) }))
            })?;
        Ok((opex, capex))
    }
}

impl<B: BlobStore> AccountApi for AccountBackend<B> {
    async fn feedback(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        use crate::feedback::FeedbackError as E;
        let f = self.feedback.as_ref().ok_or_else(|| ApiError::unavailable("retours non activés sur cette station"))?;
        f.submit(&who.hex, &body).await.map_err(|e| match e {
            E::Invalid(m) => ApiError::bad_request(m),
            E::Limited(m) => ApiError::too_many(m).with_code("rate_limited"),
            E::Internal(m) => {
                eprintln!("interface : retour : {m}");
                ApiError::internal("retour non enregistré : voir les journaux de la station")
            }
        })
    }
    async fn devices_list(&self, who: &Principal) -> Result<Value, ApiError> {
        let list = astro_dav::devices::list(&self.services.db, &who.hex).await.map_err(device_err)?;
        Ok(json!({ "devices": list.iter().map(|d| json!({ "id": d.id, "label": d.label, "root": d.root, "mode": d.mode.as_str(), "created_at": d.created_at, "last_used": d.last_used })).collect::<Vec<_>>(), "max": astro_dav::devices::MAX_DEVICES }))
    }
    async fn devices_add(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let text = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        // `account` : téléphone ou ordinateur du titulaire, qui synchronise fichiers, contacts et agenda (sauf le coffre).
        let (d, token) = if text("mode") == "account" {
            astro_dav::devices::create_account(&self.services.db, &who.hex, &text("label")).await.map_err(device_err)?
        } else {
            let mode = astro_dav::devices::Mode::parse(&text("mode")).ok_or_else(|| ApiError::bad_request("mode attendu : account, write, readwrite ou read"))?;
            astro_dav::devices::create(&self.services.db, &who.hex, &text("label"), &text("root"), mode).await.map_err(device_err)?
        };
        self.dav.publisher.as_ref().inspect(|p| p.notify(&who.hex));
        Ok(json!({ "id": d.id, "label": d.label, "root": d.root, "mode": d.mode.as_str(), "token": token, "note": "Ce jeton ne sera plus jamais affiché : copiez-le maintenant dans l'application de l'appareil." }))
    }
    async fn devices_revoke(&self, who: &Principal, id: String) -> Result<Value, ApiError> {
        astro_dav::devices::revoke(&self.services.db, &who.hex, &id).await.map_err(device_err)?;
        Ok(json!({ "revoked": id }))
    }
    async fn footprint(&self, who: &Principal) -> Result<Value, ApiError> {
        let svc = &self.services;
        let account = astro_dav::auth::lookup_by_hex(&svc.db, &who.hex).await.ok_or_else(|| ApiError::not_found("compte non hébergé ici"))?;
        let limits = self.dav.config.limits_for(&account);
        let unlimited = limits.quota_total == u64::MAX;
        // Sans quota (Capitaine), la mesure utile est le disque de la station.
        let quota = if unlimited { self.dav.blobs.disk_space().map_or(0, |(_, total)| total) } else { limits.quota_total };
        let owner = who.hex.clone();
        let (opex, capex) = self.opex_capex(&who.hex, &account).await?;
        let hosting = {
            let h = who.hex.clone();
            let mut v = svc.db.readers().read(move |c| Ok(json!({ "weekly_zen": crate::hosting_fee::weekly_price(c, &h)?, "lifecycle": crate::hosting_fee::lifecycle_summary(c, &h) }))).await.map_err(db_err)?;
            v["payer"] = self.payer_view(&who.hex).await;
            v
        };
        let (used, files) = svc
            .db
            .readers()
            .read(move |c| {
                Ok(c.query_row("SELECT COALESCE(SUM(size), 0) + COALESCE((SELECT SUM(size) FROM public_blobs WHERE owner = ?1), 0) - COALESCE((SELECT SUM(size) FROM public_twins WHERE owner = ?1 AND live), 0), COUNT(*) FROM ucloud_entries WHERE owner_hex = ?1 AND type = 'file'", [&owner], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?)
            })
            .await
            .map_err(db_err)?;
        // Où sont les données (zones), ce qui est à l'abri chez les amis, ce que le membre garde pour eux : `crate::spread`.
        let spread = {
            let owner = who.hex.clone();
            svc.db.readers().read(move |c| Ok(crate::spread::spread(c, &owner)?)).await.map_err(db_err)?
        };
        // Répartition de l'espace par nature de fichier, privé (uCloud) et public (/Public + images publiées), pour le camembert.
        let by_kind = {
            let owner = who.hex.clone();
            svc.db
                .readers()
                .read(move |c| {
                    let mut st = c.prepare(
                        "SELECT CASE WHEN mime LIKE 'image/%' THEN 'photo' WHEN mime LIKE 'video/%' THEN 'video' WHEN mime LIKE 'audio/%' THEN 'music' \
                                WHEN mime LIKE 'text/%' OR mime = 'application/pdf' OR mime LIKE 'application/vnd.%' OR mime LIKE 'application/msword%' THEN 'doc' ELSE 'other' END, \
                                CASE WHEN path = '/Public' OR path LIKE '/Public/%' THEN 1 ELSE 0 END, COALESCE(SUM(size), 0) \
                         FROM ucloud_entries WHERE owner_hex = ?1 AND type = 'file' GROUP BY 1, 2",
                    )?;
                    let mut out = json!({ "ucloud": {}, "public": {} });
                    for row in st.query_map([&owner], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))? {
                        let (k, public, n) = row?;
                        out[if public == 1 { "public" } else { "ucloud" }][k] = json!(n);
                    }
                    let pics: i64 = c.query_row("SELECT COALESCE(SUM(size), 0) - COALESCE((SELECT SUM(size) FROM public_twins WHERE owner = ?1 AND live), 0) FROM public_blobs WHERE owner = ?1", [&owner], |r| r.get(0))?;
                    if pics > 0 {
                        let prev = out["public"]["photo"].as_i64().unwrap_or(0);
                        out["public"]["photo"] = json!(prev + pics);
                    }
                    Ok(out)
                })
                .await
                .map_err(db_err)?
        };
        // Vigie « vie privée » de /Public, en direct : l'alerte de l'accueil disparaît dès que le fichier est retiré.
        let privacy = crate::privacy_watch::check(&svc.db, &who.hex).await.map_err(db_err)?;
        Ok(json!({
            "privacy": { "unserved": privacy.unserved.len(), "sensitive": privacy.sensitive.len() + privacy.papers.len(), "papers": privacy.papers.len() },
            "disk": { "used_bytes": used, "files": files, "quota_bytes": quota, "unlimited": unlimited, "tier": format!("{:?}", account.tier), "by_kind": by_kind, "spread": spread },
            "opex": opex, "capex": capex,
            "hosting": hosting,
        }))
    }
    async fn account(&self, who: &Principal) -> Result<Value, ApiError> {
        self.account_service()?.view(&who.hex).await.map_err(account_error)
    }
    async fn account_site(&self, who: &Principal) -> Result<Value, ApiError> {
        let site = self.site.as_ref().ok_or_else(|| ApiError::unavailable("site public non activé sur cette station"))?;
        let email = who.email.as_deref().ok_or_else(|| ApiError::bad_request("ce compte n'a pas d'adresse : pas de site public"))?;
        Ok(site.info(&who.hex, email).await)
    }
    async fn account_site_example(&self, who: &Principal, force: bool) -> Result<Value, ApiError> {
        let site = self.site.as_ref().ok_or_else(|| ApiError::unavailable("site public non activé sur cette station"))?;
        let written = site.install_example(&who.hex, force).await.map_err(|e| if e.contains("existe déjà") { ApiError::conflict(e) } else { ApiError::internal(e) })?;
        Ok(json!({ "written": written }))
    }
    async fn site_templates(&self, who: &Principal, op: &'static str, body: Value) -> Result<Value, ApiError> {
        use crate::site_templates as st;
        let site = self.site.as_ref().ok_or_else(|| ApiError::unavailable("site public non activé sur cette station"))?;
        let db = &self.services.db;
        let cid = || body["cid"].as_str().filter(|c| c.starts_with("bafkrei") && c.len() == 59).map(str::to_owned).ok_or_else(|| ApiError::bad_request("cid : CID d'un modèle attendu (bafkrei…)"));
        // Fichiers d'un modèle publié : lus dans le dossier de l'auteur s'il est hébergé ici, sinon à son adresse ; vérifiés un à un.
        let files_of = |p: st::Published| async move {
            if let Some(folder) = &p.folder {
                if let Some(local) = site.read_template_folder(&p.author, folder).await.ok().and_then(|f| st::matching(&p.manifest, f)) {
                    return Ok(local);
                }
            }
            st::fetch_files(&p.manifest, &p.url).await
        };
        match op {
            "list" => {
                let mut builtin = Vec::new();
                for (m, _) in st::builtins() {
                    let mut v = m.summary();
                    v["source"] = json!("astroport");
                    builtin.push(v);
                }
                let mut gallery = Vec::new();
                for (p, likes, liked) in st::gallery(db, &who.hex).await {
                    let name = match &self.invites {
                        Some(inv) => inv.display_name(&p.author).await,
                        None => format!("{}…", &p.author[..8.min(p.author.len())]),
                    };
                    let mut v = p.manifest.summary();
                    v["source"] = json!("nostr");
                    v["author_hex"] = json!(p.author);
                    v["author_name"] = json!(name);
                    v["mine"] = json!(p.author == who.hex);
                    v["demo"] = json!(p.url);
                    v["likes"] = json!(likes);
                    v["liked"] = json!(liked);
                    v["created"] = json!(p.created);
                    gallery.push(v);
                }
                let limits = json!({ "file_kib": st::MAX_FILE / 1024, "files": st::MAX_FILES, "total_mib": st::MAX_TOTAL >> 20 });
                Ok(json!({ "installed": site.installed_template(&who.hex).await, "builtin": builtin, "gallery": gallery, "folders": site.template_folders(&who.hex).await, "limits": limits }))
            }
            "install" => {
                let cid = cid()?;
                let (m, files) = match st::builtin(&cid) {
                    Some((m, f)) => (m.clone(), f.clone()),
                    None => {
                        let p = st::find(db, &cid).await.ok_or_else(|| ApiError::not_found("modèle inconnu de cette station"))?;
                        let m = p.manifest.clone();
                        (m, files_of(p).await.map_err(ApiError::bad_request)?)
                    }
                };
                let done = site.install_template(&who.hex, &m, &files).await.map_err(ApiError::bad_request)?;
                self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "system", "site", format!("modèle de site « {} » installé", m.name), None);
                Ok(done)
            }
            "remove" => site.remove_template(&who.hex).await.map_err(ApiError::bad_request),
            "propose" => {
                let svc = self.account_service()?;
                let email = who.email.as_deref().ok_or_else(|| ApiError::bad_request("ce compte n'a pas d'adresse : pas de site public"))?;
                let folder = body["folder"].as_str().ok_or_else(|| ApiError::bad_request("folder : dossier du modèle dans Public attendu"))?;
                let folder = astro_dav::vfs::normalize_path(folder).map_err(|_| ApiError::bad_request("dossier invalide"))?;
                let rel = folder.strip_prefix("/Public/").ok_or_else(|| ApiError::bad_request("le modèle doit être rangé dans un dossier de Public"))?.to_owned();
                if !rel.split('/').all(|s| !s.is_empty() && s.len() <= 60 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))) {
                    return Err(ApiError::bad_request("nom de dossier : lettres sans accent, chiffres, - et _ seulement (il devient une adresse web)"));
                }
                let origin = svc.public_origin(body["origin"].as_str()).ok_or_else(|| ApiError::bad_request("adresse publique de la station inconnue (https:// requis) : les autres stations ne pourraient pas lire le modèle"))?;
                let files = site.read_template_folder(&who.hex, &folder).await.map_err(ApiError::bad_request)?;
                let (m, _) = st::build(files).map_err(ApiError::bad_request)?;
                let url = format!("{origin}/site/{}/{rel}/", crate::public_site::name_of(email));
                let d = rel.rsplit('/').next().unwrap_or(&rel);
                let ev = svc.publish_site_template(&who.hex, &st::event(&m, d, &url, &folder)).await.map_err(account_error)?;
                Ok(json!({ "cid": m.cid, "name": m.name, "url": url, "event": ev }))
            }
            "like" => {
                let p = st::find(db, &cid()?).await.ok_or_else(|| ApiError::not_found("modèle inconnu de cette station"))?;
                let ev = json!({ "kind": 7, "content": st::LIKE, "tags": [["a", p.address()], ["e", p.id], ["p", p.author], ["k", astro_nostr_proto::kind::SITE_TEMPLATE.to_string()]] });
                self.account_service()?.publish_site_template(&who.hex, &ev).await.map_err(account_error)?;
                Ok(json!({ "liked": true }))
            }
            "preview" => {
                use base64::Engine as _;
                let cid = cid()?;
                let (m, data) = match st::builtin(&cid) {
                    Some((m, files)) => (m.clone(), m.preview.as_ref().and_then(|p| files.iter().find(|f| &f.path == p)).map(|f| f.bytes.clone())),
                    None => {
                        let p = st::find(db, &cid).await.ok_or_else(|| ApiError::not_found("modèle inconnu de cette station"))?;
                        let entry = p.manifest.preview.as_ref().and_then(|x| p.manifest.entry(x)).cloned();
                        let local = match &p.folder {
                            Some(folder) => site.read_template_folder(&p.author, folder).await.ok().and_then(|f| st::matching(&p.manifest, f)),
                            None => None,
                        };
                        let bytes = match (entry, local) {
                            (Some(e), Some(files)) => files.into_iter().find(|f| f.path == e.path).map(|f| f.bytes),
                            (Some(e), None) => Some(st::fetch_file(&p.manifest, &e, &p.url).await.map_err(ApiError::bad_request)?.bytes),
                            (None, _) => None,
                        };
                        (p.manifest, bytes)
                    }
                };
                let path = m.preview.clone().unwrap_or_default();
                Ok(match data {
                    Some(b) => json!({ "mime": st::mime_of(&path), "data": base64::engine::general_purpose::STANDARD.encode(b) }),
                    None => json!({ "mime": null, "data": null }),
                })
            }
            _ => Err(ApiError::bad_request("opération inconnue")),
        }
    }
    async fn account_image(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        use base64::Engine as _;
        let svc = self.account_service()?;
        let kind = body["kind"].as_str().unwrap_or("");
        // Une image déjà publiée dans /Public : la station la lit elle-même (aucun autre dossier de l'uCloud n'est accepté).
        let from_public;
        let data = match body["public_path"].as_str() {
            Some(path) => {
                let site = self.site.as_ref().ok_or_else(|| ApiError::unavailable("site public non activé sur cette station"))?;
                from_public = base64::engine::general_purpose::STANDARD.encode(site.read_public(&who.hex, path).await.map_err(ApiError::bad_request)?);
                from_public.as_str()
            }
            None => body["data"].as_str().unwrap_or(""),
        };
        svc.set_image(&who.hex, kind, data, body["origin"].as_str()).await.map_err(account_error)
    }
    async fn public_images(&self, who: &Principal) -> Result<Value, ApiError> {
        let (db, hex) = (self.services.db.clone(), who.hex.clone());
        let account = astro_dav::auth::lookup_by_hex(&db, &hex).await.ok_or_else(|| ApiError::not_found("compte non hébergé ici"))?;
        let quota = self.dav.config.limits_for(&account).quota_total;
        let h = hex.clone();
        let (rows, used, profile, posts) = db
            .readers()
            .read(move |c| {
                let mut st = c.prepare("SELECT cid, mime, size, added_at FROM public_blobs WHERE owner = ?1 ORDER BY added_at DESC, cid LIMIT 500")?;
                let rows = st.query_map([&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)))?.collect::<Result<Vec<_>, _>>()?;
                let used = astro_dav::vfs::used_bytes(c, &h).map_err(|_| astro_db::DbError::Aborted)?;
                let profile: Option<String> = rusqlite::OptionalExtension::optional(c.query_row("SELECT content FROM nostr_events WHERE kind = 0 AND pubkey = ?1 ORDER BY created_at DESC LIMIT 1", [&h], |r| r.get(0)))?;
                // Ses notes, articles et brouillons : une image qui les illustre est « dans un article ».
                let mut st = c.prepare("SELECT content || ' ' || tags FROM nostr_events WHERE pubkey = ?1 AND kind IN (1, 30023, 30024) ORDER BY created_at DESC LIMIT 2000")?;
                let posts = st.query_map([&h], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                Ok((rows, used, profile, posts))
            })
            .await
            .map_err(db_err)?;
        let profile: Value = profile.and_then(|c| serde_json::from_str(&c).ok()).unwrap_or(Value::Null);
        let in_use = |cid: &str| -> Option<&'static str> {
            [("picture", "picture_cid"), ("banner", "banner_cid")]
                .into_iter()
                .find(|(url, cidf)| profile[*cidf].as_str() == Some(cid) || profile[*url].as_str().and_then(crate::profile_image::cid_of) == Some(cid))
                .map(|(k, _)| k)
                .or_else(|| posts.iter().any(|p| p.contains(cid)).then_some("article"))
        };
        let images: Vec<Value> = rows.iter().map(|(cid, mime, size, at)| json!({ "cid": cid, "mime": mime, "size": size, "added_at": at, "in_use": in_use(cid) })).collect();
        // Espace sans limite (Capitaine) : `null`, jamais `u64::MAX` (l'écran afficherait « 16777216 To »).
        Ok(json!({ "images": images, "used": used, "quota": (quota != u64::MAX).then_some(quota) }))
    }
    async fn public_image_delete(&self, who: &Principal, cid: String) -> Result<Value, ApiError> {
        if !astro_dav::blob::is_cid(&cid) {
            return Err(ApiError::bad_request("image inconnue"));
        }
        let listing = self.public_images(who).await?;
        let Some(image) = listing["images"].as_array().and_then(|a| a.iter().find(|i| i["cid"] == cid.as_str())) else { return Err(ApiError::not_found("image inconnue")) };
        if let Some(role) = image["in_use"].as_str() {
            return Err(ApiError::bad_request(match role {
                "banner" => "cette image est votre bandeau : changez d'abord de bandeau",
                "article" => "cette image illustre un de vos articles ou une note : retirez-la d'abord du texte",
                _ => "cette image est votre photo de profil : changez d'abord de photo",
            }));
        }
        // La ligne d'abord (le quota est libéré et la passerelle cesse de la servir), puis les octets.
        let done = self.services.db.writer().execute("DELETE FROM public_blobs WHERE cid = ?1 AND owner = ?2", vec![cid.clone().into(), who.hex.clone().into()]).await.map_err(db_err)?;
        if done.changes == 0 {
            return Err(ApiError::not_found("image inconnue"));
        }
        if let Err(e) = self.dav.blobs.remove(&cid).await {
            eprintln!("interface : image publique retirée mais octets non supprimés : {e}");
        }
        Ok(json!({ "removed": cid }))
    }
    async fn account_profile(&self, who: &Principal, patch: Value) -> Result<Value, ApiError> {
        self.account_service()?.update_profile(&who.hex, &patch).await.map_err(account_error)
    }
    async fn recovery_card(&self, who: &Principal, ip: Option<std::net::IpAddr>, pass: String) -> Result<Value, ApiError> {
        self.account_service()?.recovery_card(&who.hex, ip, &pass).await.map_err(account_error)
    }

    async fn account_unlock(&self, ip: Option<std::net::IpAddr>, email: String, pass: String) -> Result<Value, ApiError> {
        self.account_service()?.unlock(ip, &email, &pass).await.map_err(account_error)
    }
    async fn find(&self, who: &Principal, q: String) -> Result<Value, ApiError> {
        let (owner, now) = (who.hex.clone(), crate::private_backup::now());
        self.services.db.readers().read(move |c| Ok(crate::find_more::others(c, &owner, &q, now)?)).await.map_err(db_err)
    }
    async fn search_all(&self, who: &Principal, q: String, scopes: Vec<String>, limit: usize) -> Result<Value, ApiError> {
        let (owner, now) = (who.hex.clone(), crate::private_backup::now());
        // L'index se met à jour (incrémental, par lots bornés, au plus une fois toutes les quelques secondes) puis se lit.
        crate::unified_search::refresh(&self.services.db, &owner).await.map_err(db_err)?;
        self.services.db.readers().read(move |c| Ok(crate::unified_search::search(c, &owner, &q, &scopes, now, limit)?)).await.map_err(db_err)
    }
    async fn blog(&self, who: &Principal, op: &'static str, body: Value) -> Result<Value, ApiError> {
        let site = self.site.as_ref().ok_or_else(|| ApiError::unavailable("site public non activé sur cette station"))?;
        match op {
            "publish" => {
                // Public d'un article ou d'une note : tout le monde (défaut), mes amis réciproques, un groupe du chat, ou « à la carte » (étages
                // cochés de la tour, personnes nommées de son N¹/N², groupes, exceptions). Réservé = NIP-70 `["-"]` et un `p` par destinataire :
                // le relai ne le livre qu'à eux (et à l'auteur), le site public ne le montre jamais. Une réponse ou un commentaire reste public.
                let mut body = body;
                let audience = body["audience"].as_str().unwrap_or("public").to_owned();
                let is_reply = body["tags"].as_array().is_some_and(|t| t.iter().any(|x| matches!(x[0].as_str(), Some("e" | "a"))));
                let d_tag = body["tags"].as_array().and_then(|t| t.iter().find(|x| x[0].as_str() == Some("d"))).and_then(|x| x[1].as_str()).map(str::to_owned);
                let mut kept_spec: Option<Value> = None;
                // « À la carte » avec les clés d'étage : (étages à clés, personnes à enveloppe personnelle, personnes suivies et leur étage).
                let mut plan: Option<(Vec<u8>, Vec<String>, crate::proximity::Ranks)> = None;
                if audience != "public" && (body["kind"] == 30_023 || (body["kind"] == 1 && !is_reply)) {
                    let db = &self.services.db;
                    let groups_of = || {
                        let h = who.hex.clone();
                        async move {
                            db.readers()
                                .read(move |c| {
                                    let mut st = c.prepare("SELECT id, members FROM chat_groups WHERE owner_hex = ?1 LIMIT 100")?;
                                    let rows = st.query_map([&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                                    Ok(rows.into_iter().map(|(id, m)| (id, serde_json::from_str::<Vec<String>>(&m).unwrap_or_default())).collect::<std::collections::BTreeMap<_, _>>())
                                })
                                .await
                        }
                    };
                    let to: Vec<String> = if audience == "friends" {
                        crate::public_blog::reciprocal(db, &who.hex).await
                    } else if let Some(id) = audience.strip_prefix("group:") {
                        groups_of().await.map_err(db_err)?.remove(id).ok_or_else(|| ApiError::bad_request("groupe inconnu"))?
                    } else if audience == "custom" {
                        let invites = self.invites.as_ref().ok_or_else(|| ApiError::unavailable("les cercles ne sont pas disponibles sur cette station"))?;
                        let spec = crate::proximity::Spec::parse(&body["audience_spec"]);
                        if spec.is_empty() {
                            return Err(ApiError::bad_request("cochez au moins un étage, une personne ou un groupe"));
                        }
                        let placed = crate::proximity::placed(db, invites.keys().as_ref(), &who.hex).await;
                        let h = who.hex.clone();
                        let near: std::collections::BTreeSet<String> = db
                            .readers()
                            .read(move |c| {
                                let mut st = c.prepare("SELECT pubkey FROM social_graph WHERE owner_hex = ?1 AND level IN (1, 2) LIMIT 5000")?;
                                Ok(st.query_map([&h], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?)
                            })
                            .await
                            .map_err(db_err)?;
                        let to = crate::proximity::recipients(&who.hex, &spec, &placed, &near, &groups_of().await.map_err(db_err)?);
                        kept_spec = Some(json!({ "circles": spec.circles, "people": spec.people, "groups": spec.groups, "except": spec.except }));
                        // Sans exception, les étages cochés ont leur clé ; les autres lecteurs une enveloppe personnelle. Écarter quelqu'un d'un étage
                        // coché ne se fait qu'avec des enveloppes personnelles pour tous (la clé d'étage le laisserait lire).
                        let floors = if spec.except.is_empty() { spec.circles.clone() } else { Vec::new() };
                        let persons: Vec<String> = to.iter().filter(|k| !placed.get(*k).is_some_and(|l| floors.contains(l))).cloned().collect();
                        plan = Some((floors, persons, placed));
                        to
                    } else {
                        return Err(ApiError::bad_request("public : public, friends, custom ou group:<id>"));
                    };
                    let to: Vec<String> = to.into_iter().filter(|k| k != &who.hex && k.len() == 64).take(400).collect();
                    if to.is_empty() {
                        return Err(ApiError::bad_request("personne à qui réserver ce texte : aucun lecteur dans ce que vous avez coché"));
                    }
                    if body["tags"].is_null() {
                        body["tags"] = json!([]);
                    }
                    let (kind, text) = (body["kind"].clone(), body["content"].clone());
                    let tags = body["tags"].as_array_mut().ok_or_else(|| ApiError::bad_request("tags attendus"))?;
                    tags.retain(|t| !matches!(t[0].as_str(), Some("-" | "p" | "audience")));
                    let mut sealed_content = None;
                    if let (Some((levels, persons, placed)), Some(fk)) = (plan, &self.floor_keys) {
                        // Scellé : le texte (et le titre, le chapeau, l'image) ne sort qu'chiffré ; aucun tag `p` ne dit qui lit.
                        if persons.len() > crate::floor_keys::MAX_PERSONAL {
                            return Err(ApiError::bad_request("trop de lecteurs nommés : cochez des étages plutôt que des personnes"));
                        }
                        let pick = |name: &str| tags.iter().find(|t| t[0].as_str() == Some(name)).and_then(|t| t[1].as_str()).map(str::to_owned);
                        let plain = if kind == 30_023 {
                            let topics: Vec<String> = tags.iter().filter(|t| t[0].as_str() == Some("t")).filter_map(|t| t[1].as_str().map(str::to_owned)).collect();
                            json!({ "title": pick("title"), "summary": pick("summary"), "image": pick("image"), "tags": topics, "content": text }).to_string()
                        } else {
                            json!({ "content": text }).to_string()
                        };
                        let now = u64::try_from(now_secs()).unwrap_or(0);
                        let sealed = fk.seal(&who.hex, &plain, &levels, &persons, &placed, now).await.map_err(|e| {
                            eprintln!("interface : sceller un texte : {e}");
                            ApiError::internal("impossible de sceller ce texte")
                        })?;
                        tags.retain(|t| matches!(t[0].as_str(), Some("d" | "published_at")));
                        if kind == 30_023 {
                            tags.push(json!(["title", "Texte réservé"]));
                        }
                        tags.push(json!(["-"]));
                        tags.push(json!(["audience", audience]));
                        tags.extend(sealed.tags.into_iter().map(|t| json!(t)));
                        sealed_content = Some(sealed.content);
                    } else {
                        tags.push(json!(["-"]));
                        tags.push(json!(["audience", audience]));
                        tags.extend(to.into_iter().map(|k| json!(["p", k])));
                    }
                    if let Some(c) = sealed_content {
                        body["content"] = json!(c);
                    }
                }
                // Ce qui a été coché reste privé, pour rouvrir l'article tel qu'on l'a laissé (jamais dans l'événement).
                if let Some(d) = d_tag.filter(|_| body["kind"] == 30_023) {
                    let key = format!("{}:{d}", who.hex);
                    let _ = match &kept_spec {
                        Some(v) => self.services.db.writer().execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES ('article_audience', ?1, ?2, ?3)", vec![key.into(), v.to_string().into(), now_secs().into()]).await,
                        None => self.services.db.writer().execute("DELETE FROM kv WHERE scope = 'article_audience' AND key = ?1", vec![key.into()]).await,
                    };
                }
                let v = self.account_service()?.publish_post(&who.hex, &body).await.map_err(account_error)?;
                Ok(json!({ "event": v }))
            }
            "friends" => {
                // Chez mes amis : leurs articles publics et ceux qu'ils m'ont réservés, du plus récent au plus ancien.
                let friends = crate::public_blog::reciprocal(&self.services.db, &who.hex).await;
                if friends.is_empty() {
                    return Ok(json!({ "posts": [] }));
                }
                let me = who.hex.clone();
                type Row = (String, String, String, String, i64, Option<String>, Option<String>);
                let rows: Vec<Row> = self
                    .services
                    .db
                    .readers()
                    .read(move |c| {
                        let marks = vec!["?"; friends.len()].join(",");
                        let sql = format!(
                            "SELECT e.pubkey, e.content, e.tags, e.d_tag, e.created_at, \
                                    (SELECT p.content FROM nostr_events p WHERE p.pubkey = e.pubkey AND p.kind = 0 ORDER BY p.created_at DESC LIMIT 1), \
                                    (SELECT i.email FROM identities i WHERE i.hex = e.pubkey) \
                             FROM nostr_events e WHERE e.kind = 30023 AND e.d_tag IS NOT NULL AND e.pubkey IN ({marks}) \
                               AND (instr(e.tags, '[\"-\"]') = 0 OR instr(e.tags, '[\"encrypted\"') > 0 OR EXISTS (SELECT 1 FROM nostr_tags t WHERE t.event_id = e.seq AND t.name = 'p' AND t.value = ?)) \
                             ORDER BY e.created_at DESC LIMIT 60"
                        );
                        let mut st = c.prepare(&sql)?;
                        let params = friends.iter().cloned().chain(std::iter::once(me));
                        let rows = st.query_map(rusqlite::params_from_iter(params), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<Result<Vec<_>, _>>()?;
                        Ok(rows)
                    })
                    .await
                    .map_err(db_err)?;
                let now = now_secs();
                let mut posts: Vec<Value> = Vec::new();
                for (author, content, tags, d, created, profile, email) in rows {
                    let reserved = tags.contains("[\"-\"]");
                    // Scellé : on ne le montre que si l'on a la clé de l'étage (ou une enveloppe personnelle).
                    let (content, tags) = if tags.contains("[\"encrypted\"") {
                        match self.unsealed(&who.hex, &author, &content, &tags).await {
                            Some(x) => x,
                            None => continue,
                        }
                    } else {
                        (content, tags)
                    };
                    let a = crate::public_blog::parse_article(&content, &tags, d, created);
                    if a.published > now {
                        continue;
                    }
                    let p: Value = profile.and_then(|c| serde_json::from_str(&c).ok()).unwrap_or(Value::Null);
                    let name = p["display_name"].as_str().or_else(|| p["name"].as_str()).filter(|s| !s.trim().is_empty()).map_or_else(|| format!("{}…", &author[..8.min(author.len())]), str::to_owned);
                    posts.push(json!({ "author": author, "name": name, "picture": p["picture"], "site": email.map(|e| format!("/site/{}/", crate::public_site::name_of(&e))),
                        "d": a.slug, "title": a.title, "summary": a.summary, "image": a.image, "tags": a.tags, "published_at": a.published, "reserved": reserved,
                        "minutes": crate::public_blog::reading_minutes(&a.content), "html": crate::public_blog::markdown_here(&a.content) }));
                }
                Ok(json!({ "posts": posts }))
            }
            "preview" => {
                let md = body["markdown"].as_str().unwrap_or_default();
                if md.len() > 256 * 1024 {
                    return Err(ApiError::bad_request("texte trop long (256 Ko au plus)"));
                }
                Ok(json!({ "html": crate::public_blog::markdown_here(md), "minutes": crate::public_blog::reading_minutes(md) }))
            }
            "image" => {
                use base64::Engine as _;
                let data = body["data"].as_str().unwrap_or_default();
                let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|_| ApiError::bad_request("image : base64 attendu"))?;
                let (cid, file) = site.save_image(&who.hex, body["name"].as_str().unwrap_or("image"), bytes).await.map_err(ApiError::bad_request)?;
                // `?filename=` : le nom du fichier pour les passerelles IPFS et les clients Nostr qui reconnaissent une image à son extension.
                Ok(json!({ "path": format!("/ipfs/{cid}?filename={file}"), "cid": cid }))
            }
            "settings" => {
                // Chaque réglage est facultatif : le thème du site, et « Montrer mon site sur la carte des UPlanet ».
                if body["theme"].is_null() && body["listed"].is_null() {
                    return Err(ApiError::bad_request("réglage attendu : theme (aurore, sobre, kraft) ou listed (true, false)"));
                }
                if let Some(t) = body["theme"].as_str() {
                    site.set_theme(&who.hex, t).await.map_err(ApiError::bad_request)?;
                }
                if let Some(on) = body["listed"].as_bool() {
                    site.set_listed(&who.hex, on).await.map_err(|e| {
                        eprintln!("interface : réglage du site sur la carte : {e}");
                        ApiError::internal("réglage non enregistré")
                    })?;
                }
                Ok(json!({ "theme": site.theme(&who.hex).await, "listed": site.listed(&who.hex).await }))
            }
            _ => {
                // Mes articles et brouillons (un brouillon plus récent qu'un article du même identifiant est sa version en cours).
                let h = who.hex.clone();
                let rows: Vec<(i64, String, String, String, i64)> = self
                    .services
                    .db
                    .readers()
                    .read(move |c| {
                        let mut st = c.prepare("SELECT kind, content, tags, d_tag, created_at FROM nostr_events WHERE pubkey = ?1 AND kind IN (30023, 30024) AND d_tag IS NOT NULL ORDER BY created_at DESC LIMIT 500")?;
                        let rows = st.query_map([&h], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<Result<Vec<_>, _>>()?;
                        Ok(rows)
                    })
                    .await
                    .map_err(db_err)?;
                let specs: std::collections::HashMap<String, Value> = {
                    let prefix = format!("{}:", who.hex);
                    self.services.db.readers().read(move |c| {
                        let mut st = c.prepare("SELECT key, value FROM kv WHERE scope = 'article_audience' AND key LIKE ?1 || '%'")?;
                        Ok(st.query_map([&prefix], |r| Ok((r.get::<_, String>(0)?[prefix.len()..].to_owned(), r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?)
                    }).await.map_err(db_err)?.into_iter().filter_map(|(k, v)| Some((k, serde_json::from_str(&v).ok()?))).collect()
                };
                let now = now_secs();
                let mut posts: Vec<Value> = Vec::new();
                for (kind, content, tags, d, created) in rows {
                    let spec = specs.get(&d).cloned();
                    let audience = serde_json::from_str::<Vec<Vec<String>>>(&tags).ok().and_then(|t| t.into_iter().find(|x| x.first().map(String::as_str) == Some("audience")).and_then(|x| x.get(1).cloned())).unwrap_or_else(|| "public".into());
                    // Scellé : l'auteur le relit avec sa propre enveloppe ; sans elle (station restaurée sans sa clé), le texte reste fermé.
                    let (content, tags) = if tags.contains("[\"encrypted\"") { self.unsealed(&who.hex, &who.hex, &content, &tags).await.unwrap_or((String::new(), tags)) } else { (content, tags) };
                    let a = crate::public_blog::parse_article(&content, &tags, d, created);
                    posts.push(json!({ "draft": kind == 30_024, "audience_spec": spec, "audience": audience, "d": a.slug, "title": a.title, "summary": a.summary, "image": a.image, "tags": a.tags, "published_at": a.published, "updated_at": created, "scheduled": kind == 30_023 && a.published > now, "content": a.content }));
                }
                let name = crate::public_site::name_of(who.email.as_deref().unwrap_or_default());
                let h = who.hex.clone();
                let groups: Vec<Value> = self
                    .services
                    .db
                    .readers()
                    .read(move |c| {
                        let mut st = c.prepare("SELECT id, name, members FROM chat_groups WHERE owner_hex = ?1 ORDER BY name LIMIT 100")?;
                        let rows = st.query_map([&h], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?)))?.collect::<Result<Vec<_>, _>>()?;
                        Ok(rows.into_iter().map(|(id, name, m)| json!({ "id": id, "name": name, "members": serde_json::from_str::<Vec<String>>(&m).map_or(0, |v| v.len()) })).collect())
                    })
                    .await
                    .map_err(db_err)?;
                // Amis d'amis (N²) parmi lesquels nommer un lecteur : leurs noms seuls, jamais plus de 300.
                let h = who.hex.clone();
                let n2: Vec<String> = self
                    .services
                    .db
                    .readers()
                    .read(move |c| {
                        let mut st = c.prepare("SELECT pubkey FROM social_graph WHERE owner_hex = ?1 AND level = 2 AND pubkey <> ?1 AND pubkey NOT IN (SELECT pubkey FROM social_graph WHERE owner_hex = ?1 AND level = 1) LIMIT 300")?;
                        Ok(st.query_map([&h], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?)
                    })
                    .await
                    .map_err(db_err)?;
                let mut near: Vec<Value> = Vec::with_capacity(n2.len());
                if let Some(inv) = &self.invites {
                    for hex in n2 {
                        near.push(json!({ "hex": hex, "label": inv.display_name(&hex).await }));
                    }
                }
                let umap = match self.account_service() {
                    Ok(a) => a.umap(&who.hex).await,
                    Err(_) => None,
                };
                Ok(json!({ "umap": umap, "posts": posts, "groups": groups, "near": near, "theme": site.theme(&who.hex).await, "listed": site.listed(&who.hex).await, "site": format!("/site/{name}/"), "hex": who.hex }))
            }
        }
    }
    async fn account_sign(&self, who: &Principal, event: Value) -> Result<Value, ApiError> {
        self.account_service()?.sign(&who.hex, &event).await.map_err(account_error)
    }
    async fn pass_unlock(&self, _who: &Principal, hex: String) -> Result<Value, ApiError> {
        let v = self.account_service()?.clear_pass_lock(&hex).await.map_err(account_error)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "pass", format!("verrouillage du PASS levé pour {}", &hex[..8]), None);
        Ok(v)
    }
    async fn account_position(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        let r = self.registrar.as_ref().ok_or_else(|| ApiError::unavailable("inscription non disponible sur cette station"))?;
        let pos = match (body["lat"].as_f64(), body["lon"].as_f64()) {
            (Some(lat), Some(lon)) => Some((lat, lon)),
            (None, None) if body.get("lat").is_none() => None,
            _ => return Err(ApiError::bad_request("position attendue : {lat, lon} en degrés")),
        };
        let umap = r.set_position(&who.hex, pos).await.map_err(register_error)?;
        Ok(json!({ "umap": umap }))
    }
    async fn account_eject(&self, _who: &Principal, hex: String) -> Result<Value, ApiError> {
        let r = self.registrar.as_ref().ok_or_else(|| ApiError::unavailable("inscription non disponible sur cette station"))?;
        let email = r.ejectable(&hex).await.map_err(register_error)?;
        let cashback = self.cash_back(r, &hex, &email, &r.nostr_root().join(&email), ("éjection reportée", "éjection annulée")).await?;
        let email = r.eject(&hex).await.map_err(register_error)?;
        if cashback > 0 {
            self.services.activity.publish_to(astro_core::Audience::Captain, "system", "register", format!("{email} : {} Ğ1 reversés au portefeuille primal (CASH-BACK) avant l'éjection", Amount(cashback)), None);
        }
        Ok(json!({ "ejected": email, "cashback_g1_cents": cashback }))
    }
    async fn account_create(&self, _who: &Principal, email: String, lang: String) -> Result<Value, ApiError> {
        let r = self.registrar.as_ref().ok_or_else(|| ApiError::unavailable("inscription non disponible sur cette station"))?;
        let reg = r.register_for_captain(&email, &lang).await.map_err(register_error)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "register", format!("MULTIPASS {} créé par le Capitaine", reg.account.email), None);
        // Seulement ce que le Capitaine doit remettre au titulaire : ni nsec, ni SALT/PEPPER.
        Ok(json!({ "hex": reg.account.hex, "email": reg.account.email, "pass": reg.account.pass, "token": reg.token, "card": reg.card, "card_svg": astro_ui::qr::svg(&reg.card), "constellation": reg.constellation }))
    }
    async fn captain_set(&self, who: &Principal, hex: String) -> Result<Value, ApiError> {
        let r = self.registrar.as_ref().ok_or_else(|| ApiError::unavailable("inscription non disponible sur cette station"))?;
        if who.hex == hex {
            return Err(ApiError::conflict("vous êtes déjà le Capitaine de cette station"));
        }
        let change = r.set_captain(&hex).await.map_err(register_error)?;
        // Le rôle se lit en base à chaque requête : l'ancien Capitaine n'a déjà plus l'espace Capitaine, il ne pourrait pas demander
        // lui-même le redémarrage. La station le lance donc ici, après la réponse ; le démon relit alors son Capitaine.
        let restarting = crate::station_domain::restart_available();
        if restarting {
            crate::station_domain::request_restart(Duration::from_millis(1500));
        }
        Ok(json!({ "captain": change.email, "previous": change.previous, "restarting": restarting, "restart_command": "systemctl --user restart astroportd" }))
    }
    async fn account_remove(&self, _who: &Principal, hex: String) -> Result<Value, ApiError> {
        let r = self.registrar.as_ref().ok_or_else(|| ApiError::unavailable("inscription non disponible sur cette station"))?;
        let email = r.removable(&hex).await.map_err(register_error)?;
        let cashback = self.cash_back(r, &hex, &email, &r.nostr_root().join(&email), ("retrait reporté", "retrait annulé")).await?;
        let email = r.remove_inactive(&hex).await.map_err(register_error)?;
        if cashback > 0 {
            self.services.activity.publish_to(astro_core::Audience::Captain, "system", "register", format!("{email} : {} Ğ1 reversés au portefeuille primal (CASH-BACK) avant le retrait", Amount(cashback)), None);
        }
        Ok(json!({ "removed": email, "cashback_g1_cents": cashback }))
    }
    async fn account_delete(&self, _who: &Principal, hex: String, confirm: String) -> Result<Value, ApiError> {
        use astro_crypto::KeySource;
        let r = self.registrar.as_ref().ok_or_else(|| ApiError::unavailable("inscription non disponible sur cette station"))?;
        let email = r.deletable(&hex).await.map_err(register_error)?;
        if confirm.trim().to_lowercase() != email.to_lowercase() {
            return Err(ApiError::bad_request(format!("pour supprimer sans retour, retapez l'adresse du compte ({email})")));
        }
        let db = self.services.db.clone();
        let loss = db.readers().read({ let h = hex.clone(); move |c| Ok(crate::member_purge::loss(c, &h)?) }).await.map_err(db_err)?;
        let dir = crate::member_purge::key_dir(r.nostr_root(), &email);
        // 1. Ses Ğ1 reviennent à la coopérative : rien d'autre ne se fait si ce n'est pas possible.
        let cashback = match &dir {
            Some(d) => self.cash_back(r, &hex, &email, d, ("suppression reportée", "suppression annulée")).await?,
            None => 0,
        };
        // 2. Adieu Nostr signé de sa clé, rangé ici puis envoyé aux relais.
        let bus = &self.services.activity;
        let secret = dir.as_ref().and_then(|d| d.parent()).and_then(|root| astro_crypto::FileKeySource::new(root).secret(&hex));
        let (mut signed, mut announced) = (0usize, 0usize);
        match secret {
            Some(secret) => {
                let events = crate::member_purge::farewell(&db, &hex, &secret, u64::try_from(now_secs()).unwrap_or(0)).await.map_err(ApiError::internal)?;
                signed = events.len();
                if let Some(publish) = self.account.as_ref().map(|a| a.publisher()) {
                    for e in events {
                        match publish(e).await {
                            Ok(()) => announced += 1,
                            Err(why) => {
                                bus.publish_to(astro_core::Audience::Captain, "alert", "register", format!("suppression de {email} : adieu Nostr non diffusé ({why}) ; il reste rangé ici"), None);
                            }
                        }
                    }
                }
            }
            None => {
                bus.publish_to(astro_core::Audience::Captain, "alert", "register", format!("suppression de {email} : clé introuvable, pas d'adieu signé ; ses événements sont seulement retirés de cette station"), None);
            }
        }
        // 3. Ses données, puis les blobs que plus rien ne référence (le bassin partagé garde ceux d'un plan voisin).
        let cids = crate::member_purge::purge(&db, &hex).await.map_err(ApiError::internal)?;
        let (mut freed, mut kept) = (0usize, Vec::new());
        for cid in &cids {
            match self.dav.blobs.remove(cid).await {
                Ok(()) => freed += 1,
                Err(e) => kept.push(format!("{cid} : {e}")),
            }
        }
        if !kept.is_empty() {
            bus.publish_to(astro_core::Audience::Captain, "alert", "register", format!("suppression de {email} : {} blob(s) non effacé(s) : {}", kept.len(), kept.join(" ; ")), None);
        }
        // 4. En dernier, l'irréversible : ses clés, puis son identité.
        let dirs = r.delete_keys(&email).await.map_err(register_error)?;
        crate::member_purge::forget_identity(&db, &hex, now_secs(), freed).await.map_err(ApiError::internal)?;
        bus.publish_to(
            astro_core::Audience::Captain,
            "system",
            "register",
            format!("MULTIPASS {email} supprimé par le Capitaine : {} fichier(s), {} Mo, {} blob(s) effacé(s), {signed} événement(s) d'adieu signé(s) ({announced} diffusé(s)), {dirs} dossier(s) de clés effacé(s){}", loss.files, loss.bytes >> 20, freed, if cashback > 0 { format!(", {} Ğ1 reversées", Amount(cashback)) } else { String::new() }),
            None,
        );
        Ok(json!({ "deleted": email, "files": loss.files, "bytes": loss.bytes, "events": loss.events, "blobs_freed": freed, "farewell_signed": signed, "farewell_announced": announced, "cashback_g1_cents": cashback }))
    }
    async fn account_token_show(&self, who: &Principal) -> Result<Value, ApiError> {
        let v = self.account_service()?.show_token(&who.hex).await.map_err(account_error)?;
        self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "system", "ui:token", "jeton de connexion affiché dans Mon compte".to_owned(), None);
        Ok(v)
    }
    async fn account_token_rotate(&self, who: &Principal) -> Result<Value, ApiError> {
        let v = self.account_service()?.rotate_token(&who.hex).await.map_err(account_error)?;
        self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "system", "ui:token", "jeton de connexion changé : l'ancien ne fonctionne plus".to_owned(), None);
        Ok(v)
    }
    async fn account_export_keys(&self, who: &Principal, confirm: bool, ip: Option<std::net::IpAddr>, pass: Option<String>) -> Result<Value, ApiError> {
        let svc = self.account_service()?;
        if let Some(pass) = pass {
            svc.check_pass(&who.hex, ip, &pass).await.map_err(account_error)?;
        }
        let v = svc.export_keys(&who.hex, confirm).await.map_err(account_error)?;
        self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "alert", "ui:keys", "vos clés secrètes viennent d'être exportées".to_owned(), None);
        Ok(v)
    }
    async fn accounts(&self, _who: &Principal) -> Result<Value, ApiError> {
        let rows: Vec<AccountRow> = self
            .services
            .db
            .readers()
            .read(|c| {
                let mut stmt = c.prepare(
                    "SELECT i.hex, i.role, i.email, i.contract, (SELECT value FROM kv WHERE scope = 'lifecycle' AND key = i.hex),                             COALESCE((SELECT SUM(size) FROM ucloud_entries e WHERE e.owner_hex = i.hex AND e.type = 'file'), 0) + COALESCE((SELECT SUM(size) FROM public_blobs p WHERE p.owner = i.hex), 0) - COALESCE((SELECT SUM(size) FROM public_twins t WHERE t.owner = i.hex AND t.live), 0),                             (SELECT COUNT(*) FROM ucloud_entries e WHERE e.owner_hex = i.hex AND e.type = 'file')                      FROM identities i WHERE (i.hosted = 1 OR (i.role = 'multipass' AND EXISTS (SELECT 1 FROM kv WHERE scope = 'member_removed' AND key = i.hex))) AND i.role IN ('multipass', 'captain', 'zencard') ORDER BY i.email, i.hex",
                )?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .map_err(db_err)?;
        let mut out = Vec::new();
        for (hex, role, email, contract, state, used, files) in rows {
            let (quota, unlimited) = match astro_dav::auth::lookup_by_hex(&self.services.db, &hex).await {
                Some(a) => {
                    let q = self.dav.config.limits_for(&a).quota_total;
                    (if q == u64::MAX { 0 } else { q }, q == u64::MAX)
                }
                None => (0, false),
            };
            let life: Value = state.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
            let status = life["status"].as_str().map(str::to_owned).or_else(|| contract.clone());
            let grace_ends = (status.as_deref() == Some("grace_period")).then(|| life["status_since"].as_i64().map(|s| s + astro_lifecycle::state::GRACE_SECS as i64)).flatten();
            let pass_locked_until = match &self.account {
                Some(a) => a.pass_locked_until(&hex).await,
                None => None,
            };
            let h = hex.clone();
            let (own_quota, own_price, price, fee): (Option<i64>, Option<u64>, u64, Option<Value>) = self
                .services
                .db
                .readers()
                .read(move |c| {
                    let own_quota = c.query_row("SELECT quota_bytes FROM identities WHERE hex = ?1", [&h], |r| r.get::<_, Option<i64>>(0))?;
                    let own_price = c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", rusqlite::params![crate::hosting_fee::PRICE_SCOPE, h], |r| r.get::<_, String>(0)).ok().and_then(|v| v.trim().parse().ok());
                    let price = crate::hosting_fee::weekly_price(c, &h)?;
                    let fee = crate::hosting_fee::lifecycle_summary(c, &h);
                    Ok((own_quota, own_price, price, fee))
                })
                .await
                .map_err(db_err)?;
            let issuer: bool = self.services.db.readers().read({ let h = hex.clone(); move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT 1 FROM kv WHERE scope = 'billet_issuer' AND key = ?1", [&h], |_| Ok(())))?.is_some()) }).await.unwrap_or(false);
            let onboarding: Value = self.services.db.readers().read({ let h = hex.clone(); move |c| Ok(crate::member_primo::onboarding(c, &h)?) }).await.ok().flatten().map_or(Value::Null, |o| o.to_json(now_secs()));
            // Dernière activité et ancienneté (`member_activity`) : tri de l'écran Membres et retrait après 30 jours d'inactivité.
            let at = now_secs();
            let (last_activity, since) = self.services.db.readers().read({ let h = hex.clone(); move |c| Ok(crate::member_activity::read(c, &h, at)?) }).await.map_err(db_err)?;
            // Retiré (plus hébergé, clés en corbeille) : seule la suppression complète reste possible.
            let removed_at: Option<i64> = self.services.db.readers().read({ let h = hex.clone(); move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT CAST(value AS INTEGER) FROM kv WHERE scope = 'member_removed' AND key = ?1 AND NOT EXISTS (SELECT 1 FROM identities WHERE hex = ?1 AND hosted = 1)", [h], |r| r.get(0)))?) }).await.map_err(db_err)?;
            let inactive = crate::member_activity::removable(&role, last_activity, at).is_ok();
            // Profil public (kind 0) : nom, logo et bandeau **servis par cette station** (`/ipfs/<cid>`, la CSP n'admet que
            // `img-src 'self'` : une image ailleurs n'est pas affichée), site en http(s) seulement.
            let kind0: Option<String> = self.services.db.readers().read({ let h = hex.clone(); move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT content FROM nostr_events WHERE kind = 0 AND pubkey = ?1 ORDER BY created_at DESC LIMIT 1", [h], |r| r.get(0)))?) }).await.map_err(db_err)?;
            let profile = profile_card(kind0.as_deref());
            let removable = self.registrar.is_some() && removed_at.is_none() && inactive;
            let deletable = self.registrar.is_some() && role == "multipass";
            let payer = if role == "multipass" { self.payer_view(&hex).await } else { Value::Null };
            out.push(json!({
                "payer": payer,
                "onboarding": onboarding, "billet_issuer": issuer, "own_quota_bytes": own_quota, "own_weekly_zen": own_price, "weekly_zen": price, "fee": fee,
                "pass_locked_until": pass_locked_until,
                "hex": hex, "role": role, "email": email, "contract": contract, "status": status, "tracked": !life.is_null(),
                "last_ok_at": life["last_ok_at"], "status_since": life["status_since"], "grace_ends_at": grace_ends,
                "used_bytes": used, "files": files, "quota_bytes": quota, "unlimited": unlimited,
                "last_activity": last_activity, "since": since, "removable": removable, "deletable": deletable, "removed_at": removed_at, "profile": profile,
            }));
        }
        let mut payers = Vec::new();
        for s in self.payer_siblings() {
            payers.push(json!({ "plane": s.name, "look": Self::plane_look(&s.name).await, "here": crate::hosting_payer::guichet(&s.name).is_some() }));
        }
        Ok(json!({ "accounts": out, "payers": payers }))
    }
    async fn account_payer(&self, who: &Principal, hex: String, plane: Option<String>, lang: String) -> Result<Value, ApiError> {
        self.set_payer(Some(who), hex, plane, lang).await
    }
    async fn my_payer(&self, who: &Principal, plane: Option<String>, lang: String) -> Result<Value, ApiError> {
        self.set_payer(None, who.hex.clone(), plane, lang).await
    }
    async fn wallet_offers(&self, _who: &Principal) -> Result<Value, ApiError> {
        let mut v = self.wallet_service()?.list().await.map_err(offer_error)?;
        let base = self.public_base();
        if let Some(offers) = v["offers"].as_array_mut() {
            for o in offers {
                if let (Some(b), Some(p)) = (&base, o["path"].as_str()) {
                    let url = format!("{b}{p}");
                    o["qr_svg"] = json!(astro_ui::qr::svg(&url));
                    o["url"] = json!(url);
                }
            }
        }
        let mut looks = Vec::new();
        for p in self.wallet_service()?.planes() {
            looks.push(json!({ "plane": p, "look": Self::plane_look(&p).await, "here": crate::hosting_payer::guichet(&p).is_some() }));
        }
        v["planes"] = json!(looks);
        Ok(v)
    }
    async fn wallet_offer_create(&self, who: &Principal, plane: String, label: String) -> Result<Value, ApiError> {
        let mut v = self.wallet_service()?.create(&who.hex, &plane, &label).await.map_err(offer_error)?;
        match (self.public_base(), v["path"].as_str().map(str::to_owned)) {
            (Some(b), Some(p)) => {
                let url = format!("{b}{p}");
                v["qr_svg"] = json!(astro_ui::qr::svg(&url));
                v["url"] = json!(url);
            }
            _ => v["warning"] = json!("la station n'a pas d'adresse publique : le lien ne servira qu'ici"),
        }
        self.services.activity.publish_to(astro_core::Audience::Captain, "quota", "wallet", format!("Portefeuille {} offert (lien valable 30 jours)", v["look"]["currency"].as_str().unwrap_or(&plane)), None);
        Ok(v)
    }
    async fn wallet_offer_revoke(&self, _who: &Principal, token: String) -> Result<Value, ApiError> {
        self.wallet_service()?.revoke(&token).await.map_err(offer_error)
    }
    async fn my_wallets(&self, who: &Principal) -> Result<Value, ApiError> {
        use astro_duniter::Chain;
        use std::str::FromStr;
        let mut list = match &self.wallets {
            Some(w) => w.mine(&who.hex).await.map_err(offer_error)?,
            None => Vec::new(),
        };
        // Ses comptes dans les autres UPlanet servies par cette station (même email : Âstro, caisses) : un seul endroit
        // pour tout son argent. `here` : sur cette station ; `pays_hosting` : ce compte règle son hébergement d'ici.
        if let Some(email) = who.email.as_deref() {
            let payer: Option<String> = {
                let h = who.hex.clone();
                self.services
                    .db
                    .readers()
                    .read(move |c| Ok(rusqlite::OptionalExtension::optional(c.query_row("SELECT value FROM kv WHERE scope = ?1 AND key = ?2", [crate::hosting_payer::SCOPE, h.as_str()], |r| r.get::<_, String>(0)))?))
                    .await
                    .ok()
                    .flatten()
            };
            let host = self.services.info.domain.clone().unwrap_or_else(crate::init::hostname);
            for (plane, g) in crate::hosting_payer::others(&self.services.db) {
                let Some((hex, g1pub)) = g.account_of(email).await else { continue };
                if list.iter().any(|w| w["hex"].as_str() == Some(hex.as_str())) {
                    continue;
                }
                let look = g.look().await;
                let pays = payer.as_deref() == Some(crate::hosting_payer::encode(&plane, &hex).as_str());
                list.push(json!({ "here": true, "host": host, "plane": plane, "hex": hex, "g1pub": g1pub, "email": email, "name": look["name"], "currency": look["currency"], "symbol": look["symbol"], "logo": look["logo"], "pays_hosting": pays }));
            }
        }
        // Le solde se lit sur la chaîne, publique : peu importe la station qui a ouvert le portefeuille.
        if let Some(chain) = self.services.chain.clone() {
            // En parallèle : N portefeuilles lents coûtent 4 s en tout, pas 4 s chacun. Un solde illisible reste sans
            // `zen_cents` : l'écran dit « indisponible » au lieu d'un tiret muet.
            let reads = list.iter().enumerate().filter_map(|(i, w)| w["g1pub"].as_str().and_then(|g| astro_duniter::Account::from_str(g).ok()).map(|a| (i, a))).map(|(i, account)| {
                let chain = chain.clone();
                async move { (i, tokio::time::timeout(std::time::Duration::from_secs(4), chain.balance(&account)).await.ok().and_then(Result::ok)) }
            });
            for (i, b) in futures_util::future::join_all(reads).await {
                if let Some(b) = b {
                    list[i]["zen_cents"] = json!(crate::station::zen_of_g1(b.total.0));
                    list[i]["g1_cents"] = json!(b.total.0);
                }
            }
        }
        // Les monnaies dans lesquelles il peut régler son hébergement (Â, et les UPlanet inscrites par la coopérative), et celle
        // qui le règle aujourd'hui (`null` : ici, en Ẑ). Le Capitaine ne paie pas d'hébergement : pas de choix pour lui.
        let mut choices = Vec::new();
        if !who.captain {
            for s in self.payer_siblings() {
                choices.push(json!({ "plane": s.name, "look": Self::plane_look(&s.name).await }));
            }
        }
        let paying = self.payer_view(&who.hex).await;
        Ok(json!({ "wallets": list, "hosting": { "choices": choices, "payer": paying.get("plane").cloned().unwrap_or(Value::Null) } }))
    }
    async fn my_wallet_join(&self, who: &Principal, url: String, confirm: bool, lang: String) -> Result<Value, ApiError> {
        let h = who.hex.clone();
        let (email, kind0): (Option<String>, Option<String>) = self
            .services
            .db
            .readers()
            .read(move |c| {
                let email = rusqlite::OptionalExtension::optional(c.query_row("SELECT email FROM identities WHERE hex = ?1 AND hosted = 1", [&h], |r| r.get::<_, Option<String>>(0)))?.flatten();
                let kind0 = rusqlite::OptionalExtension::optional(c.query_row("SELECT content FROM nostr_events WHERE kind = 0 AND pubkey = ?1 ORDER BY created_at DESC LIMIT 1", [&h], |r| r.get::<_, String>(0)))?;
                Ok((email, kind0))
            })
            .await
            .map_err(db_err)?;
        let email = email.ok_or_else(|| ApiError::bad_request("votre compte n'a pas d'adresse : impossible d'ouvrir un portefeuille ailleurs"))?;
        let name = kind0.and_then(|k| serde_json::from_str::<Value>(&k).ok()).and_then(|v| v["display_name"].as_str().or_else(|| v["name"].as_str()).map(str::to_owned)).unwrap_or_default();
        let v = self.wallet_service()?.join(&who.hex, &email, &name, &url, confirm, &lang).await.map_err(offer_error)?;
        if confirm {
            let cur = v["wallet"]["currency"].as_str().unwrap_or("Ẑen").to_owned();
            self.services.activity.publish_to(astro_core::Audience::Owner(who.hex.clone()), "economy", "wallet", format!("Portefeuille {cur} ajouté à Mes Ẑen"), None);
        }
        Ok(v)
    }
    async fn my_wallet_remote(&self, who: &Principal, body: Value) -> Result<Value, ApiError> {
        /// Codes d'erreur de la caisse de l'autre station que l'interface sait traduire (les autres n'ont que leur message).
        const KNOWN: [&str; 16] = ["zen_credit_bad_id", "zen_credit_bad_op", "zen_credit_chain", "zen_credit_id_reused", "zen_credit_island", "zen_credit_island_cash", "zen_credit_island_closed", "zen_credit_island_frozen", "zen_credit_island_invalid", "zen_credit_island_no_credit", "zen_credit_island_short", "zen_credit_not_captain", "zen_credit_no_wallet", "zen_credit_poor", "zen_credit_unconfirmed", "zen_credit_unknown_outcome"];
        let w = self.wallets.as_ref().ok_or_else(|| ApiError::unavailable("portefeuilles non disponibles sur cette station"))?;
        let g1pub = body["g1pub"].as_str().filter(|g| !g.is_empty() && g.len() <= 64).ok_or_else(|| ApiError::bad_request("portefeuille attendu"))?;
        let op = body["op"].as_str().filter(|o| !o.is_empty() && o.len() <= 16).ok_or_else(|| ApiError::bad_request("opération attendue"))?;
        w.remote_call(&who.hex, g1pub, op, &body).await.map_err(|(msg, code)| match code {
            Some(c) => KNOWN.iter().find(|k| **k == c).map_or_else(|| ApiError::bad_request(msg.clone()), |k| ApiError::bad_request(msg.clone()).with_code(k)),
            None => ApiError::unavailable(msg),
        })
    }
    async fn my_wallet_forget(&self, who: &Principal, g1pub: String) -> Result<Value, ApiError> {
        self.wallet_service()?.forget(&who.hex, &g1pub).await.map_err(offer_error)
    }
    async fn account_quota(&self, who: &Principal, hex: String, quota_bytes: Option<u64>) -> Result<Value, ApiError> {
        let account = astro_dav::auth::lookup_by_hex(&self.services.db, &hex).await.ok_or_else(|| ApiError::not_found("compte non hébergé ici"))?;
        if account.tier == astro_dav::auth::Tier::Captain && quota_bytes.is_some() {
            return Err(ApiError::bad_request("le Capitaine n'a pas de quota : seul le disque de la station le borne"));
        }
        let value: rusqlite::types::Value = quota_bytes.map_or(rusqlite::types::Value::Null, |q| rusqlite::types::Value::Integer(i64::try_from(q).unwrap_or(i64::MAX)));
        self.services.db.writer().execute("UPDATE identities SET quota_bytes = ?2 WHERE hex = ?1 AND hosted = 1", vec![hex.clone().into(), value]).await.map_err(db_err)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "quota", "quota", format!("Quota de {} : {}", hex.get(..8).unwrap_or(&hex), quota_bytes.map_or_else(|| "celui de sa formule".to_owned(), |q| format!("{} Go", q >> 30))), None);
        let _ = who;
        Ok(json!({ "hex": hex, "quota_bytes": quota_bytes }))
    }
    async fn account_token(&self, who: &Principal, hex: String) -> Result<Value, ApiError> {
        let account = astro_dav::auth::lookup_by_hex(&self.services.db, &hex).await.ok_or_else(|| ApiError::not_found("compte non hébergé ici"))?;
        let login: Option<String> = self.services.db.readers().read({
            let hex = hex.clone();
            move |c| Ok(c.query_row("SELECT email FROM identities WHERE hex = ?1", [hex], |r| r.get::<_, Option<String>>(0)).ok().flatten())
        }).await.map_err(db_err)?;
        let token = astro_dav::auth::account_token(&self.services.db, &self.dav.config.station_secret, &account.owner).await;
        // Trace : un jeton remis par le Capitaine est une opération sensible.
        let audit = json!({ "by": who.hex, "for": hex }).to_string();
        let _ = self.services.db.writer().execute("INSERT INTO journal(stream, at, data) VALUES ('audit.token', ?1, ?2)", vec![now_secs().into(), audit.into()]).await;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:token", format!("jeton de secours remis pour {}", login.as_deref().unwrap_or(&hex[..8])), None);
        Ok(json!({ "login": login.unwrap_or_else(|| hex.clone()), "token": token }))
    }
    async fn billet_issuer(&self, who: &Principal) -> bool {
        match &self.billet {
            Some(f) => f(None, "is_issuer", who_body(who, Value::Null)).await.map(|v| v["issuer"] == true).unwrap_or(false),
            None => false,
        }
    }
    fn astro_active(&self) -> bool {
        crate::hosting_payer::astro_served()
    }
    async fn plants_offered(&self, who: &Principal) -> bool {
        let key = crate::plantnet::key_for(&self.services.db, &self.services.uplanet_name, self.ai.as_deref(), &who.hex).await.map(|k| k.1);
        crate::plant_fiche::offered(&self.services.db, key, &who.hex).await
    }
    async fn ai_declared(&self, who: &Principal) -> bool {
        match &self.ai {
            // BRO s'ouvre selon les droits : l'IA que le Capitaine prête, ou la sienne s'il y a droit.
            Some(ai) => ai.available(&who.hex, who.captain).await,
            None => false,
        }
    }
}

/// Carte de profil d'une ligne de l'écran Membres, tirée du kind 0 : `name` (`display_name`, sinon `name`), `picture` et
/// `banner` en chemin local `/ipfs/<cid>` quand l'image est une image publique servie par une station (sinon absente : la CSP
/// de l'interface n'admet que les images de la station), `website` seulement en `http(s)://`.
pub(super) fn profile_card(content: Option<&str>) -> Value {
    let p: Value = content.and_then(|c| serde_json::from_str(c).ok()).unwrap_or(Value::Null);
    let text = |k: &str| p[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let local = |k: &str| p[k].as_str().and_then(crate::profile_image::cid_of).map(|cid| format!("/ipfs/{cid}"));
    let website = text("website").filter(|w| (w.starts_with("https://") || w.starts_with("http://")) && w.len() <= 256 && !w.contains(char::is_whitespace));
    let name = text("display_name").or_else(|| text("name")).map(|n| n.chars().take(64).collect::<String>());
    json!({ "name": name, "picture": local("picture"), "banner": local("banner"), "website": website })
}

#[cfg(test)]
mod profile_tests {
    use super::profile_card;

    #[test]
    fn only_station_images_and_web_sites_reach_the_members_list() {
        let cid = "bafkreidba4gprxrfwhusk3uocaw62soy2jfig2png3xyj7pscve6najfua";
        let p = profile_card(Some(&format!(r#"{{"name":"bob","display_name":" Bob L. ","picture":"https://st.example/ipfs/{cid}","banner":"https://ailleurs.example/b.jpg","website":"javascript:alert(1)"}}"#)));
        assert_eq!(p["name"], "Bob L.");
        assert_eq!(p["picture"], format!("/ipfs/{cid}"), "image publique : servie ici");
        assert!(p["banner"].is_null(), "image externe : la CSP l'interdirait");
        assert!(p["website"].is_null(), "seulement http(s)");
        assert_eq!(profile_card(Some(r#"{"website":"https://bob.example/blog"}"#))["website"], "https://bob.example/blog");
        assert!(profile_card(None)["name"].is_null() && profile_card(Some("pas du json"))["picture"].is_null());
    }
}
