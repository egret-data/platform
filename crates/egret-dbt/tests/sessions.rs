//! Session state machine over HTTP: real database, real Cedar PDP, real `WsContext`; the
//! launcher and the personal-schema provisioner are in-process fakes that count and gate.

mod common;
use axum::http::StatusCode;
use common::rig::*;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn start_runs_the_machine_to_ready_and_is_idempotent() {
    let r = rig().await;
    let (s, first) = r.start(&r.dev).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    assert_eq!(first["state"], "starting");
    assert_eq!(first["dbt_version"], Value::Null);
    let ready = r.settle(&r.dev).await;
    assert_eq!(ready["state"], "ready", "{ready}");
    assert_eq!(ready["id"], first["id"]);
    assert!(ready["personal_schema"]
        .as_str()
        .unwrap()
        .starts_with("dbt_dbt_u_"));

    // A second start returns the same live session and launches nothing.
    let (s, again) = r.start(&r.dev).await;
    assert_eq!((s, &again["id"]), (StatusCode::OK, &first["id"]));
    assert_eq!(r.launcher.launches.load(Ordering::SeqCst), 1);

    let seen = r.prov.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].catalog, "dbt_dev");
    assert_eq!(
        Some(seen[0].schema.as_str()),
        ready["personal_schema"].as_str()
    );
    assert_eq!(seen[0].workspace_id, r.fx.ws.0);
}

#[tokio::test]
async fn start_is_audited_once() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let starts = r
        .fx
        .drain_audit()
        .await
        .into_iter()
        .filter(|e| {
            matches!(e, egret_audit::AuditEvent::Mutation { action, .. } if action == "dbt_session:start")
        })
        .count();
    assert_eq!(starts, 1);
}

