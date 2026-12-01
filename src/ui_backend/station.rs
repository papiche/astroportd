//! Station (Capitaine) : cockpit, domaine, énergie, réglages, constellations (plans).
//!
//! La structure ne porte que les champs que ce domaine utilise ; elle est assemblée par `StationUi::into_router`.

use rusqlite::OptionalExtension;
use super::*;

/// État du domaine « station ».
pub struct StationBackend<B: BlobStore> {
    /// Services partagés.
    pub(super) services: Arc<StationServices>,
    /// Authentification et WebDAV.
    pub(super) dav: Arc<DavState<B>>,
    /// Ollama (avec `--ollama`).
    pub(super) ollama: Option<Arc<OllamaClient>>,
    /// FaceCloud est actif.
    pub(super) faces_enabled: bool,
    pub(super) admin: Option<AdminFn>,
    /// `station.conf` (domaine réglé depuis le cockpit).
    pub(super) conf_path: Option<std::path::PathBuf>,
    /// Dossier des blobs (mesure du stockage dans le diagnostic).
    pub(super) blobs_dir: Option<std::path::PathBuf>,
    pub(super) probe: Mutex<Option<(Instant, Result<(), String>)>>,
    pub(super) planes_home: Option<std::path::PathBuf>,
    pub(super) unit_exe: Option<std::path::PathBuf>,
    /// Visio : port STUN de la station (UDP), secret du relais d'appel s'il est actif, serveurs supplémentaires.
    pub(super) ice: (Option<u16>, Option<[u8; 32]>, Vec<String>),
    /// Réveil de la balise : une candidature posée ou retirée part tout de suite.
    pub(super) beacon_nudge: Option<Arc<tokio::sync::Notify>>,
}

impl_auth!(StationBackend);

impl<B: BlobStore> StationBackend<B> {
    /// Guichet d'une UPlanet **voisine** (servie par ce processus, autre que celle qui répond) dont le demandeur tient la barre :
    /// `(guichet, clé du Capitaine là-bas, son adresse)`. Seul le même Capitaine (même adresse) y voit ou règle quoi que ce soit.
    async fn neighbour_helm(&self, who: &Principal, name: &str) -> Result<(std::sync::Arc<crate::hosting_payer::Guichet>, String, String), ApiError> {
        let g = crate::hosting_payer::guichet(name).filter(|g| !g.serves(&self.services.db)).ok_or_else(|| ApiError::not_found(format!("UPlanet « {name} » inconnue ou pas servie par ce processus")))?;
        let mine = who.email.as_deref().map(str::to_ascii_lowercase);
        match g.captain().await {
            Some((hex, email)) if mine.is_some() && Some(email.to_ascii_lowercase()) == mine => Ok((g, hex, email)),
            _ => Err(ApiError::forbidden(format!("vous ne tenez pas la barre de « {name} »"))),
        }
    }
    /// Ollama répond-il ? Résultat gardé 60 s.
    async fn ollama_probe(&self) -> Option<Result<(), String>> {
        let client = self.ollama.as_ref()?;
        if let Some((at, res)) = self.probe.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if at.elapsed() < PROBE_TTL {
                return Some(res.clone());
            }
        }
        let res = client.ping().await.map_err(|e| e.to_string());
        *self.probe.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), res.clone()));
        Some(res)
    }

    /// Port TCP du maillage (le premier écouté hors circuit de relais).
    fn p2p_port(&self) -> Option<u16> {
        let addrs = self.services.p2p.as_ref()?.listen_addrs();
        addrs.iter().map(ToString::to_string).filter(|a| !a.contains("/p2p-circuit")).find_map(|a| a.split("/tcp/").nth(1)?.split('/').next()?.parse().ok())
    }

    fn planes_home(&self) -> Result<&std::path::Path, ApiError> {
        self.planes_home.as_deref().ok_or_else(|| ApiError::unavailable("configuration des plans non disponible sur cette station"))
    }

    fn unit_exe(&self) -> std::path::PathBuf {
        self.unit_exe.clone().unwrap_or_else(|| std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("astroportd")))
    }

    /// Port UDP de la visio dans la configuration donnée (`None` : visio coupée, ou pas de domaine).
    fn visio_port(&self, proxy: bool, has_domain: bool) -> Option<u16> {
        self.ice.0?;
        has_domain.then_some(if proxy { crate::station_domain::UI_PORT } else { 443 })
    }

    /// Comment l'interface est servie maintenant : `https` (certificat de la station), `proxy` (reverse proxy) ou `local`.
    fn web_mode(&self) -> &'static str {
        match (self.services.tls_status().is_some(), self.services.info.domain.is_some()) {
            (true, _) => "https",
            (false, true) => "proxy",
            (false, false) => "local",
        }
    }
}

