//! KI-143: `auth.local_login` can switch local email/password sign-in off
//! while SSO is on. DB-gated like `session_db.rs`.

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use egret_auth::password::hash_password;
use egret_auth::routes::{auth_router, AuthState};
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_config::{Config, LocalLoginMode};
use egret_metastore::Db;
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn connect() -> Option<Db> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    Some(db)
}

fn unique_email(tag: &str) -> String {
    format!("{tag}-{}@test.local", uuid::Uuid::new_v4())
}

fn app_with(db: &Db, config: Config, limiter: egret_core::ratelimit::RateLimiter) -> axum::Router {
    let st = AuthState {
        users: UserRepo::new(db.clone()),
        sessions: SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        config,
        rate_limiter: limiter,
        audit: egret_audit::AuditSink::new(16).0,
        impersonations: egret_auth::impersonation::ImpersonationRepo::new(db.clone()),
        oidc: None,
        cookie_key: None,
    };
    axum::Router::new()
        .nest("/api/auth", auth_router())
        .with_state(st)
}

async fn post_login(
    app: &axum::Router,
    email: &str,
    password: &str,
) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let body =
        serde_json::to_vec(&serde_json::json!({"email": email, "password": password})).unwrap();
    let resp = app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, headers, json)
}

fn disabled_config() -> Config {
    let mut cfg = Config::default();
    cfg.oidc.enabled = true;
    cfg.auth.local_login = LocalLoginMode::Disabled;
    cfg
}

#[tokio::test]
async fn disabled_login_is_403_same_body_for_existing_and_unknown_user() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let email = unique_email("disabled");
    let id = UserRepo::new(db.clone())
        .insert_local(&email, "D", &hash_password("pw").unwrap())
        .await
        .unwrap();

    // max=2: if a disabled request consumed the login budget, repeated attempts
    // would turn 429; it must stay 403 and never reach the password check.
    let app = app_with(
        &db,
        disabled_config(),
        egret_core::ratelimit::RateLimiter::new(2, 300, 300),
    );

    let (existing_status, existing_headers, existing_json) = post_login(&app, &email, "pw").await;
    assert_eq!(existing_status, StatusCode::FORBIDDEN);
    assert_eq!(
        existing_json,
        serde_json::json!({"error": "local sign-in is disabled; use SSO"})
    );
    assert_eq!(
        existing_headers.get_all("set-cookie").iter().count(),
        0,
        "a disabled login must set no session/csrf cookie"
    );

    let (unknown_status, _, unknown_json) = post_login(&app, &unique_email("ghost"), "pw").await;
    assert_eq!(unknown_status, StatusCode::FORBIDDEN);
    assert_eq!(
        unknown_json, existing_json,
        "must not reveal whether the user exists"
    );

    // No rate-limit budget spent, and no session row written.
    for _ in 0..5 {
        let (status, _, _) = post_login(&app, &email, "wrong").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
        .bind(id.0)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        sessions, 0,
        "no session created while local sign-in is disabled"
    );
}

#[tokio::test]
async fn enabled_login_still_works() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let email = unique_email("enabled");
    UserRepo::new(db.clone())
        .insert_local(&email, "E", &hash_password("pw").unwrap())
        .await
        .unwrap();

    let app = app_with(
        &db,
        Config::default(),
        egret_core::ratelimit::RateLimiter::new(5, 300, 300),
    );
    let (status, _, json) = post_login(&app, &email, "pw").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json["email"].as_str().unwrap().to_lowercase(),
        email.to_lowercase()
    );
}

#[tokio::test]
async fn auth_config_reports_local_login_flag_both_ways() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };

    let get_config = |app: axum::Router| async move {
        let resp = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/auth/config")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    let enabled = app_with(
        &db,
        Config::default(),
        egret_core::ratelimit::RateLimiter::new(5, 300, 300),
    );
    let json = get_config(enabled).await;
    assert_eq!(
        json,
        serde_json::json!({"oidc_enabled": false, "local_login": true})
    );

    let disabled = app_with(
        &db,
        disabled_config(),
        egret_core::ratelimit::RateLimiter::new(5, 300, 300),
    );
    let json = get_config(disabled).await;
    assert_eq!(
        json,
        serde_json::json!({"oidc_enabled": true, "local_login": false})
    );
}
