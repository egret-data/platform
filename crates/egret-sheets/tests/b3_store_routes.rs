//! B3 — workbook store and CRUD, versions, trash, audit (spec §4–§6).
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

async fn add_platform_admin(db: &Db, uid: Uuid) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, r.id, 'platform' FROM roles r \
         WHERE r.scope = 'platform' AND r.name = 'platform_admin' ON CONFLICT DO NOTHING",
    )
    .bind(uid)
    .execute(&db.pool)
    .await
    .expect("add platform admin");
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

async fn fixture() -> Fixture {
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

#[tokio::test]
async fn create_get_and_list_workbooks() {
    let f = fixture().await;
    let (status, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let id = Uuid::parse_str(created["id"].as_str().expect("id")).unwrap();
    assert_eq!(created["name"], "Orders");
    assert_eq!(created["version"], 1);
    assert_eq!(created["created_by"], f.owner.to_string());
    assert_eq!(created["doc"]["tabs"][0]["key"], "t1");

    let (status, headers, got) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get: {got}");
    assert_eq!(got["id"], created["id"]);
    assert_eq!(got["doc"]["tabs"][0]["name"], "Orders");
    assert_eq!(
        headers.get("ETag").and_then(|v| v.to_str().ok()),
        Some("\"1\"")
    );

    let (status, _, list) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets", f.slug),
        Some(&f.viewer_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list: {list}");
    let items = list["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], created["id"]);
    assert_eq!(items[0]["version"], 1);
}

#[tokio::test]
async fn put_requires_if_match_and_rejects_a_stale_version() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let mut doc_b = minimal_doc();
    doc_b["tabs"][0]["name"] = json!("Orders B");

    // No If-Match -> 428.
    let (status, _, body) = put_workbook(&f, &f.owner_tok, id, None, None, doc_b.clone()).await;
    assert_eq!(
        status,
        StatusCode::PRECONDITION_REQUIRED,
        "no If-Match: {body}"
    );

    // Correct If-Match -> new version 2.
    let (status, headers, body) =
        put_workbook(&f, &f.owner_tok, id, Some("\"1\""), None, doc_b.clone()).await;
    assert_eq!(status, StatusCode::OK, "fresh save: {body}");
    assert_eq!(body["version"], 2);
    assert_eq!(body["doc"]["tabs"][0]["name"], "Orders B");
    assert_eq!(
        headers.get("ETag").and_then(|v| v.to_str().ok()),
        Some("\"2\"")
    );

    // Same stale If-Match again -> 409 version_conflict.
    let (status, _, body) =
        put_workbook(&f, &f.owner_tok, id, Some("1"), None, minimal_doc()).await;
    assert_eq!(status, StatusCode::CONFLICT, "stale save: {body}");
    assert_eq!(body["code"], "version_conflict", "body: {body}");
}

#[tokio::test]
async fn a_weak_if_match_from_a_gzipping_proxy_is_read_as_the_revision() {
    // nginx gzip turns `ETag: "1"` into `W/"1"`, and the browser sends that back verbatim.
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let mut doc_b = minimal_doc();
    doc_b["tabs"][0]["name"] = json!("Orders B");

    let (status, _, body) =
        put_workbook(&f, &f.owner_tok, id, Some("W/\"1\""), None, doc_b.clone()).await;
    assert_eq!(status, StatusCode::OK, "weak current tag: {body}");
    assert_eq!(body["version"], 2);
    // A weak tag of an old revision is stale like a strong one.
    let (status, _, body) =
        put_workbook(&f, &f.owner_tok, id, Some("W/\"1\""), None, minimal_doc()).await;
    assert_eq!(status, StatusCode::CONFLICT, "weak stale tag: {body}");
    assert_eq!(body["code"], "version_conflict", "{body}");
    // Garbage after the prefix is still a bad header, not revision 0.
    let (status, _, body) =
        put_workbook(&f, &f.owner_tok, id, Some("W/\"x\""), None, minimal_doc()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn doc_validation_rejects_limits_and_names_the_field() {
    let f = fixture().await;

    let cases: Vec<(Value, &str)> = vec![
        // 21 tabs
        (
            doc_with_tabs(
                (0..21)
                    .map(|i| {
                        json!({
                            "key": format!("t{i}"),
                            "name": format!("Tab {i}"),
                            "kind": "data",
                            "source": table_source()
                        })
                    })
                    .collect(),
            ),
            "tabs",
        ),
        // 501 columns in one tab
        (
            doc_with_tabs(vec![json!({
                "key": "t1",
                "name": "Wide",
                "kind": "data",
                "source": table_source(),
                "columns": (0..501).map(|i| json!({ "id": format!("c{i}"), "width": 120 })).collect::<Vec<_>>()
            })]),
            "tabs[0].columns",
        ),
        // > 1 MB serialized document
        (
            doc_with_tabs(vec![json!({
                "key": "t1",
                "name": "Huge",
                "kind": "data",
                "source": {
                    "type": "sql",
                    "database_id": "00000000-0000-0000-0000-000000000001",
                    "sql": "x".repeat(1_048_576 + 4096)
                }
            })]),
            "doc",
        ),
        // invalid tab key
        (
            doc_with_tabs(vec![json!({
                "key": "T-1",
                "name": "Bad key",
                "kind": "data",
                "source": table_source()
            })]),
            "tabs[0].key",
        ),
        // unknown filter op
        (
            doc_with_tabs(vec![json!({
                "key": "t1",
                "name": "Bad filter",
                "kind": "data",
                "source": table_source(),
                "filters": [{ "column": "c", "op": "regex", "values": ["x"] }]
            })]),
            "tabs[0].filters[0].op",
        ),
    ];

    for (case_doc, expected_field) in cases {
        let (status, body) = create_workbook(&f, &f.owner_tok, "Bad", case_doc).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{expected_field}: expected 400, body={body}"
        );
        assert_eq!(body["code"], "invalid_input", "body={body}");
        assert_eq!(body["details"]["field"], expected_field, "body={body}");
    }

    // Boundaries that must be accepted: 20 tabs and 500 columns.
    let twenty_tabs = doc_with_tabs(
        (0..20)
            .map(|i| {
                json!({
                    "key": format!("t{i}"),
                    "name": format!("Tab {i}"),
                    "kind": "data",
                    "source": table_source()
                })
            })
            .collect(),
    );
    let (status, body) = create_workbook(&f, &f.owner_tok, "Twenty", twenty_tabs).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "20 tabs must be accepted: {body}"
    );

    let five_hundred_cols = doc_with_tabs(vec![json!({
        "key": "t1",
        "name": "Wide",
        "kind": "data",
        "source": table_source(),
        "columns": (0..500).map(|i| json!({ "id": format!("c{i}"), "width": 120 })).collect::<Vec<_>>()
    })]);
    let (status, body) = create_workbook(&f, &f.owner_tok, "Wide", five_hundred_cols).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "500 columns must be accepted: {body}"
    );
}

#[tokio::test]
async fn autosave_coalesces_same_user_within_60s_and_other_user_creates_a_version() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let mut doc_b = minimal_doc();
    doc_b["tabs"][0]["name"] = json!("B");
    let (status, _, body) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, doc_b).await;
    assert_eq!(status, StatusCode::OK, "first save: {body}");
    assert_eq!(body["version"], 2, "first save creates version 2");

    let mut doc_c = minimal_doc();
    doc_c["tabs"][0]["name"] = json!("C");
    let (status, _, body) = put_workbook(&f, &f.owner_tok, id, Some("2"), None, doc_c).await;
    assert_eq!(status, StatusCode::OK, "second save: {body}");
    assert_eq!(
        body["version"], 2,
        "same user < 60s updates the same version row"
    );
    assert_eq!(body["doc"]["tabs"][0]["name"], "C");

    let versions: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM sheets.workbook_versions WHERE workbook_id = $1 ORDER BY version",
    )
    .bind(id)
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        versions,
        vec![1, 2],
        "coalesced save does not add a version"
    );
    let v2_doc: Value = sqlx::query_scalar(
        "SELECT doc FROM sheets.workbook_versions WHERE workbook_id = $1 AND version = 2",
    )
    .bind(id)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        v2_doc["tabs"][0]["name"], "C",
        "v2 row holds the latest doc"
    );

    let mut doc_d = minimal_doc();
    doc_d["tabs"][0]["name"] = json!("D");
    let (status, _, body) = put_workbook(&f, &f.editor_tok, id, Some("3"), None, doc_d).await;
    assert_eq!(status, StatusCode::OK, "other user: {body}");
    assert_eq!(
        body["version"], 3,
        "another user always creates a new version"
    );
}

