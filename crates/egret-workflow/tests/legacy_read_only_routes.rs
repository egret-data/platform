//! #1236: the legacy workflow management API is read-only.
//!
//! `egret-server::build_router` wraps the `/api` workflow group with
//! [`egret_workflow::legacy_read_only_guard`]. These tests mount the same
//! guard on the same router (`common::App::with_legacy_read_only_guard`), so
//! they are caller-level: real HTTP, a real `CedarPdp`, a real Postgres.
//!
//! Requires `DATABASE_URL` (the same convention as every DB-gated suite).

mod common;

use axum::http::StatusCode;
use egret_core::UserId;
use egret_metastore::Db;
use egret_workflow::routes::TriggerFlags;
use serde_json::{json, Value};
use uuid::Uuid;

const SCHEDULE: &str = "io.kestra.plugin.core.trigger.Schedule";

const FLAGS: TriggerFlags = TriggerFlags {
    scheduler_enabled: true,
    worker_enabled: false,
    webhooks_enabled: true,
};

fn src(id: &str, triggers: &str) -> String {
    format!(
        "id: {id}\nnamespace: wf.readonly\ntriggers:\n{triggers}tasks:\n  \
         - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    )
}

fn schedule(id: &str) -> String {
    format!("  - id: {id}\n    type: {SCHEDULE}\n    cron: \"*/1 * * * *\"\n")
}

fn plain(id: &str) -> String {
    format!(
        "id: {id}\nnamespace: wf.readonly\ntasks:\n  \
         - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    )
}

async fn manager(db: &Db) -> (Uuid, UserId) {
    let (ws, user) = common::seed_workspace(db).await;
    common::grant(db, ws, user, &["workflow:read", "workflow:manage"]).await;
    (ws, user)
}

async fn guarded_app(db: &Db) -> common::App {
    common::app_with_trigger_flags(db, FLAGS)
        .await
        .with_legacy_read_only_guard()
}

async fn insert_execution(
    db: &Db,
    ws: Uuid,
    flow: Option<Uuid>,
    state: &str,
    source: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO workflow.executions \
           (workspace_id, flow_id, namespace, flow_key, source, state, history, inputs) \
         VALUES ($1, $2, 'wf.readonly', 'frozen', $3, $4, $5, '{}'::jsonb) RETURNING id",
    )
    .bind(ws)
    .bind(flow)
    .bind(source)
    .bind(state)
    .bind(json!(["CREATED", state]))
    .fetch_one(&db.pool)
    .await
    .expect("insert execution")
}

async fn insert_task_run(db: &Db, execution: Uuid, task_id: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO workflow.task_runs \
           (execution_id, run_ix, task_ix, task_id, type_id, state, history, attempts) \
         VALUES ($1, 0, 0, $2, 'io.kestra.plugin.core.log.Log', 'SUCCESS', \
                 '[\"CREATED\",\"RUNNING\",\"SUCCESS\"]'::jsonb, '[{}]'::jsonb) RETURNING id",
    )
    .bind(execution)
    .bind(task_id)
    .fetch_one(&db.pool)
    .await
    .expect("insert task run")
}

async fn refused(
    app: &common::App,
    ws: Uuid,
    user: UserId,
    method: &str,
    path: &str,
    body: Value,
) -> Value {
    let full = format!("/api/ws/{ws}/workflows{path}");
    let res = match method {
        "POST" => common::post(app, &full, user, body).await,
        "PUT" => common::put(app, &full, user, body).await,
        "DELETE" => {
            let bytes = body.to_string().into_bytes();
            common::send_raw(app, "DELETE", &full, user, "application/json", bytes).await
        }
        other => panic!("unsupported method {other}"),
    };
    let status = res.status();
    let body = common::json(res).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
    assert_eq!(body["code"], json!("legacy_workflows_read_only"), "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("read-only"),
        "{body}"
    );
    body
}

