//! Shared fixture of the G3 backend tests (plan 2026-12-25-r5-sheets-g3-connected-table-plan.md):
//! a real `CedarPdp` after the migrations, one router per rollout switch over one database.
//! DB-gated on `egret_test`.
#![allow(dead_code)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_metastore::Db;
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

pub struct Fixture {
    pub db: Db,
    /// The state every router below is built from.
    pub st: SheetsApiState,
    pub app: Router,
    pub ws: Uuid,
    pub slug: String,
    pub owner: Uuid,
    pub editor: Uuid,
    pub viewer: Uuid,
    pub outsider: Uuid,
    pub owner_tok: String,
    pub editor_tok: String,
    pub viewer_tok: String,
    pub outsider_tok: String,
    pub audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
}

pub async fn connect() -> Db {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    db
}

pub async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

pub async fn seed_workspace(db: &Db, owner: Uuid) -> (Uuid, String) {
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets Test', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    (id, slug)
}

pub async fn add_member(db: &Db, ws: Uuid, uid: Uuid, role: &str) {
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

pub async fn grant_object(db: &Db, workbook: Uuid, principal: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, scope_id, object_type) \
         SELECT 'user', $2, r.id, 'object', $1, 'sheet' FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3",
    )
    .bind(workbook)
    .bind(principal)
    .bind(role)
    .execute(&db.pool)
    .await
    .expect("grant object");
}

pub async fn token_for(sessions: &SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

pub async fn fixture(doc_schema: u32) -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let editor = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let outsider = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, editor, "ws_editor").await;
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
        sheets: egret_sheets::sheet::SheetService {
            doc_schema,
            ..Default::default()
        },
        ..SheetsApiState::default()
    };
    let owner_tok = token_for(&sessions, owner).await;
    let editor_tok = token_for(&sessions, editor).await;
    let viewer_tok = token_for(&sessions, viewer).await;
    let outsider_tok = token_for(&sessions, outsider).await;
    Fixture {
        db,
        app: sheets_app(st.clone()),
        st,
        ws,
        slug,
        owner,
        editor,
        viewer,
        outsider,
        owner_tok,
        editor_tok,
        viewer_tok,
        outsider_tok,
        audit_rx: Arc::new(Mutex::new(rx)),
    }
}

impl Fixture {
    /// Move the rollout switch (`sheets.doc_schema`) of the same server: later calls reach a
    /// router built at `doc_schema`, over the same database and the same users.
    pub fn switch(&mut self, doc_schema: u32) {
        let st = SheetsApiState {
            sheets: egret_sheets::sheet::SheetService {
                doc_schema,
                ..Default::default()
            },
            ..self.st.clone()
        };
        self.app = sheets_app(st.clone());
        self.st = st;
    }
}

pub fn table_source() -> Value {
    json!({
        "type": "table",
        "database_id": "00000000-0000-0000-0000-000000000001",
        "catalog": "iceberg",
        "schema": "sales",
        "table": "orders"
    })
}

pub fn minimal_doc() -> Value {
    doc_with_tabs(vec![json!({
        "key": "t1",
        "name": "Orders",
        "kind": "data",
        "source": table_source(),
        "columns": [],
        "order": [],
        "frozen": { "columns": 0 },
        "sort": [],
        "filters": []
    })])
}