#[tokio::test]
async fn retention_keeps_the_last_200_versions() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "History", minimal_doc()).await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let typed = doc::parse(minimal_doc()).expect("minimal doc parses");

    let mut current = 1i64;
    for i in 0..200u32 {
        // Alternate authors so no autosave coalescing applies.
        let author = if i % 2 == 0 { f.editor } else { f.owner };
        let outcome = store::update(
            &f.db,
            egret_core::ids::WorkspaceId(f.ws),
            id,
            egret_core::ids::UserId(author),
            None,
            &typed,
            current,
        )
        .await
        .expect("store update");
        match outcome {
            store::UpdateOutcome::Updated(wb) => current = wb.version,
            other => panic!("unexpected update outcome: {other:?}"),
        }
    }
    assert_eq!(current, 201, "create + 200 saves = version 201");

    let (count, min, max): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), min(version), max(version) FROM sheets.workbook_versions \
         WHERE workbook_id = $1",
    )
    .bind(id)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        (count, min, max),
        (200, 2, 201),
        "retention keeps the last 200 versions"
    );

    let (status, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}/versions", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "versions: {body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 200);
    assert_eq!(body["items"][0]["version"], 201, "newest first");
}

#[tokio::test]
async fn restore_version_creates_a_new_version_with_a_label() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let mut doc_b = minimal_doc();
    doc_b["tabs"][0]["name"] = json!("B");
    let (status, _, body) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, doc_b).await;
    assert_eq!(status, StatusCode::OK, "save v2: {body}");

    let (status, _, restored) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/versions/1/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "restore: {restored}");
    assert_eq!(restored["version"], 3, "restore creates a new version");
    assert_eq!(
        restored["doc"]["tabs"][0]["name"], "Orders",
        "restored doc is v1"
    );

    let (status, _, versions) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}/versions", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = versions["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["version"], 3);
    assert_eq!(items[0]["label"], "Restored from v1");
    assert_eq!(items[1]["version"], 2);
    assert!(items[1]["label"].is_null());

    // v2 still holds its own document; nothing was overwritten in place.
    let (status, _, detail) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}/versions/2", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["version"], 2);
    assert_eq!(detail["doc"]["tabs"][0]["name"], "B");
}

#[tokio::test]
async fn duplicate_is_owned_by_the_caller_and_copies_no_shares() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let source = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    grant_object(&f.db, source, f.viewer, "ws_viewer").await;

    let (status, _, copy) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{source}/duplicate", f.slug),
        Some(&f.editor_tok),
        &[],
        Some(json!({ "name": "Copy of Orders" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "duplicate: {copy}");
    let copy_id = Uuid::parse_str(copy["id"].as_str().unwrap()).unwrap();
    assert_ne!(copy_id, source);
    assert_eq!(
        copy["created_by"],
        f.editor.to_string(),
        "caller is the owner"
    );
    assert_eq!(copy["version"], 1);
    assert_eq!(copy["doc"]["tabs"][0]["key"], "t1");

    let copied_shares: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM access_grants \
         WHERE scope_type = 'object' AND scope_id = $1 AND object_type = 'sheet'",
    )
    .bind(copy_id)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(copied_shares, 0, "duplicate copies no shares");
    let source_shares: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM access_grants \
         WHERE scope_type = 'object' AND scope_id = $1 AND object_type = 'sheet'",
    )
    .bind(source)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(source_shares, 1, "source shares are untouched");
}

