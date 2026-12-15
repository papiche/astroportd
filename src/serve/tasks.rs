//! Tâches de fond et services du démon, sortis de `run` pour que chacun se lise seul. Chaque fonction prend ce dont elle a
//! besoin dans [`Parts`] et pousse ses tâches dans `background`, arrêtées ensemble à la fermeture.

use super::*;

/// Ce que les tâches de fond partagent : la base, le bus d'activité, WebDAV, le relai et l'identité de la station.
pub(super) struct Parts<'a> {
    pub a: &'a ServeArgs,
    pub db: Arc<Db>,
    pub activity: ActivityBus,
    pub stop_watch: tokio::sync::watch::Receiver<bool>,
    pub dav: Arc<Dav>,
    pub local: Arc<AutoBlobStore>,
    pub relay: Arc<Relay>,
    pub p2p_handle: Option<astro_p2p::P2pHandle>,
    pub services_peer: Option<String>,
    pub uplanet_name: String,
    pub secrets_dir: PathBuf,
    pub nostr_dir: Option<PathBuf>,
    pub notify: Option<Notify>,
    pub node_hex: String,
    pub node_secret: Option<[u8; 32]>,
    /// Graine ed25519 du NODE (`secret.NODE.dunikey`) : celle qui signe ses virements Ğ1 (`node_secret` est sa clé Nostr).
    pub node_g1_seed: Option<[u8; 32]>,
    pub node_publisher: Option<Arc<EventPublisher>>,
    /// Réveil du crawl (clés demandées par un autre module).
    pub crawl_nudge: Arc<tokio::sync::Notify>,
    /// Réveil de la balise de station (30850) ; la nuit la réveille après la clôture hebdomadaire.
    pub beacon_nudge: Arc<tokio::sync::Notify>,
    /// Membres dont le site public demande les événements (blog lu ici, hébergé ailleurs) : consommé par le crawl.
    pub site_wants: std::sync::Mutex<Option<SiteWants>>,
    /// Couche économique d'une UPlanet Ẑen : ses stations sœurs (`p2p://<PeerID>`), trouvées par les balises d'ORIGIN
    /// ([`astroportd::uplanet_mesh`]) ; `None` : les cartes du dossier swarm.
    pub sisters: Option<Arc<std::sync::Mutex<Vec<String>>>>,
    /// Clés NODE des stations sœurs de l'UPlanet (balises) : le crawl rapatrie leurs intentions de virement (`g1_intents`).
    pub sister_nodes: astroportd::g1_intents::SisterNodes,
    /// Emplacement de l'île, lu par la ventilation (rempli quand l'île est construite).
    pub vent_island: astroportd::ventilation::IslandSlot,
    /// Dépenses de la coopérative : rempli quand le service est construit, lu par l'interface.
    pub expenses: astroportd::expenses::ExpensesSlot,
    /// Récupération à la demande des témoins de billets : rempli par le crawl, lu par les billets.
    pub witness_pull: astroportd::billet::PullSlot,
    /// Recherche d'une adresse email chez les stations sœurs : remplie par le crawl, lue par l'inscription.
    pub email_lookup: astroportd::register::EmailLookupSlot,
}

type Background = Vec<tokio::task::JoinHandle<()>>;
/// Demandes du site public : (clé du membre, relai de sa station d'accueil).
pub type SiteWants = tokio::sync::mpsc::UnboundedReceiver<(String, Option<String>)>;

/// Les accès temporaires expirent, les amis changent : `authorized_keys` suit la politique toutes les 5 minutes.
pub(super) fn ssh_sync(p: &Parts<'_>, tunnel_policy: &Arc<TunnelPolicy>, background: &mut Background) {
    let stop_watch = &p.stop_watch;
    {
        let (policy, mut stop) = (tunnel_policy.clone(), stop_watch.clone());
        background.push(tokio::spawn(async move {
            loop {
                let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
                if let Err(e) = policy.sync_ssh(at).await {
                    eprintln!("tunnels : authorized_keys non mis à jour : {e}");
                }
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(300)) => {}
                    changed = stop.changed() => {
                        if changed.is_err() || *stop.borrow() {
                            return;
                        }
                    }
                }
            }
        }));
    }
}

/// Adresses DNSLink de la coopérative : un premier passage 90 s après le démarrage (les comptes sont chargés, le réseau est
/// là), puis toutes les 15 minutes. Seul ce qui a changé touche l'API OVH ; sans identifiants, le passage ne fait rien.
pub(super) fn dnslink_sync(p: &Parts<'_>, dnslink: &Arc<astroportd::dnslink::Dnslink>, background: &mut Background) {
    let (service, mut stop) = (dnslink.clone(), p.stop_watch.clone());
    background.push(tokio::spawn(async move {
        let mut wait = Duration::from_secs(90);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        return;
                    }
                }
            }
            service.sync().await;
            wait = Duration::from_secs(900);
        }
    }));
}

