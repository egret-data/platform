//! R5 S4 B4: `egret.sheets` is egret's namespace and `io.egret.sheets.RefreshWorkbook` belongs to
//! the hidden flow of a workbook's refresh schedule alone. A flow a person writes is refused both
//! at every door (create, update, import, publish), as the dbt ones are (`dbt_managed_only_tasks`).
mod common;

use axum::http::StatusCode;
use egret_analytics_api::{RefreshFlowSpec, SheetRefreshFlowPort};
use egret_workflow::managed::SheetFlows;
use uuid::Uuid;

/// No wait in this file should take more than a few seconds. A broken schedule loop (the next
/// fire time a sync or a publish computes, QA S3 on B4) must fail the test inside a minute
/// rather than hang the suite.
const HANG: std::time::Duration = std::time::Duration::from_secs(60);

async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(HANG, f)
        .await
        .unwrap_or_else(|_| panic!("{what} did not finish within {HANG:?}: a schedule loop hangs"))
}

const OK: &str = "id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";

fn refresh_task(workbook: Uuid) -> String {
    format!("id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.egret.sheets.RefreshWorkbook\n    workbook: \"{workbook}\"\n")
}

fn nested_refresh_task(workbook: Uuid) -> String {
    format!(
        "id: mine\nnamespace: team.a\ntasks:\n  - id: outer\n    type: io.kestra.plugin.core.flow.Sequential\n    tasks:\n      - id: go\n        type: io.egret.sheets.RefreshWorkbook\n        workbook: \"{workbook}\"\n"
    )
}

fn subflow_into_sheets(ns: &str) -> String {
    format!("id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.kestra.plugin.core.flow.Subflow\n    namespace: {ns}\n    flowId: x\n")
}

fn in_namespace(ns: &str) -> String {
    format!("id: mine\nnamespace: {ns}\ntasks:\n  - id: go\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n")
}

struct Fx {
    db: egret_metastore::Db,
    app: common::App,
    ws: Uuid,
    user: egret_core::UserId,
}

async fn fx() -> Option<Fx> {
    let db = common::db().await?;
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    Some(Fx { db, app, ws, user })
}

async fn refused(r: axum::response::Response, what: &str) {
    let st = r.status();
    let b = common::json(r).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{what}: {b}");
    let text = b.to_string();
    assert!(
        text.contains("flow_system_managed") || text.contains("reserved"),
        "{what}: the message does not say why: {b}"
    );
}

async fn create(f: &Fx, source: &str) -> axum::response::Response {
    bounded(
        "create",
        common::post(
            &f.app,
            &format!("/api/ws/{}/workflows/flows", f.ws),
            f.user,
            serde_json::json!({ "source": source }),
        ),
    )
    .await
}

#[tokio::test]
async fn egret_sheets_is_not_a_persons_namespace() {
    let Some(f) = fx().await else { return };
    refused(create(&f, &in_namespace("egret.sheets")).await, "create").await;
    refused(
        create(&f, &in_namespace("egret.sheets.sub")).await,
        "create below",
    )
    .await;
    // Not a prefix match on the name alone.
    let ok = create(&f, &in_namespace("egret.sheetsy")).await;
    assert!(
        ok.status().is_success(),
        "a name that only starts like it is a person's: {}",
        ok.status()
    );
}

#[tokio::test]
async fn renaming_a_flow_into_egret_sheets_is_refused() {
    let Some(f) = fx().await else { return };
    let made = common::json(create(&f, OK).await).await;
    let id = made["id"].as_str().unwrap();
    let r = bounded(
        "put",
        common::put(
            &f.app,
            &format!("/api/ws/{}/workflows/flows/{id}", f.ws),
            f.user,
            serde_json::json!({ "source": in_namespace("egret.sheets") }),
        ),
    )
    .await;
    refused(r, "rename").await;
}

#[tokio::test]
async fn importing_into_egret_sheets_is_refused() {
    let Some(f) = fx().await else { return };
    let yaml = in_namespace("egret.sheets");
    let body = format!("--XB\r\nContent-Disposition: form-data; name=\"fileUpload\"; filename=\"f.yml\"\r\nContent-Type: application/x-yaml\r\n\r\n{yaml}\r\n--XB--\r\n");
    let r = bounded(
        "send_raw",
        common::send_raw(
            &f.app,
            "POST",
            &format!("/api/ws/{}/workflows/flows/import", f.ws),
            f.user,
            "multipart/form-data; boundary=XB",
            body.into_bytes(),
        ),
    )
    .await;
    let st = r.status();
    let b = common::json(r).await;
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow.flows WHERE workspace_id = $1 AND namespace = 'egret.sheets'",
    )
    .bind(f.ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 0, "import answered {st} {b} and stored the flow");
}

