//! After a restart, and when a replica dies: which commands and sessions egret takes over, and
//! what it does with them. Reclaiming is global (it looks at every row in the database), so the
//! tests here run one at a time and no other test file shares this binary.
mod common;
use common::pod::*;
use common::rig::*;
use egret_dbt::{reclaim_orphans, InvocationRepo, Replica};
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn survivor() -> FakeLauncher {
    FakeLauncher {
        survives: true,
        ..Default::default()
    }
}

/// A running command in a ready session, as the previous process left it.
async fn running(r: &Rig, pod: &Pod) -> Uuid {
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    pod.reply(
        "GET /invocations/ID",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    let (_, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build"}).to_string(),
        )
        .await;
    v["id"].as_str().unwrap().parse().unwrap()
}

async fn row(r: &Rig, id: Uuid) -> (String, Option<String>, Option<Uuid>) {
    let x = sqlx::query("SELECT status, error, owner FROM dbt.invocations WHERE id = $1")
        .bind(id)
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap();
    (x.get(0), x.get(1), x.get(2))
}

#[tokio::test]
async fn a_restart_cancels_the_orphan_at_the_pod() {
    let _g = ONE_AT_A_TIME.lock().await;
    let (r, pod) = ready_rig_with(survivor()).await;
    let id = running(&r, &pod).await;
    let studio = r.fx.studio.clone().unwrap();
    // The process restarted: the session is adopted again, the command has no watcher.
    assert_eq!(studio.reconcile().await.unwrap(), 0);
    let mut stopped = finished("cancelled");
    stopped["results"] = json!([]);
    stopped["summary"] = serde_json::Value::Null;
    pod.reply("POST /invocations/ID/cancel", 200, stopped);
    let me = InvocationRepo::new(r.fx.db.clone());
    assert!(reclaim_orphans(&me, &studio, true).await.unwrap() >= 1);
    assert_eq!(
        pod.calls("POST", &format!("/invocations/{id}/cancel"))
            .len(),
        1,
        "the command was really stopped at the pod"
    );
    assert_eq!(row(&r, id).await.0, "cancelled");
}

#[tokio::test]
async fn a_pod_that_no_longer_knows_the_command_just_ends_the_row() {
    let _g = ONE_AT_A_TIME.lock().await;
    let (r, pod) = ready_rig_with(survivor()).await;
    let id = running(&r, &pod).await;
    let studio = r.fx.studio.clone().unwrap();
    studio.reconcile().await.unwrap();
    pod.reply(
        "POST /invocations/ID/cancel",
        404,
        json!({"error": "no such invocation", "code": "not_found"}),
    );
    reclaim_orphans(&InvocationRepo::new(r.fx.db.clone()), &studio, true)
        .await
        .unwrap();
    let (status, error, _) = row(&r, id).await;
    assert_eq!(status, "error");
    assert!(error.unwrap().contains("restarted"));
}

#[tokio::test]
async fn without_an_adopted_session_the_orphan_is_an_error_and_nothing_is_called() {
    let _g = ONE_AT_A_TIME.lock().await;
    // The subprocess launcher cannot reach the old pod: reconcile fails the session.
    let (r, pod) = ready_rig_with(FakeLauncher::default()).await;
    let id = running(&r, &pod).await;
    let studio = r.fx.studio.clone().unwrap();
    studio.reconcile().await.unwrap();
    reclaim_orphans(&InvocationRepo::new(r.fx.db.clone()), &studio, true)
        .await
        .unwrap();
    assert_eq!(row(&r, id).await.0, "error");
    assert!(pod
        .calls("POST", &format!("/invocations/{id}/cancel"))
        .is_empty());
}

#[tokio::test]
async fn a_live_replicas_rows_are_left_alone_until_its_heartbeat_lapses() {
    let _g = ONE_AT_A_TIME.lock().await;
    let (r, pod) = ready_rig_with(survivor()).await;
    let id = running(&r, &pod).await;
    let studio = r.fx.studio.clone().unwrap();
    let pool = &r.fx.db.pool;
    // Another replica, alive, owns the session (still `starting`: it is mid-start) and the command.
    let other = Replica::register(r.fx.db.clone(), Uuid::new_v4())
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.invocations SET owner = $2 WHERE id = $1")
        .bind(id)
        .bind(other.id())
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.sessions SET owner = $2, state = 'starting' WHERE id = (SELECT session_id FROM dbt.invocations WHERE id = $1)")
        .bind(id)
        .bind(other.id())
        .execute(pool)
        .await
        .unwrap();
    let me = InvocationRepo::new(r.fx.db.clone());

    // Startup of this replica and its periodic sweep both leave the other replica's rows alone.
    studio.reconcile().await.unwrap();
    reclaim_orphans(&me, &studio, true).await.unwrap();
    studio.sweep().await.unwrap();
    reclaim_orphans(&me, &studio, false).await.unwrap();
    assert_eq!(row(&r, id).await.0, "running");
    let state: String = sqlx::query_scalar(
        "SELECT state FROM dbt.sessions WHERE id = (SELECT session_id FROM dbt.invocations WHERE id = $1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, "starting");

    // Its heartbeat stops: the sweep takes the rows over.
    sqlx::query(
        "UPDATE dbt.replicas SET heartbeat_at = now() - interval '2 minutes' WHERE id = $1",
    )
    .bind(other.id())
    .execute(pool)
    .await
    .unwrap();
    studio.sweep().await.unwrap();
    reclaim_orphans(&me, &studio, false).await.unwrap();
    assert_eq!(row(&r, id).await.0, "error");
    let state: String = sqlx::query_scalar(
        "SELECT state FROM dbt.sessions WHERE id = (SELECT session_id FROM dbt.invocations WHERE id = $1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, "failed");
}

#[tokio::test]
async fn the_sweep_never_touches_this_replicas_own_rows() {
    let _g = ONE_AT_A_TIME.lock().await;
    let (r, pod) = ready_rig_with(survivor()).await;
    // The rig's repos act for unregistered owners: only the own-row rule protects them here.
    let id = running(&r, &pod).await;
    let studio = r.fx.studio.clone().unwrap();
    let owner = row(&r, id).await.2.unwrap();
    let me = InvocationRepo::new(r.fx.db.clone()).owned_by(owner);
    studio.sweep().await.unwrap();
    // Other dead rows left in a shared database may be taken; this one must not be.
    reclaim_orphans(&me, &studio, false).await.unwrap();
    assert_eq!(row(&r, id).await.0, "running");
}

#[tokio::test]
async fn a_replica_that_deregisters_is_reclaimable_at_once_and_stays_gone() {
    let _g = ONE_AT_A_TIME.lock().await;
    let (r, pod) = ready_rig_with(survivor()).await;
    let id = running(&r, &pod).await;
    let studio = r.fx.studio.clone().unwrap();
    let pool = &r.fx.db.pool;
    let other = Replica::register(r.fx.db.clone(), Uuid::new_v4())
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.invocations SET owner = $2 WHERE id = $1")
        .bind(id)
        .bind(other.id())
        .execute(pool)
        .await
        .unwrap();
    let me = InvocationRepo::new(r.fx.db.clone());
    reclaim_orphans(&me, &studio, false).await.unwrap();
    assert_eq!(row(&r, id).await.0, "running", "alive: left alone");
    other.deregister().await.unwrap();
    other.beat().await.unwrap(); // a late heartbeat must not resurrect it
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.replicas WHERE id = $1")
        .bind(other.id())
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
    reclaim_orphans(&me, &studio, false).await.unwrap();
    assert_eq!(row(&r, id).await.0, "error");
}