/// Rattrapage du GPS et de la date de prise de vue des photos reçues avant que la station ne les lise : 25 fichiers par
/// compte et par passage, chacun lu une seule fois ; le rythme s'accélère tant qu'il en reste.
pub(super) fn exif_backfill(p: &Parts<'_>, background: &mut Background) {
    let (dav, db, activity, stop_watch) = (&p.dav, &p.db, &p.activity, &p.stop_watch);
    {
        let (dav, db, bus, mut stop) = (dav.clone(), db.clone(), activity.clone(), stop_watch.clone());
        background.push(tokio::spawn(async move {
            let mut wait = Duration::from_secs(30);
            loop {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    _ = stop.changed() => return,
                }
                let owners: Vec<String> = db.readers().read(|c| Ok(c.prepare("SELECT hex FROM identities WHERE hosted = 1 AND role IN ('multipass','captain','zencard')")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)).await.unwrap_or_default();
                let (mut scanned, mut found, mut remaining) = (0, 0, 0);
                for owner in owners {
                    match astro_dav::thumb::backfill_exif(&dav, &owner, 25).await {
                        Ok(s) => (scanned, found, remaining) = (scanned + s.scanned, found + s.found, remaining + s.remaining),
                        Err(e) => {
                            bus.publish_to(astro_core::Audience::Captain, "alert", "exif", format!("rattrapage EXIF impossible : {e}"), None);
                        }
                    }
                }
                if scanned > 0 {
                    bus.publish_to(astro_core::Audience::Captain, "system", "exif", format!("rattrapage EXIF : {scanned} photo(s) lue(s), {found} avec position ou date, {remaining} restante(s)"), None);
                }
                wait = if remaining > 0 { Duration::from_secs(20) } else { Duration::from_secs(900) };
            }
        }));
    }
}

/// Paquets de vie des membres (`life_pack` : visages nommés, chat, mémoire de BRO dans `/_/` de leur uCloud) : un premier tour
/// 5 s après le démarrage (un paquet revenu par restauration est relu avant que l'analyse des visages ne range les photos
/// revenues en « Inconnu » ; si elle passe avant, la fusion rend nom, fiche et clé), puis toutes les 10 minutes ; l'écriture
/// elle-même n'a lieu qu'au plus une fois toutes les 20 h par paquet.
pub(super) fn life_packs(p: &Parts<'_>, background: &mut Background) {
    let (dav, bus, mut stop) = (p.dav.clone(), p.activity.clone(), p.stop_watch.clone());
    background.push(tokio::spawn(async move {
        let mut wait = Duration::from_secs(5);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            wait = Duration::from_secs(600);
            match astroportd::life_pack::sync(&dav).await {
                Ok(r) => {
                    for problem in &r.problems {
                        bus.publish_to(astro_core::Audience::Captain, "alert", "life_pack", problem.clone(), None);
                    }
                    if r.read > 0 {
                        bus.publish_to(astro_core::Audience::Captain, "system", "life_pack", format!("visages, conversations et mémoire : {} paquet(s) relu(s) après restauration", r.read), None);
                    }
                }
                Err(e) => {
                    bus.publish_to(astro_core::Audience::Captain, "alert", "life_pack", format!("paquets de vie impossibles : {e}"), None);
                }
            }
        }
    }));
}

