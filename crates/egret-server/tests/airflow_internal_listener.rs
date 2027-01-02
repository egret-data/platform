//! The internal listener for Airflow instances (port 8084): health and nothing else, only with
//! Airflow enabled, and a router of its own: no public route, cookie or session is on it.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use egret_config::AirflowConfig;
use egret_server::airflow_internal_router;
use tower::ServiceExt;

fn router() -> Router {
    airflow_internal_router(&AirflowConfig {
        enabled: true,
        ..AirflowConfig::default()
    })
    .expect("enabled")
}

async fn send(method: Method, path: &str) -> axum::response::Response {
    router()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::COOKIE, "egret_session=x; __Host-egret_session=x")
                .header(header::AUTHORIZATION, "Bearer x")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible")
}

#[test]
fn there_is_no_listener_unless_airflow_is_enabled() {
    assert!(airflow_internal_router(&AirflowConfig::default()).is_none());
}

#[tokio::test]
async fn health_answers_and_sets_no_cookie() {
    let response = send(Method::GET, "/healthz").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    assert!(response.headers().get("x-request-id").is_some());
}

#[tokio::test]
async fn everything_else_is_404_other_methods_on_health_too() {
    for method in [
        Method::HEAD,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
    ] {
        let status = send(method.clone(), "/healthz").await.status();
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} /healthz");
    }
    for path in ["/", "/healthz/", "/HEALTHZ", "//healthz", "/healthz/x"] {
        let status = send(Method::GET, path).await.status();
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {path}");
    }
}

/// Every route of the public API, from its OpenAPI document and the undocumented ones beside it.
#[tokio::test]
async fn no_public_route_is_on_it() {
    let doc = serde_json::to_value(egret_server::openapi_doc()).expect("openapi");
    let mut paths: Vec<String> = doc["paths"]
        .as_object()
        .expect("paths")
        .keys()
        .cloned()
        .collect();
    assert!(paths.len() > 100, "only {} public paths", paths.len());
    assert!(paths.iter().any(|p| p == "/api/auth/login"));
    for undocumented in ["/readyz", "/metrics", "/api-docs/openapi.json"] {
        paths.push(undocumented.to_string());
    }
    for path in paths.iter().filter(|p| *p != "/healthz") {
        let path = path.replace(['{', '}'], "");
        for method in [
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ] {
            let status = send(method.clone(), &path).await.status();
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        }
    }
}
