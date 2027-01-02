//! The internal listener: what an Airflow instance reaches of Egret, on a port of its own.
//!
//! It is a router apart from the public one and shares nothing with it: no route, cookie, session
//! or state. A network policy admits the instance namespaces to the port and nothing else does.
//! Today it answers health only.

use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};

/// The chart's `egret.airflow.internalPort`.
pub const INTERNAL_PORT: u16 = 8084;

async fn healthz() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// `GET /healthz`; every other path and method is 404.
pub fn internal_router() -> Router {
    Router::new()
        // `get` alone would also answer HEAD, and other methods with 405
        .route("/healthz", get(healthz).head(not_found).fallback(not_found))
        .fallback(not_found)
}