#[tokio::test]
async fn every_blocked_write_family_answers_the_read_only_code() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = manager(&db).await;
    let app = guarded_app(&db).await;

    // One entry per route family: flows, trash, bulk flows, import/source
    // edits, publish, revisions, run, execution actions, task runs, labels,
    // logs, status, bulk execution actions, namespace files and KV, backfills.
    for (method, path) in [
        ("POST", "/flows"),
        ("PUT", "/flows/f1"),
        ("DELETE", "/flows/f1"),
        ("POST", "/flows/f1/restore"),
        ("DELETE", "/flows/f1/permanent"),
        ("POST", "/flows/enable/by-ids"),
        ("POST", "/flows/disable/by-query"),
        ("POST", "/flows/delete/by-ids"),
        ("POST", "/flows/delete/by-query"),
        ("POST", "/flows/import"),
        ("POST", "/flows/source/replace"),
        ("POST", "/flows/source/replace/line"),
        ("POST", "/flows/f1/publish"),
        ("DELETE", "/flows/f1/revisions"),
        ("POST", "/flows/f1/executions"),
        ("DELETE", "/executions/e1"),
        ("POST", "/executions/e1/pause"),
        ("POST", "/executions/e1/resume"),
        ("POST", "/executions/e1/replay"),
        ("POST", "/executions/e1/restart"),
        ("POST", "/executions/e1/force-run"),
        ("POST", "/executions/e1/status"),
        ("POST", "/executions/e1/labels"),
        ("POST", "/executions/e1/task-runs/r1/state"),
        ("DELETE", "/executions/e1/logs"),
        ("POST", "/executions/change-status/by-ids"),
        ("POST", "/executions/change-status/by-query"),
        ("DELETE", "/executions/by-ids"),
        ("DELETE", "/executions/by-query"),
        ("POST", "/executions/restart/by-ids"),
        ("POST", "/executions/replay/by-query"),
        ("POST", "/executions/pause/by-ids"),
        ("POST", "/executions/force-run/by-query"),
        ("POST", "/executions/resume/by-ids"),
        ("POST", "/executions/labels/by-query"),
        ("POST", "/namespaces/ns/files"),
        ("PUT", "/namespaces/ns/files"),
        ("DELETE", "/namespaces/ns/files"),
        ("POST", "/namespaces/ns/files/directory"),
        ("DELETE", "/namespaces/ns/kv"),
        ("PUT", "/namespaces/ns/kv/inheritance"),
        ("DELETE", "/namespaces/ns/kv/inheritance"),
        ("PUT", "/namespaces/ns/kv/key"),
        ("DELETE", "/namespaces/ns/kv/key"),
        ("POST", "/flows/f1/triggers/t1/backfill"),
    ] {
        refused(&app, ws, user, method, path, json!({})).await;
    }

    let flows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workflow.flows WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(flows, 0, "a refused write created a flow");
}

#[tokio::test]
async fn refused_writes_leave_a_real_flow_and_execution_unchanged() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = manager(&db).await;
    let flow = common::seed_flow(&db, ws, user, &src("kept", &schedule("sched")), "draft").await;
    let exec = insert_execution(&db, ws, Some(flow), "RUNNING", &plain("kept")).await;
    let app = guarded_app(&db).await;

    let flow_before: serde_json::Value =
        sqlx::query_scalar("SELECT row_to_json(f) FROM workflow.flows f WHERE f.id = $1")
            .bind(flow)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let exec_before: serde_json::Value =
        sqlx::query_scalar("SELECT row_to_json(e) FROM workflow.executions e WHERE e.id = $1")
            .bind(exec)
            .fetch_one(&db.pool)
            .await
            .unwrap();

    refused(
        &app,
        ws,
        user,
        "DELETE",
        &format!("/flows/{flow}"),
        json!({}),
    )
    .await;
    refused(
        &app,
        ws,
        user,
        "POST",
        &format!("/executions/{exec}/pause"),
        json!({}),
    )
    .await;

    let flow_after: serde_json::Value =
        sqlx::query_scalar("SELECT row_to_json(f) FROM workflow.flows f WHERE f.id = $1")
            .bind(flow)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let exec_after: serde_json::Value =
        sqlx::query_scalar("SELECT row_to_json(e) FROM workflow.executions e WHERE e.id = $1")
            .bind(exec)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        flow_after, flow_before,
        "the refused delete changed the flow"
    );
    assert_eq!(
        exec_after, exec_before,
        "the refused pause changed the execution"
    );
}

