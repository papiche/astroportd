//! Raccordement de l'interface web aux services de la station : configuration coopérative, envoi aux proches, sauvegarde privée.

use super::*;

/// Ajoute à `ui` les fonctions qui s'appuient sur la base, le publieur d'événements, le partage et la sauvegarde.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire<B: astro_dav::BlobStore>(mut ui: StationUi<B>, db: &Arc<Db>, event_publisher: &Arc<EventPublisher>, uplanet_name: &str, sharing: &Arc<astroportd::sharing::Sharing<astroportd::mesh_outbox::MeshOutbox>>, backup: &Arc<Backup>, constellation: &Arc<astroportd::constellation::Constellation<RpcPool<SubxtConnector>>>, expenses: &astroportd::expenses::ExpensesSlot) -> StationUi<B> {
    let (for_coop_get, for_coop_set) = (db.clone(), (db.clone(), event_publisher.clone()));
    let coop_name = uplanet_name.to_owned();
    let coop_name2 = uplanet_name.to_owned();
    let coop_get: astroportd::ui_backend::CoopGetFn = Arc::new(move || {
        let (db, name) = (for_coop_get.clone(), coop_name.clone());
        Box::pin(async move {
            let (_, hex) = astroportd::coop_config::coop_keys(&name)?;
            Ok(astroportd::coop_config::view(astroportd::coop_config::load(&db, &hex).await.as_ref(), &name, &hex, &astroportd::coop_config::local_keys(&db).await))
        })
    });
    let coop_set: astroportd::ui_backend::CoopSetFn = Arc::new(move |patch| {
        let ((db, publisher), name) = (for_coop_set.clone(), coop_name2.clone());
        Box::pin(async move { astroportd::coop_config::save(&db, &publisher, &name, &patch).await })
    });
    let view = constellation.clone();
    let accept = constellation.clone();
    let for_desk = constellation.clone();
    let desk_view: astroportd::ui_backend::ConstellationFn = Arc::new(move |viewer, ledger| {
        let c = for_desk.clone();
        Box::pin(async move {
            match ledger {
                None => c.overview(&viewer).await,
                Some((since, limit)) => c.ledger(&viewer, since, limit).await,
            }
        })
    });
    let charter: astroportd::ui_backend::CharterFn = Arc::new(move |captain, sha256| {
        let a = accept.clone();
        Box::pin(async move { a.accept_charter(&captain, &sha256).await })
    });
    // Le même bureau, au guichet de ce plan : ORIGIN y règle la coopérative d'une UPlanet voisine au nom du même Capitaine.
    if let Some(g) = astroportd::hosting_payer::own(db) {
        g.attach_desk(astroportd::hosting_payer::Desk { coop_get: coop_get.clone(), coop_set: coop_set.clone(), charter: charter.clone(), constellation: desk_view, expenses: expenses.clone() });
    }
    ui = ui.with_coop(coop_get, coop_set);
    ui = ui.with_constellation(
        Arc::new(move |viewer, ledger| {
            let c = view.clone();
            Box::pin(async move {
                match ledger {
                    None => c.overview(&viewer).await,
                    Some((since, limit)) => c.ledger(&viewer, since, limit).await,
                }
            })
        }),
        charter,
    );
    let history = constellation.clone();
    ui = ui.with_member_history(Arc::new(move |wallet, after| {
        let c = history.clone();
        Box::pin(async move { c.member_history(&wallet, after.as_deref()).await })
    }));
    if let Some(home) = std::env::var_os("HOME") {
        ui = ui.with_planes_home(PathBuf::from(home));
    }
    let (for_friends, for_send, for_exchanges) = (sharing.clone(), sharing.clone(), sharing.clone());
    let friends: astroportd::ui_backend::FriendsFn = Arc::new(move |owner: String| {
        let sharing = for_friends.clone();
        Box::pin(async move { sharing.friends(&owner).await.map(|f| serde_json::json!({ "friends": f.iter().map(|x| serde_json::json!({ "hex": x.hex, "label": x.label, "hosted": x.hosted, "level": x.level })).collect::<Vec<_>>() })) })
    });
    let exchanges: astroportd::ui_backend::ExchangesFn = Arc::new(move |owner: String, other: String| {
        let sharing = for_exchanges.clone();
        Box::pin(async move { sharing.exchanges_with_doors(&owner, &other).await })
    });
    let send: astroportd::ui_backend::SendFn = Arc::new(move |owner: String, paths: Vec<String>, to: Vec<String>| {
        let sharing = for_send.clone();
        Box::pin(async move { sharing.send(&owner, &paths, &to).await })
    });
    ui = ui.with_sharing(friends, send, exchanges);
    let (b1, b2, b3, b4, b5, b6) = (backup.clone(), backup.clone(), backup.clone(), backup.clone(), backup.clone(), backup.clone());
    let for_replicas = backup.clone();
    let b7 = backup.clone();
    let b8 = backup.clone();
    ui = ui.with_attachment_replication(Arc::new(move |owner: String, cid: String, size: u64, expires_at: i64| {
        let b = for_replicas.clone();
        Box::pin(async move {
            b.replicate_attachment(&owner, &cid, size, expires_at).await;
        })
    }));
    ui = ui.with_backup(astroportd::ui_backend::BackupFns {
        status: Arc::new(move |owner: String| {
            let b = b1.clone();
            Box::pin(async move { b.status(&owner).await })
        }),
        set: Arc::new(move |owner: String, enabled: bool, host: Option<String>| {
            let b = b2.clone();
            Box::pin(async move { b.set(&owner, enabled, host.as_deref()).await })
        }),
        respond: Arc::new(move |host: String, owner: String, accept: bool, quota: u64, max: u64| {
            let b = b3.clone();
            Box::pin(async move { b.respond(&host, &owner, accept, quota, max).await })
        }),
        rescue_ask: Arc::new(move |card: String, send: bool| {
            let b = b4.clone();
            Box::pin(async move { b.rescue_ask(&card, send, astroportd::private_backup::now()).await })
        }),
        rescue_answer: Arc::new(move |me: String, owner: String, accept: bool| {
            let b = b5.clone();
            Box::pin(async move { b.rescue_answer(&me, &owner, accept).await })
        }),
        pass_reset: Arc::new(move |me: Option<String>, body: serde_json::Value| {
            let b = b8.clone();
            Box::pin(async move { b.pass_reset(me.as_deref(), &body, astroportd::private_backup::now()).await })
        }),
        media_copies: Arc::new(move |owner: String| {
            let b = b7.clone();
            Box::pin(async move { b.media_copies(&owner, astroportd::private_backup::now()).await })
        }),
        rescue_share: Arc::new(move |owner: String, done: bool| {
            let b = b6.clone();
            Box::pin(async move {
                if done {
                    b.rescue_done(&owner).await;
                    None
                } else {
                    b.rescued_share(&owner).await
                }
            })
        }),
    });

    ui
}
