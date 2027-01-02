//! The internal listener for Airflow instances (port 8084): health and nothing else, only with
//! Airflow enabled, and a router of its own: no public route, cookie or session is on it.

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use egret_config::AirflowConfig;
use egret_server::{
    airflow_internal_router, join_side_listeners, spawn_limited_side_listener, ConnectionLimits,
    SideListener,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::timeout;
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

const REQUEST: &[u8] = b"GET /healthz HTTP/1.1\r\nhost: egret\r\n\r\n";

/// The listener on a free port, and the sender that shuts it down.
async fn listening(
    max_connections: usize,
    header_read_timeout: Duration,
) -> (SocketAddr, oneshot::Sender<()>, SideListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let (stop, stopped) = oneshot::channel::<()>();
    let side = spawn_limited_side_listener(
        "airflow",
        listener,
        router(),
        ConnectionLimits {
            max_connections,
            header_read_timeout,
        },
        async {
            let _ = stopped.await;
        },
        Duration::from_secs(5),
    );
    (addr, stop, side)
}

async fn open(addr: SocketAddr, send: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(send).await.expect("send");
    stream
}

/// What the server sends until it closes the connection; `None` if it is still open after `wait`.
async fn until_closed(stream: &mut TcpStream, wait: Duration) -> Option<String> {
    let mut got = Vec::new();
    match timeout(wait, stream.read_to_end(&mut got)).await {
        Err(_) => None,
        // a reset is a close too
        Ok(_) => Some(String::from_utf8_lossy(&got).into_owned()),
    }
}

#[tokio::test]
async fn slow_clients_hold_no_more_than_the_cap_and_only_until_the_header_timeout() {
    let (addr, _stop, _side) = listening(3, Duration::from_secs(2)).await;
    // silent, half a request line, headers without their end
    let mut slow = [
        open(addr, b"").await,
        open(addr, b"GET /hea").await,
        open(addr, b"GET /healthz HTTP/1.1\r\nhost: egret\r\n").await,
    ];
    let mut waiting = open(addr, REQUEST).await;
    assert_eq!(
        until_closed(&mut waiting, Duration::from_millis(700)).await,
        None,
        "a connection past the cap was served"
    );
    let answer = until_closed(&mut waiting, Duration::from_secs(10))
        .await
        .expect("no answer after the slow clients timed out");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    for stream in &mut slow {
        assert!(
            until_closed(stream, Duration::from_secs(10))
                .await
                .is_some(),
            "a slow client is still connected"
        );
    }
}

#[tokio::test]
async fn a_connection_is_closed_after_its_answer() {
    let (addr, _stop, _side) = listening(1, Duration::from_secs(30)).await;
    // the second one announces a body it never sends
    for request in [
        REQUEST,
        b"GET /healthz HTTP/1.1\r\nhost: egret\r\ncontent-length: 10\r\n\r\n".as_slice(),
    ] {
        let mut stream = open(addr, request).await;
        let answer = until_closed(&mut stream, Duration::from_secs(5))
            .await
            .expect("the connection was kept open");
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
}

#[tokio::test]
async fn shutdown_stops_the_listener() {
    let (addr, stop, side) = listening(1, Duration::from_millis(500)).await;
    let _idle = open(addr, b"").await;
    stop.send(()).expect("listening");
    timeout(
        Duration::from_secs(10),
        join_side_listeners(vec![side], Duration::from_secs(8)),
    )
    .await
    .expect("still listening");
    assert!(TcpStream::connect(addr).await.is_err(), "still accepting");
}