pub fn doc_with_tabs(tabs: Vec<Value>) -> Value {
    json!({
        "schema": 1,
        "tabs": tabs,
        "active_tab": tabs.first().and_then(|t| t["key"].as_str()).unwrap_or("t1")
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

pub async fn create_workbook(
    f: &Fixture,
    token: &str,
    name: &str,
    doc: Value,
) -> (StatusCode, Value) {
    let (status, _, body) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets", f.slug),
        Some(token),
        &[],
        Some(json!({ "name": name, "doc": doc })),
    )
    .await;
    (status, body)
}

pub async fn put_workbook(
    f: &Fixture,
    token: &str,
    id: Uuid,
    if_match: Option<&str>,
    name: Option<&str>,
    doc: Value,
) -> (StatusCode, HeaderMap, Value) {
    let mut headers = Vec::new();
    if let Some(v) = if_match {
        headers.push(("If-Match", v));
    }
    let mut body = json!({ "doc": doc });
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    send(
        &f.app,
        "PUT",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(token),
        &headers,
        Some(body),
    )
    .await
}

pub async fn drain_audit(f: &Fixture) -> Vec<AuditEvent> {
    let mut rx = f.audit_rx.lock().await;
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

pub fn sheet_mutation(events: &[AuditEvent], action: &str, workbook: Uuid) -> Option<Value> {
    events.iter().find_map(|e| match e {
        AuditEvent::Mutation {
            action: a,
            resource_type,
            resource_id,
            detail,
            ..
        } if a == action
            && resource_type == "sheet"
            && resource_id.as_deref() == Some(workbook.to_string().as_str()) =>
        {
            Some(detail.clone())
        }
        _ => None,
    })
}

pub async fn get_workbook(f: &Fixture, id: Uuid) -> Value {
    let (status, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get: {body}");
    body
}

pub fn sheet_doc() -> Value {
    json!({ "schema": 1, "active_tab": "s1",
            "tabs": [{ "key": "s1", "name": "Sheet 1", "kind": "sheet" }] })
}

pub fn orders_table() -> Value {
    json!({ "type": "table", "id": "t1", "name": "Orders", "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 15, "cols": 6 },
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": "SELECT 1" } })
}

pub async fn post_ops(
    f: &Fixture,
    token: &str,
    id: Uuid,
    rev: i64,
    ops: Value,
) -> (StatusCode, Value) {
    let rev = rev.to_string();
    let (status, _, body) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/s1/cells", f.slug),
        Some(token),
        &[("If-Match", rev.as_str())],
        Some(json!({ "ops": ops })),
    )
    .await;
    (status, body)
}

pub async fn current_rev(f: &Fixture, id: Uuid) -> i64 {
    let (status, headers, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    headers["etag"]
        .to_str()
        .unwrap()
        .trim_matches('"')
        .parse()
        .expect("etag is a rev")
}

pub async fn make(f: &Fixture) -> (Uuid, i64) {
    let (status, created) = create_workbook(f, &f.owner_tok, "Book", sheet_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    (id, current_rev(f, id).await)
}

/// Ops posted to the sheet `tab`.
pub async fn post_ops_on(
    f: &Fixture,
    token: &str,
    id: Uuid,
    tab: &str,
    rev: i64,
    ops: Value,
) -> (StatusCode, Value) {
    let rev = rev.to_string();
    let (status, _, body) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/{tab}/cells", f.slug),
        Some(token),
        &[("If-Match", rev.as_str())],
        Some(json!({ "ops": ops })),
    )
    .await;
    (status, body)
}

pub async fn restore(f: &Fixture, token: &str, id: Uuid, v: i64) -> (StatusCode, Value) {
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/versions/{v}/restore", f.slug),
        Some(token),
        &[],
        None,
    )
    .await;
    (s, b)
}

pub async fn duplicate(f: &Fixture, token: &str, id: Uuid, name: &str) -> (StatusCode, Value) {
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/duplicate", f.slug),
        Some(token),
        &[],
        Some(json!({ "name": name })),
    )
    .await;
    (s, b)
}

/// Workbooks of the fixture's workspace, trashed ones included.
pub async fn workbook_rows(f: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.workbooks WHERE workspace_id = $1")
        .bind(f.ws)
        .fetch_one(&f.db.pool)
        .await
        .expect("count")
}

pub async fn version_rows(f: &Fixture, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
        .bind(id)
        .fetch_one(&f.db.pool)
        .await
        .expect("count")
}

pub fn schema_2_sheet_doc() -> Value {
    json!({ "schema": 2, "active_tab": "s1",
            "tabs": [{ "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": [] }] })
}

/// Workspace settings changed through the admin route (`max_sheet_rows`, `max_calc_columns`…).
pub async fn set_limits(f: &Fixture, body: Value) {
    let admin = seed_user(&f.db).await;
    add_member(&f.db, f.ws, admin, "ws_admin").await;
    let tok = token_for(&f.st.sessions, admin).await;
    let (s, _, b) = send(
        &f.app,
        "PUT",
        &format!("/v1/ws/{}/sheets/settings", f.slug),
        Some(&tok),
        &[],
        Some(body),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "settings: {b}");
    drain_audit(f).await;
}