#[tokio::test]
async fn kept_actions_still_succeed() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = manager(&db).await;
    let flow = common::seed_flow(&db, ws, user, &src("f1", &schedule("sched")), "draft").await;
    let app = guarded_app(&db).await;

    // Trigger enable/disable, single and bulk.
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{flow}/triggers/sched/disabled"),
        user,
        json!({"disabled": true, "recover_missed": false}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/triggers/disabled"),
        user,
        json!({"triggers": [{"flow_id": flow, "trigger_id": "sched"}], "disabled": false}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );

    // Kill a running execution, single and bulk.
    let running = insert_execution(&db, ws, Some(flow), "RUNNING", &plain("f1")).await;
    let res = common::post_no_body(
        &app,
        &format!("/api/ws/{ws}/workflows/executions/{running}/kill"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    let running2 = insert_execution(&db, ws, Some(flow), "RUNNING", &plain("f1")).await;
    let res = common::send_raw(
        &app,
        "DELETE",
        &format!("/api/ws/{ws}/workflows/executions/kill/by-ids"),
        user,
        "application/json",
        json!({"ids": [running2]}).to_string().into_bytes(),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );

    // Unqueue a queued execution, single and bulk.
    let queued = insert_execution(&db, ws, Some(flow), "QUEUED", &plain("f1")).await;
    let res = common::post_no_body(
        &app,
        &format!("/api/ws/{ws}/workflows/executions/{queued}/unqueue"),
        user,
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
    let queued2 = insert_execution(&db, ws, Some(flow), "QUEUED", &plain("f1")).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/executions/unqueue/by-ids"),
        user,
        json!({"ids": [queued2]}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );

    // Backfill pause, resume and delete, single; then bulk pause and delete.
    let next: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT next_evaluation_date FROM workflow.triggers \
          WHERE flow_id = $1 AND trigger_id = 'sched'",
    )
    .bind(flow)
    .fetch_one(&db.pool)
    .await
    .expect("the schedule's next date");
    let start = next - chrono::Duration::minutes(2);
    common::stage_backfill(
        &db,
        flow,
        "sched",
        (start, next - chrono::Duration::minutes(1)),
        start,
        2,
        json!({}),
        json!([]),
    )
    .await;
    let bf = format!("/api/ws/{ws}/workflows/flows/{flow}/triggers/sched/backfill");
    let res = common::put(&app, &format!("{bf}/paused"), user, json!({"paused": true})).await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
    let res = common::put(
        &app,
        &format!("{bf}/paused"),
        user,
        json!({"paused": false}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
    let res = common::delete(&app, &bf, user).await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );

    // Bulk backfill pause and delete (no backfill left: per-entry answers,
    // still an allowed call that reaches the handler).
    let refs = json!([{"flow_id": flow, "trigger_id": "sched"}]);
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/triggers/backfill/paused"),
        user,
        json!({"triggers": refs.clone(), "paused": true}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/triggers/backfill/delete"),
        user,
        json!({"triggers": refs}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );

    // Read-only POSTs: validate, graph, eval, export and latest.
    let source = plain("f1");
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/validate"),
        user,
        json!({"source": source}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/graph"),
        user,
        json!({"source": source}),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );

    let exec = insert_execution(&db, ws, Some(flow), "SUCCESS", &source).await;
    let trid = insert_task_run(&db, exec, "a").await;
    for path in [
        format!("/api/ws/{ws}/workflows/executions/{exec}/eval"),
        format!("/api/ws/{ws}/workflows/executions/{exec}/task-runs/{trid}/eval"),
    ] {
        let res = common::send_raw(
            &app,
            "POST",
            &path,
            user,
            "text/plain",
            b"{{ 1 + 1 }}".to_vec(),
        )
        .await;
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "{path}: {:?}",
            common::json(res).await
        );
    }
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/export/by-ids"),
        user,
        json!([flow]),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/executions/latest"),
        user,
        json!([{"namespace": "wf.readonly", "id": "f1"}]),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{:?}",
        common::json(res).await
    );
}

#[tokio::test]
async fn internal_engine_paths_still_write() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = manager(&db).await;
    let app = guarded_app(&db).await;
    let source = src("internal", &schedule("sched"));

    // The repository (what the dbt pipelines runtime and seeds call) writes.
    let flow = common::seed_flow(&db, ws, user, &source, "draft").await;
    let flows: i64 = sqlx::query_scalar("SELECT count(*) FROM workflow.flows WHERE id = $1")
        .bind(flow)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(flows, 1);
    let triggers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow.triggers WHERE flow_id = $1 AND trigger_id = 'sched'",
    )
    .bind(flow)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        triggers, 1,
        "FlowRepo::create's scheduler sync wrote no trigger"
    );

    // The worker's start path (scheduler, dbt runtime, subflows) writes.
    let exec =
        egret_workflow::worker::start_execution(&db.pool, ws, Some(flow), &source, json!({}))
            .await
            .expect("internal start writes an execution");
    let execs: i64 = sqlx::query_scalar("SELECT count(*) FROM workflow.executions WHERE id = $1")
        .bind(exec)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(execs, 1);

    // And a blocked HTTP write is still refused in the same workspace.
    refused(
        &app,
        ws,
        user,
        "POST",
        "/flows",
        json!({"source": plain("http")}),
    )
    .await;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workflow.flows WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(count, 1, "the HTTP write created a second flow");
}
