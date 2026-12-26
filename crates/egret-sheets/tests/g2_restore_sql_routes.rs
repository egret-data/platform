//! G3 B1 — restoring a version checks SQL authoring (tab sources and table objects).
//! DB-gated on `egret_test`; builds a real `CedarPdp` after the migrations.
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

struct Fixture {
    db: Db,
    app: Router,
    ws: Uuid,
    slug: String,
    owner: Uuid,
    editor: Uuid,
    viewer: Uuid,
    outsider: Uuid,
    writer_tok: String,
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
    let writer = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    let role = format!("sheet_writer_{}", Uuid::new_v4().simple());
    let role_id: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(&role)
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    for perm in ["sheet:read", "sheet:write"] {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role_id)
            .bind(perm)
            .execute(&db.pool)
            .await
            .expect("grant");
    }
    add_member(&db, ws, writer, &role).await;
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
    let writer_tok = token_for(&sessions, writer).await;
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
        writer_tok,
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

fn sheet_doc() -> Value {
    json!({ "schema": 1, "active_tab": "s1",
            "tabs": [{ "key": "s1", "name": "Sheet 1", "kind": "sheet" }] })
}

fn orders_table() -> Value {
    json!({ "type": "table", "id": "t1", "name": "Orders", "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 15, "cols": 6 },
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": "SELECT 1" } })
}

async fn post_ops(f: &Fixture, token: &str, id: Uuid, rev: i64, ops: Value) -> (StatusCode, Value) {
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

async fn current_rev(f: &Fixture, id: Uuid) -> i64 {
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

async fn make(f: &Fixture) -> (Uuid, i64) {
    let (status, created) = create_workbook(f, &f.owner_tok, "Book", sheet_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    (id, current_rev(f, id).await)
}

fn sql_tab(sql: &str) -> Value {
    json!({ "key": "t1", "name": "Orders", "kind": "data",
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": sql },
            "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] })
}

fn sql_table(sql: &str) -> Value {
    json!({ "type": "table", "id": "t1", "name": "Orders", "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 15, "cols": 6 },
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": sql } })
}

fn doc_v1(tabs: Vec<Value>) -> Value {
    json!({ "schema": 1, "active_tab": tabs[0]["key"], "tabs": tabs })
}

fn doc_v2(objects: Vec<Value>) -> Value {
    json!({ "schema": 2, "active_tab": "s1",
            "tabs": [{ "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": objects }] })
}

fn plain_sheet() -> Value {
    json!({ "key": "s2", "name": "Plain", "kind": "sheet" })
}

async fn versions(f: &Fixture, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
        .bind(id)
        .fetch_one(&f.db.pool)
        .await
        .expect("count")
}

async fn restore(f: &Fixture, token: &str, id: Uuid, v: i64) -> (StatusCode, Value) {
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

/// v1 holds `with_sql`; v2 (owner) holds `without`. Returns the workbook id.
async fn two_versions(f: &Fixture, with_sql: Value, without: Value) -> Uuid {
    let (s, b) = create_workbook(f, &f.owner_tok, "W", with_sql).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = Uuid::parse_str(b["id"].as_str().unwrap()).unwrap();
    let rev = current_rev(f, id).await;
    let (s, _, b) = put_workbook(f, &f.owner_tok, id, Some(&rev.to_string()), None, without).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    id
}

async fn refused_then_allowed(f: &Fixture, id: Uuid) {
    let rev = current_rev(f, id).await;
    let n = versions(f, id).await;
    drain_audit(f).await;
    let (s, b) = restore(f, &f.writer_tok, id, 1).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["error"], "forbidden", "{b}");
    assert_eq!(current_rev(f, id).await, rev, "rev unchanged");
    assert_eq!(versions(f, id).await, n, "no new version row");
    assert!(
        sheet_mutation(&drain_audit(f).await, "sheet.version_restore", id).is_none(),
        "no restore audit"
    );
    let (s, b) = restore(f, &f.owner_tok, id, 1).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn restore_of_a_sql_table_needs_query_run() {
    let f = fixture(2).await;
    let id = two_versions(&f, doc_v2(vec![sql_table("SELECT 1")]), doc_v2(vec![])).await;
    refused_then_allowed(&f, id).await;
}

#[tokio::test]
async fn restore_of_a_sql_data_tab_needs_query_run() {
    let f = fixture(1).await;
    let id = two_versions(
        &f,
        doc_v1(vec![sql_tab("SELECT 1")]),
        doc_v1(vec![
            json!({ "key": "s1", "name": "Sheet 1", "kind": "sheet" }),
        ]),
    )
    .await;
    refused_then_allowed(&f, id).await;
}

#[tokio::test]
async fn restore_keeps_sql_already_in_the_document() {
    let f = fixture(2).await;
    // v2 still has the same SQL table and adds a sheet: restoring v1 introduces nothing new.
    let id = two_versions(
        &f,
        doc_v2(vec![sql_table("SELECT 1")]),
        json!({ "schema": 2, "active_tab": "s1", "tabs": [
            { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": [sql_table("SELECT 1")] },
            plain_sheet() ] }),
    )
    .await;
    let (s, b) = restore(&f, &f.writer_tok, id, 1).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn restoring_a_missing_version_is_404_before_any_permission_detail() {
    let f = fixture(2).await;
    let id = two_versions(&f, doc_v2(vec![sql_table("SELECT 1")]), doc_v2(vec![])).await;
    // A writer without `query:run` learns only that the version is not there.
    let (s, b) = restore(&f, &f.writer_tok, id, 99).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn sql_that_differs_only_in_whitespace_counts_as_new() {
    let f = fixture(2).await;
    // v1 has `SELECT  1` (two spaces); the current document has `SELECT 1`.
    let id = two_versions(
        &f,
        doc_v2(vec![sql_table("SELECT  1")]),
        doc_v2(vec![sql_table("SELECT 1")]),
    )
    .await;
    let (s, b) = restore(&f, &f.writer_tok, id, 1).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["error"], "forbidden", "{b}");
}

#[tokio::test]
async fn a_trashed_workbook_cannot_be_restored() {
    let f = fixture(2).await;
    let id = two_versions(&f, doc_v2(vec![sql_table("SELECT 1")]), doc_v2(vec![])).await;
    sqlx::query("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
        .bind(id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, b) = restore(&f, &f.owner_tok, id, 1).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

/// The route checks the version against the document it read, then the store restores only if
/// the workbook has not moved since: a save landing between the two is 409, nothing written.
/// The race cannot be made to land from outside, so the store is called with the rev the route
/// would have read, after a save moved it.
#[tokio::test]
async fn a_save_between_check_and_restore_is_a_conflict_and_writes_nothing() {
    use egret_core::ids::{UserId, WorkspaceId};
    use egret_sheets::collab::lease::WriteGuard;
    use egret_sheets::store::{self, DocCaps, RestoreOutcome};
    let f = fixture(2).await;
    let id = two_versions(&f, doc_v2(vec![sql_table("SELECT 1")]), doc_v2(vec![])).await;
    let checked_rev = current_rev(&f, id).await;
    // A save lands after the route read `checked_rev`.
    let (s, _, b) = put_workbook(
        &f,
        &f.owner_tok,
        id,
        Some(&checked_rev.to_string()),
        None,
        doc_v2(vec![sql_table("SELECT 2")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let n = versions(&f, id).await;
    let caps = DocCaps {
        doc: Default::default(),
        max_filled_cells: 1_000_000,
        max_sheet_rows: 10_000,
    };
    let guard = WriteGuard::none(UserId(f.owner));
    let out = store::restore_version(
        &f.db,
        WorkspaceId(f.ws),
        id,
        &guard,
        None,
        1,
        &caps,
        checked_rev,
    )
    .await
    .unwrap();
    assert!(
        matches!(out, RestoreOutcome::VersionConflict { current_rev, .. } if current_rev == checked_rev + 1),
        "{out:?}"
    );
    assert_eq!(versions(&f, id).await, n, "no new version row");
    // With the rev it now has, the same restore goes through.
    let rev = current_rev(&f, id).await;
    let out = store::restore_version(&f.db, WorkspaceId(f.ws), id, &guard, None, 1, &caps, rev)
        .await
        .unwrap();
    assert!(matches!(out, RestoreOutcome::Restored(_)), "{out:?}");
}
