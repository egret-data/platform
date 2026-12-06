//! QA PoC (review of #1029): paths that change or reveal the hidden flow of a dbt job
//! without the `409 flow_system_managed` the spec asks for (case 23). Red until fixed.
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
    id: String,
    job: Uuid,
}

async fn fx() -> Option<Fx> {
    let db = common::db().await?;
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let job = Uuid::new_v4();
    HiddenJobFlows::new(db.clone())
        .sync(&JobFlowSpec {
            workspace: ws,
            job,
            cron: "*/5 * * * *".into(),
            timezone: "UTC".into(),
            enabled: true,
            by: None,
        })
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
        id: id.to_string(),
        job,
    })
}

async fn code(res: axum::response::Response) -> (StatusCode, Option<String>) {
    let st = res.status();
    let b = common::json(res).await;
    (st, b["code"].as_str().map(str::to_string))
}

async fn source(f: &Fx) -> String {
    sqlx::query_scalar("SELECT source FROM workflow.flows WHERE id = $1::uuid")
        .bind(&f.id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

const SYS: (StatusCode, Option<&str>) = (StatusCode::CONFLICT, Some("flow_system_managed"));

#[tokio::test]
async fn poc_switching_the_schedule_trigger_off_is_refused() {
    let Some(f) = fx().await else { return };
    let r = common::put(
        &f.app,
        &format!(
            "/api/ws/{}/workflows/flows/{}/triggers/schedule/disabled",
            f.ws, f.id
        ),
        f.user,
        serde_json::json!({ "disabled": true }),
    )
    .await;
    let (st, c) = code(r).await;
    let off: bool =
        sqlx::query_scalar("SELECT disabled FROM workflow.triggers WHERE workspace_id = $1")
            .bind(f.ws)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(
        (st, c.as_deref()),
        SYS,
        "trigger switch answered {st}; trigger disabled={off}"
    );
}

#[tokio::test]
async fn poc_source_replace_by_ids_is_refused() {
    let Some(f) = fx().await else { return };
    let before = source(&f).await;
    let r = common::post(&f.app, &format!("/api/ws/{}/workflows/flows/source/replace", f.ws), f.user,
        serde_json::json!({ "query": "recoverMissedSchedules: NONE", "replacement": "recoverMissedSchedules: ALL", "ids": [f.id] })).await;
    let st = r.status();
    let body = common::json(r).await;
    assert_eq!(
        source(&f).await,
        before,
        "replace answered {st} {body}: the source of a managed flow changed"
    );
}

#[tokio::test]
async fn poc_import_over_the_managed_name_is_refused() {
    let Some(f) = fx().await else { return };
    let before = source(&f).await;
    let yaml = format!(
        "id: job-{}\nnamespace: egret.dbt\ntasks:\n  - id: x\n    type: core.log\n",
        f.job
    );
    let body = format!("--XB\r\nContent-Disposition: form-data; name=\"fileUpload\"; filename=\"f.yml\"\r\nContent-Type: application/x-yaml\r\n\r\n{yaml}\r\n--XB--\r\n");
    let r = common::send_raw(
        &f.app,
        "POST",
        &format!("/api/ws/{}/workflows/flows/import", f.ws),
        f.user,
        "multipart/form-data; boundary=XB",
        body.into_bytes(),
    )
    .await;
    let st = r.status();
    let b = common::json(r).await;
    assert_eq!(
        source(&f).await,
        before,
        "import answered {st} {b}: the managed flow was overwritten"
    );
}

#[tokio::test]
async fn poc_a_person_cannot_squat_the_hidden_flow_name() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let job = Uuid::new_v4();
    let yaml =
        format!("id: job-{job}\nnamespace: egret.dbt\ntasks:\n  - id: x\n    type: core.log\n");
    let r = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": yaml }),
    )
    .await;
    let st = r.status();
    let sync = HiddenJobFlows::new(db.clone())
        .sync(&JobFlowSpec {
            workspace: ws,
            job,
            cron: "*/5 * * * *".into(),
            timezone: "UTC".into(),
            enabled: true,
            by: None,
        })
        .await;
    assert!(
        st.is_client_error() || sync.is_ok(),
        "create in namespace egret.dbt answered {st}; the job's schedule then fails: {sync:?}"
    );
}

#[tokio::test]
async fn poc_manual_start_of_the_hidden_flow() {
    let Some(f) = fx().await else { return };
    let r = common::post(
        &f.app,
        &format!("/api/ws/{}/workflows/flows/{}/executions", f.ws, f.id),
        f.user,
        serde_json::json!({}),
    )
    .await;
    let (st, _) = code(r).await;
    assert!(
        st.is_client_error(),
        "manual start of a managed flow answered {st}"
    );
}

#[tokio::test]
async fn poc_export_by_ids_does_not_reveal_it() {
    let Some(f) = fx().await else { return };
    let r = common::post(
        &f.app,
        &format!("/api/ws/{}/workflows/flows/export/by-ids", f.ws),
        f.user,
        serde_json::json!([f.id]),
    )
    .await;
    assert!(
        r.status().is_client_error(),
        "export by id of a managed flow answered {}",
        r.status()
    );
}

#[tokio::test]
async fn poc_bulk_enable_disable_by_ids_are_refused() {
    let Some(f) = fx().await else { return };
    for op in ["enable", "disable", "delete"] {
        let r = common::post(
            &f.app,
            &format!("/api/ws/{}/workflows/flows/{op}/by-ids", f.ws),
            f.user,
            serde_json::json!([f.id]),
        )
        .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "bulk {op}");
    }
}
