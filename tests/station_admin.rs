//! Réglages du Capitaine : politique du relai lue de station.conf, moteur FaceID basculé sans redémarrage.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use astro_db::Db;
use astro_facecloud::{FaceEngine, SwitchableEngine};
use astroportd::station_admin::{FaceControl, FaceMode, build_policy, initial_policy};
use serde_json::json;

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("astroportd-admin-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_relay_policy_comes_from_station_conf_and_a_bad_rule_falls_back_to_defaults() {
    let d = dir("kinds");
    std::fs::write(d.join("station.conf"), "# station\nkind.30078 = write=open\nkind.1 = read=deny\n").unwrap();
    let initial = initial_policy(&d.join("station.conf"));
    assert_eq!(initial.rule(30_078).write.name(), "open", "station.conf lu au démarrage");
    assert_eq!(initial.rule(1).read.name(), "deny");
    assert_eq!(initial.rule(7).write.name(), "circle", "un kind sans ligne suit les défauts");
    // Une règle invalide ne bloque pas le démarrage : politique par défaut.
    std::fs::write(d.join("station.conf"), "kind.7 = write=tous\n").unwrap();
    assert_eq!(initial_policy(&d.join("station.conf")).rule(7).write.name(), "circle");
    assert!(build_policy(&Default::default(), &Default::default()).is_ok());
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn the_face_engine_switches_live_and_the_choice_is_remembered() {
    let d = dir("face");
    let db = Arc::new(Db::open(&d.join("u.db"), 2).unwrap());
    let engine = Arc::new(SwitchableEngine::new(None));
    let fc = FaceControl::new(db.clone(), engine.clone(), 0, d.clone(), None, FaceMode::Off);
    let st = fc.status().await;
    assert_eq!((st["mode"].as_str(), st["label"].is_null(), st["locked"].is_null(), st["pending"].as_i64()), (Some("off"), true, true, Some(0)));

    // Un Brain injoignable est refusé, avec la raison : l'état ne bouge pas.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let err = fc.set(&json!({ "mode": "remote", "url": format!("http://127.0.0.1:{port}/faces") })).await.unwrap_err();
    assert!(err.contains("injoignable"), "{err}");
    assert!(!engine.available());
    assert!(FaceControl::stored(&db).await.is_none(), "un échec n'est pas enregistré");

    // Un Brain joignable est mis en service à chaud et le choix est conservé.
    let alive = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/faces", alive.local_addr().unwrap());
    let st = fc.set(&json!({ "mode": "remote", "url": url })).await.unwrap();
    assert_eq!((st["mode"].as_str(), st["url"].as_str()), (Some("remote"), Some(url.as_str())));
    assert!(engine.available() && engine.label().unwrap().contains(&url));
    assert_eq!(FaceControl::stored(&db).await, Some(FaceMode::Remote(url.clone())));

    // Arrêt : les photos attendent.
    fc.set(&json!({ "mode": "off" })).await.unwrap();
    assert!(!engine.available());
    assert_eq!(FaceControl::stored(&db).await, Some(FaceMode::Off));

    // Mode local sans modèles (ou sans la fonction onnx) : refus explicite.
    let err = fc.set(&json!({ "mode": "local" })).await.unwrap_err();
    assert!(err.contains("modèles") || err.contains("onnx"), "{err}");
    assert!(fc.set(&json!({ "mode": "gpu" })).await.is_err());
    drop(alive);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn a_command_line_engine_locks_the_setting() {
    let d = dir("locked");
    let db = Arc::new(Db::open(&d.join("u.db"), 2).unwrap());
    let fc = FaceControl::new(db.clone(), Arc::new(SwitchableEngine::new(None)), 0, d.clone(), Some("--face-engine".into()), FaceMode::Remote("http://x.example:1/faces".into()));
    assert_eq!(fc.status().await["locked"], "--face-engine");
    let err = fc.set(&json!({ "mode": "off" })).await.unwrap_err();
    assert!(err.contains("--face-engine"), "{err}");
    assert!(FaceControl::stored(&db).await.is_none());
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn the_task_queue_health_lists_failures_and_retries_them() {
    use astroportd::station_admin::{tasks_retry, tasks_view};
    let d = dir("tasks");
    let db = Arc::new(Db::open(&d.join("u.db"), 2).unwrap());
    for (kind, status, payload) in [("facecloud", "pending", "{}"), ("facecloud", "failed", "{}"), ("bro.upload", "failed", r#"{"result":{"error":"source injoignable"}}"#), ("bro.upload", "done", "{}")] {
        db.writer().execute("INSERT INTO tasks(kind, payload, status, created_at) VALUES (?1, ?2, ?3, 100)", vec![kind.to_owned().into(), payload.to_owned().into(), status.to_owned().into()]).await.unwrap();
    }
    let v = tasks_view(&db).await.unwrap();
    let face = v["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == "facecloud").unwrap();
    assert_eq!((face["pending"].as_i64(), face["failed"].as_i64(), face["oldest_pending"].as_i64()), (Some(1), Some(1), Some(100)));
    assert_eq!(v["failed"].as_array().unwrap().len(), 2);
    assert!(v["failed"].as_array().unwrap().iter().any(|f| f["why"].as_str().is_some_and(|w| w.contains("source injoignable"))));
    let v = tasks_retry(&db, Some("bro.upload"), None).await.unwrap();
    assert_eq!(v["retried"], 1);
    assert_eq!(v["failed"].as_array().unwrap().len(), 1, "seul le genre demandé est relancé");
    let v = tasks_retry(&db, None, None).await.unwrap();
    assert_eq!((v["retried"].as_i64(), v["failed"].as_array().map(Vec::len)), (Some(1), Some(0)));
}

/// Une tâche abandonnée se comprend : quoi (le document), pour qui, pourquoi en clair, et si relancer peut servir ; on la relance
/// ou on l'oublie une à une.
#[tokio::test]
async fn a_given_up_task_says_what_for_whom_why_and_whether_retrying_helps() {
    use astroportd::station_admin::{tasks_forget, tasks_retry, tasks_view};
    let d = dir("tasks-why");
    let db = Arc::new(Db::open(&d.join("u.db"), 2).unwrap());
    db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES ('aa', 'multipass', 'lea@example.org', 1)", vec![]).await.unwrap();
    for payload in [
        r#"{"owner":"aa","source":"https://site.example/docs/rapport%20final.pdf","result":{"error":"le serveur répond 403"}}"#,
        r#"{"owner":"aa","source":"https://site.example/x","name":"Notes","result":{"error":"le serveur répond 503"}}"#,
    ] {
        db.writer().execute("INSERT INTO tasks(kind, payload, status, attempts, created_at) VALUES ('bro.upload', ?1, 'failed', 1, 100)", vec![payload.to_owned().into()]).await.unwrap();
    }
    let v = tasks_view(&db).await.unwrap();
    let f = v["failed"].as_array().unwrap();
    let forbidden = f.iter().find(|x| x["why"].as_str().unwrap().contains("403")).unwrap();
    assert_eq!((forbidden["subject"].as_str(), forbidden["member"].as_str(), forbidden["retry_helps"].as_bool()), (Some("site.example/…/rapport final.pdf"), Some("lea@example.org"), Some(false)));
    assert!(forbidden["advice"].as_str().unwrap().contains("relancer n'y changera rien"));
    let busy = f.iter().find(|x| x["why"].as_str().unwrap().contains("503")).unwrap();
    assert_eq!((busy["subject"].as_str(), busy["retry_helps"].as_bool()), (Some("Notes"), Some(true)));
    // Une à une : relancer celle qui peut réussir, oublier l'autre.
    let v = tasks_retry(&db, None, busy["id"].as_i64()).await.unwrap();
    assert_eq!((v["retried"].as_i64(), v["failed"].as_array().map(Vec::len)), (Some(1), Some(1)));
    let v = tasks_forget(&db, None, forbidden["id"].as_i64()).await.unwrap();
    assert_eq!((v["forgotten"].as_i64(), v["failed"].as_array().map(Vec::len)), (Some(1), Some(0)));
    let pending: i64 = db.readers().read(|c| Ok(c.query_row("SELECT COUNT(*) FROM tasks WHERE status = 'pending'", [], |r| r.get(0))?)).await.unwrap();
    assert_eq!(pending, 1, "oublier ne touche pas à la tâche relancée");
    let _ = std::fs::remove_dir_all(d);
}
