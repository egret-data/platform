//! G2 QA S1/S2 — SQL authoring and document validation for object sources, on every path that
//! stores a doc (create, PUT, duplicate, ops). DB-gated on `egret_test`.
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

fn sql_table(id: &str, name: &str, sql: &str) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 15, "cols": 6 },
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": sql } })
}

fn doc2(objects: Vec<Value>) -> Value {
    json!({ "schema": 2, "active_tab": "s1",
            "tabs": [{ "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": objects }] })
}

async fn workbook_count(f: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.workbooks WHERE workspace_id = $1")
        .bind(f.ws)
        .fetch_one(&f.db.pool)
        .await
        .expect("count")
}

fn forbidden(status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], "forbidden", "{body}");
}

#[tokio::test]
async fn a_sql_table_object_needs_query_run_to_create_a_workbook() {
    let f = fixture(2).await;
    let doc = doc2(vec![sql_table("t1", "Orders", "SELECT 1")]);
    let (s, b) = create_workbook(&f, &f.writer_tok, "W", doc.clone()).await;
    forbidden(s, &b);
    assert_eq!(workbook_count(&f).await, 0, "nothing stored");
    let (s, b) = create_workbook(&f, &f.owner_tok, "W", doc).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

#[tokio::test]
async fn a_sql_table_object_needs_query_run_to_save_but_an_existing_one_may_stay() {
    let f = fixture(2).await;
    let (s, b) = create_workbook(
        &f,
        &f.owner_tok,
        "W",
        doc2(vec![sql_table("t1", "Orders", "SELECT 1")]),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = Uuid::parse_str(b["id"].as_str().unwrap()).unwrap();
    let rev = current_rev(&f, id).await;
    // A new SQL object, or a changed SQL text: refused, rev unchanged.
    for doc in [
        doc2(vec![
            sql_table("t1", "Orders", "SELECT 1"),
            json!({ "type": "table", "id": "t2", "name": "More", "anchor": { "r": 0, "c": 10 },
                    "size": { "rows": 5, "cols": 2 },
                    "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                                "sql": "SELECT 2" } }),
        ]),
        doc2(vec![sql_table("t1", "Orders", "SELECT secret FROM t")]),
    ] {
        let (s, _, b) =
            put_workbook(&f, &f.writer_tok, id, Some(&rev.to_string()), None, doc).await;
        forbidden(s, &b);
        assert_eq!(current_rev(&f, id).await, rev, "nothing stored");
    }
    // Keeping the stored SQL (and renaming the object) is fine for the writer.
    let (s, _, b) = put_workbook(
        &f,
        &f.writer_tok,
        id,
        Some(&rev.to_string()),
        None,
        doc2(vec![sql_table("t1", "Renamed", "SELECT 1")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn duplicating_a_workbook_with_a_sql_table_object_needs_query_run() {
    let f = fixture(2).await;
    let (s, b) = create_workbook(
        &f,
        &f.owner_tok,
        "W",
        doc2(vec![sql_table("t1", "Orders", "SELECT 1")]),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let uri = format!("/v1/ws/{}/sheets/{id}/duplicate", f.slug);
    let before = workbook_count(&f).await;
    let (s, _, b) = send(
        &f.app,
        "POST",
        &uri,
        Some(&f.writer_tok),
        &[],
        Some(json!({ "name": "c" })),
    )
    .await;
    forbidden(s, &b);
    assert_eq!(workbook_count(&f).await, before, "nothing stored");
    let (s, _, b) = send(
        &f.app,
        "POST",
        &uri,
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": "c" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

#[tokio::test]
async fn object_ops_with_sql_need_query_run_but_moving_an_existing_one_does_not() {
    let f = fixture(2).await;
    let (id, rev) = make(&f).await;
    let (s, b) = post_ops(
        &f,
        &f.writer_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": sql_table("t1", "Orders", "SELECT 1") }]),
    )
    .await;
    forbidden(s, &b);
    assert_eq!(current_rev(&f, id).await, rev, "nothing stored");
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": sql_table("t1", "Orders", "SELECT 1") }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    // Changing the SQL of an existing object: refused.
    let (s, b) = post_ops(
        &f,
        &f.writer_tok,
        id,
        rev,
        json!([{ "op": "object_update", "object": sql_table("t1", "Orders", "SELECT secret FROM t") }]),
    )
    .await;
    forbidden(s, &b);
    assert_eq!(current_rev(&f, id).await, rev);
    // Moving and renaming it: allowed.
    let mut renamed = sql_table("t1", "Renamed", "SELECT 1");
    renamed["anchor"] = json!({ "r": 3, "c": 3 });
    for op in [
        json!({ "op": "object_move", "id": "t1", "anchor": { "r": 3, "c": 3 } }),
        json!({ "op": "object_update", "object": renamed }),
    ] {
        let rev = current_rev(&f, id).await;
        let (s, b) = post_ops(&f, &f.writer_tok, id, rev, json!([op])).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
}

#[tokio::test]
async fn object_ops_are_held_to_the_put_rules_and_a_refusal_stores_nothing() {
    let f = fixture(2).await;
    let (id, rev) = make(&f).await;
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": sql_table("t1", "Orders", "SELECT 1") }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    let chart = |id: &str, source: Value| {
        json!({ "type": "chart", "id": id, "name": "Chart", "anchor": { "r": 30, "c": 0 },
                "px": { "w": 640, "h": 360 },
                "viz": { "source": source, "viz_type": "bar", "filters": [],
                         "params": { "version": 2,
                           "spec": { "metrics": ["sum:a"], "dimensions": ["b"], "columns": [],
                                     "filters": [], "orderby": [], "row_limit": 10000,
                                     "rollup_groups": [["b"], []], "temporal_units": {} },
                           "settings": {} } } })
    };
    let mut big = sql_table("t9", "Big", "SELECT 1");
    big["anchor"] = json!({ "r": 40, "c": 0 });
    big["size"] = json!({ "rows": 501, "cols": 2 });
    let mut zero = big.clone();
    zero["size"] = json!({ "rows": 5, "cols": 0 });
    let mut blank = sql_table("t9", "  ", "SELECT 1");
    blank["anchor"] = json!({ "r": 40, "c": 0 });
    let mut dup = sql_table("t9", "orders", "SELECT 1");
    dup["anchor"] = json!({ "r": 40, "c": 0 });
    let mut badid = sql_table("Bad Id", "Other", "SELECT 1");
    badid["anchor"] = json!({ "r": 40, "c": 0 });
    let cases: Vec<(&str, Value)> = vec![
        (
            "id format",
            json!({ "op": "object_insert", "object": badid }),
        ),
        (
            "blank name",
            json!({ "op": "object_insert", "object": blank }),
        ),
        (
            "duplicate name",
            json!({ "op": "object_insert", "object": dup }),
        ),
        (
            "rows over 500",
            json!({ "op": "object_insert", "object": big }),
        ),
        (
            "zero cols",
            json!({ "op": "object_insert", "object": zero }),
        ),
        (
            "missing viz source",
            json!({ "op": "object_insert", "object": chart("c1", json!({ "tab": "nope" })) }),
        ),
    ];
    for (what, op) in cases.into_iter() {
        let (s, b) = post_ops(&f, &f.owner_tok, id, rev, json!([op])).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{what}: {b}");
        assert_eq!(current_rev(&f, id).await, rev, "{what}: nothing stored");
    }
    // Resize past 500 rows is refused as well.
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_resize", "id": "t1", "size": { "rows": 501, "cols": 2 } }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "resize: {b}");
    assert_eq!(current_rev(&f, id).await, rev, "nothing stored");
    // A valid chart over the table still goes through.
    let (s, b) = post_ops(
        &f,
        &f.owner_tok,
        id,
        rev,
        json!([{ "op": "object_insert", "object": chart("c1", json!({ "tab": "t1" })) }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}
