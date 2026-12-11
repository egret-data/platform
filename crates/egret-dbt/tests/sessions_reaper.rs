//! `reap_idle` is global (it acts on every session in the database), so its tests live in their
//! own binary and take a lock: they must not see each other's, or other tests', sessions.

mod common;
use common::rig::*;
use std::sync::atomic::Ordering as O;

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
async fn the_reaper_stops_idle_sessions_only() {
    let _g = ONE_AT_A_TIME.lock().await;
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
async fn the_reaper_retries_stuck_stops_and_fails_podless_ones() {
    let _g = ONE_AT_A_TIME.lock().await;
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let mgr = r.fx.studio.clone().unwrap();
    fail_stops(&r, true);
    r.stop(&r.dev).await;
    // Too recent to retry.
    assert_eq!(mgr.reap_idle().await.unwrap(), 0);
    sqlx::query(
        "UPDATE dbt.sessions SET stopping_at = now() - interval '10 minutes' WHERE project_id = $1",
    )
    .bind(r.project)
    .execute(&r.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(
        mgr.reap_idle().await.unwrap(),
        0,
        "still failing: nothing is stopped"
    );
    assert_eq!(state_of(&r).await.0, "stopping");
    fail_stops(&r, false);
    sqlx::query(
        "UPDATE dbt.sessions SET stopping_at = now() - interval '10 minutes' WHERE project_id = $1",
    )
    .bind(r.project)
    .execute(&r.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(mgr.reap_idle().await.unwrap(), 1);
    assert_eq!(state_of(&r).await.0, "stopped");

    // A stopping row with no pod and no start path alive ends as failed, not stuck.
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    sqlx::query("UPDATE dbt.sessions SET state='stopping', pod_ref=NULL, stopping_at = now() - interval '10 minutes' WHERE project_id=$1 AND state='ready'")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(mgr.reap_idle().await.unwrap(), 1);
    assert_eq!(state_of(&r).await.0, "failed");
}

#[tokio::test]
async fn reaper_and_double_stop_are_audited_as_they_really_happened() {
    let _g = ONE_AT_A_TIME.lock().await;
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    r.stop(&r.dev).await;
    r.stop(&r.dev).await; // already stopped: no second audit row
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    sqlx::query("UPDATE dbt.sessions SET last_activity_at = now() - interval '2 hours' WHERE project_id = $1 AND state='ready'")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    r.fx.studio.clone().unwrap().reap_idle().await.unwrap();
    let ev = r.fx.drain_audit().await;
    let named = |a: &str| {
        ev.iter()
            .filter(
                |e| matches!(e, egret_audit::AuditEvent::Mutation { action, .. } if action == a),
            )
            .count()
    };
    assert_eq!(named("dbt_session:stop"), 1);
    let sys: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation {
                action,
                actor,
                detail,
                ..
            } if action == "dbt_session:reaper_stop" => {
                Some((actor.is_none(), detail["actor"].clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(sys, vec![(true, serde_json::json!("system"))]);
}

#[tokio::test]
async fn a_session_older_than_the_launchers_credentials_allow_is_stopped_even_when_active() {
    let _g = ONE_AT_A_TIME.lock().await;
    let launcher = FakeLauncher::default();
    *launcher.max_age.lock().unwrap() = Some(std::time::Duration::from_secs(23 * 3600));
    let r = rig_with(launcher, false, "ranger").await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let mgr = r.fx.studio.clone().unwrap();
    assert_eq!(
        mgr.reap_idle().await.unwrap(),
        0,
        "a young active session stays"
    );

    sqlx::query("UPDATE dbt.sessions SET started_at = now() - interval '24 hours', last_activity_at = now() WHERE project_id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(mgr.reap_idle().await.unwrap(), 1);
    let (_, v) = r.get(&r.dev).await;
    assert_eq!(v["state"], "stopped");
}

#[tokio::test]
async fn without_a_credential_lifetime_an_old_active_session_stays() {
    let _g = ONE_AT_A_TIME.lock().await;
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let mgr = r.fx.studio.clone().unwrap();
    sqlx::query("UPDATE dbt.sessions SET started_at = now() - interval '48 hours', last_activity_at = now() WHERE project_id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(mgr.reap_idle().await.unwrap(), 0);
}