impl<B: BlobStore> StationApi for StationBackend<B> {
    async fn dashboard(&self, who: &Principal) -> Result<Value, ApiError> {
        let svc = &self.services;
        let owner = who.hex.clone();
        let (events, last_event, size, files, bytes, manifest) = svc
            .db
            .readers()
            .read(move |c| {
                let (events, last): (i64, i64) = c.query_row("SELECT COUNT(*), COALESCE(MAX(created_at), 0) FROM nostr_events", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let (files, bytes): (i64, i64) = c.query_row(
                    "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM ucloud_entries WHERE owner_hex = ?1 AND type = 'file' AND cid IS NOT NULL",
                    [&owner],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let manifest: Option<(String, i64, String)> = c
                    .query_row("SELECT id, created_at, tags FROM nostr_events WHERE kind = 30078 AND pubkey = ?1 AND d_tag = ?2", params![owner, astro_dav::manifest::D_TAG], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .ok();
                Ok((events, last, db_bytes(c)?, files, bytes, manifest))
            })
            .await
            .map_err(db_err)?;
        let (m_at, m_event, m_rev) = match manifest {
            Some((id, at, tags)) => {
                let rev = serde_json::from_str::<Vec<Vec<String>>>(&tags).ok().and_then(|t| t.into_iter().find(|t| t.first().map(String::as_str) == Some("rev")).and_then(|t| t.get(1).cloned()));
                (Some(at), Some(id.chars().take(12).collect::<String>()), rev)
            }
            None => (None, None, None),
        };
        let (balance, weeks) = match svc.balance_quick(&who.hex).await {
            Ok((b, stale)) => (json!({ "g1_cents": b.g1_cents, "zen_cents": b.zen_cents, "error": null, "stale": stale }), (svc.weekly_rent_cents > 0).then(|| b.zen_cents as f64 / svc.weekly_rent_cents as f64)),
            Err(e) => (json!({ "g1_cents": null, "zen_cents": null, "error": e }), None),
        };
        let p2p = match &svc.p2p {
            Some(h) => json!({ "enabled": true, "peers": h.connected_peers().len(), "listen": h.listen_addrs().len(), "score": (svc.hardware.score() * 10.0).round() / 10.0, "tier": svc.hardware.tier().label() }),
            None => json!({ "enabled": false, "score": (svc.hardware.score() * 10.0).round() / 10.0, "tier": svc.hardware.tier().label() }),
        };
        // Sauvegarde k-sur-n de toute la station (Capitaine seulement) : une lecture groupée.
        let backup_rs = if who.captain { svc.db.readers().read(|c| Ok(crate::private_backup::captain_summary(c)?)).await.ok() } else { None };
        Ok(json!({
            "backup_rs": backup_rs,
            "station": { "node": svc.info.node_hex.chars().take(12).collect::<String>(), "peer_id": svc.info.peer_id, "domain": svc.info.domain, "version": env!("CARGO_PKG_VERSION"), "uptime_secs": svc.info.started.elapsed().as_secs(), "captain": who.captain },
            "relay": { "events": events, "last_event_at": (last_event > 0).then_some(last_event), "db_bytes": size },
            "p2p": p2p,
            "balance": balance,
            "energy": { "weeks": weeks, "max_weeks": GAUGE_WEEKS, "weekly_rent_cents": svc.weekly_rent_cents },
            "sovereignty": { "encrypted_files": files, "encrypted_bytes": bytes, "last_manifest_at": m_at, "last_manifest_event": m_event, "last_manifest_rev": m_rev },
        }))
    }
    async fn planes(&self, who: &Principal) -> Result<Value, ApiError> {
        use crate::plane;
        let home = self.planes_home()?;
        let path = plane::default_path(home);
        let (file, existed) = plane::load(&path, home).map_err(|e| ApiError::internal(e.to_string()))?;
        let info = plane::describe(&file, home).map_err(|e| ApiError::internal(e.to_string()))?;
        let multi = !plane::running().is_empty();
        let pending: Vec<&str> = info.iter().filter(|p| !p.running).map(|p| p.name.as_str()).collect();
        // Servis mais retirés de la configuration (ORIGIN après « Basculer en ẐEN ») : ils s'arrêteront au redémarrage.
        let stopping: Vec<&str> = plane::running().iter().filter(|n| !info.iter().any(|p| &p.name == *n)).map(String::as_str).collect();
        // Démarrage automatique : une unité qui lance encore `serve` ne servira que ORIGIN, même avec plusieurs plans configurés.
        let unit = crate::systemd_unit::unit_path(home);
        let state = crate::systemd_unit::state_of(&unit);
        let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("astroportd"));
        let service = json!({
            "unit": state.as_str(), "path": unit.display().to_string(), "command": crate::systemd_unit::planes_exec(&exe, None),
            "mismatch": (info.len() > 1 || !info.iter().any(|p| p.origin)) && state == crate::systemd_unit::UnitState::Serve,
            "restart": crate::station_domain::restart_available(),
        });
        let origin_paused = !info.iter().any(|p| p.origin);
        // Capitaine et devise de chaque plan servi ici (son guichet) : celui qui n'a pas de Capitaine attend que celui-ci en prenne la barre.
        let mut rows = Vec::new();
        for p in &info {
            let mut v = serde_json::to_value(p).map_err(|e| ApiError::internal(e.to_string()))?;
            if let Some(g) = crate::hosting_payer::guichet(&p.name) {
                let captain = g.captain().await;
                let here = g.serves(&self.services.db);
                let look = g.look().await;
                // Ce qu'il reste à faire, du point de vue de ce Capitaine : prendre la barre, signer la charte, brancher
                // OpenCollective (pas sur ORIGIN : réseau public d'essai, sans collectif à lui).
                let mine = captain.as_ref().is_some_and(|(_, e)| who.email.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(e)));
                let mut todo = Vec::new();
                if captain.is_none() {
                    todo.push("captain");
                } else if mine {
                    if let Some((hex, _)) = &captain
                        && !g.charter_signed(hex).await
                    {
                        todo.push("charter");
                    }
                    if !p.origin && !g.coop_state().await.1 {
                        todo.push("oc");
                    }
                }
                v["role"] = json!(if p.origin { "origin" } else if look["astro"] == true { "astro" } else { "till" });
                v["captain"] = json!(captain.map(|c| c.1));
                v["mine"] = json!(mine);
                v["look"] = look;
                v["here"] = json!(here);
                v["served"] = json!(true);
                v["accounts"] = json!(g.accounts().await);
                v["todo"] = json!(todo);
                v["configurable"] = json!(g.desk().is_some());
            }
            rows.push(v);
        }
        Ok(json!({ "configured": existed, "multi_process": multi, "front": plane::front(), "front_tls": plane::front_tls(), "https": file.https, "planes": rows, "origin_paused": origin_paused, "origin_members": origin_members(&file, home), "restart_needed": !pending.is_empty() || !stopping.is_empty(), "pending": pending, "stopping": stopping, "path": path.display().to_string(), "service": service }))
    }
    async fn plane_sponsor(&self, _who: &Principal, name: String, hours: u32) -> Result<Value, ApiError> {
        use crate::plane;
        let home = self.planes_home()?;
        let (file, _) = plane::load(&plane::default_path(home), home).map_err(|e| ApiError::internal(e.to_string()))?;
        let planes = plane::plan(&file, home).map_err(|e| ApiError::internal(e.to_string()))?;
        let p = planes.iter().find(|p| p.name == name).ok_or_else(|| ApiError::not_found(format!("plan « {name} » inconnu")))?;
        let peer = self.services.info.peer_id.clone().ok_or_else(|| ApiError::unavailable("maillage P2P coupé : la station filleule ne pourrait pas joindre ce plan"))?;
        let base = self.dav.config.public_base_url.clone().map(|b| b.trim_end_matches('/').to_owned()).or_else(|| self.services.info.domain.as_ref().map(|d| format!("https://{d}"))).ok_or_else(|| ApiError::bad_request("la station n'a pas d'adresse publique : réglez son domaine pour que la filleule puisse retirer l'offre"))?;
        let offer = crate::sponsor::offer_for_plane(p, self.services.info.domain.as_deref(), &peer).map_err(ApiError::bad_request)?;
        let fingerprint = offer.swarm_key.as_deref().and_then(|k| astro_p2p::parse_swarm_key(k).ok()).map(|k| astro_p2p::fingerprint(&k));
        let token = crate::sponsor::create(&self.services.db, &base, &offer, hours).await.map_err(ApiError::internal)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:planes", format!("jeton de parrainage pour l'UPlanet du plan « {name} » (valable {hours} h, usage unique)"), None);
        Ok(json!({ "token": token, "plane": name, "hours": hours, "fingerprint": fingerprint, "bootstrap": offer.bootstrap }))
    }
    async fn plane_captain(&self, who: &Principal, name: String, lang: String) -> Result<Value, ApiError> {
        let g = crate::hosting_payer::guichet(&name).ok_or_else(|| ApiError::not_found(format!("constellation « {name} » inconnue ou pas encore servie (redémarrez la station après l'avoir ajoutée)")))?;
        if g.serves(&self.services.db) {
            return Err(ApiError::conflict("vous êtes déjà le Capitaine de cette constellation"));
        }
        if let Some(e) = g.captain_email().await {
            return Err(ApiError::conflict(format!("« {name} » a déjà un Capitaine ({e})")));
        }
        let email = who.email.clone().ok_or_else(|| ApiError::bad_request("votre compte n'a pas d'adresse"))?;
        let lang = if matches!(lang.as_str(), "fr" | "en" | "es") { lang } else { "fr".to_owned() };
        let reg = g.registrar().register_captain(None, &email, &lang).await.map_err(super::register_error)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:planes", format!("{email} prend aussi la barre de la constellation « {name} »"), None);
        Ok(json!({ "plane": name, "created": super::registered_json(&reg), "look": g.look().await }))
    }
    async fn uplanet_desk(&self, who: &Principal, name: String) -> Result<Value, ApiError> {
        let (g, captain_hex, captain) = self.neighbour_helm(who, &name).await?;
        let captain = Some(captain);
        let rows: Vec<(String, Option<String>, String, Option<String>)> = g
            .db()
            .readers()
            .read(|c| {
                let mut st = c.prepare("SELECT hex, email, role, g1pub_nostr FROM identities WHERE hosted = 1 AND role IN ('multipass', 'captain') ORDER BY role = 'captain' DESC, lower(email) LIMIT 200")?;
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await
            .map_err(db_err)?;
        // Qui, ici (ORIGIN), confie la facture de son hébergement à un compte de cette UPlanet.
        let prefix = format!("{name}:");
        let payers: std::collections::HashSet<String> = self
            .services
            .db
            .readers()
            .read(move |c| {
                let mut st = c.prepare("SELECT value FROM kv WHERE scope = ?1")?;
                let v = st.query_map([crate::hosting_payer::SCOPE], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                Ok(v.into_iter().filter_map(|v| v.strip_prefix(&prefix).map(str::to_owned)).collect())
            })
            .await
            .map_err(db_err)?;
        // Soldes lus sur la chaîne (cache court, 4 lectures à la fois) ; ceux qui n'arrivent pas à temps restent vides.
        let lookups = rows.iter().map(|(_, _, _, g1)| {
            let svc = self.services.clone();
            let g1 = g1.clone();
            async move {
                match g1 {
                    Some(a) => tokio::time::timeout(std::time::Duration::from_secs(5), svc.balance_of_address(&a)).await.ok().and_then(Result::ok).map(|b| b.zen_cents),
                    None => None,
                }
            }
        });
        let balances = futures_util::future::join_all(lookups).await;
        let accounts: Vec<Value> = rows
            .into_iter()
            .zip(balances)
            .map(|((hex, email, role, g1pub), zen)| json!({ "hex": hex, "email": email, "captain": role == "captain", "g1pub": g1pub, "zen_cents": zen, "pays_hosting": payers.contains(&hex) }))
            .collect();
        let economy = super::coop::economy_of(g.db()).await.ok();
        let (mut face, oc_ready) = g.coop_state().await;
        face["charter"]["signed"] = json!(g.charter_signed(&captain_hex).await);
        Ok(json!({
            "plane": name, "look": g.look().await, "captain": captain, "accounts": accounts, "economy": economy, "billets": g.billets().is_some(),
            "charter": face["charter"], "contribute": face["contribute"], "oc_ready": oc_ready, "configurable": g.desk().is_some(),
        }))
    }
    async fn uplanet_coop(&self, who: &Principal, name: String) -> Result<Value, ApiError> {
        let (g, _, _) = self.neighbour_helm(who, &name).await?;
        let desk = g.desk().ok_or_else(|| ApiError::unavailable(format!("la coopérative de « {name} » ne se règle pas d'ici")))?;
        let mut v = (desk.coop_get)().await.map_err(ApiError::internal)?;
        v["look"] = g.look().await;
        Ok(v)
    }
    async fn uplanet_coop_set(&self, who: &Principal, name: String, patch: std::collections::BTreeMap<String, Option<String>>) -> Result<Value, ApiError> {
        let (g, _, email) = self.neighbour_helm(who, &name).await?;
        let desk = g.desk().ok_or_else(|| ApiError::unavailable(format!("la coopérative de « {name} » ne se règle pas d'ici")))?;
        let keys: Vec<String> = patch.keys().cloned().collect();
        let view = (desk.coop_set)(patch).await.map_err(ApiError::bad_request)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:coop", format!("configuration coopérative de « {name} » modifiée par {email} : {}", keys.join(", ")), None);
        Ok(view)
    }
    async fn uplanet_charter_accept(&self, who: &Principal, name: String, sha256: String) -> Result<Value, ApiError> {
        let (g, captain_hex, email) = self.neighbour_helm(who, &name).await?;
        let desk = g.desk().ok_or_else(|| ApiError::unavailable(format!("la charte de « {name} » ne se signe pas d'ici")))?;
        let out = (desk.charter)(captain_hex, sha256).await.map_err(ApiError::bad_request)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:charter", format!("charte {} de « {name} » acceptée par {email}", out["version"].as_str().unwrap_or("?")), None);
        Ok(out)
    }
    async fn people(&self, who: &Principal) -> Result<Value, ApiError> {
        // Les comptes des caisses dont le Capitaine tient la barre, regroupés par adresse : une personne, ses portefeuilles.
        let mut planes = Vec::new();
        let mut wallets: std::collections::BTreeMap<String, Vec<Value>> = std::collections::BTreeMap::new();
        for (name, _) in crate::hosting_payer::others(&self.services.db) {
            let Ok((g, _, _)) = self.neighbour_helm(who, &name).await else { continue };
            let rows: Vec<(String, Option<String>, String)> = g
                .db()
                .readers()
                .read(|c| {
                    let mut st = c.prepare("SELECT hex, email, role FROM identities WHERE hosted = 1 AND role IN ('multipass', 'captain') ORDER BY lower(email) LIMIT 500")?;
                    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .await
                .map_err(db_err)?;
            for (hex, email, role) in rows {
                if let Some(e) = email {
                    wallets.entry(e.to_ascii_lowercase()).or_default().push(json!({ "plane": name, "hex": hex, "captain": role == "captain" }));
                }
            }
            planes.push(json!({ "plane": name, "look": g.look().await }));
        }
        // Qui a accepté un portefeuille offert depuis SA station : sa clé là-bas, l'adresse de sa station, son nom (`wallet_offer`).
        let holders: std::collections::HashMap<String, Value> = self
            .services
            .db
            .readers()
            .read(|c| {
                let mut st = c.prepare("SELECT key, value FROM kv WHERE scope = 'wallet_holder'")?;
                let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
                Ok(rows.into_iter().filter_map(|(k, v)| serde_json::from_str(&v).ok().map(|v| (k, v))).collect())
            })
            .await
            .map_err(db_err)?;
        let mut people = Vec::with_capacity(wallets.len());
        for (email, ws) in wallets {
            let held = ws.iter().find_map(|w| holders.get(&format!("{}:{}", w["plane"].as_str().unwrap_or_default(), w["hex"].as_str().unwrap_or_default())));
            // Sa clé dans ORIGIN : son MULTIPASS hébergé ici, sinon la clé qui a accepté l'offre.
            let e = email.clone();
            let local: Option<(String, bool)> = self
                .services
                .db
                .readers()
                .read(move |c| Ok(c.query_row("SELECT hex, hosted FROM identities WHERE lower(email) = ?1 AND role IN ('multipass', 'captain') ORDER BY hosted DESC LIMIT 1", [&e], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? == 1))).optional()?))
                .await
                .map_err(db_err)?;
            let here = local.as_ref().is_some_and(|l| l.1);
            let hex = local.map(|l| l.0).or_else(|| held.and_then(|h| h["holder"].as_str().map(str::to_owned)));
            let kind0: Option<String> = match hex.clone() {
                Some(h) => self.services.db.readers().read(move |c| Ok(c.query_row("SELECT content FROM nostr_events WHERE kind = 0 AND pubkey = ?1 ORDER BY created_at DESC LIMIT 1", [h], |r| r.get(0)).optional()?)).await.map_err(db_err)?,
                None => None,
            };
            let profile = super::account::profile_card(kind0.as_deref());
            let home = held.and_then(|h| h["home"].as_str()).filter(|u| u.starts_with("https://") || u.starts_with("http://"));
            people.push(json!({
                "email": email, "hex": hex, "here": here, "home": if here { None } else { home },
                "name": profile["name"].as_str().map(str::to_owned).or_else(|| held.and_then(|h| h["name"].as_str()).filter(|n| !n.is_empty()).map(str::to_owned)),
                "website": profile["website"], "picture": profile["picture"], "wallets": ws,
            }));
        }
        Ok(json!({ "planes": planes, "people": people }))
    }
    async fn uplanet_island(&self, who: &Principal, name: String, op: &'static str, body: Value) -> Result<Value, ApiError> {
        let (g, captain_hex, email) = self.neighbour_helm(who, &name).await?;
        let f = g.island().ok_or_else(|| ApiError::unavailable(format!("l'île Ğ1 de « {name} » ne tourne pas (chaîne Ğ1 ou clé du NODE absente)")))?;
        let out = f(op, captain_hex, body).await.map_err(super::coop::island_error)?;
        if op != "status" {
            self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:island", format!("île Ğ1 de « {name} » : {op} par {email}"), None);
        }
        Ok(out)
    }
    async fn uplanet_credit(&self, who: &Principal, name: String, op: &'static str, body: Value) -> Result<Value, ApiError> {
        let (g, captain_hex, email) = self.neighbour_helm(who, &name).await?;
        let f = g.credit().ok_or_else(|| ApiError::unavailable(format!("versement de Ẑ non disponible dans « {name} » (chaîne Ğ1 absente)")))?;
        // La caisse du plan reconnaît son Capitaine par sa clé **de ce plan** : jamais celle d'ORIGIN.
        let me = Principal { hex: captain_hex, email: Some(email.clone()), captain: true };
        let out = f(None, op, super::who_body(&me, body)).await.map_err(super::billet_api_error)?;
        if op == "send" {
            self.services.activity.publish_to(astro_core::Audience::Captain, "quota", "ui:credit", format!("Ẑ versés dans « {name} » par {email}"), None);
        }
        Ok(out)
    }
    async fn candidate(&self, _who: &Principal) -> Result<Value, ApiError> {
        let c = crate::beacon::candidate(&self.services.db).await;
        Ok(json!({ "on": c.is_some(), "note": c.as_ref().map(|x| x.0.clone()), "since": c.map(|x| x.1) }))
    }
    async fn candidate_set(&self, who: &Principal, on: bool, note: String) -> Result<Value, ApiError> {
        let w = self.services.db.writer();
        if on {
            let note: String = note.trim().chars().take(crate::beacon::CANDIDATE_NOTE_MAX).collect();
            w.execute("INSERT OR REPLACE INTO kv(scope, key, value, updated_at) VALUES (?1, 'candidate', ?2, ?3)", vec![crate::beacon::CANDIDATE_SCOPE.to_owned().into(), json!({ "note": note }).to_string().into(), i64::try_from(unix_now()).unwrap_or(0).into()]).await.map_err(db_err)?;
        } else {
            w.execute("DELETE FROM kv WHERE scope = ?1 AND key = 'candidate'", vec![crate::beacon::CANDIDATE_SCOPE.to_owned().into()]).await.map_err(db_err)?;
        }
        if let Some(n) = &self.beacon_nudge {
            n.notify_one(); // la balise repart tout de suite
        }
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:planes", if on { "station candidate pour rejoindre une UPlanet Ẑen : annoncée dans sa balise".to_owned() } else { "candidature retirée".to_owned() }, None);
        self.candidate(who).await
    }
    async fn plane_add(&self, _who: &Principal, name: String, swarm_key: Option<String>) -> Result<Value, ApiError> {
        use crate::plane;
        let home = self.planes_home()?;
        let path = plane::default_path(home);
        let (mut file, _) = plane::load(&path, home).map_err(|e| ApiError::internal(e.to_string()))?;
        // Un jeton de parrainage collé à la place d'une swarm.key : la clé arrive chiffrée, avec l'amorçage P2P et le relai de la
        // marraine (la clé d'une UPlanet ne circule jamais en clair).
        let (swarm_key, bootstrap, relays, from) = match swarm_key {
            Some(t) if t.trim_start().starts_with(crate::sponsor::TOKEN_PREFIX) => {
                let o = crate::sponsor::redeem_zen(&t).await.map_err(ApiError::bad_request)?;
                (o.swarm_key, o.bootstrap, o.relay.into_iter().collect(), Some(o.from))
            }
            other => (other, Vec::new(), Vec::new(), None),
        };
        let added = plane::add(&mut file, &plane::NewPlane { name: name.clone(), swarm_key, bootstrap, relays, ..plane::NewPlane::default() }, home).map_err(|e| ApiError::bad_request(e.to_string()))?;
        plane::save(&path, &file).map_err(|e| ApiError::internal(format!("planes.json non écrit : {e}")))?;
        let node_game = file.game_dir.as_deref().map_or_else(|| home.join(".zen/game"), |g| g.strip_prefix("~/").map_or_else(|| std::path::PathBuf::from(g), |r| home.join(r)));
        if let Ok(planes) = plane::plan(&file, home) {
            if let Some(p) = planes.iter().find(|p| p.name == name.trim()) {
                plane::prepare(p, &node_game).map_err(|e| ApiError::internal(format!("dossier du plan : {e}")))?;
            }
        }
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:planes", format!("plan « {} » ajouté (redémarrage de `astroportd planes` nécessaire)", name.trim()), None);
        // Comme `plane-setup add` : une unité qui lance encore `serve` passe à `planes`, sinon le nouveau plan ne démarrerait jamais.
        // Un échec ici n'annule pas l'ajout : il est dit, et le bouton de l'écran permet de réessayer.
        let service = match crate::systemd_unit::apply(home, &self.unit_exe(), &path, &mut file, unix_now()) {
            Ok(r) => r.to_json(),
            Err(e) => json!({ "state": "error", "error": e }),
        };
        Ok(json!({ "name": name.trim(), "http": added.http_listen, "p2p": added.p2p_listen, "swarm_key_path": added.swarm_key_path.display().to_string(), "created_key": added.created_key, "service": service, "from": from }))
    }
    async fn plane_service(&self, _who: &Principal) -> Result<Value, ApiError> {
        let home = self.planes_home()?;
        let path = crate::plane::default_path(home);
        let (mut file, existed) = crate::plane::load(&path, home).map_err(|e| ApiError::internal(e.to_string()))?;
        if !existed {
            return Err(ApiError::bad_request("aucune constellation supplémentaire n'est configurée : rien à basculer"));
        }
        let rep = crate::systemd_unit::apply(home, &self.unit_exe(), &path, &mut file, unix_now()).map_err(ApiError::internal)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:planes", format!("démarrage automatique : {}", rep.state), None);
        Ok(rep.to_json())
    }
    async fn plane_origin(&self, _who: &Principal, action: String, heir: Option<String>) -> Result<Value, ApiError> {
        use crate::plane;
        let home = self.planes_home()?;
        let path = plane::default_path(home);
        let kept_path = plane::paused_origin_path(&path);
        let (mut file, _) = plane::load(&path, home).map_err(|e| ApiError::internal(e.to_string()))?;
        if action == "stop" {
            // Choix de la coopérative : on ne coupe jamais l'accès d'un membre par surprise. Tant qu'ORIGIN héberge des MULTIPASS,
            // la station garde les deux constellations (elle accueille les nouveaux).
            let members = origin_members(&file, home);
            if members > 0 {
                return Err(ApiError::bad_request(format!("ORIGIN héberge encore {members} MULTIPASS : la station garde les deux constellations tant qu'ils y sont")));
            }
            // Seule une UPlanet qui héberge les fichiers des membres (Â) reprend l'adresse d'ORIGIN ; une caisse, jamais.
            let planes = plane::plan(&file, home).map_err(|e| ApiError::internal(e.to_string()))?;
            let hosts: Vec<&str> = planes.iter().filter(|p| !p.origin && plane::uplanet_name(p).is_some_and(|u| crate::coop_config::hosts_files(&u))).map(|p| p.name.as_str()).collect();
            let heir = match heir.as_deref() {
                Some(h) if hosts.contains(&h) => Some(h.to_owned()),
                Some(h) => return Err(ApiError::bad_request(format!("« {h} » est une caisse : elle n'héberge pas les fichiers des membres et ne peut pas remplacer ORIGIN (seule l'UPlanet Â le peut)"))),
                None if hosts.len() == 1 => hosts.first().map(|h| (*h).to_owned()),
                None if hosts.is_empty() => return Err(ApiError::bad_request("seule l'UPlanet Â peut remplacer ORIGIN : aucune UPlanet de cette station n'héberge les fichiers des membres".to_owned())),
                None => return Err(ApiError::bad_request(format!("plusieurs UPlanet peuvent reprendre l'adresse d'ORIGIN ({}) : choisissez-en une", hosts.join(", ")))),
            };
            let kept = plane::stop_origin(&mut file, home, heir.as_deref()).map_err(|e| ApiError::bad_request(e.to_string()))?;
            let text = serde_json::to_string_pretty(&kept).map_err(|e| ApiError::internal(e.to_string()))?;
            std::fs::write(&kept_path, text + "\n").map_err(|e| ApiError::internal(format!("{} non écrit : {e}", kept_path.display())))?;
        } else {
            let kept = std::fs::read_to_string(&kept_path).ok().and_then(|t| serde_json::from_str::<plane::PausedOrigin>(&t).ok());
            plane::restore_origin(&mut file, home, kept).map_err(|e| ApiError::bad_request(e.to_string()))?;
        }
        plane::save(&path, &file).map_err(|e| ApiError::internal(format!("planes.json non écrit : {e}")))?;
        if action == "restore" {
            let _ = std::fs::remove_file(&kept_path);
        }
        // `serve` relancerait ORIGIN : l'unité doit lancer `planes`, qui ne sert que ce que dit planes.json.
        let service = match crate::systemd_unit::apply(home, &self.unit_exe(), &path, &mut file, unix_now()) {
            Ok(r) => r.to_json(),
            Err(e) => json!({ "state": "error", "error": e }),
        };
        let said = if action == "stop" { "station basculée en ẐEN : au prochain démarrage, ORIGIN n'est plus servi (données gardées) et ẐEN reprend son adresse et son port P2P ; si cette station figure dans P2P_RELAYS avec son ancien port, corrigez la ligne (Configuration coopérative)" } else { "ORIGIN remis en service au prochain démarrage, à son adresse" };
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:planes", said.to_owned(), None);
        Ok(json!({ "state": if action == "stop" { "stopped" } else { "restored" }, "service": service }))
    }
    async fn plane_domain(&self, _who: &Principal, name: String, domain: Option<String>) -> Result<Value, ApiError> {
        use crate::plane;
        let home = self.planes_home()?;
        let path = plane::default_path(home);
        let (file, _) = plane::load(&path, home).map_err(|e| ApiError::internal(e.to_string()))?;
        let wanted = domain.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(crate::station_domain::normalize_domain).transpose().map_err(ApiError::bad_request)?;
        // Le DNS d'abord, comme dans le cockpit : sans lui, aucun certificat ne s'obtient.
        let mut ips: Vec<String> = Vec::new();
        if let Some(d) = &wanted {
            if let Ok(Ok(addrs)) = tokio::time::timeout(Duration::from_secs(8), tokio::net::lookup_host((d.as_str(), 443))).await {
                ips = addrs.map(|a| a.ip().to_string()).collect();
                ips.sort();
                ips.dedup();
            }
            if ips.is_empty() {
                return Err(ApiError::bad_request(format!("{d} ne pointe encore nulle part : chez votre fournisseur de domaine, créez un enregistrement A vers l'adresse publique de votre box, puis réessayez (la propagation prend parfois une heure)")));
            }
        }
        let saved = plane::set_domain(&file, home, name.trim(), wanted.as_deref()).map_err(|e| ApiError::bad_request(e.to_string()))?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:planes", format!("plan « {} » : domaine public {}", name.trim(), saved.as_deref().unwrap_or("retiré")), None);
        Ok(json!({ "name": name.trim(), "domain": saved, "ips": ips, "restart": crate::station_domain::restart_available(), "restart_command": "systemctl --user restart astroportd" }))
    }
    async fn planes_https(&self, _who: &Principal, on: Option<String>) -> Result<Value, ApiError> {
        use crate::plane;
        let home = self.planes_home()?;
        let path = plane::default_path(home);
        let (mut file, _) = plane::load(&path, home).map_err(|e| ApiError::internal(e.to_string()))?;
        let email = on.as_deref().map(str::trim).filter(|e| !e.is_empty());
        if email.is_some_and(|e| !(e.contains('@') && e.contains('.') && !e.contains(char::is_whitespace))) {
            return Err(ApiError::bad_request("adresse e-mail attendue (contact Let's Encrypt), ou rien"));
        }
        if on.is_some() {
            let planes = plane::plan(&file, home).map_err(|e| ApiError::bad_request(e.to_string()))?;
            if plane::front_domains(&planes).map_err(|e| ApiError::bad_request(e.to_string()))?.is_empty() {
                return Err(ApiError::bad_request("donnez d'abord un domaine public à au moins une constellation : c'est pour lui que la station demande le certificat"));
            }
        }
        file.https = on.as_ref().map(|_| plane::HttpsFront { email: email.map(str::to_owned), staging: file.https.as_ref().is_some_and(|h| h.staging) });
        plane::save(&path, &file).map_err(|e| ApiError::internal(format!("planes.json non écrit : {e}")))?;
        let (p80, p443) = (crate::station_domain::port_state(80), crate::station_domain::port_state(443));
        let mut warnings = Vec::new();
        if on.is_some() && !plane::front_tls() {
            if p80 == "busy" || p443 == "busy" {
                warnings.push("les ports 80/443 de cette machine sont tenus par un autre programme (Nginx Proxy Manager ?) : arrêtez-le avant de redémarrer, la station les prend elle-même".to_owned());
            }
            if p80 == "privileged" || p443 == "privileged" {
                let exe = std::env::current_exe().map(|e| e.display().to_string()).unwrap_or_else(|_| "astroportd".into());
                warnings.push(format!("la station n'a pas le droit d'ouvrir les ports 80 et 443 : sur cette machine, lancez une fois « sudo setcap 'cap_net_bind_service=+ep' {exe} » avant de redémarrer"));
            }
        }
        Ok(json!({ "https": file.https, "warnings": warnings, "restart": crate::station_domain::restart_available(), "restart_command": "systemctl --user restart astroportd" }))
    }
    async fn plane_remove(&self, _who: &Principal, name: String) -> Result<Value, ApiError> {
        use crate::plane;
        let home = self.planes_home()?;
        let path = plane::default_path(home);
        let (mut file, existed) = plane::load(&path, home).map_err(|e| ApiError::internal(e.to_string()))?;
        if !existed {
            return Err(ApiError::bad_request("aucun planes.json : rien à retirer"));
        }
        plane::remove(&mut file, name.trim()).map_err(|e| ApiError::bad_request(e.to_string()))?;
        plane::save(&path, &file).map_err(|e| ApiError::internal(format!("planes.json non écrit : {e}")))?;
        Ok(json!({ "removed": name.trim() }))
    }
    async fn admin_get(&self, _who: &Principal, section: &str) -> Result<Value, ApiError> {
        let f = self.admin.as_ref().ok_or_else(|| ApiError::not_found("section d'administration inconnue"))?;
        f(section.to_owned(), None).await.map_err(admin_error)
    }
    async fn admin_set(&self, _who: &Principal, section: &str, body: Value) -> Result<Value, ApiError> {
        let f = self.admin.as_ref().ok_or_else(|| ApiError::not_found("section d'administration inconnue"))?;
        let view = f(section.to_owned(), Some(body)).await.map_err(admin_error)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "system", "ui:admin", format!("réglage « {section} » modifié par le Capitaine"), None);
        Ok(view)
    }
    async fn domain_info(&self, _who: &Principal) -> Result<Value, ApiError> {
        use crate::station_domain as sd;
        let conf = self.conf_path.as_ref().ok_or_else(|| ApiError::unavailable("station.conf inconnu : réglage du domaine indisponible"))?;
        let saved = crate::init::read_conf(conf).into_iter().find(|(k, _)| k == "domain").map(|(_, v)| v).filter(|v| !v.is_empty());
        let saved_proxy = sd::proxy_from_conf(conf);
        let running = self.services.info.domain.clone();
        let mode = self.web_mode();
        // Les gestes réseau de la configuration enregistrée (celle qui vaudra après redémarrage), sinon de l'actuelle.
        // Front HTTPS des plans (`planes` → `https`) : la station tient elle-même 80/443, aucun reverse proxy à régler.
        let proxy = !crate::plane::front_tls() && if saved.is_some() { saved_proxy } else { mode == "proxy" };
        let domain = saved.clone().or_else(|| running.clone());
        Ok(json!({
            "domain": running, "saved": saved, "mode": mode, "proxy": proxy,
            "pending": saved.is_some() && (saved != running || (mode != "local" && proxy != (mode == "proxy"))),
            "steps": sd::network_steps(proxy, domain.as_deref(), self.p2p_port(), self.visio_port(proxy, domain.is_some())),
            "restart": sd::restart_available(), "restart_command": "systemctl --user restart astroportd",
        }))
    }
    async fn domain_set(&self, _who: &Principal, domain: String, proxy: Option<bool>) -> Result<Value, ApiError> {
        use crate::station_domain as sd;
        let conf = self.conf_path.clone().ok_or_else(|| ApiError::unavailable("station.conf inconnu : réglage du domaine indisponible"))?;
        let domain = sd::normalize_domain(&domain).map_err(ApiError::bad_request)?;
        // Le DNS d'abord : sans lui, ni la station ni un proxy n'obtiennent de certificat.
        let lookup = tokio::time::timeout(Duration::from_secs(8), tokio::net::lookup_host((domain.as_str(), 443))).await;
        let ips: Vec<String> = match lookup {
            Ok(Ok(addrs)) => {
                let mut v: Vec<String> = addrs.map(|a| a.ip().to_string()).collect();
                v.sort();
                v.dedup();
                v
            }
            _ => Vec::new(),
        };
        if ips.is_empty() {
            return Err(ApiError::bad_request(format!("{domain} ne pointe encore nulle part : chez votre fournisseur de domaine, créez un enregistrement A vers l'adresse publique de votre box, puis réessayez (la propagation prend parfois une heure)")));
        }
        let mut warnings = Vec::new();
        let mode = self.web_mode();
        let front = crate::plane::front_tls();
        if front {
            warnings.push("servi en HTTPS par la station elle-même (front des constellations) : le certificat s'obtient au redémarrage".to_owned());
        }
        let proxy = match proxy {
            _ if front => false,
            Some(p) => p,
            None if mode == "https" => false,
            None if mode == "proxy" => true,
            None => {
                // Station en HTTP local : qui tient les ports 80/443 ici, et qui répond au nom de domaine ?
                let (p80, p443) = (sd::port_state(80), sd::port_state(443));
                if p80 == "busy" || p443 == "busy" {
                    warnings.push("les ports 80/443 de cette machine sont tenus par un autre programme : un reverse proxy (Nginx Proxy Manager…), qui servira ce domaine".to_owned());
                    true
                } else if p80 == "free" {
                    let d = domain.clone();
                    match tokio::task::spawn_blocking(move || sd::who_answers(&d)).await.unwrap_or(sd::Answer::Unknown) {
                        sd::Answer::Other(server) => {
                            warnings.push(format!("http://{domain}/ arrive sur un autre serveur web ({server}), pas sur cette machine : un reverse proxy d'une autre machine sert ce domaine"));
                            true
                        }
                        _ => sd::proxy_from_conf(&conf),
                    }
                } else {
                    sd::proxy_from_conf(&conf)
                }
            }
        };
        if !proxy && mode != "https" && !front {
            // La station prendra elle-même les ports 80 et 443 au redémarrage.
            let (p80, p443) = (sd::port_state(80), sd::port_state(443));
            if p80 == "busy" || p443 == "busy" {
                return Err(ApiError::conflict("les ports 80/443 de cette machine sont déjà pris (Nginx Proxy Manager ?) : cochez « Un reverse proxy sert ce domaine »"));
            }
            if p80 == "privileged" || p443 == "privileged" {
                let exe = std::env::current_exe().map(|e| e.display().to_string()).unwrap_or_else(|_| "astroportd".into());
                warnings.push(format!("la station n'a pas le droit d'ouvrir les ports 80 et 443 : sur cette machine, lancez une fois « sudo setcap 'cap_net_bind_service=+ep' {exe} » avant de redémarrer"));
            }
        }
        sd::set_conf_value(&conf, "domain", &domain).map_err(|e| ApiError::internal(format!("{} : {e}", conf.display())))?;
        sd::set_conf_value(&conf, sd::WEB_KEY, if proxy { "proxy" } else { "" }).map_err(|e| ApiError::internal(format!("{} : {e}", conf.display())))?;
        Ok(json!({
            "domain": domain, "ips": ips, "proxy": proxy, "warnings": warnings,
            "steps": sd::network_steps(proxy, Some(&domain), self.p2p_port(), self.visio_port(proxy, true)),
            "restart": sd::restart_available(), "restart_command": "systemctl --user restart astroportd", "url": format!("https://{domain}/"),
        }))
    }
    async fn diagnostic(&self, _who: &Principal, storage: bool) -> Result<Value, ApiError> {
        let data = self.conf_path.as_deref().and_then(std::path::Path::parent).ok_or_else(|| ApiError::unavailable("dossier de la station inconnu"))?;
        let db = data.join("uplanet.db");
        let blobs = if storage { self.blobs_dir.clone() } else { None };
        // Lecture seule, hors du fil de la requête : le parcours du dossier de blobs peut être long sur une grosse station.
        tokio::task::spawn_blocking(move || {
            let checks = crate::doctor::collect(crate::doctor::DoctorArgs::for_station(db.clone())).map_err(|e| ApiError::internal(format!("diagnostic : {e}")))?;
            let fails = checks.iter().filter(|c| c.level == crate::doctor::Level::Fail).count();
            let list: Vec<Value> = checks.iter().map(|c| json!({ "check": c.name, "level": c.level.name(), "detail": c.detail })).collect();
            let storage = blobs.map(|dir| match astro_dav::pool::status(&dir, &[db]) {
                Ok(st) => json!({ "blobs": st.blobs, "bytes": st.bytes, "shared_blobs": st.shared_blobs, "shared_bytes": st.shared_bytes, "orphans": st.orphans.len(), "orphan_bytes": st.orphans.iter().map(|o| o.1).sum::<u64>() }),
                Err(e) => json!({ "error": e }),
            });
            Ok(json!({ "ok": fails == 0, "checks": list, "storage": storage }))
        })
        .await
        .map_err(|e| ApiError::internal(format!("diagnostic : {e}")))?
    }
    async fn restart(&self, _who: &Principal) -> Result<Value, ApiError> {
        if !crate::station_domain::restart_available() {
            return Err(ApiError::unavailable("la station ne tourne pas sous systemd : relancez-la vous-même (systemctl --user restart astroportd, ou la commande de démarrage)"));
        }
        // Une unité réécrite (par `init --systemd` ou `plane-setup add`) n'est prise en compte qu'après `daemon-reload` : sans lui,
        // systemd relancerait l'ancienne commande.
        let reload = tokio::time::timeout(Duration::from_secs(5), tokio::process::Command::new("systemctl").args(["--user", "daemon-reload"]).status()).await;
        if !matches!(reload, Ok(Ok(st)) if st.success()) {
            self.services.activity.publish_to(astro_core::Audience::Captain, "warn", "station", "systemctl --user daemon-reload a échoué : si l'unité vient d'être modifiée, lancez-le vous-même avant de redémarrer".to_owned(), None);
        }
        self.services.activity.publish_to(astro_core::Audience::Captain, "info", "station", "redémarrage demandé par le Capitaine".to_owned(), None);
        crate::station_domain::request_restart(Duration::from_millis(500));
        Ok(json!({ "restarting": true }))
    }
    async fn update_info(&self, _who: &Principal, fresh: bool) -> Result<Value, ApiError> {
        let data = self.conf_path.as_deref().and_then(std::path::Path::parent).ok_or_else(|| ApiError::unavailable("dossier de la station inconnu"))?;
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).ok_or_else(|| ApiError::unavailable("HOME inconnu"))?;
        Ok(crate::self_update::view(data, &home, fresh).await)
    }
    async fn update_start(&self, _who: &Principal) -> Result<Value, ApiError> {
        let data = self.conf_path.as_deref().and_then(std::path::Path::parent).ok_or_else(|| ApiError::unavailable("dossier de la station inconnu"))?;
        let r = crate::self_update::start(data).await.map_err(ApiError::conflict)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "info", "station", format!("mise à jour vers {} lancée par le Capitaine (install.sh, puis redémarrage)", r["version"].as_str().unwrap_or("?")), None);
        Ok(r)
    }
    async fn paf(&self, _who: &Principal) -> Result<Value, ApiError> {
        let conf = self.conf_path.as_deref().ok_or_else(|| ApiError::unavailable("dossier de la station inconnu"))?;
        let home = conf.parent().ok_or_else(|| ApiError::unavailable("dossier de la station inconnu"))?;
        let now = u64::try_from(crate::private_backup::now()).unwrap_or(0);
        let (measured, solar) = match crate::energy::read(home, now) {
            crate::energy::Energy::Fresh(r) | crate::energy::Energy::Stale { reading: r, .. } => {
                let solar = r.consumption.as_ref().zip(r.production.as_ref()).map(|(c, p)| crate::paf::Solar { production_wh: p.month_wh, consumption_wh: c.month_kwh * 1000.0 });
                (r.consumption.map(|c| c.avg_w_recent), solar)
            }
            _ => (None, None),
        };
        let coop = crate::coop_config::setting(&self.services.db, &self.services.uplanet_name, "PAF").await;
        Ok(crate::paf::view(conf, self.services.weekly_costs_cents, &self.services.hardware, measured, solar, coop.as_deref()))
    }
    async fn paf_set(&self, _who: &Principal, cents: u64) -> Result<Value, ApiError> {
        let conf = self.conf_path.as_deref().ok_or_else(|| ApiError::unavailable("dossier de la station inconnu"))?;
        crate::paf::save(conf, cents).map_err(ApiError::bad_request)?;
        self.services.activity.publish_to(astro_core::Audience::Captain, "info", "station", format!("PAF de la machine : {} Ẑ par semaine (prise en compte au redémarrage)", crate::paf::text_of(cents)), None);
        self.paf(_who).await
    }
    async fn energy(&self, _who: &Principal) -> Result<Value, ApiError> {
        let home = self.conf_path.as_deref().and_then(std::path::Path::parent).ok_or_else(|| ApiError::unavailable("dossier de la station inconnu"))?;
        Ok(crate::energy::view(&crate::energy::read(home, u64::try_from(crate::private_backup::now()).unwrap_or(0))))
    }
    async fn health(&self) -> Vec<Subsystem> {
        let svc = &self.services;
        let mut out = Vec::new();
        out.push(match svc.db.readers().read(|c| Ok((c.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?, c.query_row("SELECT COUNT(*), COALESCE(MAX(created_at), 0) FROM nostr_events", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?))).await {
            Ok((mode, _)) if mode != "wal" => Subsystem::new("db", Status::Degraded, format!("journal {mode} (WAL attendu)")),
            Ok(_) => Subsystem::new("db", Status::Ok, "SQLite WAL"),
            Err(e) => Subsystem::new("db", Status::Down, e.to_string()),
        });
        out.push(Subsystem::new("relay", Status::Ok, "relais Nostr à l'écoute"));
        out.push(match &svc.p2p {
            None => Subsystem::new("p2p", Status::Disabled, "maillage non activé"),
            Some(h) => {
                let n = h.connected_peers().len();
                if n == 0 { Subsystem::new("p2p", Status::Degraded, "aucun pair connecté") } else { Subsystem::new("p2p", Status::Ok, format!("{n} pair(s)")) }
            }
        });
        out.push(match (&svc.chain, svc.last_chain_call()) {
            (None, _) => Subsystem::new("duniter", Status::Disabled, "non reliée à la Ğ1"),
            (Some(_), None) => Subsystem::new("duniter", Status::Ok, "configuré, pas encore sollicité"),
            (Some(_), Some((age, true))) => Subsystem::new("duniter", Status::Ok, format!("dernière lecture réussie il y a {} s", age.as_secs())),
            (Some(_), Some((age, false))) => Subsystem::new("duniter", Status::Degraded, format!("dernière lecture en échec il y a {} s", age.as_secs())),
        });
        out.push(match self.ollama_probe().await {
            None => Subsystem::new("bro", Status::Disabled, "mémoire désactivée : pas de moteur d'IA (Ollama)"),
            Some(Ok(())) => Subsystem::new("bro", Status::Ok, "Ollama répond"),
            Some(Err(e)) => Subsystem::new("bro", Status::Degraded, e),
        });
        out.push(if self.faces_enabled { Subsystem::new("facecloud", Status::Ok, "actif") } else { Subsystem::new("facecloud", Status::Disabled, "non activé") });
        out.push(match (svc.tls_status(), crate::station_domain::refused()) {
            (None, Some(why)) => Subsystem::new("https", Status::Down, why.to_owned()),
            (tls, _) => tls_subsystem(tls, now_secs()),
        });
        out
    }
}

/// MULTIPASS hébergés par le plan ORIGIN (sa base, ouverte en lecture seule) ; 0 sans ORIGIN ou sans base.
fn origin_members(file: &crate::plane::PlanesFile, home: &std::path::Path) -> i64 {
    let Some(db) = crate::plane::plan(file, home).ok().and_then(|ps| ps.into_iter().find(|p| p.origin)).map(|p| p.db).filter(|d| d.exists()) else { return 0 };
    rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .and_then(|c| c.query_row("SELECT COUNT(*) FROM identities WHERE role = 'multipass' AND hosted = 1", [], |r| r.get(0)))
        // Base illisible : on ne sait pas, donc on ne bascule pas (un membre pourrait y être).
        .unwrap_or(1)
}
