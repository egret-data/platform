//! G2 T3 — the `sheets.doc_schema` rollout switch on the workbook routes (plan
//! 2026-12-24-r5-sheets-g2-doc-v3-plan.md T3). DB-gated on `egret_test`.
#![allow(dead_code)]
//! DB-gated on `egret_test`; builds a real `CedarPdp` after the migrations.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_metastore::Db;
use egret_sheets::{doc, sheets_app, store, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    db: Db,
    app: Router,
    ws: Uuid,
    slug: String,
    owner: Uuid,
    editor: Uuid,
    viewer: Uuid,
    outsider: Uuid,
    owner_tok: String,
    editor_tok: String,
    viewer_tok: String,
    outsider_tok: String,
    audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
}

async fn connect() -> Db {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    db
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn seed_workspace(db: &Db, owner: Uuid) -> (Uuid, String) {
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

async fn grant_object(db: &Db, workbook: Uuid, principal: Uuid, role: &str) {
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

async fn token_for(sessions: &SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

async fn fixture(doc_schema: u32) -> Fixture {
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
        app: sheets_app(st),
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

fn table_source() -> Value {
    json!({
        "type": "table",
        "database_id": "00000000-0000-0000-0000-000000000001",
        "catalog": "iceberg",
        "schema": "sales",
        "table": "orders"
    })
}

fn minimal_doc() -> Value {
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

fn doc_with_tabs(tabs: Vec<Value>) -> Value {
    json!({
        "schema": 1,
        "tabs": tabs,
        "active_tab": tabs.first().and_then(|t| t["key"].as_str()).unwrap_or("t1")
    })
}

async fn send(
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

async fn create_workbook(f: &Fixture, token: &str, name: &str, doc: Value) -> (StatusCode, Value) {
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

async fn put_workbook(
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

async fn drain_audit(f: &Fixture) -> Vec<AuditEvent> {
    let mut rx = f.audit_rx.lock().await;
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

fn sheet_mutation(events: &[AuditEvent], action: &str, workbook: Uuid) -> Option<Value> {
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

async fn get_workbook(f: &Fixture, id: Uuid) -> Value {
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

#[tokio::test]
async fn switch_1_keeps_schema_1_on_read_and_save() {
    let f = fixture(1).await;
    let (status, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["doc"]["schema"], 1);
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let got = get_workbook(&f, id).await;
    assert_eq!(got["doc"], created["doc"], "byte-identical read");
    assert_eq!(got["doc"]["tabs"][0]["kind"], "data");
}

#[tokio::test]
async fn switch_2_upgrades_on_save_and_read() {
    let f = fixture(2).await;
    let (status, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["doc"]["schema"], 2);
    let tab = &created["doc"]["tabs"][0];
    assert_eq!(tab["kind"], "sheet");
    assert_eq!(tab["objects"][0]["type"], "table");
    assert_eq!(tab["objects"][0]["id"], "t1");
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    assert_eq!(get_workbook(&f, id).await["doc"]["schema"], 2);
}

#[tokio::test]
async fn a_schema_1_version_restored_at_switch_2_returns_schema_2() {
    let f = fixture(2).await;
    // A workbook stored before the switch moved: schema 1, written straight to the store.
    let old = doc::parse(minimal_doc()).expect("schema 1");
    let wb = store::create(
        &f.db,
        egret_core::WorkspaceId(f.ws),
        egret_core::ids::UserId(f.owner),
        "Old",
        None,
        &old,
    )
    .await
    .expect("create");
    let (status, _, detail) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{}/versions/1", f.slug, wb.id),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["doc"]["schema"], 2, "a version read is upgraded");
    let (status, _, restored) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{}/versions/1/restore", f.slug, wb.id),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored["doc"]["schema"], 2);
    assert_eq!(restored["doc"]["tabs"][0]["objects"][0]["id"], "t1");
}