#[tokio::test]
async fn trash_restore_delete_rules_and_list_filters() {
    let f = fixture().await;
    let (_, one) = create_workbook(&f, &f.owner_tok, "One", minimal_doc()).await;
    let (_, two) = create_workbook(&f, &f.owner_tok, "Two", minimal_doc()).await;
    let one_id = Uuid::parse_str(one["id"].as_str().unwrap()).unwrap();
    let two_id = Uuid::parse_str(two["id"].as_str().unwrap()).unwrap();

    let list = |trash: bool| {
        let app = f.app.clone();
        let uri = format!("/v1/ws/{}/sheets?trash={trash}", f.slug);
        let tok = f.owner_tok.clone(); // the trash bin is owner/manager-only
        async move { send(&app, "GET", &uri, Some(&tok), &[], None).await }
    };
    let (status, _, body) = list(false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);

    let (status, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{one_id}/trash", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, _, live) = list(false).await;
    let ids: Vec<&str> = live["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![two_id.to_string().as_str()],
        "live list hides trashed"
    );

    let (status, _, trashed) = list(true).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = trashed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![one_id.to_string().as_str()],
        "trash list shows only trashed"
    );

    // Delete while live -> 409.
    let (status, _, body) = send(
        &f.app,
        "DELETE",
        &format!("/v1/ws/{}/sheets/{two_id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "delete live: {body}");

    // Restore.
    let (status, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{one_id}/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, live) = list(false).await;
    assert_eq!(live["items"].as_array().unwrap().len(), 2);

    // Trash then delete permanently.
    let (status, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{one_id}/trash", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, body) = send(
        &f.app,
        "DELETE",
        &format!("/v1/ws/{}/sheets/{one_id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "delete trashed: {body}");

    let (status, _, _) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{one_id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
            .bind(one_id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(left, 0, "versions cascade with the workbook");
}

#[tokio::test]
async fn audit_events_carry_the_workbook_id_and_version() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();

    let mut doc_b = minimal_doc();
    doc_b["tabs"][0]["name"] = json!("B");
    let (status, _, body) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, doc_b).await;
    assert_eq!(status, StatusCode::OK, "update: {body}");

    let (status, _, copy) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/duplicate", f.slug),
        Some(&f.editor_tok),
        &[],
        Some(json!({ "name": "Copy" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let copy_id = Uuid::parse_str(copy["id"].as_str().unwrap()).unwrap();

    let (status, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/versions/1/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/trash", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/trash", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = send(
        &f.app,
        "DELETE",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let events = drain_audit(&f).await;

    let verify = |action: &str, workbook: Uuid, version: i64| {
        let detail = sheet_mutation(&events, action, workbook)
            .unwrap_or_else(|| panic!("missing audit event {action} for {workbook}: {events:?}"));
        assert_eq!(
            detail["version"], version,
            "{action} detail must carry version {version}: {detail}"
        );
        assert!(
            detail.get("doc").is_none(),
            "{action} must not carry the document: {detail}"
        );
    };
    verify("sheet.create", id, 1);
    verify("sheet.update", id, 2);
    assert_eq!(
        sheet_mutation(&events, "sheet.update", id).unwrap(),
        json!({ "version": 2 }),
        "sheet.update carries the version only, no doc"
    );
    verify("sheet.duplicate", copy_id, 1);
    verify("sheet.version_restore", id, 3);
    verify("sheet.trash", id, 3);
    verify("sheet.restore", id, 3);
    verify("sheet.delete", id, 3);
}

#[tokio::test]
async fn negative_permissions_and_cross_workspace_ids() {
    let f = fixture().await;

    // ws_viewer lacks sheet:write -> POST 403.
    let (status, body) = create_workbook(&f, &f.viewer_tok, "Denied", minimal_doc()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "ws_viewer create: {body}");

    let (_, created) = create_workbook(&f, &f.owner_tok, "Shared", minimal_doc()).await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    grant_object(&f.db, id, f.outsider, "ws_viewer").await;

    // An object-guest Viewer grantee can read the workbook (WsContext admits the guest).
    let (status, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.outsider_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Viewer grantee GET: {body}");

    // ...but cannot write it.
    let mut doc_b = minimal_doc();
    doc_b["tabs"][0]["name"] = json!("B");
    let (status, _, body) = put_workbook(&f, &f.outsider_tok, id, Some("1"), None, doc_b).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "Viewer grantee PUT: {body}");
    let (status, _, body) =
        put_workbook(&f, &f.viewer_tok, id, Some("1"), None, minimal_doc()).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "ws_viewer PUT without write: {body}"
    );

    // Another workspace's workbook id -> 404.
    let (ws2, _slug2) = seed_workspace(&f.db, f.owner).await;
    let other = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by, version) \
         VALUES ($1, $2, 'Other', $3, 1)",
    )
    .bind(other)
    .bind(ws2)
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author) \
         VALUES ($1, 1, $2, $3)",
    )
    .bind(other)
    .bind(minimal_doc())
    .bind(f.owner)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (status, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{other}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "cross-workspace id: {body}");
}

fn wb_id(v: &Value) -> Uuid {
    Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn two_tabs_of_the_same_user_cannot_overwrite_each_other_inside_the_coalesce_window() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);

    // Tab A and tab B both read the workbook, so both hold the same ETag.
    let (_, headers, _) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    let stale = headers["etag"].to_str().unwrap().to_string();

    // Two saves land inside the 60 s window; the second coalesces into the first one's row.
    let mut d1 = minimal_doc();
    d1["tabs"][0]["name"] = json!("first");
    let (s, h1, b) = put_workbook(&f, &f.owner_tok, id, Some(&stale), None, d1).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let tag1 = h1["etag"].to_str().unwrap().to_string();
    assert_ne!(tag1, stale, "a write changes the ETag");
    let mut d2 = minimal_doc();
    d2["tabs"][0]["name"] = json!("second");
    let (s, h2, b) = put_workbook(&f, &f.owner_tok, id, Some(&tag1), None, d2).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["version"], 2, "second save coalesced into version 2");
    let tag2 = h2["etag"].to_str().unwrap().to_string();
    assert_ne!(tag2, tag1, "a coalesced write still changes the ETag");

    // The second tab still holds `tag1`: it must lose, not overwrite.
    let mut d3 = minimal_doc();
    d3["tabs"][0]["name"] = json!("tab B");
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&tag1), None, d3).await;
    assert_eq!(s, StatusCode::CONFLICT, "stale tab must get 409: {b}");
    assert_eq!(b["code"], "version_conflict");
}