#[tokio::test]
async fn a_refresh_task_is_refused_in_a_user_flow_top_level_nested_and_through_a_subflow() {
    let Some(f) = fx().await else { return };
    let wb = Uuid::new_v4();
    refused(create(&f, &refresh_task(wb)).await, "top level").await;
    refused(create(&f, &nested_refresh_task(wb)).await, "nested").await;
    refused(
        create(&f, &subflow_into_sheets("egret.sheets")).await,
        "subflow into egret.sheets",
    )
    .await;
    refused(
        create(&f, &subflow_into_sheets("egret.sheets.x")).await,
        "subflow below egret.sheets",
    )
    .await;
}

#[tokio::test]
async fn update_refuses_to_add_a_refresh_task() {
    let Some(f) = fx().await else { return };
    let made = common::json(create(&f, OK).await).await;
    let id = made["id"].as_str().unwrap();
    let r = bounded(
        "put",
        common::put(
            &f.app,
            &format!("/api/ws/{}/workflows/flows/{id}", f.ws),
            f.user,
            serde_json::json!({ "source": refresh_task(Uuid::new_v4()) }),
        ),
    )
    .await;
    refused(r, "update").await;
}

/// A draft stored before the check existed (here: written by SQL) is caught at publish.
#[tokio::test]
async fn publish_refuses_a_stored_draft_with_a_refresh_task() {
    let Some(f) = fx().await else { return };
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO workflow.flows (id, workspace_id, namespace, flow_id, source, plan, created_by) \
         VALUES ($1, $2, 'team.a', 'mine', $3, '{}', $4)",
    )
    .bind(id)
    .bind(f.ws)
    .bind(refresh_task(Uuid::new_v4()))
    .bind(f.user.0)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let r = bounded(
        "post",
        common::post(
            &f.app,
            &format!("/api/ws/{}/workflows/flows/{id}/publish", f.ws),
            f.user,
            serde_json::json!({ "note": "x" }),
        ),
    )
    .await;
    refused(r, "publish").await;
}

fn spec(ws: Uuid, wb: Uuid, user: Uuid) -> RefreshFlowSpec {
    RefreshFlowSpec {
        workspace: ws,
        workbook: wb,
        cron: "0 8 * * *".into(),
        timezone: "Asia/Ho_Chi_Minh".into(),
        enabled: true,
        by: user,
    }
}

/// The hidden flow itself holds the task (it is the one place it may), is live, is invisible to
/// the flow API's writers, and is never taken over from a person's own flow of the same name.
#[tokio::test]
async fn the_hidden_flow_holds_the_task_and_a_person_cannot_change_it() {
    let Some(f) = fx().await else { return };
    let flows = SheetFlows::new(f.db.clone());
    let wb = Uuid::new_v4();
    bounded("sync", flows.sync(spec(f.ws, wb, f.user.0)))
        .await
        .unwrap();
    let (id, ns, managed, state): (Uuid, String, Option<String>, String) = sqlx::query_as(
        "SELECT id, namespace, managed_by, state FROM workflow.flows WHERE workspace_id = $1",
    )
    .bind(f.ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        (ns.as_str(), managed.as_deref(), state.as_str()),
        ("egret.sheets", Some("sheets"), "live")
    );
    let r = bounded(
        "put",
        common::put(
            &f.app,
            &format!("/api/ws/{}/workflows/flows/{id}", f.ws),
            f.user,
            serde_json::json!({ "source": OK }),
        ),
    )
    .await;
    assert_eq!(
        r.status(),
        StatusCode::CONFLICT,
        "a person edits the hidden flow"
    );
}

#[tokio::test]
async fn a_persons_flow_of_the_same_name_is_never_taken_over() {
    let Some(f) = fx().await else { return };
    let wb = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, created_by) \
         VALUES ($1, 'egret.sheets', $2, 'x', '{}', $3)",
    )
    .bind(f.ws)
    .bind(format!("refresh-{wb}"))
    .bind(f.user.0)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let err = bounded(
        "sync",
        SheetFlows::new(f.db.clone()).sync(spec(f.ws, wb, f.user.0)),
    )
    .await
    .unwrap_err();
    assert!(err.contains("not managed by sheets"), "{err}");
}