/// Synchronisation continue N¹/N² : les profils et événements des amis et de leurs amis, depuis les relais des stations de
/// la constellation (joints par le maillage P2P, adresse publique en repli), et mesure de leur réplication.
pub(super) fn crawl(p: &Parts<'_>, relay_client: &Arc<astroportd::p2p_relay::P2pRelayClient>, background: &mut Background) {
    let Parts { a, db, activity, stop_watch, services_peer, uplanet_name, p2p_handle, crawl_nudge, .. } = p;
    if !a.no_crawl {
        let client = astroportd::p2p_relay::SharedRelayClient(relay_client.clone());
        let swarm = a.swarm_dir.clone().or_else(default_swarm_dir);
        let own = services_peer.clone();
        let source: astro_sync::RelaySource = match p.sisters.clone() {
            Some(sisters) => Arc::new(move || sisters.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()),
            None => Arc::new(move || {
                let peers = swarm.as_deref().map(astro_sync::read_peers).unwrap_or_default();
                peers.iter().filter(|p| Some(&p.node_id) != own.as_ref()).map(astro_sync::Peer::target).collect()
            }),
        };
        // Pont maillage → Nostr : le Capitaine annoncé par la carte d'une station du maillage est synchronisé (profil, contacts,
        // DID) depuis cette station. Il n'est suivi par personne : seul le Capitaine humain décide de le suivre.
        let captains = astroportd::swarm_cards::captain_keys(a.swarm_dir.clone().or_else(default_swarm_dir), services_peer.clone());
        // Plus les NODE des stations sœurs : leurs intentions de virement (kind 30859) servent au rapprochement comptable.
        let sister_nodes = p.sister_nodes.clone();
        let captains_on_mesh: astro_sync::KeysSource = Arc::new(move || {
            let mut keys = captains();
            keys.extend(sister_nodes.read().unwrap_or_else(std::sync::PoisonError::into_inner).iter().cloned());
            keys
        });
        let (hook_db, hook_bus, hook_client) = (db.clone(), activity.clone(), client.clone());
        // Un pair qui disparaît n'est signalé qu'après des heures d'échecs continus, une fois, sous le nom de sa machine.
        let alerts = std::sync::Mutex::new(astroportd::crawl_alerts::CrawlAlerts::default());
        let cards_dir = a.swarm_dir.clone().or_else(default_swarm_dir);
        let hook: astro_sync::PassHook = Arc::new(move |r| {
            match &r.result {
                Ok(s) => {
                    if s.inserted > 0 {
                        hook_bus.publish("relay", "crawl", format!("synchronisation N² : {} nouvel(s) événement(s) répliqué(s) ({} membres, {} relais)", s.inserted, s.keys, r.relays), None);
                    }
                    let cards = if s.errors.is_empty() { Vec::new() } else { cards_dir.as_deref().map(astro_sync::read_peers).unwrap_or_default() };
                    let notices = alerts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).observe(r.at, &s.errors, &cards);
                    for notice in notices {
                        match notice {
                            astroportd::crawl_alerts::Notice::Alert(text) => {
                                hook_bus.publish_to(astro_core::Audience::Captain, "alert", "crawl", text, None);
                            }
                            astroportd::crawl_alerts::Notice::Back(text) => {
                                hook_bus.publish_to(astro_core::Audience::Captain, "system", "crawl", text, None);
                            }
                        }
                    }
                }
                Err(e) => {
                    hook_bus.publish_to(astro_core::Audience::Captain, "alert", "crawl", format!("synchronisation N² interrompue : {e}"), None);
                }
            }
            let routes = serde_json::Value::Array(hook_client.0.routes().iter().map(astroportd::p2p_relay::RouteState::to_json).collect());
            let db = hook_db.clone();
            tokio::spawn(async move {
                let _ = db
                    .writer()
                    .execute("INSERT INTO kv(scope, key, value, updated_at) VALUES ('crawl_status', 'routes', ?1, strftime('%s','now')) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at", vec![routes.to_string().into()])
                    .await;
            });
        });
        let config = astro_sync::CrawlConfig { relays: a.relays.clone(), ..astro_sync::CrawlConfig::default() };
        let coop_keys: Vec<String> = astroportd::coop_config::coop_keys(uplanet_name).map(|(_, hex)| vec![hex]).unwrap_or_default();
        let crawler = Arc::new(astro_sync::Crawler::new(db.clone(), client.clone(), config).with_relay_source(source).with_keys_source(captains_on_mesh).with_hook(hook).with_extra_keys(coop_keys).with_nudge(crawl_nudge.clone()));
        // Un scan de billet dont la station n'a pas le témoin : elle le demande aussitôt aux relais voisins (clé de la coopérative), de front, 8 s au plus.
        if let Ok((_, coop_hex)) = astroportd::coop_config::coop_keys(uplanet_name) {
            let c = crawler.clone();
            let _ = p.witness_pull.set(Arc::new(move || {
                let (c, hex) = (c.clone(), coop_hex.clone());
                Box::pin(async move {
                    let relays: Vec<String> = c.current_relays().into_iter().take(4).collect();
                    futures_util::future::join_all(relays.iter().map(|relay| tokio::time::timeout(Duration::from_secs(8), c.sync_key(relay, &hex)))).await;
                })
            }));
        }
        // Inscription : l'adresse est-elle déjà celle d'un compte d'une station sœur ? 3 s au plus, toutes interrogées à la fois.
        {
            let c = crawler.clone();
            let _ = p.email_lookup.set(Arc::new(move |email: String| {
                let c = c.clone();
                Box::pin(async move { c.pull_email_dids(&email, Duration::from_secs(3)).await })
            }));
        }
        // Réplication à la demande du site public : la station d'accueil du membre d'abord, puis les relais du crawl ; 20 s au plus.
        if let Some(mut rx) = p.site_wants.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let (crawler, mut stop) = (crawler.clone(), p.stop_watch.clone());
            background.push(tokio::spawn(async move {
                loop {
                    // L'arrêt de la station l'emporte : la file ne retient jamais le processus.
                    let (hex, home) = tokio::select! {
                        _ = stop.changed() => break,
                        got = rx.recv() => match got { Some(x) => x, None => break },
                    };
                    let relays: Vec<String> = home.into_iter().chain(crawler.current_relays()).take(4).collect();
                    for relay in relays {
                        let got = tokio::select! {
                            _ = stop.changed() => return,
                            got = tokio::time::timeout(Duration::from_secs(20), crawler.sync_key(&relay, &hex)) => got,
                        };
                        if matches!(got, Ok(Ok(ref stats)) if stats.fetched > 0) {
                            break;
                        }
                    }
                }
            }));
        }
        // Mesure de la réplication des données des membres hébergés : où et par qui (événements ; fichiers si kubo est joint).
        {
            let swarm = a.swarm_dir.clone().or_else(default_swarm_dir);
            let peers_fn: astro_sync::replication::PeersFn = Arc::new(move || swarm.as_deref().map(astro_sync::read_peers).unwrap_or_default());
            // Qui détient un fichier : le maillage interne d'abord (sonde `HAS` du protocole de blobs, sans kubo), kubo pour les
            // CID qu'il ne sait pas échanger (`bafybei…` : fichiers en plusieurs blocs) quand `--kubo` est donné.
            let kubo = a.kubo.as_deref().map(|url| Arc::new(astro_dav::kubo::KuboBlobStore::new(url)));
            let mesh = p2p_handle.clone();
            let providers: Option<astro_sync::replication::ProviderFn> = (mesh.is_some() || kubo.is_some()).then(|| {
                let swarm = a.swarm_dir.clone().or_else(default_swarm_dir);
                let f: astro_sync::replication::ProviderFn = Arc::new(move |cid: String| {
                    let (kubo, mesh, swarm) = (kubo.clone(), mesh.clone(), swarm.clone());
                    Box::pin(async move {
                        if let (Some(handle), true) = (&mesh, cid.starts_with("bafkrei")) {
                            let peers = swarm.as_deref().map(astro_sync::read_peers).unwrap_or_default();
                            let probes = peers.into_iter().filter_map(|p| p.node_id.parse::<astro_p2p::PeerId>().ok().map(|id| (p.node_id, id))).map(|(name, id)| {
                                let (handle, cid) = (handle.clone(), cid.clone());
                                async move { (name, astro_p2p::blob::has_blob(&handle, id, &cid, Duration::from_secs(4)).await) }
                            });
                            let mut found = Vec::new();
                            for (name, r) in futures_util::future::join_all(probes).await {
                                if matches!(r, Ok(Some(_))) {
                                    found.push(name);
                                }
                            }
                            return Ok(found);
                        }
                        match &kubo {
                            Some(k) => k.providers(&cid, 20, Duration::from_secs(8)).await.map_err(|e| e.to_string()),
                            None => Err("CID en plusieurs blocs : non échangeable par le maillage, et kubo n'est pas joint (--kubo)".to_owned()),
                        }
                    })
                });
                f
            });
            let measured = providers.is_some();
            let config = astro_sync::ReplicationConfig { own_node_id: services_peer.clone(), ..astro_sync::ReplicationConfig::default() };
            let mut replicator = astro_sync::Replicator::new(db.clone(), client.clone(), peers_fn, providers, config);
            // Les fichiers échangeables par le maillage : une sonde groupée (`HASN`) par station pour tout l'échantillon, au lieu
            // d'un `HAS` par fichier et par station.
            if let Some(handle) = p2p_handle.clone() {
                let swarm = a.swarm_dir.clone().or_else(default_swarm_dir);
                replicator = replicator.with_holders(Arc::new(move |cids: Vec<String>| {
                    let (handle, swarm) = (handle.clone(), swarm.clone());
                    Box::pin(async move {
                        let raw: Vec<String> = cids.into_iter().filter(|c| c.starts_with("bafkrei")).collect();
                        let mut found: std::collections::HashMap<String, Vec<String>> = raw.iter().map(|c| (c.clone(), Vec::new())).collect();
                        let peers = swarm.as_deref().map(astro_sync::read_peers).unwrap_or_default();
                        let probes = peers.into_iter().filter_map(|p| p.node_id.parse::<astro_p2p::PeerId>().ok().map(|id| (p.node_id, id))).map(|(name, id)| {
                            let (handle, raw) = (handle.clone(), raw.clone());
                            async move { (name, astro_p2p::blob::has_many(&handle, id, &raw, Duration::from_secs(8)).await) }
                        });
                        for (name, answer) in futures_util::future::join_all(probes).await {
                            if let Ok(bits) = answer {
                                for (cid, held) in raw.iter().zip(bits) {
                                    if held {
                                        found.entry(cid.clone()).or_default().push(name.clone());
                                    }
                                }
                            }
                        }
                        found
                    })
                }));
            }
            let replicator = Arc::new(replicator);
            let alert_bus = activity.clone();
            let on_pass: Arc<dyn Fn(Result<usize, String>) + Send + Sync> = Arc::new(move |r| {
                if let Err(e) = r {
                    alert_bus.publish_to(astro_core::Audience::Captain, "alert", "replication", format!("mesure de la réplication impossible : {e}"), None);
                }
            });
            println!("réplication : mesure par membre toutes les {} s ({})", (a.crawl_every * 2).max(60), if measured { "événements et fichiers" } else { "événements seulement : --kubo absent" });
            background.push(tokio::spawn(replicator.run_forever(Duration::from_secs(120), Duration::from_secs((a.crawl_every * 2).max(60)), on_pass, stop_watch.clone())));
        }
        println!("synchronisation N¹/N² : un passage toutes les {} s (premier dans 60 s)", a.crawl_every);
        background.push(tokio::spawn(crawler.run_forever_after(Duration::from_secs(60), Duration::from_secs(a.crawl_every.max(30)), stop_watch.clone())));
    }
}

