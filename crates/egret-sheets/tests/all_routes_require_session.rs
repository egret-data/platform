//! QA B1 follow-up: every sheets route runs the workspace auth extractor,
//! including the routes that stay `501 not_implemented` for B4/B6.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::Value;
use tower::ServiceExt;

const ID: &str = "00000000-0000-0000-0000-000000000001";

const ROUTES: &[(&str, &str)] = &[
    ("GET", "/v1/ws/ws1/sheets"),
    ("POST", "/v1/ws/ws1/sheets"),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001",
    ),
    (
        "PUT",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001",
    ),
    (
        "DELETE",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/duplicate",
    ),
    (
        "PATCH",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/folder",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/bookmark",
    ),
    (
        "DELETE",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/bookmark",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/trash",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/restore",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/versions",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/versions/1",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/versions/1/restore",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/open",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/window",
    ),
    (
        "DELETE",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/window-build",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/count",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/summary",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/edge",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/refresh",
    ),
    // S2 (B1 stubs until B5/B6): still behind the workspace auth extractor.
    ("GET", "/v1/ws/ws1/sheets/functions"),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/formula/check",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/cells",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/cells/read",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/extract/preview",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/cells/format-view",
    ),
    // S3 (B1 stubs until B3/B6/B8).
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/viz/run",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/viz/drill",
    ),
    // G4 (T3 stub until T5).
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/pivots/run",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/dashboards",
    ),
    // S4 (B1 stubs until B3/B4/B6/B9/B11).
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/refresh",
    ),
    (
        "PUT",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/refresh",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/refresh/run",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/export",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/exports/00000000-0000-0000-0000-000000000002",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/exports/00000000-0000-0000-0000-000000000002/file",
    ),
    (
        "DELETE",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/exports/00000000-0000-0000-0000-000000000002",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/imports",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/imports/00000000-0000-0000-0000-000000000002",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/imports/00000000-0000-0000-0000-000000000002/commit",
    ),
    (
        "DELETE",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/imports/00000000-0000-0000-0000-000000000002",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/schedules",
    ),
    // S5 (B1 stubs until B2–B8).
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit?client=00000000-0000-0000-0000-000000000002",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/start",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/renew",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/release",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/take-over",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/move-here",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/requests",
    ),
    (
        "DELETE",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/requests/00000000-0000-0000-0000-000000000002",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/edit/requests/00000000-0000-0000-0000-000000000002/answer",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/presence",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/stream?client=00000000-0000-0000-0000-000000000002",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments/00000000-0000-0000-0000-000000000002",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments/00000000-0000-0000-0000-000000000002/replies",
    ),
    (
        "PUT",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments/00000000-0000-0000-0000-000000000002/replies/00000000-0000-0000-0000-000000000003",
    ),
    (
        "DELETE",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments/00000000-0000-0000-0000-000000000002/replies/00000000-0000-0000-0000-000000000003",
    ),
    (
        "PUT",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments/00000000-0000-0000-0000-000000000002/resolved",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/comments/rows?object=o&session=s",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tables/iceberg.sales.orders/row-key",
    ),
    (
        "PUT",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tables/iceberg.sales.orders/row-key",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/mention-candidates?q=a",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/mention-candidates",
    ),
    (
        "GET",
        "/v1/ws/ws1/sheets/mentions",
    ),
    (
        "POST",
        "/v1/ws/ws1/sheets/mentions/read",
    ),
];

#[tokio::test]
async fn every_sheets_route_without_a_session_returns_401() {
    assert_eq!(
        ROUTES.len(),
        68,
        "precondition: 18 S1 operations + 4 S2 operations + 3 S3 operations + 12 S4 operations \
         + 24 S5 operations + 1 G4 operation + 1 G6 operation + the format view of G7b \
         + the presence of co-editing + the folder move and two bookmark operations"
    );
    let app = sheets_app(SheetsApiState::default());
    let mut problems = Vec::new();
    for (method, uri) in ROUTES {
        assert!(
            uri.contains(ID)
                || *uri == "/v1/ws/ws1/sheets"
                || *uri == "/v1/ws/ws1/sheets/functions"
                || *uri == "/v1/ws/ws1/sheets/schedules"
                || uri.starts_with("/v1/ws/ws1/sheets/mentions")
        );
        let req = Request::builder()
            .method(*method)
            .uri(*uri)
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status != StatusCode::UNAUTHORIZED || body["error"] != "unauthorized" {
            problems.push(format!("{method} {uri}: got {status} body={body}"));
        }
    }
    assert!(
        problems.is_empty(),
        "routes that skipped the auth extractor:\n{}",
        problems.join("\n")
    );
}
