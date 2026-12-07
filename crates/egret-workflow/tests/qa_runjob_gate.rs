//! QA PoC (re-review of #1029): `io.egret.dbt.RunJob` is a *publishable* task type, so any author
//! with only `workflow:manage` can publish a flow of their own that runs ANY dbt job of the
//! workspace (`start_scheduled` checks no permission and runs as the job's run-as principal),
//! bypassing `dbt:job:run`. The same through a `Subflow` aimed at the hidden flow. Red until
//! fixed (refuse the type outside `managed::NAMESPACE`, or check `dbt:job:run`).
mod common;

use axum::http::StatusCode;
use egret_dbt_api::ports::{JobFlowPort, JobFlowSpec};
use egret_workflow::managed::HiddenJobFlows;
use uuid::Uuid;

async fn create_and_publish(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    source: String,
) -> (StatusCode, StatusCode) {
    let created = common::post(
        app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": source }),
    )
    .await;
    let c = created.status();
    if !c.is_success() {
        return (c, StatusCode::NOT_FOUND);
    }
    let id = common::json(created).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let p = common::post(
        app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/publish"),
        user,
        serde_json::json!({ "note": "x" }),
    )
    .await;
    (c, p.status())
}

#[tokio::test]
async fn poc_an_author_cannot_publish_a_flow_that_runs_a_dbt_job() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    // No dbt permission at all.
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let job = Uuid::new_v4();
    let src = format!(
        "id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.egret.dbt.RunJob\n    job: \"{job}\"\n"
    );
    let (c, p) = create_and_publish(&app, ws, user, src).await;
    assert!(
        !(c.is_success() && p.is_success()),
        "a workflow:manage author published a flow that runs dbt job {job} (create {c}, publish {p})"
    );
}

#[tokio::test]
async fn poc_an_author_cannot_publish_a_subflow_into_the_hidden_flow() {
    let Some(db) = common::db().await else { return };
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
    let app = common::app(&db).await;
    let src = format!(
        "id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.kestra.plugin.core.flow.Subflow\n    namespace: egret.dbt\n    flowId: job-{job}\n    wait: true\n"
    );
    let (c, p) = create_and_publish(&app, ws, user, src).await;
    assert!(
        !(c.is_success() && p.is_success()),
        "a workflow:manage author published a Subflow into the hidden flow of job {job} (create {c}, publish {p})"
    );
}