/// Virements Ğ1 reçus (le titulaire est prévenu dès le bloc), réactions `+N` et renouvellement horaire des nœuds découverts.
pub(super) fn funds(p: &Parts<'_>, funds_chain: Option<Arc<RpcPool<SubxtConnector>>>, squid_urls: &[String], background: &mut Background) {
    let Parts { a, db, activity, stop_watch, uplanet_name, secrets_dir, nostr_dir, notify, relay, .. } = p;
    let squid_urls = squid_urls.to_vec();
    if let Some(chain) = funds_chain {
        match astroportd::funds::master_wallet(uplanet_name) {
            Ok(master) => {
                let indexer = (!squid_urls.is_empty()).then(|| Arc::new(astroportd::funds::SquidPrimal::new(squid_urls.clone())));
                // Les listes issues de la découverte se renouvellent toutes les heures : nœuds RPC (le pool garde sa connexion qui
                // marche et suit la nouvelle liste à la prochaine bascule) et indexeurs squid. Une liste imposée par option ne bouge pas.
                let (auto_rpc, auto_squid) = (a.duniter_rpc.is_empty(), a.squid_url.is_none());
                if !a.no_duniter && (auto_rpc || (auto_squid && indexer.is_some())) {
                    let (pool, handle, db, mut stop) = (chain.clone(), indexer.as_ref().map(|ix| ix.urls_handle()), db.clone(), stop_watch.clone());
                    background.push(tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                () = tokio::time::sleep(Duration::from_secs(astroportd::duniter_nodes::CACHE_TTL_SECS.unsigned_abs() + 60)) => {}
                                _ = stop.changed() => return,
                            }
                            let fresh = astroportd::duniter_nodes::nodes(&db, Arc::new(astroportd::duniter_nodes::RealHttp::default())).await;
                            if fresh.degraded {
                                continue; // aucune réponse : on garde les listes qui marchent
                            }
                            if auto_rpc {
                                pool.set_urls(fresh.rpc_urls());
                            }
                            if let (true, Some(h)) = (auto_squid, &handle) {
                                *h.write().unwrap_or_else(|e| e.into_inner()) = fresh.squid_urls();
                            }
                        }
                    }));
                }
                // Réactions `+N` : le MULTIPASS hébergé ici qui réagit envoie N Ẑen (virement Ğ1) à l'auteur, sans toucher au relai.
                if !a.no_zen_reactions {
                    let zen = Arc::new(astroportd::zen_react::ZenReactions::new(
                        db.clone(),
                        chain.clone(),
                        secrets_dir.clone(),
                        indexer.clone(),
                        master.clone(),
                        activity.clone(),
                        notify.clone(),
                        astroportd::zen_react::ZenLimits { per_reaction: a.zen_per_reaction, per_day: a.zen_per_day },
                    ));
                    background.push(tokio::spawn(zen.run(relay.subscribe(), stop_watch.clone())));
                    println!("Ẑen : les réactions +N des MULTIPASS hébergés ici envoient N Ẑen (plafonds : {} par réaction, {} par jour)", a.zen_per_reaction, a.zen_per_day);
                }
                // Hébergement : le prix hebdomadaire fixé par le Capitaine (0 par défaut) est viré, quand le cycle de vie l'ordonne,
                // au compte technique ; chaque semaine clôturée, celui-ci règle le NODE (PAF), le Capitaine (2×PAF) puis la coopérative.
                {
                    let wallets = Arc::new(astroportd::coop_wallets::Wallets::new(uplanet_name.to_string(), db.clone()).with_secrets_dir(secrets_dir.clone()));
                    // D'abord la transaction primale : les portefeuilles coopératifs (dont le compte technique) sont marqués par le maître.
                    if !a.no_primal_init {
                        let primal = Arc::new(astroportd::primal_init::PrimalInit::new(db.clone(), chain.clone(), wallets.clone(), activity.clone()));
                        background.push(tokio::spawn(primal.run(stop_watch.clone())));
                        let members = Arc::new(astroportd::member_primo::MemberPrimo::new(db.clone(), chain.clone(), wallets.clone(), activity.clone()));
                        background.push(tokio::spawn(members.run(stop_watch.clone())));
                        println!("Transactions primales : actives (1 Ğ1 du portefeuille maître à chaque portefeuille coopératif vide, et à chaque nouveau MULTIPASS après sa première connexion)");
                    } else {
                        println!("Transactions primales : coupées (--no-primal-init) : ni les portefeuilles coopératifs ni les nouveaux MULTIPASS ne reçoivent leur 1 Ğ1");
                    }
                    // Plusieurs UPlanet sur la station : un compte peut confier sa facture au compte de la même personne dans un plan voisin.
                    let (plane_name, siblings) = super::station_planes(&a.db);
                    let fees = Arc::new(astroportd::hosting_fee::HostingFees::new(db.clone(), chain.clone(), secrets_dir.clone(), wallets.clone(), activity.clone(), notify.clone()).with_planes(plane_name.clone(), uplanet_name.as_str() == astroportd::init::ORIGIN_UPLANETNAME, siblings));
                    background.push(tokio::spawn(fees.run(stop_watch.clone())));
                    let settle = Arc::new(astroportd::settlement::Settlement::new(db.clone(), chain.clone(), wallets, activity.clone(), astro_core::Amount(a.weekly_costs)).with_plane(plane_name));
                    background.push(tokio::spawn(settle.run(stop_watch.clone())));
                }
                // Correction des intrusions prouvées (primale étrangère, deux indexeurs d'accord) : renvoi vers INTRUSION.
                let guard_wallets = Arc::new(astroportd::coop_wallets::Wallets::new(uplanet_name.to_string(), db.clone()).with_secrets_dir(secrets_dir.clone()));
                // Les portefeuilles coopératifs se dérivent de UPLANETNAME : toute station de l'UPlanet peut signer. Les rôles élus
                // (`roles.rs`, calcul déterministe sur l'annuaire des balises) décident quelle station agit, pour que deux stations
                // ne corrigent pas le même virement ni ne vident INTRUSION en même temps.
                let roles = Arc::new(match p.services_peer.clone() {
                    Some(me) => astroportd::roles::Roles::new(uplanet_name.to_string(), me.clone(), astroportd::roles::roster_of(Arc::new(astroportd::beacon::Stations::new(db.clone(), uplanet_name.to_string(), Some(me))))),
                    None => astroportd::roles::Roles::alone(uplanet_name.to_string(), "station".to_owned()),
                });
                let guard = Arc::new(astroportd::intrusion_guard::IntrusionGuard::new(db.clone(), chain.clone(), guard_wallets.clone(), activity.clone()).with_roles(roles.clone()));
                // Chaque semaine, INTRUSION est vidé (au-dessus de la réserve) vers UPLANETNAME_G1 de la même UPlanet, par la station de tour.
                let sweep_intrusion = Arc::new(astroportd::intrusion_sweep::IntrusionSweep::new(db.clone(), chain.clone(), guard_wallets.clone(), roles.clone(), activity.clone()));
                background.push(tokio::spawn(sweep_intrusion.run(stop_watch.clone())));
                let origin = astroportd::init::is_origin(uplanet_name.as_str());
                let mut funds_watch = astroportd::funds::FundsWatch::new(db.clone(), activity.clone(), master.clone(), indexer, notify.clone(), nostr_dir.clone()).with_guard(guard_wallets.clone(), guard.hook());
                // Ventilation sur réception : chaque titulaire qui a signé une règle voit sa part partir à ses destinataires vérifiés.
                let keys: Arc<dyn astro_crypto::KeySource> = Arc::new(astro_crypto::FileKeySource::new(secrets_dir));
                // Dépenses de la coopérative (TREASURY, RND, ASSETS, IMPOT) : justification publique, quorum de Capitaines, puis brûlage
                // vers UPLANETNAME_G1 par la station de tour (`expenses.rs`).
                if let Some(publisher) = &p.node_publisher {
                    let expenses = Arc::new(astroportd::expenses::Expenses::new(db.clone(), uplanet_name.to_string(), keys.clone(), super::publish_fn(publisher), chain.clone(), guard_wallets.clone(), roles, activity.clone()));
                    let _ = p.expenses.set(expenses.clone().port());
                    background.push(tokio::spawn(expenses.run(stop_watch.clone())));
                }
                funds_watch = funds_watch.with_ventilation(Arc::new(astroportd::ventilation::Ventilation::new(db.clone(), chain.clone(), keys, guard_wallets.clone(), master, a.weekly_costs, activity.clone()).with_island_slot(p.vent_island.clone())));
                if origin {
                    // ORIGIN est un bac à sable public : les virements « venus d'ailleurs » y sont détectés et signalés, jamais renvoyés.
                    funds_watch = funds_watch.without_trigger();
                    // Le NODE (identité de la machine, commune à tous les plans) ne reçoit pas de Ẑen : tout ce qu'il reçoit va à INTRUSION d'ORIGIN.
                    if let Some(secret) = p.node_g1_seed {
                        let sweep = Arc::new(astroportd::node_sweep::NodeSweep::new(db.clone(), chain.clone(), guard_wallets, secret, activity.clone()));
                        background.push(tokio::spawn(sweep.run(stop_watch.clone())));
                    }
                }
                let watch = Arc::new(funds_watch);
                background.push(tokio::spawn(watch.run(chain, stop_watch.clone())));
            }
            Err(e) => eprintln!("Ğ1 : portefeuille maître de la constellation introuvable ({e}) : écoute des virements inactive"),
        }
    }
}

