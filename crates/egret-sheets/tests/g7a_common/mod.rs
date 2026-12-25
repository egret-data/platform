//! Shared DB-gated fixture for the G7a route tests (`POST …/cells`, `open`): one owner
//! (editor) and one viewer in a fresh workspace on `egret_test`, a real `CedarPdp`.
#![allow(dead_code)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_metastore::Db;
use egret_sheets::sheet::SheetService;
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

pub struct Fixture {
    pub db: Db,
    pub app: Router,
    pub slug: String,
    pub owner_tok: String,
    pub viewer_tok: String,
    pub viewer: Uuid,
    _audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn add_member(db: &Db, ws: Uuid, uid: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3 ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(uid)
    .bind(role)
    .execute(&db.pool)
    .await
    .expect("add member");
}

async fn token_for(sessions: &SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

pub async fn fixture() -> Fixture {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets G7a', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let (sink, rx) = AuditSink::new(4096);
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        sheets: SheetService::default(),
        ..SheetsApiState::default()
    };
    let owner_tok = token_for(&sessions, owner).await;
    let viewer_tok = token_for(&sessions, viewer).await;
    Fixture {
        db,
        app: sheets_app(st),
        slug,
        owner_tok,
        viewer_tok,
        viewer,
        _audit_rx: Arc::new(Mutex::new(rx)),
    }
}

pub fn sheet_tab(key: &str, name: &str) -> Value {
    json!({
        "key": key, "name": name, "kind": "sheet", "columns": [], "order": [],
        "frozen": { "columns": 0 }, "sort": [], "filters": []
    })
}

pub async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("Cookie", format!("egret_session={t}"));
    }
    if body.is_some() {
        req = req.header("Content-Type", "application/json");
    }
    for (k, v) in extra_headers {
        req = req.header(*k, *v);
    }
    let bytes = body
        .map(|b| serde_json::to_vec(&b).expect("serialize body"))
        .unwrap_or_default();
    let resp = app
        .clone()
        .oneshot(req.body(Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into_owned()))
    };
    (status, headers, json)
}

/// A workbook with one sheet tab `s1`; returns its id and ETag.
pub async fn one_sheet_workbook(f: &Fixture) -> (Uuid, String) {
    let doc = json!({ "schema": 1, "tabs": [sheet_tab("s1", "Sheet1")], "active_tab": "s1" });
    let (s, h, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": "Format", "doc": doc })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create: {b}");
    let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    let etag = match h.get("etag") {
        Some(v) => v.to_str().unwrap().to_string(),
        None => get(f, id).await.1,
    };
    (id, etag)
}

pub async fn get(f: &Fixture, id: Uuid) -> (Value, String) {
    let (s, h, b) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "get: {b}");
    (b, h["etag"].to_str().unwrap().to_string())
}

/// `POST …/tabs/{tab}/cells` as the owner with `If-Match: etag`.
pub async fn ops(
    f: &Fixture,
    id: Uuid,
    tab: &str,
    etag: &str,
    list: Value,
) -> (StatusCode, HeaderMap, Value) {
    send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/{tab}/cells", f.slug),
        Some(&f.owner_tok),
        &[("If-Match", etag)],
        Some(json!({ "ops": list })),
    )
    .await
}

pub fn etag_of(h: &HeaderMap) -> String {
    h["etag"].to_str().unwrap().to_string()
}

pub async fn open(f: &Fixture, token: &str, id: Uuid, tab: &str) -> (StatusCode, Value) {
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/{tab}/open", f.slug),
        Some(token),
        &[],
        Some(json!({})),
    )
    .await;
    (s, b)
}
