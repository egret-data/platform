//! Review of #1029: every path that writes, starts or reveals the hidden flow of a dbt job is
//! refused or hidden, `egret.dbt` is not a person's namespace, and `sync` heals a trigger that
//! was switched by hand. (The PoCs of the review are in `qa_managed_gaps.rs`.)
mod common;

use axum::http::StatusCode;
use egret_dbt_api::ports::{JobFlowPort, JobFlowSpec};
use egret_workflow::managed::HiddenJobFlows;
use uuid::Uuid;

struct Fx {
    db: egret_metastore::Db,
    app: common::App,
    ws: Uuid,
    user: egret_core::UserId,
    id: Uuid,
    job: Uuid,
}

fn spec(ws: Uuid, job: Uuid, enabled: bool) -> JobFlowSpec {
    JobFlowSpec {
        workspace: ws,
        job,
        cron: "*/5 * * * *".into(),
        timezone: "UTC".into(),
        enabled,
        by: None,
    }
}

async fn fx() -> Option<Fx> {
    let db = common::db().await?;
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let job = Uuid::new_v4();
    HiddenJobFlows::new(db.clone())
        .sync(&spec(ws, job, true))
        .await
        .unwrap();
    let id: Uuid = sqlx::query_scalar(
        "SELECT id FROM workflow.flows WHERE workspace_id = $1 AND managed_by = 'dbt'",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let app = common::app(&db).await;
    Some(Fx {
        db,
        app,
        ws,
        user,
        id,
        job,
    })
}

async fn refused(res: axum::response::Response, what: &str) {
    let st = res.status();
    let b = common::json(res).await;
    assert_eq!(st, StatusCode::CONFLICT, "{what}: {b}");
    assert_eq!(b["code"], "flow_system_managed", "{what}: {b}");
}

fn url(f: &Fx, rest: &str) -> String {
    format!("/api/ws/{}/workflows{rest}", f.ws)
}

#[tokio::test]
async fn the_trigger_backfill_and_bulk_switches_refuse_a_managed_flow() {
    let Some(f) = fx().await else { return };
    let t = format!("/flows/{}/triggers/schedule", f.id);
    let body =
        serde_json::json!({ "start": "2026-01-01T00:00:00Z", "end": "2026-01-02T00:00:00Z" });
    refused(
        common::post(&f.app, &url(&f, &format!("{t}/backfill")), f.user, body).await,
        "create backfill",
    )
    .await;
    refused(
        common::put(
            &f.app,
            &url(&f, &format!("{t}/backfill/paused")),
            f.user,
            serde_json::json!({ "paused": true }),
        )
        .await,
        "pause backfill",
    )
    .await;
    refused(
        common::delete(&f.app, &url(&f, &format!("{t}/backfill")), f.user).await,
        "delete backfill",
    )
    .await;
    let refs = serde_json::json!([{ "flow_id": f.id, "trigger_id": "schedule" }]);
    refused(
        common::put(
            &f.app,
            &url(&f, "/triggers/disabled"),
            f.user,
            serde_json::json!({ "triggers": refs, "disabled": true }),
        )
        .await,
        "bulk switch",
    )
    .await;
    refused(
        common::put(
            &f.app,
            &url(&f, "/triggers/backfill/paused"),
            f.user,
            serde_json::json!({ "triggers": refs, "paused": true }),
        )
        .await,
        "bulk pause backfills",
    )
    .await;
    refused(
        common::post(
            &f.app,
            &url(&f, "/triggers/backfill/delete"),
            f.user,
            serde_json::json!({ "triggers": refs }),
        )
        .await,
        "bulk delete backfills",
    )
    .await;
    // nothing moved
    let off: bool = sqlx::query_scalar("SELECT disabled FROM workflow.triggers WHERE flow_id = $1")
        .bind(f.id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert!(!off);
}

#[tokio::test]
async fn start_validate_and_delete_revisions_refuse_a_managed_flow() {
    let Some(f) = fx().await else { return };
    refused(
        common::post(
            &f.app,
            &url(&f, &format!("/flows/{}/executions", f.id)),
            f.user,
            serde_json::json!({}),
        )
        .await,
        "start",
    )
    .await;
    refused(
        common::delete(
            &f.app,
            &url(&f, &format!("/flows/{}/revisions?revisions=1", f.id)),
            f.user,
        )
        .await,
        "delete revisions",
    )
    .await;
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workflow.flow_versions WHERE flow_id = $1")
            .bind(f.id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 1, "the live version is still there");
}

#[tokio::test]
async fn a_managed_flow_is_listed_and_exported_nowhere() {
    let Some(f) = fx().await else { return };
    let r = common::get(&f.app, &url(&f, "/flows"), f.user).await;
    let b = common::json(r).await;
    assert!(!b.to_string().contains(&f.id.to_string()), "listed: {b}");
    let r = common::get(&f.app, &url(&f, "/flows/export/by-query"), f.user).await;
    assert!(r.status().is_success() || r.status().is_client_error());
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains(&f.job.to_string()),
        "the by-query export carries the hidden flow"
    );
    let r = common::post(
        &f.app,
        &url(&f, "/flows/export/by-ids"),
        f.user,
        serde_json::json!([f.id]),
    )
    .await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn egret_dbt_is_not_a_namespace_a_person_can_use() {
    let Some(f) = fx().await else { return };
    let mk = |ns: &str, id: &str| {
        format!("id: {id}\nnamespace: {ns}\ntasks:\n  - id: x\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n")
    };
    for ns in ["egret.dbt", "egret.dbt.sub"] {
        let r = common::post(
            &f.app,
            &url(&f, "/flows"),
            f.user,
            serde_json::json!({ "source": mk(ns, "mine") }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "create in {ns}");
    }
    // a lookalike is fine
    let r = common::post(
        &f.app,
        &url(&f, "/flows"),
        f.user,
        serde_json::json!({ "source": mk("egret.dbtx", "mine") }),
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let b = common::json(r).await;
    // renaming a person's flow into the namespace is refused as well
    let r = common::put(
        &f.app,
        &url(&f, &format!("/flows/{}", b["id"].as_str().unwrap())),
        f.user,
        serde_json::json!({ "source": mk("egret.dbt", "mine") }),
    )
    .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST, "rename into egret.dbt");
}

#[tokio::test]
async fn sync_puts_a_hand_switched_trigger_back() {
    let Some(f) = fx().await else { return };
    let port = HiddenJobFlows::new(f.db.clone());
    // A switch made behind the API's back: the row, and its copy on the trigger.
    sqlx::query("INSERT INTO workflow.disabled_triggers (flow_id, trigger_id, workspace_id) VALUES ($1, 'schedule', $2)")
        .bind(f.id)
        .bind(f.ws)
        .execute(&f.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE workflow.triggers SET disabled = true WHERE flow_id = $1")
        .bind(f.id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    // The source is unchanged, so only a drift check makes this sync do anything.
    port.sync(&spec(f.ws, f.job, true)).await.unwrap();
    let off: bool = sqlx::query_scalar("SELECT disabled FROM workflow.triggers WHERE flow_id = $1")
        .bind(f.id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workflow.disabled_triggers WHERE flow_id = $1")
            .bind(f.id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert!(!off, "the trigger is on again");
    assert_eq!(rows, 0, "the hand switch is gone");
    // and a trigger that lost its next date is given one
    sqlx::query("UPDATE workflow.triggers SET next_evaluation_date = NULL WHERE flow_id = $1")
        .bind(f.id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    port.sync(&spec(f.ws, f.job, true)).await.unwrap();
    let next: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT next_evaluation_date FROM workflow.triggers WHERE flow_id = $1")
            .bind(f.id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert!(next.is_some(), "the schedule is back on the queue");
}

#[tokio::test]
async fn the_hidden_schedule_never_catches_up_missed_ticks() {
    let Some(f) = fx().await else { return };
    let src: String = sqlx::query_scalar("SELECT source FROM workflow.flows WHERE id = $1")
        .bind(f.id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert!(
        src.contains("recoverMissedSchedules: NONE"),
        "a restart must not fire every tick it missed:\n{src}"
    );
}
