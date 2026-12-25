//! S5 B4: an open workbook stream does not hold a rollout. `main` gives the live hub a child of
//! the shutdown token, so on SIGTERM every stream sends `bye` and ends, and `serve_with_drain`
//! returns well before its drain deadline. Read off a real socket, like `graceful_shutdown.rs`.
//!
//! DB-gated: self-skips without `DATABASE_URL` only under `EGRET_ALLOW_DB_SKIP`, else fails.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_metastore::Db;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn serve_with_drain_ends_within_two_seconds_with_an_open_stream() {
    let Some(url) = egret_test_db::url().await else {
        return;
    };
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let slug = format!("drain-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Drain', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(ws)
    .bind(owner)
    .execute(&db.pool)
    .await
    .unwrap();
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .unwrap(),
    );
    let sessions = egret_auth::session::SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let (audit, _rx) = egret_audit::AuditSink::new(256);
    // As in `main`, the hub's stop token is the one the shutdown signal cancels.
    let hub = egret_sheets::collab::hub::LiveHub::new(db.clone(), 100, Default::default());
    let shutdown = hub.stop_token().clone();
    let sheets = egret_sheets::SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit,
        hub,
        ..Default::default()
    };
    let app: axum::Router = egret_sheets::sheets_app(sheets);
    let tok = sessions
        .create(egret_core::ids::UserId(owner), "test", "127.0.0.1")
        .await
        .unwrap()
        .token;
    let doc = json!({ "schema": 1, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet" }
    ] });
    let resp = app
        .clone()
        .oneshot(
            Request::post(format!("/v1/ws/{slug}/sheets"))
                .header("Cookie", format!("egret_session={tok}"))
                .header("Content-Type", "application/json")
                .body(Body::from(json!({ "name": "wb", "doc": doc }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let wb = serde_json::from_slice::<Value>(&bytes).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let signal = shutdown.clone();
    let server = tokio::spawn(egret_server::serve_with_drain(
        listener,
        app,
        async move { signal.cancelled().await },
        // Far longer than the bound below: only the stream's own `bye` can end it in time.
        Duration::from_secs(30),
    ));

    let mut sock = TcpStream::connect(addr).await.unwrap();
    sock.write_all(
        format!(
            "GET /v1/ws/{slug}/sheets/{wb}/stream?client={} HTTP/1.1\r\nHost: test\r\n\
             Cookie: egret_session={tok}\r\n\r\n",
            Uuid::new_v4()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut got = String::new();
    let mut buf = [0u8; 4096];
    while !got.contains("event: hello") {
        let n = tokio::time::timeout(Duration::from_secs(10), sock.read(&mut buf))
            .await
            .expect("hello in time")
            .unwrap();
        assert!(n > 0, "closed before hello: {got}");
        got.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    assert!(got.starts_with("HTTP/1.1 200"), "{got}");

    let t0 = Instant::now();
    shutdown.cancel();
    let reader = tokio::spawn(async move {
        let mut rest = Vec::new();
        let _ = sock.read_to_end(&mut rest).await;
        String::from_utf8_lossy(&rest).into_owned()
    });
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("serve_with_drain still running 2 s after shutdown")
        .unwrap()
        .unwrap();
    assert!(t0.elapsed() < Duration::from_secs(2));
    let rest = tokio::time::timeout(Duration::from_secs(2), reader)
        .await
        .expect("socket closed")
        .unwrap();
    assert!(rest.contains("event: bye"), "{rest}");
}