#[tokio::test]
async fn another_users_session_is_invisible() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let other = r.fx.member("ws_editor").await;
    let (s, _) = r.get(&other).await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "GET must not reveal another user's session"
    );
    let (s, _) = r.stop(&other).await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "DELETE must not stop another user's session"
    );
    // Their own start is a separate session, and the first is untouched.
    let (s, theirs) = r.start(&other).await;
    assert_eq!(s, StatusCode::OK);
    let (_, mine) = r.get(&r.dev).await;
    assert_ne!(theirs["id"], mine["id"]);
    assert_eq!(mine["state"], "ready");
    assert!(r.launcher.stops.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_project_of_another_workspace_is_not_found() {
    let r = rig().await;
    let other = rig().await; // a different workspace and project
    let path = format!("/projects/{}/session", other.project);
    let (s, _) = r.fx.send("POST", &path, Some(&r.dev), true).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(other.launcher.launches.load(Ordering::SeqCst), 0);
    assert_eq!(r.launcher.launches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn stop_kills_the_pod_and_a_new_start_makes_a_new_session() {
    let r = rig().await;
    let (_, first) = r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let (s, stopped) = r.stop(&r.dev).await;
    assert_eq!(s, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(r.launcher.stops.lock().unwrap().len(), 1);
    // Stopping again is harmless and does not stop the pod twice.
    let (s, again) = r.stop(&r.dev).await;
    assert_eq!(
        (s, again["state"].as_str()),
        (StatusCode::OK, Some("stopped"))
    );
    assert_eq!(r.launcher.stops.lock().unwrap().len(), 1);

    let (_, second) = r.start(&r.dev).await;
    assert_ne!(second["id"], first["id"]);
    assert_eq!(r.settle(&r.dev).await["state"], "ready");
}

#[tokio::test]
async fn a_failed_grant_fails_the_session_and_stops_the_pod() {
    let r = rig_with(FakeLauncher::default(), true, "ranger").await;
    r.start(&r.dev).await;
    let v = r.settle(&r.dev).await;
    assert_eq!(v["state"], "failed");
    assert_eq!(v["error"], "grant refused");
    assert_eq!(r.launcher.stops.lock().unwrap().len(), 1, "no orphan pod");
    // A failed session can be replaced.
    let (s, again) = r.start(&r.dev).await;
    assert_eq!(
        (s, again["state"].as_str()),
        (StatusCode::OK, Some("starting"))
    );
}

#[tokio::test]
async fn a_launcher_failure_is_reported() {
    let r = rig_with(
        FakeLauncher {
            fail: true,
            ..Default::default()
        },
        false,
        "ranger",
    )
    .await;
    r.start(&r.dev).await;
    let v = r.settle(&r.dev).await;
    assert_eq!(
        (v["state"].as_str(), v["error"].as_str()),
        (Some("failed"), Some("image pull failed"))
    );
}

#[tokio::test]
async fn stopping_while_the_pod_is_starting_leaves_no_pod_behind() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let launcher = FakeLauncher::default();
    *launcher.gate.lock().unwrap() = Some(gate.clone());
    let r = rig_with(launcher, false, "ranger").await;
    r.start(&r.dev).await;
    // The pod is still being created: stop now.
    let (s, v) = r.stop(&r.dev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["state"], "stopping",
        "no pod yet, so the start path settles it"
    );
    gate.notify_one();
    for _ in 0..200 {
        let (_, v) = r.get(&r.dev).await;
        if v["state"] == "stopped" {
            assert_eq!(
                r.launcher.stops.lock().unwrap().len(),
                1,
                "the late pod was killed"
            );
            assert!(
                r.prov.seen.lock().unwrap().is_empty(),
                "no grant for a stopped session"
            );
            return;
        }
        assert_ne!(
            v["state"], "ready",
            "a stopped session must never turn ready"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never settled to stopped");
}

#[tokio::test]
async fn an_engine_that_cannot_enforce_a_personal_schema_is_refused() {
    let r = rig().await;
    // The profile changed after the project was created (engine re-linked to OPA).
    sqlx::query(
        "UPDATE policy.authz_services SET mechanism = 'opa' WHERE id IN (\
           SELECT e.authz_service_id FROM engine_mgmt.engines e \
           JOIN query.databases d ON d.engine_id = e.id \
           JOIN dbt.projects p ON p.engine_database_id = d.id WHERE p.id = $1)",
    )
    .bind(r.project)
    .execute(&r.fx.db.pool)
    .await
    .unwrap();
    let (s, v) = r.start(&r.dev).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["code"], "personal_schema_unsupported");
    assert_eq!(r.launcher.launches.load(Ordering::SeqCst), 0);
    let (s, _) = r.get(&r.dev).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no session row was created");
}

#[tokio::test]
async fn the_reaper_stops_idle_sessions_only() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let mgr = r.fx.studio.clone().unwrap();
    assert_eq!(mgr.reap_idle().await.unwrap(), 0, "fresh session stays");

    sqlx::query("UPDATE dbt.sessions SET last_activity_at = now() - interval '2 hours' WHERE project_id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(mgr.reap_idle().await.unwrap(), 1);
    let (_, v) = r.get(&r.dev).await;
    assert_eq!(v["state"], "stopped");
    assert_eq!(r.launcher.stops.lock().unwrap().len(), 1);
    assert_eq!(mgr.reap_idle().await.unwrap(), 0);
}

#[tokio::test]
async fn deleting_a_project_stops_its_pods_first() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let admin = r.fx.member("dbt_secret_manager").await;
    let (s, v) =
        r.fx.send(
            "DELETE",
            &format!("/projects/{}", r.project),
            Some(&admin),
            true,
        )
        .await;
    assert!(s.is_success(), "{s} {v}");
    assert_eq!(r.launcher.stops.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_viewer_cannot_open_a_session() {
    let r = rig().await;
    let viewer = r.fx.member("ws_viewer").await;
    let (s, _) = r.start(&viewer).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(r.launcher.launches.load(Ordering::SeqCst), 0);
}
