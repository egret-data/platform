//! KI-179: over plain http a duplicated `egret_session` / `egret_csrf` is refused, however
//! the name is spelled, and the refusal expires the cookies so the user can recover.
//!
//! Own test binary (plain mode is the process default; `secure_cookie_names.rs` flips it).
//! No database: the duplicate check runs before any session lookup, so the lazy pool
//! below is never connected to.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use axum_extra::extract::cookie::{Cookie, CookieJar};
use egret_auth::cookie::COOKIE_CONFLICT_HEADER;
use egret_auth::csrf::csrf_layer;
use egret_auth::principal::Auth;
use egret_auth::session::SessionService;
use egret_metastore::Db;
use tower::ServiceExt;

fn app() -> Router {
    let db = Db::connect_lazy("postgres://egret:egret@127.0.0.1:1/egret").expect("lazy pool");
    let sessions = SessionService::new(
        db,
        chrono::Duration::hours(1),
        chrono::Duration::minutes(30),
    );
    Router::new()
        .route("/me", get(|Auth(_): Auth| async { "ok" }))
        .route("/m", post(|| async { "ok" }))
        .layer(axum::middleware::from_fn(csrf_layer))
        .with_state(sessions)
}

async fn send(method: &str, cookie: &str, csrf: Option<&str>) -> axum::response::Response {
    let uri = if method == "GET" { "/me" } else { "/m" };
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "egret.localtest.me:8080")
        .header("cookie", cookie);
    if let Some(c) = csrf {
        b = b.header("x-egret-csrf", c);
    }
    app().oneshot(b.body(Body::empty()).unwrap()).await.unwrap()
}

const SESSION_DUPS: [&str; 4] = [
    "egret_session=evil; egret_session=real",
    "egret_session=real; egret%5Fsession=evil",
    "egret_session=real; %65gret_session=evil",
    "egret%5Fsession=real; egret_session=evil",
];
const CSRF_DUPS: [&str; 3] = [
    "egret_csrf=real; egret_csrf=evil",
    "egret_csrf=real; egret%5Fcsrf=evil",
    "egret_csrf=real; %65gret_csrf=evil",
];

fn cleared(resp: &axum::response::Response) -> Vec<String> {
    resp.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect()
}

fn assert_recovery_headers(resp: &axum::response::Response) {
    assert_eq!(resp.headers()[COOKIE_CONFLICT_HEADER], "1");
    let sc = cleared(resp);
    for want in [
        "egret_session=; Max-Age=0; Path=/",
        "egret_session=; Max-Age=0; Path=/; Domain=localtest.me",
        "egret_csrf=; Max-Age=0; Path=/; Domain=localtest.me",
    ] {
        assert!(sc.iter().any(|c| c == want), "missing {want}: {sc:?}");
    }
    // Every one is a well-formed expiring cookie.
    for c in &sc {
        let parsed = Cookie::parse(c.clone()).unwrap();
        assert_eq!(parsed.value(), "");
        assert_eq!(parsed.max_age(), Some(time::Duration::ZERO));
    }
}

#[tokio::test]
async fn the_auth_extractor_refuses_a_duplicated_session_cookie_in_either_spelling() {
    for cookie in SESSION_DUPS {
        let resp = send("GET", cookie, None).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{cookie}");
        assert_recovery_headers(&resp);
    }
}

#[tokio::test]
async fn the_csrf_layer_refuses_a_duplicated_cookie_in_either_spelling_whatever_the_header() {
    for cookie in SESSION_DUPS.iter().chain(CSRF_DUPS.iter()) {
        for hdr in ["evil", "real"] {
            let resp = send("POST", cookie, Some(hdr)).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{cookie} / {hdr}");
            assert_recovery_headers(&resp);
        }
    }
}

#[tokio::test]
async fn a_duplicate_free_request_gets_no_cookie_clearing() {
    let resp = send("POST", "egret_csrf=real; other=x", Some("real")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(cleared(&resp).is_empty());
    let resp = send("POST", "egret_csrf=real", Some("nope")).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(cleared(&resp).is_empty());
}

#[test]
fn the_jar_and_the_check_agree_on_which_names_are_one() {
    // The reason the check must not compare raw strings: the jar decodes the name.
    let mut h = axum::http::HeaderMap::new();
    h.insert(
        header::COOKIE,
        "egret_session=real; egret%5Fsession=evil".parse().unwrap(),
    );
    let jar = CookieJar::from_headers(&h);
    assert_eq!(jar.get("egret_session").unwrap().value(), "evil");
    assert!(egret_auth::cookie::has_duplicate_egret_cookie(&h));
}
