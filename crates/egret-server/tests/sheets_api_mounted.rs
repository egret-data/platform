//! The Egret Sheets API (`/api/v1/ws/{ws}/sheets…`) is mounted in the COMPOSED
//! router behind the CSRF layer, and its schemas merge beside — not over — the
//! existing global `ColumnMeta` / `FilterOp` schemas.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_server::{build_router, AppState};
use tower::ServiceExt;

async fn call(
    app: axum::Router,
    method: &str,
    uri: &str,
    with_csrf_cookies: bool,
) -> (StatusCode, String) {
    let mut req = Request::builder().method(method).uri(uri);
    if with_csrf_cookies {
        req = req
            .header("cookie", "egret_session=s; egret_csrf=c1")
            .header("content-type", "application/json");
    }
    let res = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn sheets_routes_are_mounted_in_the_composed_router() {
    let app = build_router(AppState::without_db().with_sheets_api(Default::default()));
    let (status, body) = call(app, "GET", "/api/v1/ws/ws1/sheets", false).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the mounted sheets route runs its auth extractor: {body}"
    );

    let control = build_router(AppState::without_db());
    let (status, _) = call(control, "GET", "/api/v1/ws/ws1/sheets", false).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "without the sheets state the group is unmounted"
    );
}

#[tokio::test]
async fn sheets_mutations_are_behind_the_csrf_layer() {
    let app = build_router(AppState::without_db().with_sheets_api(Default::default()));
    for (method, uri) in [
        ("POST", "/api/v1/ws/ws1/sheets"),
        (
            "DELETE",
            "/api/v1/ws/ws1/sheets/00000000-0000-0000-0000-000000000001/tabs/t1/window-build",
        ),
    ] {
        let (status, body) = call(app.clone(), method, uri, true).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} {uri} must be refused by the CSRF layer: {body}"
        );
        assert_eq!(body, "csrf check failed");
    }
}

#[test]
fn sheets_schemas_do_not_overwrite_the_shared_column_meta_and_filter_op() {
    let doc = serde_json::to_value(egret_server::openapi_doc()).unwrap();
    let schemas = &doc["components"]["schemas"];

    let mut shared_column: Vec<&String> = schemas["ColumnMeta"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    shared_column.sort();
    assert_eq!(
        shared_column,
        ["name", "type"],
        "egret-core's ColumnMeta must stay the engine-reported {{name, type}}"
    );

    let mut sheet_column: Vec<&String> = schemas["SheetColumnMeta"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    sheet_column.sort();
    assert_eq!(
        sheet_column,
        ["calc", "error", "formula", "id", "key", "masked", "title", "type"]
    );

    let shared_ops = schemas["FilterOp"]["enum"].as_array().unwrap();
    assert!(
        !shared_ops.iter().any(|v| v == "between"),
        "egret-bi's FilterOp stays its own enum"
    );
    let sheet_ops = schemas["SheetFilterOp"]["enum"].as_array().unwrap();
    for op in [
        "eq",
        "not_in",
        "contains",
        "starts_with",
        "not_null",
        "between",
    ] {
        assert!(
            sheet_ops.iter().any(|v| v == op),
            "SheetFilterOp is missing {op}: {sheet_ops:?}"
        );
    }
}
