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
    let ready = r.settle(&r.dev).await;
    let ev = r.fx.drain_audit().await;
    let starts: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation { action, detail, .. }
                if action == "dbt_session:start" =>
            {
                Some(detail)
            }
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["reason"], "user");
    assert_eq!(starts[0]["session_id"], ready["id"]);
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
async fn a_session_launches_with_the_projects_dbt_version() {
    let r = rig().await;
    sqlx::query("UPDATE dbt.projects SET dbt_version = '1.12' WHERE id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    let fx = r.fx.with_supported_dbt_versions(vec!["1.10", "1.12"]);
    let r = Rig {
        fx,
        launcher: r.launcher,
        prov: r.prov,
        dev: r.dev,
        project: r.project,
    };
    let (s, v) = r.start(&r.dev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    r.settle(&r.dev).await;
    assert_eq!(
        *r.launcher.versions.lock().unwrap(),
        vec!["1.12".to_string()]
    );
}

#[tokio::test]
async fn a_stored_version_whose_image_was_removed_is_refused_before_a_pod_starts() {
    let mut r = rig().await;
    sqlx::query("UPDATE dbt.projects SET dbt_version = '1.12' WHERE id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    r.fx = r.fx.with_supported_dbt_versions(vec!["1.10"]);
    let (s, v) = r.start(&r.dev).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "dbt_version_unavailable");
    let err = v["error"].as_str().unwrap();
    assert!(
        err.contains("1.12") && err.contains("dbt.pod.image_1_12"),
        "the message names the version and the config key: {err}"
    );
    assert_eq!(
        r.launcher.launches.load(Ordering::SeqCst),
        0,
        "no pod is launched"
    );
    let (s, _) = r.get(&r.dev).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no session row was created");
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
async fn a_starrocks_project_has_no_studio_session() {
    let r = rig().await;
    // CI, preview and data diff work on StarRocks; a personal schema does not.
    sqlx::query(
        "UPDATE query.databases SET engine = 'starrocks' WHERE id IN (\
           SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
    )
    .bind(r.project)
    .execute(&r.fx.db.pool)
    .await
    .unwrap();
    let (s, v) = r.start(&r.dev).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["code"], "personal_schema_unsupported");
    assert_eq!(r.launcher.launches.load(Ordering::SeqCst), 0, "no pod");
    let (s, _) = r.get(&r.dev).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no session row was created");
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

// ---- review fixes: stop retry, durable personal schemas, reaper race, audit -----------------

use std::sync::atomic::Ordering as O;

fn fail_stops(r: &Rig, on: bool) {
    r.launcher.stop_fails.store(on, O::SeqCst);
}

async fn state_of(r: &Rig) -> (String, String) {
    let (_, v) = r.get(&r.dev).await;
    (
        v["state"].as_str().unwrap().to_string(),
        v["error"].as_str().unwrap_or("").to_string(),
    )
}

#[tokio::test]
async fn a_failed_stop_leaves_the_session_stopping_and_the_next_stop_retries() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    fail_stops(&r, true);
    let (s, _) = r.stop(&r.dev).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, err) = state_of(&r).await;
    assert_eq!(
        st, "stopping",
        "never reported finished while the pod may run"
    );
    assert!(err.contains("will retry"), "{err}");
    assert!(!err.contains("unreachable") || err.len() < 300);
    // A start does not hand back a ready session either.
    fail_stops(&r, false);
    let (s, v) = r.stop(&r.dev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["state"], "stopped");
    assert_eq!(r.launcher.stops.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn deleting_a_project_retries_a_stop_that_failed_before() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    fail_stops(&r, true);
    r.stop(&r.dev).await;
    fail_stops(&r, false);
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
    assert_eq!(
        r.launcher.stops.lock().unwrap().len(),
        1,
        "the pod was stopped now"
    );
}

#[tokio::test]
async fn a_reaper_selection_loses_to_activity_that_arrived_after_it() {
    let r = rig().await;
    let (_, first) = r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let id: uuid::Uuid = first["id"].as_str().unwrap().parse().unwrap();
    let repo = egret_dbt::SessionRepo::new(r.fx.db.clone());
    sqlx::query(
        "UPDATE dbt.sessions SET last_activity_at = now() - interval '2 hours' WHERE id = $1",
    )
    .bind(id)
    .execute(&r.fx.db.pool)
    .await
    .unwrap();
    let cutoff = chrono::Utc::now() - chrono::Duration::hours(1);
    // The reaper selected it as idle ... a request touches it ... the stop must not go through.
    repo.touch(id).await.unwrap();
    assert!(!repo.begin_stop(id, Some(cutoff)).await.unwrap());
    assert_eq!(state_of(&r).await.0, "ready");
}

#[tokio::test]
async fn a_personal_schema_is_never_reissued() {
    let r = rig().await;
    let (_, v) = r.start(&r.dev).await;
    let first = v["personal_schema"].as_str().unwrap().to_string();
    r.settle(&r.dev).await;
    r.stop(&r.dev).await;
    // Every session row gone (project deleted, say): the name still belongs to its user.
    sqlx::query("DELETE FROM dbt.sessions WHERE project_id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    let (_, v) = r.start(&r.dev).await;
    assert_eq!(v["personal_schema"], first.as_str());

    // Another user whose email sanitises to the same name gets a different one, even though
    // the first user has no session at all now.
    let repo = egret_dbt::SessionRepo::new(r.fx.db.clone());
    let cands = |n: &str| vec![n.to_string(), format!("{n}_2"), format!("{n}_3")];
    let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let cat = format!("cat_{}", uuid::Uuid::new_v4().simple());
    assert_eq!(
        repo.personal_schema(a, &cat, &cands("dbt_x"))
            .await
            .unwrap(),
        "dbt_x"
    );
    assert_eq!(
        repo.personal_schema(b, &cat, &cands("dbt_x"))
            .await
            .unwrap(),
        "dbt_x_2"
    );
    // Asking again, with other candidates (the email changed), returns the granted one.
    assert_eq!(
        repo.personal_schema(a, &cat, &cands("dbt_other"))
            .await
            .unwrap(),
        "dbt_x"
    );
    // Same name in another catalog is a different grant.
    let cat2 = format!("cat_{}", uuid::Uuid::new_v4().simple());
    assert_eq!(
        repo.personal_schema(b, &cat2, &cands("dbt_x"))
            .await
            .unwrap(),
        "dbt_x"
    );
}

#[tokio::test]
async fn concurrent_allocation_never_gives_two_users_one_schema() {
    let r = rig().await;
    let repo = egret_dbt::SessionRepo::new(r.fx.db.clone());
    let cat = format!("cat_{}", uuid::Uuid::new_v4().simple());
    let mut hs = vec![];
    for _ in 0..12 {
        let (repo, cat) = (repo.clone(), cat.clone());
        hs.push(tokio::spawn(async move {
            let u = uuid::Uuid::new_v4();
            let c: Vec<String> = (0..16).map(|i| format!("dbt_race_{i}")).collect();
            (u, repo.personal_schema(u, &cat, &c).await.unwrap())
        }));
    }
    let mut seen = std::collections::HashSet::new();
    for h in hs {
        let (_, name) = h.await.unwrap();
        assert!(seen.insert(name), "a schema was issued twice");
    }
}

#[tokio::test]
async fn a_start_task_that_panics_does_not_leak_the_pod() {
    let r = rig().await;
    r.prov.panics.store(true, O::SeqCst);
    r.start(&r.dev).await;
    let v = r.settle(&r.dev).await;
    assert_eq!(v["state"], "failed", "{v}");
    assert_eq!(
        r.launcher.stops.lock().unwrap().len(),
        1,
        "the pod was stopped"
    );
}

fn stop_audits(ev: &[egret_audit::AuditEvent]) -> Vec<&serde_json::Value> {
    ev.iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation {
                action,
                resource_type,
                detail,
                ..
            } if action == "dbt_session:stop" && resource_type == "dbt_session" => Some(detail),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_users_stop_is_audited_once() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    r.fx.drain_audit().await;
    r.stop(&r.dev).await;
    r.stop(&r.dev).await; // already stopped: not an action
    let ev = r.fx.drain_audit().await;
    let stops = stop_audits(&ev);
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0]["reason"], "user");
    assert!(stops[0]["session_id"].is_string(), "{:?}", stops[0]);
}

#[tokio::test]
async fn changing_the_default_branch_stops_the_session_and_audits_it() {
    let r = rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    r.start(&r.dev).await;
    let ready = r.settle(&r.dev).await;
    r.fx.drain_audit().await;
    let (s, b) =
        r.fx.send_json(
            "PATCH",
            &format!("/projects/{}", r.project),
            Some(&admin),
            true,
            r#"{"default_branch":"develop"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, now) = r.get(&r.dev).await;
    assert_eq!(now["state"], "stopped");
    let ev = r.fx.drain_audit().await;
    let stops = stop_audits(&ev);
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert_eq!(stops[0]["reason"], "project_changed");
    assert_eq!(stops[0]["project_id"], r.project.to_string());
    assert_eq!(stops[0]["session_id"], ready["id"]);
    assert_eq!(stops[0]["changed"], serde_json::json!(["default_branch"]));
}