#[tokio::test]
async fn a_trashed_workbook_is_read_only_put_restore_version_and_duplicate_are_404() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, minimal_doc()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/trash", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some("2"), None, minimal_doc()).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "PUT on trashed: {b}");
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/versions/1/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "restore-version on trashed: {b}");
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/duplicate", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": "Copy" })),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "duplicate of trashed: {b}");

    let versions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
            .bind(id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(versions, 2, "nothing was written to the trashed workbook");
    let copies: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.workbooks WHERE workspace_id = $1 AND name = 'Copy'",
    )
    .bind(f.ws)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(copies, 0);
}

#[tokio::test]
async fn concurrent_puts_with_the_same_if_match_yield_exactly_one_200_and_one_409() {
    let f = fixture().await;
    for round in 0..5 {
        let (_, created) = create_workbook(&f, &f.owner_tok, "Race", minimal_doc()).await;
        let id = wb_id(&created);
        let mut da = minimal_doc();
        da["tabs"][0]["name"] = json!(format!("a{round}"));
        let mut db_ = minimal_doc();
        db_["tabs"][0]["name"] = json!(format!("b{round}"));
        let ((sa, _, ba), (sb, _, bb)) = tokio::join!(
            put_workbook(&f, &f.owner_tok, id, Some("1"), None, da),
            put_workbook(&f, &f.editor_tok, id, Some("1"), None, db_),
        );
        let mut codes = vec![sa.as_u16(), sb.as_u16()];
        codes.sort_unstable();
        assert_eq!(codes, vec![200, 409], "round {round}: {ba} / {bb}");
        let versions: Vec<i64> = sqlx::query_scalar(
            "SELECT version FROM sheets.workbook_versions WHERE workbook_id = $1 ORDER BY 1",
        )
        .bind(id)
        .fetch_all(&f.db.pool)
        .await
        .unwrap();
        assert_eq!(
            versions,
            vec![1, 2],
            "round {round}: one winner, one new version"
        );
    }
}

#[tokio::test]
async fn doc_validation_s4_json_path_duplicate_keys_active_tab_and_body_limit() {
    let f = fixture().await;
    let tab =
        |key: &str| json!({ "key": key, "name": "T", "kind": "data", "source": table_source() });

    // serde error names the JSON path, not just `doc`.
    let mut bad = doc_with_tabs(vec![tab("t1")]);
    bad["tabs"][0]["kind"] = json!("nonsense");
    let (s, b) = create_workbook(&f, &f.owner_tok, "Bad", bad).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["field"], "tabs[0].kind", "{b}");

    // duplicate tab keys
    let dup = doc_with_tabs(vec![tab("t1"), tab("t1")]);
    let (s, b) = create_workbook(&f, &f.owner_tok, "Bad", dup).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["field"], "tabs[1].key", "{b}");

    // active_tab points nowhere
    let mut nowhere = doc_with_tabs(vec![tab("t1")]);
    nowhere["active_tab"] = json!("zz");
    let (s, b) = create_workbook(&f, &f.owner_tok, "Bad", nowhere).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["field"], "active_tab", "{b}");

    // body limit slightly above the 1 MiB document cap: 413 before the doc is parsed
    let huge = doc_with_tabs(vec![json!({
        "key": "t1", "name": "Huge", "kind": "data",
        "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                    "sql": "x".repeat(1_300_000) }
    })]);
    let (s, _) = create_workbook(&f, &f.owner_tok, "Huge", huge).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn update_and_restore_return_the_state_written_in_their_own_transaction() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    let ws = egret_core::ids::WorkspaceId(f.ws);
    let mut d = minimal_doc();
    d["tabs"][0]["name"] = json!("B");
    let parsed = doc::parse(d).unwrap();
    let out = store::update(
        &f.db,
        ws,
        id,
        egret_core::ids::UserId(f.owner),
        Some("Renamed"),
        &parsed,
        1,
    )
    .await
    .unwrap();
    let store::UpdateOutcome::Updated(wb) = out else {
        panic!("expected Updated");
    };
    assert_eq!(wb.name, "Renamed");
    assert_eq!(wb.version, 2);
    assert_eq!(wb.doc, parsed);
}

#[tokio::test]
async fn restore_version_moves_the_etag_so_a_stale_tab_cannot_overwrite_the_restore() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    let mut d = minimal_doc();
    d["tabs"][0]["name"] = json!("B");
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, d.clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    d["tabs"][0]["name"] = json!("C");
    let (s, h, b) = put_workbook(&f, &f.owner_tok, id, Some("2"), None, d.clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let before = h["etag"].to_str().unwrap().to_string();

    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/versions/1/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, h, _) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_ne!(
        h["etag"].to_str().unwrap(),
        before,
        "restore changes the ETag"
    );
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&before), None, d).await;
    assert_eq!(s, StatusCode::CONFLICT, "stale tab after restore: {b}");
}

