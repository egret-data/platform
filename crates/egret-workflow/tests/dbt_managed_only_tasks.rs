//! `io.egret.dbt.RunJob` and a `Subflow` into `egret.dbt` belong to egret's own flow of a dbt
//! job. A flow a person writes is refused them at every door (create, update, import, publish),
//! with the same `400` as any other refused task, so `workflow:manage` never stands in for
//! `dbt:job:run`.
mod common;

use axum::http::StatusCode;
use uuid::Uuid;

const OK: &str = "id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";

fn run_job(job: Uuid) -> String {
    format!("id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.egret.dbt.RunJob\n    job: \"{job}\"\n")
}

fn subflow_into_hidden() -> String {
    "id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.kestra.plugin.core.flow.Subflow\n    namespace: egret.dbt.sub\n    flowId: x\n".to_string()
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
    assert!(
        b.to_string().contains("flow_system_managed"),
        "{what}: the message does not say why: {b}"
    );
}

async fn create(f: &Fx, source: &str) -> axum::response::Response {
    common::post(
        &f.app,
        &format!("/api/ws/{}/workflows/flows", f.ws),
        f.user,
        serde_json::json!({ "source": source }),
    )
    .await
}

#[tokio::test]
async fn create_refuses_a_run_job_task_and_a_subflow_into_egret_dbt() {
    let Some(f) = fx().await else { return };
    refused(create(&f, &run_job(Uuid::new_v4())).await, "RunJob").await;
    refused(create(&f, &subflow_into_hidden()).await, "Subflow").await;
}

#[tokio::test]
async fn update_refuses_to_add_a_run_job_task() {
    let Some(f) = fx().await else { return };
    let made = common::json(create(&f, OK).await).await;
    let id = made["id"].as_str().unwrap();
    let r = common::put(
        &f.app,
        &format!("/api/ws/{}/workflows/flows/{id}", f.ws),
        f.user,
        serde_json::json!({ "source": run_job(Uuid::new_v4()) }),
    )
    .await;
    refused(r, "update").await;
}

#[tokio::test]
async fn import_refuses_a_run_job_task() {
    let Some(f) = fx().await else { return };
    let yaml = run_job(Uuid::new_v4());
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
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow.flows WHERE workspace_id = $1 AND namespace = 'team.a'",
    )
    .bind(f.ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(n, 0, "import answered {st} {b} and stored the flow");
    assert!(b.to_string().contains("flow_system_managed"), "{st} {b}");
}

/// A draft stored before the check existed (here: written by SQL) is caught at publish.
#[tokio::test]
async fn publish_refuses_a_stored_draft_with_a_run_job_task() {
    let Some(f) = fx().await else { return };
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO workflow.flows (id, workspace_id, namespace, flow_id, source, plan, created_by) \
         VALUES ($1, $2, 'team.a', 'mine', $3, '{}', $4)",
    )
    .bind(id)
    .bind(f.ws)
    .bind(run_job(Uuid::new_v4()))
    .bind(f.user.0)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let r = common::post(
        &f.app,
        &format!("/api/ws/{}/workflows/flows/{id}/publish", f.ws),
        f.user,
        serde_json::json!({ "note": "x" }),
    )
    .await;
    refused(r, "publish").await;
}
