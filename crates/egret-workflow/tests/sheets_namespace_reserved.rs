//! After Airflow A1 the Sheets managed flow is gone, but `egret.sheets` stays a reserved
//! namespace until A2 removes user workflows, and the removed task type is unknown.

mod common;

use axum::http::StatusCode;
use uuid::Uuid;

fn in_namespace(ns: &str) -> String {
    format!("id: mine\nnamespace: {ns}\ntasks:\n  - id: go\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n")
}

fn removed_task() -> String {
    "id: mine\nnamespace: team.a\ntasks:\n  - id: go\n    type: io.egret.sheets.RefreshWorkbook\n    workbook: \"00000000-0000-0000-0000-000000000000\"\n".to_string()
}

struct Fx {
    app: common::App,
    ws: Uuid,
    user: egret_core::UserId,
}

async fn fx() -> Option<Fx> {
    let db = common::db().await?;
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    Some(Fx { app, ws, user })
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
async fn egret_sheets_is_still_a_reserved_namespace_for_a_person() {
    let Some(f) = fx().await else { return };
    let r = create(&f, &in_namespace("egret.sheets")).await;
    let st = r.status();
    let b = common::json(r).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");
    assert!(b.to_string().contains("reserved"), "says why: {b}");
    let r = create(&f, &in_namespace("egret.sheets.sub")).await;
    let st = r.status();
    let b = common::json(r).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");
}

#[tokio::test]
async fn the_refresh_task_type_is_unknown_and_gives_400() {
    let Some(f) = fx().await else { return };
    // The draft can be saved and names the type as unknown; publishing gives 400.
    let r = create(&f, &removed_task()).await;
    let created = common::json(r).await;
    assert!(
        created["validation"]["errors"]
            .to_string()
            .contains("unknown_task_type"),
        "the type is unknown: {created}"
    );
    let id = created["id"].as_str().expect("flow id");
    let r = common::post(
        &f.app,
        &format!("/api/ws/{}/workflows/flows/{id}/publish", f.ws),
        f.user,
        serde_json::json!({ "note": "x" }),
    )
    .await;
    let st = r.status();
    let b = common::json(r).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");
    assert!(
        b.to_string().contains("io.egret.sheets.RefreshWorkbook"),
        "the refusal names the task type: {b}"
    );
}