#[tokio::test]
async fn restore_version_returns_an_etag_usable_for_the_next_put() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    let mut d = minimal_doc();
    d["tabs"][0]["name"] = json!("B");
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, d.clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let (s, h, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/versions/1/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let restore_tag = h
        .get("etag")
        .expect("restore response carries an ETag")
        .to_str()
        .unwrap()
        .to_string();
    let (_, gh, _) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(
        restore_tag,
        gh["etag"].to_str().unwrap(),
        "restore ETag equals the following GET's"
    );
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&restore_tag), None, d.clone()).await;
    assert_eq!(s, StatusCode::OK, "PUT with the restore ETag: {b}");
    // negative: the pre-restore token is stale
    let (s, _, _) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, d).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

/// The ETag is the concurrency token `rev`, never the history `version`. A coalesced autosave
/// bumps `rev` but keeps `version`, so after one the two numbers differ and every route that
/// emits an ETag (GET, PUT, restore-version) must report `rev`.
#[tokio::test]
async fn etag_is_rev_not_version_on_get_put_and_restore_when_they_differ() {
    let f = fixture().await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    let mut d = minimal_doc();
    d["tabs"][0]["name"] = json!("B");
    // v1/rev1 -> v2/rev2 (a new version: v1 is never coalesced)
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some("1"), None, d.clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // Same author, no label, inside the window: coalesced, so v2 stays and rev becomes 3.
    d["tabs"][0]["name"] = json!("C");
    let (s, put_h, put_b) =
        put_workbook(&f, &f.owner_tok, id, Some("2"), Some("Renamed"), d.clone()).await;
    assert_eq!(s, StatusCode::OK, "{put_b}");
    assert_eq!(put_b["version"], 2, "coalesced save keeps the version");
    assert_eq!(put_h["etag"].to_str().unwrap(), "\"3\"", "PUT ETag is rev");
    assert_ne!(
        put_h["etag"].to_str().unwrap(),
        "\"2\"",
        "PUT ETag is not version"
    );

    let (_, get_h, get_b) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(get_b["version"], 2);
    assert_eq!(get_h["etag"].to_str().unwrap(), "\"3\"", "GET ETag is rev");

    // Restore creates v3 and bumps rev to 4.
    let (s, rest_h, rest_b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/versions/1/restore", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{rest_b}");
    assert_eq!(rest_b["version"], 3);
    assert_eq!(
        rest_h["etag"].to_str().unwrap(),
        "\"4\"",
        "restore ETag is rev"
    );
    assert_ne!(
        rest_h["etag"].to_str().unwrap(),
        "\"3\"",
        "restore ETag is not version"
    );
}

/// A one-tab document whose size grows one byte per `pad` (ASCII in the table name, no escaping).
fn padded_doc(pad: usize) -> Value {
    doc_with_tabs(vec![json!({
        "key": "t1",
        "name": "Padded",
        "kind": "data",
        "source": {
            "type": "table",
            "database_id": "00000000-0000-0000-0000-000000000001",
            "catalog": "iceberg",
            "schema": "sales",
            "table": format!("o{}", "x".repeat(pad))
        }
    })])
}

/// Size of the document as the validator measures it (the typed, re-serialised doc).
fn stored_doc_len(v: &Value) -> usize {
    serde_json::to_vec(&doc::parse(v.clone()).expect("valid doc"))
        .expect("serialise doc")
        .len()
}

/// Size of the PUT body `{"doc": ...}` exactly as `put_workbook` sends it.
fn put_body_len(v: &Value) -> usize {
    serde_json::to_vec(&json!({ "doc": v }))
        .expect("serialise body")
        .len()
}

#[tokio::test]
async fn put_over_the_body_limit_is_413_payload_too_large_and_leaves_the_workbook_unchanged() {
    use egret_sheets::routes::SHEETS_BODY_LIMIT_BYTES;

    let f = fixture().await;
    let (status, created) = create_workbook(&f, &f.owner_tok, "Limits", minimal_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let id = Uuid::parse_str(created["id"].as_str().expect("id")).unwrap();
    let get = || async {
        send(
            &f.app,
            "GET",
            &format!("/v1/ws/{}/sheets/{id}", f.slug),
            Some(&f.owner_tok),
            &[],
            None,
        )
        .await
    };
    let (s, h0, before) = get().await;
    assert_eq!(s, StatusCode::OK, "{before}");
    let etag0 = h0.get("ETag").expect("etag").to_str().unwrap().to_string();

    // Body one byte over the sheets body limit: 413 `payload_too_large`, nothing stored.
    let base = put_body_len(&padded_doc(0));
    let over = padded_doc(SHEETS_BODY_LIMIT_BYTES + 1 - base);
    assert_eq!(put_body_len(&over), SHEETS_BODY_LIMIT_BYTES + 1);
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&etag0), None, over).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["code"], "payload_too_large", "{b}");

    let (s, h, after) = get().await;
    assert_eq!(s, StatusCode::OK, "{after}");
    assert_eq!(h.get("ETag").unwrap().to_str().unwrap(), etag0);
    assert_eq!(after["version"], before["version"]);
    assert_eq!(after["doc"], before["doc"]);

    // Body exactly at the body limit is read (not 413); its doc is over the 1 MiB doc cap → 400 `doc`.
    let at_body = padded_doc(SHEETS_BODY_LIMIT_BYTES - base);
    assert_eq!(put_body_len(&at_body), SHEETS_BODY_LIMIT_BYTES);
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&etag0), None, at_body).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["field"], "doc", "{b}");

    // Doc one byte over the doc cap → 400 `doc`; still nothing stored.
    let doc_base = stored_doc_len(&padded_doc(0));
    let doc_over = padded_doc(doc::MAX_DOC_BYTES + 1 - doc_base);
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&etag0), None, doc_over).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["field"], "doc", "{b}");
    let (_, h, after) = get().await;
    assert_eq!(h.get("ETag").unwrap().to_str().unwrap(), etag0);
    assert_eq!(after["doc"], before["doc"]);

    // Doc exactly at the doc cap → 200, saved as a new rev.
    let at_doc = padded_doc(doc::MAX_DOC_BYTES - doc_base);
    assert_eq!(stored_doc_len(&at_doc), doc::MAX_DOC_BYTES);
    let (s, h, b) = put_workbook(&f, &f.owner_tok, id, Some(&etag0), None, at_doc.clone()).await;
    assert_eq!(s, StatusCode::OK, "{}", b["message"]);
    assert_ne!(h.get("ETag").unwrap().to_str().unwrap(), etag0);
    let (_, _, after) = get().await;
    assert_eq!(
        after["doc"]["tabs"][0]["source"]["table"],
        at_doc["tabs"][0]["source"]["table"]
    );
}

