//! `GET /metrics` access control (KI-147). Own binary: the token is process-global.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_server::{build_router, AppState};
use tower::ServiceExt;

async fn get(path: &str, auth: Option<&str>) -> StatusCode {
    let mut b = Request::builder().uri(path);
    if let Some(a) = auth {
        b = b.header("authorization", a);
    }
    build_router(AppState::without_db())
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn metrics_is_closed_by_default_and_needs_the_bearer_once_configured() {
    egret_server::install_metrics_recorder().expect("install");

    // Default: no token configured -> the endpoint does not exist.
    assert_eq!(get("/metrics", None).await, StatusCode::NOT_FOUND);
    assert_eq!(
        get("/metrics", Some("Bearer anything")).await,
        StatusCode::NOT_FOUND
    );

    egret_server::set_metrics_token("s3cret-token");
    assert_eq!(get("/metrics", None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        get("/metrics", Some("Bearer wrong")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get("/metrics", Some("Bearer s3cret-token-x")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get("/metrics", Some("s3cret-token")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get("/metrics", Some("Bearer s3cret-token")).await,
        StatusCode::OK
    );

    // Probes stay public.
    assert_eq!(get("/healthz", None).await, StatusCode::OK);
    assert_eq!(get("/readyz", None).await, StatusCode::OK);
}
