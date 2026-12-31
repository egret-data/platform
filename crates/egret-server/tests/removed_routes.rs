//! The workflow API and the anonymous webhook routes are gone (plan A2). Only
//! the hidden flows of dbt remain, and no HTTP route reaches the engine.
//!
//! `egret-server` no longer depends on the engine crate, so nothing can mount
//! one of these. A path no route serves answers from the fallback, while a
//! mounted route answers with something else (the control).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use egret_server::{build_router, AppState};
use tower::ServiceExt;

const ID: &str = "00000000-0000-0000-0000-000000000000";

fn app() -> Router {
    build_router(AppState::without_db().with_sheets_api(Default::default()))
}

async fn status(app: &Router, method: &str, path: &str) -> StatusCode {
    let request = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).expect("a method"))
        .uri(path)
        // A matching double-submit pair, so the CSRF layer does not answer
        // for a route that is not there.
        .header("cookie", "egret_session=s; egret_csrf=c1")
        .header("x-egret-csrf", "c1")
        .body(Body::empty())
        .expect("a request");
    app.clone()
        .oneshot(request)
        .await
        .expect("the router is infallible")
        .status()
}

fn gone(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
    )
}

#[tokio::test]
async fn no_workflow_route_exists() {
    // Control: a route that is mounted is told apart from one that is not.
    let app = app();
    let kept = status(&app, "GET", "/api/v1/ws/ws1/sheets").await;
    assert!(!gone(kept), "control: {kept}");

    let mut served = Vec::new();
    for (method, path) in WORKFLOW_OPERATIONS {
        let answer = status(&app, method, path).await;
        if !gone(answer) {
            served.push(format!("{method} {path} -> {answer}"));
        }
    }
    assert!(served.is_empty(), "still served:\n{}", served.join("\n"));
}

#[tokio::test]
async fn no_webhook_route_exists() {
    let app = app();
    let path = format!("/workflows/v1/{ID}/executions/webhook/ns/flow/key");
    for method in ["GET", "POST", "PUT"] {
        for path in [path.clone(), format!("{path}/more")] {
            let answer = status(&app, method, &path).await;
            assert!(gone(answer), "{method} {path} -> {answer}");
        }
    }
}

#[test]
fn openapi_has_no_workflow_path() {
    let doc = serde_json::to_value(egret_server::openapi_doc()).expect("serialize");
    let paths = doc["paths"].as_object().expect("paths");
    assert!(
        paths.keys().any(|p| p.contains("/dbt/")),
        "control: the document has paths"
    );
    let left: Vec<&String> = paths.keys().filter(|p| p.contains("/workflows")).collect();
    assert!(left.is_empty(), "{left:?}");
    for (path, item) in paths {
        for operation in item.as_object().expect("a path item").values() {
            let tags = operation["tags"].to_string();
            assert!(!tags.contains("\"workflow\""), "{path}: {tags}");
        }
    }
}

/// Every operation the OpenAPI document listed under `/workflows` before the
/// removal.
#[rustfmt::skip]
const WORKFLOW_OPERATIONS: &[(&str, &str)] = &[
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/by-ids"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/change-status/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/change-status/by-query"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/export.csv"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/force-run/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/force-run/by-query"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/kill/by-ids"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/kill/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/labels/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/labels/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/latest"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/namespaces"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/namespaces/00000000-0000-0000-0000-000000000000/flows"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/namespaces/00000000-0000-0000-0000-000000000000/flows/00000000-0000-0000-0000-000000000000/average-duration"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/pause/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/pause/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/replay/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/replay/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/restart/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/restart/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/resume/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/resume/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/unqueue/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/unqueue/by-query"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/eval"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/file"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/file/metas"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/file/preview"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/follow"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/force-run"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/graph"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/kill"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/labels"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/logs"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/logs"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/logs/download"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/logs/follow"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/pause"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/replay"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/restart"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/resume"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/resume/validate"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/status"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/task-runs/00000000-0000-0000-0000-000000000000/eval"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/task-runs/00000000-0000-0000-0000-000000000000/state"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/executions/00000000-0000-0000-0000-000000000000/unqueue"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/delete/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/delete/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/disable/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/disable/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/enable/by-ids"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/enable/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/export/by-ids"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/export/by-query"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/graph"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/import"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/source"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/source/replace"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/source/replace/line"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/source/replace/preview"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/validate"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/validate/task"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/validate/trigger"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/executions"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/executions/validate"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/graph"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/permanent"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/publish"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/restore"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/revisions"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/triggers"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/triggers/00000000-0000-0000-0000-000000000000/backfill"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/triggers/00000000-0000-0000-0000-000000000000/backfill"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/triggers/00000000-0000-0000-0000-000000000000/backfill/paused"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/triggers/00000000-0000-0000-0000-000000000000/disabled"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/validate"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/versions"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/flows/00000000-0000-0000-0000-000000000000/versions/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/metrics/aggregates/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/metrics/aggregates/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/metrics/executions/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/metrics/names/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/metrics/names/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/metrics/tasks/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/dependencies"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files/directory"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files/directory"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files/export"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files/revisions"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files/search"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/files/stats"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv/inheritance"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv/inheritance"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv/inheritance"),
    ("DELETE", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv/00000000-0000-0000-0000-000000000000"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv/00000000-0000-0000-0000-000000000000"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/namespaces/00000000-0000-0000-0000-000000000000/kv/00000000-0000-0000-0000-000000000000/revisions"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/schema"),
    ("GET", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/triggers"),
    ("POST", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/triggers/backfill/delete"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/triggers/backfill/paused"),
    ("PUT", "/api/ws/00000000-0000-0000-0000-000000000000/workflows/triggers/disabled"),
];