#[tokio::test]
async fn trash_list_shows_only_workbooks_the_caller_created_or_can_manage() {
    let f = fixture().await;
    let secret = format!("SecretPlan-{}", Uuid::new_v4().simple());
    let (s, wb) = create_workbook(&f, &f.owner_tok, &secret, minimal_doc()).await;
    assert_eq!(s, StatusCode::CREATED, "{wb}");
    let id = Uuid::parse_str(wb["id"].as_str().unwrap()).unwrap();
    // An outsider with an object-level viewer grant takes the guest path.
    grant_object(&f.db, id, f.outsider, "ws_viewer").await;
    let (s, _, _) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/trash", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let admin = seed_user(&f.db).await;
    add_member(&f.db, f.ws, admin, "ws_admin").await;
    let sessions = SessionService::new(
        f.db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let admin_tok = token_for(&sessions, admin).await;

    let uri = format!("/v1/ws/{}/sheets?trash=true", f.slug);
    let owner_id = f.owner.to_string();
    for (who, tok) in [
        ("viewer", &f.viewer_tok),
        ("editor", &f.editor_tok),
        ("object-grant guest", &f.outsider_tok),
    ] {
        let (s, _, body) = send(&f.app, "GET", &uri, Some(tok), &[], None).await;
        assert_eq!(s, StatusCode::OK, "{who}: {body}");
        let raw = body.to_string();
        assert!(!raw.contains(&secret), "{who} sees the trashed name: {raw}");
        assert!(
            !raw.contains(&owner_id),
            "{who} sees the trashed created_by: {raw}"
        );
        assert_eq!(body["items"], json!([]), "{who}");
    }
    for (who, tok) in [("owner", &f.owner_tok), ("admin", &admin_tok)] {
        let (s, _, body) = send(&f.app, "GET", &uri, Some(tok), &[], None).await;
        assert_eq!(s, StatusCode::OK, "{who}: {body}");
        let ids: Vec<&str> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec![id.to_string().as_str()], "{who} sees it");
    }
}

#[tokio::test]
async fn the_list_names_the_creator_for_readers_without_manage_members() {
    let f = fixture().await;
    let display = format!("Owner Name {}", Uuid::new_v4().simple());
    sqlx::query("UPDATE users SET name = $2 WHERE id = $1")
        .bind(f.owner)
        .bind(&display)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let email: String = sqlx::query_scalar("SELECT email::text FROM users WHERE id = $1")
        .bind(f.owner)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let (s, wb) = create_workbook(&f, &f.owner_tok, "Named", minimal_doc()).await;
    assert_eq!(s, StatusCode::CREATED, "{wb}");

    // ws_viewer has no workspace:manage_members.
    let (s, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets", f.slug),
        Some(&f.viewer_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        body["items"][0]["created_by_name"],
        json!(display),
        "{body}"
    );
    assert!(!body.to_string().contains(&email), "never an email: {body}");

    // The trash list carries it too.
    let id = wb["id"].as_str().unwrap();
    send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/trash", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    let (s, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets?trash=true", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        body["items"][0]["created_by_name"],
        json!(display),
        "{body}"
    );
}