/// Balayage RÊVE de la mémoire sémantique de BRO, toutes les 30 minutes.
pub(super) fn bro_sweep(p: &Parts<'_>, memory: &Option<Arc<Memory>>, background: &mut Background) {
    let (a, stop_watch) = (p.a, &p.stop_watch);
    if let Some(m) = &memory {
        println!("BRO : mémoire sémantique active (vecteurs : {}) ; cycle RÊVE à {} souvenirs", m.embedder().label(&a.embed_model), astro_bro::REVE_THRESHOLD);
        let (m, mut stop) = (m.clone(), stop_watch.clone());
        background.push(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30 * 60));
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = stop.changed() => return,
                }
                if let Err(e) = m.sweep().await {
                    eprintln!("BRO : balayage RÊVE impossible : {e}");
                }
            }
        }));
    }
}

/// Orchestrateur de nuit : 20h12 solaire vrai de la station.
pub(super) async fn nightly(p: &Parts<'_>, memory: &Option<Arc<Memory>>, backup: &Arc<Backup>, billets: &Option<Arc<astroportd::billet::Billets<RpcPool<SubxtConnector>, astroportd::funds::SquidPrimal>>>, background: &mut Background) -> Result<(), Failure> {
    let Parts { a, db, activity, stop_watch, dav, local, services_peer, node_hex, node_secret, node_publisher, uplanet_name, .. } = p;
    if !a.no_nightly {
        let origin = match a.lat.zip(a.lon) {
            Some(c) => Some(c),
            None => {
                let hex = node_hex.clone();
                db.readers().read(move |c| Ok(c.query_row("SELECT lat, lon FROM identities WHERE hex = ?1 AND lat IS NOT NULL AND lon IS NOT NULL", [hex], |r| Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)?))).ok())).await?
            }
        };
        match origin.map(|(lat, lon)| astro_core::solar::Coordinates::new(lat, lon)) {
            Some(Ok(coords)) => {
                let dream: Option<astroportd::solar_cron::Hook> = memory.clone().map(|m| -> astroportd::solar_cron::Hook {
                    Arc::new(move |_| {
                        let m = m.clone();
                        Box::pin(async move { m.sweep().await.map(|done| format!("{} emplacement(s) examiné(s)", done.len())).map_err(|e| e.to_string()) })
                    })
                });
                let purge_shares: astroportd::solar_cron::Hook = {
                    let dav = dav.clone();
                    Arc::new(move |now| {
                        let dav = dav.clone();
                        Box::pin(async move { astro_dav::share::purge_expired(&dav.db, &*dav.blobs, i64::try_from(now).unwrap_or(0)).await.map(|n| format!("{n} lien(s) d'invité expiré(s) supprimé(s)")).map_err(|e| e.to_string()) })
                    })
                };
                let purge_trash: astroportd::solar_cron::Hook = {
                    let dav = dav.clone();
                    Arc::new(move |now| {
                        let dav = dav.clone();
                        Box::pin(async move {
                            let out = astro_dav::trash::purge_expired(&dav, i64::try_from(now).unwrap_or(0)).await.map_err(|e| e.to_string())?;
                            // Le manifeste de chaque membre ne contient pas sa corbeille : rien à republier.
                            Ok(format!("{} élément(s) de corbeille de plus de {} jours effacé(s) ({} octets)", out.removed, astro_dav::trash::RETENTION_DAYS, out.freed))
                        })
                    })
                };
                let backup_night: astroportd::solar_cron::Hook = {
                    let backup = backup.clone();
                    Arc::new(move |_| {
                        let backup = backup.clone();
                        Box::pin(async move { backup.sync_night().await })
                    })
                };
                let integrity_night: astroportd::solar_cron::Hook = {
                    let integrity = Arc::new(astroportd::integrity::Integrity::new(db.clone(), local.clone(), Some(activity.clone())));
                    let dav = dav.clone();
                    Arc::new(move |now| {
                        let (integrity, dav) = (integrity.clone(), dav.clone());
                        Box::pin(async move {
                            // Rattrapage des empreintes visuelles des photos déjà là (doublons), puis contrôle des blobs.
                            let hashed = astro_dav::thumb::backfill_phash(&dav.db, &*dav.blobs, 500).await.map_err(|e| format!("empreintes visuelles : {e}"))?;
                            let report = integrity.run(now).await?;
                            Ok(if hashed > 0 { format!("{report} ; {hashed} empreinte(s) visuelle(s) calculée(s)") } else { report })
                        })
                    })
                };
                let billets_night: Option<astroportd::solar_cron::Hook> = billets.clone().map(|b| -> astroportd::solar_cron::Hook {
                    Arc::new(move |_| {
                        let b = b.clone();
                        Box::pin(async move { b.sweep_once().await.map(|n| format!("{n} Ğ1Billet(s) expiré(s) renvoyé(s) à leur émetteur")).map_err(|e| e.to_string()) })
                    })
                });
                let snapshot_dir = a.snapshot_dir.clone().unwrap_or_else(|| a.db.parent().map_or_else(|| PathBuf::from("snapshots"), |p| p.join("snapshots")));
                let nightly = Arc::new(astroportd::solar_cron::Nightly {
                    db: db.clone(),
                    snapshot_dir,
                    node_hex: node_hex.clone(),
                    node_secret: *node_secret,
                    peer_id: services_peer.clone(),
                    public_url: super::public_domain(a).map(|d| format!("https://{d}")),
                    weekly_costs: astro_core::Amount(a.weekly_costs),
                    split: astro_economy::split::SplitConfig::default(),
                    // ẐEN seulement : la configuration d'ORIGIN est signée par une clé que tout le monde peut calculer.
                    coop_plane: (uplanet_name != astroportd::init::ORIGIN_UPLANETNAME).then(|| uplanet_name.to_string()),
                    purge_shares: Some(purge_shares),
                    purge_trash: Some(purge_trash),
                    dream,
                    backup: Some(backup_night),
                    integrity: Some(integrity_night),
                    billets: billets_night,
                    publisher: node_publisher.clone(),
                    // La balise n'existe qu'avec la clé du NODE (voir `serve`) ; sinon la nuit dit pourquoi elle saute.
                    beacon: node_secret.is_some().then(|| p.beacon_nudge.clone()),
                    activity: Some(activity.clone()),
                    pause: Duration::from_secs(1),
                });
                let next = astro_core::solar::system_now_checked().ok().and_then(|n| astro_core::solar::next_20h12(n, &coords).ok());
                println!("20h12 solaire : orchestrateur de nuit actif (prochaine échéance : {})", next.map_or_else(|| "horloge invalide".to_owned(), |t| format!("{} {:02}:{:02} UTC", astro_core::week::date_string(t), t % 86_400 / 3_600, t % 3_600 / 60)));
                // Rattrapage des nuits manquées pendant l'arrêt, en tâche de fond : le démarrage du serveur n'attend pas.
                {
                    let (n, c) = (nightly.clone(), coords);
                    background.push(tokio::spawn(async move {
                        let Ok(now) = astro_core::solar::system_now_checked() else { return };
                        for r in n.catch_up(now, &c).await {
                            println!("20h12 solaire : rattrapage de la nuit du {} ({} étapes, {})", r.date, r.steps.len(), if r.all_ok() { "ok" } else { "avec échec" });
                        }
                    }));
                }
                background.push(tokio::spawn(nightly.run(coords, stop_watch.clone())));
            }
            Some(Err(e)) => eprintln!("20h12 solaire : {e} : orchestrateur de nuit inactif"),
            None => eprintln!("20h12 solaire : coordonnées de la station inconnues (--lat/--lon, ou position du NODE en base) : orchestrateur de nuit inactif"),
        }
    }
    Ok(())
}
