//! Every HTTP response from the platform server carries `x-request-id`.
//!
//! These tests go through the COMPOSED router (`build_router`), so they cover
//! the layers that actually ship: health routes, the same-site refusal (403),
//! the default fallback (404), and a handler-owned 500. A layer mounted only on
//! one feature router would pass a test that builds that router directly and
//! leave every other path without the header.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use egret_metastore::Db;
use egret_server::{build_router, AppState};
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

const HEADER: &str = "x-request-id";

async fn send(app: Router, request: Request<Body>) -> Response {
    app.oneshot(request)
        .await
        .expect("the router is infallible")
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .body(Body::empty())
        .expect("valid request")
}

fn request_id(res: &Response) -> String {
    res.headers()
        .get(HEADER)
        .unwrap_or_else(|| panic!("no {HEADER} header on a {} response", res.status()))
        .to_str()
        .expect("x-request-id is visible ASCII")
        .to_string()
}

fn assert_uuid(id: &str) {
    Uuid::parse_str(id).unwrap_or_else(|e| panic!("{HEADER} {id:?} is not a UUID: {e}"));
}

fn uuid_request_id(res: &Response) -> String {
    let id = request_id(res);
    assert_uuid(&id);
    id
}

#[tokio::test]
async fn a_200_response_carries_a_uuid_request_id() {
    let res = send(build_router(AppState::without_db()), get("/healthz")).await;
    assert_eq!(res.status(), StatusCode::OK);
    uuid_request_id(&res);
}

#[tokio::test]
async fn a_403_refusal_carries_a_request_id() {
    let req = Request::builder()
        .uri("/healthz")
        .header("sec-fetch-site", "same-site")
        .body(Body::empty())
        .unwrap();
    let res = send(build_router(AppState::without_db()), req).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    uuid_request_id(&res);
}

#[tokio::test]
async fn a_404_fallback_carries_a_request_id() {
    let res = send(build_router(AppState::without_db()), get("/no/such/route")).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    uuid_request_id(&res);
}

#[tokio::test]
async fn a_5xx_from_a_handler_carries_a_request_id() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(250))
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
        .expect("lazy pool");
    let mut state = AppState::without_db();
    state.db = Some(Db { pool });
    let res = send(build_router(state), get("/readyz")).await;
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    uuid_request_id(&res);
}

#[tokio::test]
async fn a_valid_incoming_id_is_echoed_on_success_and_error_responses() {
    for path in ["/healthz", "/no/such/route"] {
        let req = Request::builder()
            .uri(path)
            .header(HEADER, "client-id.ABC_09-x")
            .body(Body::empty())
            .unwrap();
        let res = send(build_router(AppState::without_db()), req).await;
        assert_eq!(request_id(&res), "client-id.ABC_09-x", "{path}");
    }
}

#[tokio::test]
async fn the_longest_valid_id_is_kept() {
    let id = "a".repeat(64);
    let req = Request::builder()
        .uri("/healthz")
        .header(HEADER, &id)
        .body(Body::empty())
        .unwrap();
    let res = send(build_router(AppState::without_db()), req).await;
    assert_eq!(request_id(&res), id);
}

#[tokio::test]
async fn invalid_incoming_ids_are_replaced_with_a_fresh_uuid() {
    let cases = [
        ("too long", "a".repeat(65)),
        ("spaces", "has a space".to_string()),
        ("outside the allowed set", "id/with:chars".to_string()),
        ("empty", String::new()),
    ];
    for (name, value) in cases {
        let req = Request::builder()
            .uri("/healthz")
            .header(HEADER, &value)
            .body(Body::empty())
            .unwrap();
        let res = send(build_router(AppState::without_db()), req).await;
        let got = uuid_request_id(&res);
        assert_ne!(got, value, "{name}: the invalid id was echoed");
    }
}

#[tokio::test]
async fn duplicate_incoming_ids_are_replaced() {
    let req = Request::builder()
        .uri("/healthz")
        .header(HEADER, "first-id")
        .header(HEADER, "second-id")
        .body(Body::empty())
        .unwrap();
    let res = send(build_router(AppState::without_db()), req).await;
    let got = uuid_request_id(&res);
    assert_ne!(got, "first-id");
    assert_ne!(got, "second-id");
}

#[tokio::test]
async fn two_requests_get_different_ids() {
    let app = build_router(AppState::without_db());
    let first = uuid_request_id(&send(app.clone(), get("/healthz")).await);
    let second = uuid_request_id(&send(app, get("/healthz")).await);
    assert_ne!(first, second);
}