#[tokio::test]
async fn a_deleted_or_unnamed_creator_is_a_null_name_never_an_email_or_id() {
    let f = fixture().await;
    let gone = seed_user(&f.db).await;
    let unnamed = seed_user(&f.db).await;
    let doc = doc::parse(minimal_doc()).unwrap();
    let ws = egret_core::ids::WorkspaceId(f.ws);
    let a = store::create(&f.db, ws, egret_core::ids::UserId(gone), "Gone", None, &doc)
        .await
        .unwrap();
    let b = store::create(
        &f.db,
        ws,
        egret_core::ids::UserId(unnamed),
        "Unnamed",
        None,
        &doc,
    )
    .await
    .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(gone)
        .execute(&f.db.pool)
        .await
        .unwrap();

    let (s, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets", f.slug),
        Some(&f.viewer_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let items = body["items"].as_array().unwrap();
    for (id, who) in [(a.id, "deleted"), (b.id, "unnamed")] {
        let item = items
            .iter()
            .find(|i| i["id"] == json!(id.to_string()))
            .unwrap_or_else(|| panic!("{who} listed: {body}"));
        let obj = item.as_object().unwrap();
        assert!(
            obj.contains_key("created_by_name"),
            "{who}: field present: {item}"
        );
        assert_eq!(item["created_by_name"], Value::Null, "{who}: {item}");
    }
}

/// A multipart body of `size` bytes holding one `file` part.
fn multipart_upload(size: usize) -> (String, Vec<u8>) {
    let boundary = "egret-s4-b1-boundary";
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.csv\"\r\nContent-Type: text/csv\r\n\r\n"
    )
    .into_bytes();
    body.extend(std::iter::repeat_n(b'a', size));
    body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn post_upload(f: &Fixture, uri: &str, size: usize) -> (StatusCode, Value) {
    let (content_type, bytes) = multipart_upload(size);
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("Cookie", format!("egret_session={}", f.owner_tok))
        .header("Content-Type", content_type)
        .body(Body::from(bytes))
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

/// `POST /imports` carries its own body limit (100 MiB + 1 MiB): a 2 MB file — over the
/// 1 MiB document cap every other sheets route keeps — reaches the handler (here `503
/// import_unavailable`: the fixture has no object store), not a 413.
#[tokio::test]
async fn import_upload_over_the_doc_cap_reaches_the_stub_and_other_routes_keep_the_cap() {
    let f = fixture().await;
    let (status, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let id = created["id"].as_str().expect("id").to_string();
    let base = format!("/v1/ws/{}/sheets/{id}", f.slug);
    let two_mb = 2 * 1024 * 1024;
    let (status, body) = post_upload(&f, &format!("{base}/imports"), two_mb).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "import_unavailable", "{body}");
    // The per-route limit is scoped: the doc cap still guards the workbook PUT.
    let big_name = "x".repeat(two_mb);
    let (status, _, body) = send(
        &f.app,
        "PUT",
        &base,
        Some(&f.owner_tok),
        &[("If-Match", "\"1\"")],
        Some(json!({ "name": big_name, "doc": minimal_doc() })),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
}

/// `GET /{id}` always carries `refresh_status`; `null` until B3 stores a run.
#[tokio::test]
async fn get_workbook_carries_a_null_refresh_status() {
    let f = fixture().await;
    let (status, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let obj = created.as_object().expect("object");
    assert!(obj.contains_key("refresh_status"), "{created}");
    assert_eq!(created["refresh_status"], Value::Null);
    let id = created["id"].as_str().expect("id");
    let (status, _, got) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.viewer_tok),
        &[],
        None,
    )
    .await;
    if status == StatusCode::OK {
        assert_eq!(got["refresh_status"], Value::Null, "{got}");
    }
    let (status, _, got) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert!(
        got.as_object().unwrap().contains_key("refresh_status"),
        "{got}"
    );
}

async fn set_display_name(f: &Fixture, id: Uuid, name: &str) {
    sqlx::query("UPDATE users SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
        .execute(&f.db.pool)
        .await
        .unwrap();
}

async fn seed_version(
    f: &Fixture,
    wb: Uuid,
    version: i64,
    author: Uuid,
    authors: Option<Vec<Uuid>>,
) {
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author, authors) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(wb)
    .bind(version)
    .bind(minimal_doc())
    .bind(author)
    .bind(authors)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

async fn versions_of(f: &Fixture, wb: Uuid) -> Value {
    let (status, _, body) = send(
        &f.app,
        "GET",
        &format!("/v1/ws/{}/sheets/{wb}/versions", f.slug),
        Some(&f.owner_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "versions: {body}");
    body
}

#[tokio::test]
async fn version_authors_name_every_writer_and_keep_the_existing_author() {
    let f = fixture().await;
    set_display_name(&f, f.owner, "Lan").await;
    set_display_name(&f, f.editor, "Minh").await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    seed_version(&f, id, 2, f.owner, Some(vec![f.owner, f.editor])).await;

    let body = versions_of(&f, id).await;
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{body}");
    let v2 = &items[0];
    assert_eq!(v2["version"], 2);
    assert_eq!(v2["author"], f.owner.to_string(), "the old field stays");
    assert_eq!(
        v2["authors"],
        json!([
            { "id": f.owner.to_string(), "display_name": "Lan" },
            { "id": f.editor.to_string(), "display_name": "Minh" },
        ]),
        "{body}"
    );
    let v1 = &items[1];
    assert_eq!(v1["version"], 1);
    assert_eq!(
        v1["authors"],
        json!([{ "id": f.owner.to_string(), "display_name": "Lan" }]),
        "a version without an authors list names its author: {body}"
    );
}

#[tokio::test]
async fn version_authors_show_deleted_user_for_gone_and_other_workspace_people() {
    let f = fixture().await;
    set_display_name(&f, f.owner, "Lan").await;
    set_display_name(&f, f.outsider, "Out").await;
    let gone = seed_user(&f.db).await;
    set_display_name(&f, gone, "Gone").await;
    add_member(&f.db, f.ws, gone, "ws_editor").await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    seed_version(&f, id, 2, f.owner, Some(vec![f.owner, gone])).await;
    seed_version(&f, id, 3, f.owner, Some(vec![f.owner, f.outsider])).await;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(gone)
        .execute(&f.db.pool)
        .await
        .unwrap();

    let body = versions_of(&f, id).await;
    let items = body["items"].as_array().unwrap();
    assert_eq!(
        items[0]["authors"],
        json!([
            { "id": f.owner.to_string(), "display_name": "Lan" },
            { "id": f.outsider.to_string(), "display_name": "Deleted user" },
        ]),
        "a person of another workspace is never named: {body}"
    );
    assert_eq!(
        items[1]["authors"],
        json!([
            { "id": f.owner.to_string(), "display_name": "Lan" },
            { "id": gone.to_string(), "display_name": "Deleted user" },
        ]),
        "a deleted account is Deleted user: {body}"
    );
}

#[tokio::test]
async fn version_authors_with_equal_names_are_both_kept() {
    let f = fixture().await;
    set_display_name(&f, f.owner, "Lan").await;
    set_display_name(&f, f.editor, "Lan").await;
    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    seed_version(&f, id, 2, f.owner, Some(vec![f.owner, f.editor])).await;

    let body = versions_of(&f, id).await;
    assert_eq!(
        body["items"][0]["authors"],
        json!([
            { "id": f.owner.to_string(), "display_name": "Lan" },
            { "id": f.editor.to_string(), "display_name": "Lan" },
        ]),
        "{body}"
    );
}

#[tokio::test]
async fn version_authors_never_include_an_email_or_a_part_of_one() {
    let f = fixture().await;
    set_display_name(&f, f.owner, "Lan").await;
    let mut canaries: Vec<String> = Vec::new();
    let with_canary = |name: &str| {
        let local = format!("CANARY_LOCAL_{}", uuid::Uuid::new_v4().simple());
        let email = format!("{local}@egret.local");
        (name.replace("EMAIL", &email), local, email)
    };
    let mut members: Vec<(Uuid, String)> = Vec::new();
    for kind in 0..5 {
        let (name, local, email) = match kind {
            0 => with_canary(""),
            1 => with_canary("EMAIL"),
            2 => with_canary("Lan <EMAIL>"),
            3 => with_canary("  EMAIL  "),
            _ => with_canary("   "),
        };
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (provider, email, name) VALUES ('local', $1, $2) RETURNING id",
        )
        .bind(&email)
        .bind(&name)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
        add_member(&f.db, f.ws, id, "ws_editor").await;
        canaries.push(local);
        canaries.push(email);
        members.push((id, "Unnamed user".into()));
    }
    // A platform admin has no workspace grant; they are named (or Unnamed user without a
    // usable name), never Deleted user.
    let (admin_email, admin_local) = {
        let local = format!("CANARY_LOCAL_{}", uuid::Uuid::new_v4().simple());
        (format!("{local}@egret.local"), local)
    };
    let admin: Uuid = sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, '') RETURNING id",
    )
    .bind(&admin_email)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    add_platform_admin(&f.db, admin).await;
    canaries.push(admin_local);
    canaries.push(admin_email);
    members.push((admin, "Unnamed user".into()));
    let named_admin = seed_user(&f.db).await;
    set_display_name(&f, named_admin, "Ana").await;
    add_platform_admin(&f.db, named_admin).await;
    members.push((named_admin, "Ana".into()));

    let (_, created) = create_workbook(&f, &f.owner_tok, "Orders", minimal_doc()).await;
    let id = wb_id(&created);
    let mut authors = vec![f.owner];
    authors.extend(members.iter().map(|(id, _)| *id));
    seed_version(&f, id, 2, f.owner, Some(authors)).await;

    let body = versions_of(&f, id).await;
    let raw = body.to_string();
    for canary in &canaries {
        assert!(
            !raw.contains(canary),
            "never an email or part of one: {raw}"
        );
    }
    let got = body["items"][0]["authors"].as_array().unwrap();
    assert_eq!(got.len(), 1 + members.len(), "{body}");
    assert_eq!(got[0]["display_name"], "Lan", "{body}");
    for (i, (_, want)) in members.iter().enumerate() {
        assert_eq!(got[i + 1]["display_name"], *want, "{body}");
    }
}

/// What `run` answers and the statements it cost.
async fn counting_statements<T>(run: impl std::future::Future<Output = T>) -> (T, usize) {
    let (out, statements) = egret_test_db::statements::capture(run).await;
    (out, statements.len())
}

#[tokio::test]
async fn a_new_connection_adds_nothing_to_the_counted_statements() {
    let f = fixture().await;
    let (_, wb) = create_workbook(&f, &f.owner_tok, "Cold", minimal_doc()).await;
    let wb = wb_id(&wb);
    let _ = versions_of(&f, wb).await;
    let (_, warm) = counting_statements(versions_of(&f, wb)).await;
    // The request now opens a connection that has never read an e-mail (`citext`).
    while let Some(connection) = f.db.pool.try_acquire() {
        connection.close().await.expect("close");
    }
    let (_, cold) = counting_statements(versions_of(&f, wb)).await;
    assert!(warm > 0, "the statements of the request were counted");
    assert_eq!(
        cold, warm,
        "a new connection is not part of what a request costs"
    );
}

#[tokio::test]
async fn a_page_of_fifty_versions_costs_the_same_statements_as_a_few() {
    let f = fixture().await;
    set_display_name(&f, f.owner, "Lan").await;
    set_display_name(&f, f.editor, "Minh").await;
    let (_, few) = create_workbook(&f, &f.owner_tok, "Few", minimal_doc()).await;
    let few = wb_id(&few);
    for version in 2..=5 {
        let author = if version % 2 == 0 { f.owner } else { f.editor };
        seed_version(&f, few, version, author, None).await;
    }
    let (_, many) = create_workbook(&f, &f.owner_tok, "Many", minimal_doc()).await;
    let many = wb_id(&many);
    for version in 2..=50 {
        let author = if version % 2 == 0 { f.owner } else { f.editor };
        seed_version(&f, many, version, author, None).await;
    }
    // Warm anything the route caches so the two counts differ only by the page size.
    let _ = versions_of(&f, few).await;

    let (a, spent_few) = counting_statements(versions_of(&f, few)).await;
    let (b, spent_many) = counting_statements(versions_of(&f, many)).await;
    assert_eq!(a["items"].as_array().unwrap().len(), 5, "{a}");
    assert_eq!(b["items"].as_array().unwrap().len(), 50, "{b}");
    assert_eq!(a["items"][0]["authors"][0]["display_name"], "Minh", "{a}");
    assert_eq!(b["items"][0]["authors"][0]["display_name"], "Lan", "{b}");
    assert!(spent_many > 0, "the statements of the request were counted");
    assert_eq!(
        spent_many, spent_few,
        "50 versions cost the same statements as 5: {spent_many} vs {spent_few}"
    );
    assert!(
        spent_many <= 30,
        "a page of 50 versions cost {spent_many} statements"
    );
}
