//! B6 — sheet tab storage, cell ops, open and range reads (S2 spec §4.4, §5.1, §6).
//! DB-gated on `egret_test`; builds a real `CedarPdp` after the migrations.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_metastore::Db;
use egret_sheets::sheet::cache::CacheKey;
use egret_sheets::sheet::content::{self, empty_ref};
use egret_sheets::sheet::{SheetLimits, SheetService};
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    db: Db,
    app: Router,
    slug: String,
    owner: Uuid,
    editor: Uuid,
    outsider: Uuid,
    owner_tok: String,
    editor_tok: String,
    outsider_tok: String,
    sheets: SheetService,
    state: SheetsApiState,
    _audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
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
         VALUES ($1, 'Sheets S2', $2, 'active') RETURNING id",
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

async fn fixture() -> Fixture {
    fixture_with(SheetLimits::default()).await
}

async fn fixture_with(limits: SheetLimits) -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let editor = seed_user(&db).await;
    let outsider = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, editor, "ws_editor").await;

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
    let sheets = SheetService {
        limits,
        ..SheetService::default()
    };
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        sheets: sheets.clone(),
        ..SheetsApiState::default()
    };
    let state = st.clone();
    let owner_tok = token_for(&sessions, owner).await;
    let editor_tok = token_for(&sessions, editor).await;
    let outsider_tok = token_for(&sessions, outsider).await;
    Fixture {
        db,
        app: sheets_app(st),
        slug,
        owner,
        editor,
        outsider,
        owner_tok,
        editor_tok,
        outsider_tok,
        sheets,
        state,
        _audit_rx: Arc::new(Mutex::new(rx)),
    }
}

impl Fixture {
    /// The same app (db, users, sessions) with other sheet limits and an empty model cache.
    fn with_limits(&self, limits: SheetLimits) -> Router {
        let mut st = self.state.clone();
        st.sheets = SheetService {
            limits,
            ..SheetService::default()
        };
        sheets_app(st)
    }
}

fn data_tab(key: &str) -> Value {
    json!({
        "key": key,
        "name": "Orders",
        "kind": "data",
        "source": {
            "type": "table",
            "database_id": "00000000-0000-0000-0000-000000000001",
            "catalog": "iceberg",
            "schema": "sales",
            "table": "orders"
        },
        "columns": [],
        "order": [],
        "frozen": { "columns": 0 },
        "sort": [],
        "filters": []
    })
}

fn sheet_tab(key: &str, name: &str, content: Option<&str>) -> Value {
    let mut t = json!({
        "key": key,
        "name": name,
        "kind": "sheet",
        "columns": [],
        "order": [],
        "frozen": { "columns": 0 },
        "sort": [],
        "filters": []
    });
    if let Some(c) = content {
        t["content"] = json!(c);
    }
    t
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

/// Create a workbook and return its id and ETag.
async fn create(f: &Fixture, doc: Value) -> (Uuid, String) {
    let (s, h, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": "Budget", "doc": doc })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create: {b}");
    let id = b["id"].as_str().unwrap().parse().unwrap();
    let etag = match h.get("etag") {
        Some(v) => v.to_str().unwrap().to_string(),
        None => get(f, id).await.1,
    };
    (id, etag)
}

/// Inputs (`in`) and Summary (`sum`) sheet tabs plus a data tab `d`.
async fn two_sheet_workbook(f: &Fixture) -> (Uuid, String) {
    create(
        f,
        doc_with_tabs(vec![
            sheet_tab("in", "Inputs", None),
            sheet_tab("sum", "Summary", None),
            data_tab("d"),
        ]),
    )
    .await
}

async fn get(f: &Fixture, id: Uuid) -> (Value, String) {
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

fn tab_content(wb: &Value, key: &str) -> Option<String> {
    wb["doc"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == key)
        .and_then(|t| t["content"].as_str().map(str::to_string))
}

async fn put_doc(f: &Fixture, id: Uuid, etag: &str, doc: Value) -> (StatusCode, HeaderMap, Value) {
    send(
        &f.app,
        "PUT",
        &format!("/v1/ws/{}/sheets/{id}", f.slug),
        Some(&f.owner_tok),
        &[("If-Match", etag)],
        Some(json!({ "doc": doc })),
    )
    .await
}

async fn ops_as(
    f: &Fixture,
    token: &str,
    id: Uuid,
    tab: &str,
    if_match: Option<&str>,
    body: Value,
) -> (StatusCode, HeaderMap, Value) {
    let mut headers = Vec::new();
    if let Some(v) = if_match {
        headers.push(("If-Match", v));
    }
    send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/{tab}/cells", f.slug),
        Some(token),
        &headers,
        Some(body),
    )
    .await
}

async fn ops(
    f: &Fixture,
    id: Uuid,
    tab: &str,
    etag: &str,
    list: Value,
) -> (StatusCode, HeaderMap, Value) {
    ops_as(f, &f.owner_tok, id, tab, Some(etag), json!({ "ops": list })).await
}

fn etag_of(h: &HeaderMap) -> String {
    h["etag"].to_str().unwrap().to_string()
}

fn set(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

fn find_cell<'a>(cells: &'a Value, tab: Option<&str>, r: u32, c: u32) -> Option<&'a Value> {
    cells
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["r"] == r && x["c"] == c && x.get("tab").and_then(Value::as_str) == tab)
}

async fn open(f: &Fixture, token: &str, id: Uuid, tab: &str) -> (StatusCode, Value) {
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

async fn content_rows(f: &Fixture, id: Uuid) -> Vec<(String, String)> {
    let rows: Vec<(Vec<u8>, String)> = sqlx::query_as(
        "SELECT hash, content::text FROM sheets.tab_contents WHERE workbook_id = $1",
    )
    .bind(id)
    .fetch_all(&f.db.pool)
    .await
    .expect("tab_contents");
    rows.into_iter()
        .map(|(h, c)| (format!("sha256:{}", hex(&h)), c))
        .collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

async fn version_count(f: &Fixture, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
        .bind(id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

// ── Storage ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_new_sheet_tab_gets_the_empty_hash_and_a_client_content_is_ignored() {
    let f = fixture().await;
    let forged = format!("sha256:{}", "ab".repeat(32));
    let (id, etag) = create(
        &f,
        doc_with_tabs(vec![
            sheet_tab("a", "A", None),
            sheet_tab("b", "B", Some(&forged)),
        ]),
    )
    .await;
    let (wb, _) = get(&f, id).await;
    assert_eq!(tab_content(&wb, "a").as_deref(), Some(empty_ref().as_str()));
    assert_eq!(
        tab_content(&wb, "b").as_deref(),
        Some(empty_ref().as_str()),
        "forged ref on create"
    );
    assert_eq!(content_rows(&f, id).await.len(), 1, "one shared empty row");

    // Put text into `a`, then PUT a doc that tries to overwrite `a` with the empty ref.
    let (s, h, b) = ops(&f, id, "a", &etag, json!([set(0, 0, "hello")])).await;
    assert_eq!(s, StatusCode::OK, "ops: {b}");
    let (wb, etag) = get(&f, id).await;
    let a_ref = tab_content(&wb, "a").unwrap();
    assert_ne!(a_ref, empty_ref());
    assert_eq!(etag, etag_of(&h));
    let (s, _, b) = put_doc(
        &f,
        id,
        &etag,
        doc_with_tabs(vec![
            sheet_tab("a", "A renamed", Some(&empty_ref())),
            sheet_tab("b", "B", None),
            sheet_tab("c", "C", Some(&forged)),
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "put: {b}");
    let (wb, _) = get(&f, id).await;
    assert_eq!(
        tab_content(&wb, "a").as_deref(),
        Some(a_ref.as_str()),
        "existing tab keeps its content"
    );
    assert_eq!(
        tab_content(&wb, "b").as_deref(),
        Some(empty_ref().as_str()),
        "a missing content keeps the stored one"
    );
    assert_eq!(
        tab_content(&wb, "c").as_deref(),
        Some(empty_ref().as_str()),
        "forged ref on a new tab"
    );
}

#[tokio::test]
async fn duplicating_a_tab_sends_the_source_ref_and_shares_its_content() {
    let f = fixture().await;
    let (id, etag) = create(&f, doc_with_tabs(vec![sheet_tab("a", "A", None)])).await;
    let (s, h, b) = ops(
        &f,
        id,
        "a",
        &etag,
        json!([set(1, 1, "42"), set(2, 1, "=B2*2")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "ops: {b}");
    let (wb, etag) = get(&f, id).await;
    assert_eq!(etag, etag_of(&h));
    let a_ref = tab_content(&wb, "a").unwrap();

    let (s, _, b) = put_doc(
        &f,
        id,
        &etag,
        doc_with_tabs(vec![
            sheet_tab("a", "A", None),
            sheet_tab("a2", "A (copy)", Some(&a_ref)),
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "put: {b}");
    let (wb, etag) = get(&f, id).await;
    assert_eq!(tab_content(&wb, "a2").as_deref(), Some(a_ref.as_str()));

    let (s, b) = open(&f, &f.owner_tok, id, "a2").await;
    assert_eq!(s, StatusCode::OK, "open copy: {b}");
    let cells = &b["sheet"]["cells"];
    assert_eq!(
        find_cell(cells, None, 2, 1).unwrap()["v"],
        json!({"t": "n", "v": "84"})
    );

    // Editing the copy leaves the source alone.
    let (s, _, b) = ops(&f, id, "a2", &etag, json!([set(1, 1, "1")])).await;
    assert_eq!(s, StatusCode::OK, "ops copy: {b}");
    let (wb, _) = get(&f, id).await;
    assert_eq!(tab_content(&wb, "a").as_deref(), Some(a_ref.as_str()));
    assert_ne!(tab_content(&wb, "a2").as_deref(), Some(a_ref.as_str()));
}

#[tokio::test]
async fn duplicating_a_workbook_copies_its_sheet_contents() {
    let f = fixture().await;
    let (id, etag) = create(&f, doc_with_tabs(vec![sheet_tab("a", "A", None)])).await;
    let (s, _, b) = ops(&f, id, "a", &etag, json!([set(0, 0, "7")])).await;
    assert_eq!(s, StatusCode::OK, "ops: {b}");
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/duplicate", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": "Budget copy" })),
    )
    .await;
    assert!(s.is_success(), "duplicate: {s} {b}");
    let copy: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    let (s, b) = open(&f, &f.owner_tok, copy, "a").await;
    assert_eq!(s, StatusCode::OK, "open copy: {b}");
    assert_eq!(
        find_cell(&b["sheet"]["cells"], None, 0, 0).unwrap()["v"],
        json!({"t": "n", "v": "7"})
    );
}

// ── Ops ─────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn an_op_reports_dependents_on_another_sheet_tab() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, h, b) = ops(&f, id, "sum", &etag, json!([set(2, 2, "=Inputs!B2*2")])).await;
    assert_eq!(s, StatusCode::OK, "formula: {b}");
    let etag = etag_of(&h);
    let (s, _, b) = ops(&f, id, "in", &etag, json!([set(1, 1, "21")])).await;
    assert_eq!(s, StatusCode::OK, "input: {b}");
    let changed = &b["changed"];
    let own = find_cell(changed, None, 1, 1).expect("the typed cell");
    assert_eq!(own["i"], "21");
    let dep = find_cell(changed, Some("sum"), 2, 2).expect("Summary!C3 changes");
    assert_eq!(dep["v"], json!({"t": "n", "v": "42"}));
    assert_eq!(dep["i"], "=Inputs!B2*2");
    // Inverse ops name their tab, so undo replays them from any tab.
    assert_eq!(
        b["inverse"],
        json!([{ "op": "set", "tab": "in", "r": 1, "c": 1, "input": "" }])
    );
    assert_eq!(b["reload"], false);
    assert!(b["rows"].as_u64().unwrap() >= 1000 && b["cols"].as_u64().unwrap() >= 26);
}

#[tokio::test]
async fn the_inverse_ops_restore_the_stored_content_byte_for_byte() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (_, h, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([set(0, 0, "x"), set(3, 3, "=1+1")]),
    )
    .await;
    let etag = etag_of(&h);
    assert!(b["rev"].is_i64(), "{b}");
    let (before, _) = get(&f, id).await;
    let before = tab_content(&before, "in").unwrap();

    let list = json!([
        { "op": "set_range", "r": 0, "c": 0, "inputs": [["1", "2"], ["=A1+B1", ""]] },
        { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 },
          "style": { "b": true, "num_fmt": "#,##0.00", "h": "right" } },
        { "op": "clear", "range": { "r0": 3, "c0": 3, "r1": 3, "c1": 3 }, "what": "all" },
        { "op": "resize", "cols": { "2": 300 }, "rows": { "4": 40 } },
        { "op": "freeze", "rows": 1, "columns": 2 }
    ]);
    let (s, h, b) = ops(&f, id, "in", &etag, list).await;
    assert_eq!(s, StatusCode::OK, "ops: {b}");
    let (mid, _) = get(&f, id).await;
    assert_ne!(tab_content(&mid, "in").unwrap(), before);
    let inverse = b["inverse"].clone();
    let (s, _, b) = ops(&f, id, "in", &etag_of(&h), inverse).await;
    assert_eq!(s, StatusCode::OK, "inverse: {b}");
    let (after, _) = get(&f, id).await;
    assert_eq!(
        tab_content(&after, "in").unwrap(),
        before,
        "same content hash after the inverse"
    );
}

#[tokio::test]
async fn if_match_missing_is_428_and_stale_is_409() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let body = json!({ "ops": [set(0, 0, "1")] });
    let (s, _, b) = ops_as(&f, &f.owner_tok, id, "in", None, body.clone()).await;
    assert_eq!(s, StatusCode::PRECONDITION_REQUIRED, "{b}");
    let (s, _, b) = ops_as(&f, &f.owner_tok, id, "in", Some(&etag), body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _, b) = ops_as(&f, &f.owner_tok, id, "in", Some(&etag), body).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "version_conflict");
}

#[tokio::test]
async fn ops_coalesce_for_the_same_user_and_version_for_another() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (_, h, b1) = ops(&f, id, "in", &etag, json!([set(0, 0, "1")])).await;
    let (_, h, b2) = ops(&f, id, "in", &etag_of(&h), json!([set(0, 1, "2")])).await;
    assert_eq!(
        b1["version"], b2["version"],
        "same user within 60 s keeps the version"
    );
    assert_ne!(b1["rev"], b2["rev"], "every write moves the rev");
    let (s, _, b3) = ops_as(
        &f,
        &f.editor_tok,
        id,
        "in",
        Some(&etag_of(&h)),
        json!({ "ops": [set(0, 2, "3")] }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "editor: {b3}");
    assert_eq!(
        b3["version"].as_i64().unwrap(),
        b2["version"].as_i64().unwrap() + 1
    );
    assert_eq!(version_count(&f, id).await, 3);
}

#[tokio::test]
async fn pruning_removes_only_content_no_version_refers_to() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (_, h, _) = ops(&f, id, "in", &etag, json!([set(0, 0, "1")])).await;
    let (_, h, _) = ops(&f, id, "in", &etag_of(&h), json!([set(0, 0, "2")])).await;
    let (_, h, _) = ops(&f, id, "in", &etag_of(&h), json!([set(0, 0, "3")])).await;
    // v1 refers to the empty content, v2 (coalesced) to the latest only. The contents the
    // coalesced saves replaced stay pinned a little for late readers (S5 B3); once the pin
    // ends, the next save prunes them.
    let pinned: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.tab_contents WHERE workbook_id = $1 AND pinned_until > now()",
    )
    .bind(id)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(pinned, 2, "the two replaced contents are pinned");
    sqlx::query(
        "UPDATE sheets.tab_contents SET pinned_until = now() - interval '1 second' \
          WHERE workbook_id = $1",
    )
    .bind(id)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (before, _) = get(&f, id).await;
    let replaced = tab_content(&before, "in").unwrap();
    let (_, h, _) = ops(&f, id, "in", &etag_of(&h), json!([set(0, 1, "x")])).await;
    let rows = content_rows(&f, id).await;
    let (wb, _) = get(&f, id).await;
    let latest = tab_content(&wb, "in").unwrap();
    let mut refs: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    refs.sort();
    // The content this last save replaced is pinned in its turn.
    let mut want = vec![empty_ref(), latest, replaced];
    want.sort();
    assert_eq!(refs, want, "the intermediate contents were pruned");
    // Another workbook's rows are untouched by this workbook's pruning.
    let (other, oe) = two_sheet_workbook(&f).await;
    let (_, _, _) = ops(&f, other, "in", &oe, json!([set(5, 5, "keep")])).await;
    let (_, _, _) = ops(&f, id, "in", &etag_of(&h), json!([set(0, 0, "4")])).await;
    assert_eq!(content_rows(&f, other).await.len(), 2);
}

#[tokio::test]
async fn refused_functions_and_hidden_sheet_refs_compute_to_errors() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([
            set(0, 0, "=WEBSERVICE(\"x\")"),
            set(1, 0, "=INDIRECT(\"A1\")"),
            set(2, 0, "=CELL(\"filename\")"),
            set(3, 0, "=FILTER(A:A,B:B)"),
            set(4, 0, "=__x!A1")
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for (r, name) in [
        (0, "WEBSERVICE"),
        (1, "INDIRECT"),
        (2, "CELL"),
        (3, "FILTER"),
    ] {
        let c = find_cell(&b["changed"], None, r, 0).unwrap();
        assert_eq!(
            c["v"],
            json!({"t": "e", "v": "#NAME?", "m": format!("Egret does not support {name} yet")}),
        );
        assert!(
            c["i"].as_str().unwrap().contains(name),
            "the input is kept as typed"
        );
    }
    assert_eq!(
        find_cell(&b["changed"], None, 4, 0).unwrap()["v"]["v"],
        "#REF!"
    );
}

#[tokio::test]
async fn stored_content_holds_inputs_never_computed_values() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(&f, id, "in", &etag, json!([set(0, 0, "=1234*1000")])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        find_cell(&b["changed"], None, 0, 0).unwrap()["v"]["v"],
        "1234000"
    );
    let rows = content_rows(&f, id).await;
    assert!(
        rows.iter().any(|(_, c)| c.contains("=1234*1000")),
        "{rows:?}"
    );
    assert!(
        rows.iter().all(|(_, c)| !c.contains("1234000")),
        "a computed value was stored: {rows:?}"
    );
}

// ── Negative ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_viewer_grantee_cannot_edit_cells_but_can_read_them() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    grant_object(&f.db, id, f.outsider, "ws_viewer").await;
    let (s, _, b) = ops_as(
        &f,
        &f.outsider_tok,
        id,
        "in",
        Some(&etag),
        json!({ "ops": [set(0, 0, "1")] }),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = open(&f, &f.outsider_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "viewer open: {b}");
}

#[tokio::test]
async fn a_session_of_another_viewer_is_403() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, b) = open(&f, &f.editor_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let editor_session = b["session"]
        .as_str()
        .expect("a sheet tab session")
        .to_string();
    let (s, _, b) = ops_as(
        &f,
        &f.owner_tok,
        id,
        "in",
        Some(&etag),
        json!({ "session": editor_session, "ops": [set(0, 0, "1")] }),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "session_forbidden");
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/in/cells/read", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "session": editor_session, "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 } })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}

#[tokio::test]
async fn a_data_tab_key_is_invalid_op_with_the_op_index() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(&f, id, "d", &etag, json!([set(0, 0, "1")])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op");
    assert_eq!(b["details"]["index"], 0);
    assert!(
        b["error"].as_str().unwrap().contains("This is a data tab"),
        "{b}"
    );

    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([set(0, 0, "1"), { "op": "set", "tab": "d", "r": 0, "c": 0, "input": "x" }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["index"], 1);
    assert!(
        b["error"].as_str().unwrap().contains("This is a data tab"),
        "{b}"
    );
}

#[tokio::test]
async fn a_failing_op_names_its_index_and_changes_nothing() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([set(0, 0, "1"), set(0, 0, "2"), set(100_000, 0, "x")]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op");
    assert_eq!(b["details"]["index"], 2);
    let (_, now) = get(&f, id).await;
    assert_eq!(now, etag, "nothing was written");
}

#[tokio::test]
async fn a_quote_prefixed_input_reads_back_with_its_quote_as_text() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([set(0, 0, "'=1+1"), set(0, 1, "'123"), set(0, 2, "=A1")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let check = |cells: &Value, from: &str| {
        let a1 = find_cell(cells, None, 0, 0).unwrap_or_else(|| panic!("{from}: A1 in {cells}"));
        assert_eq!(a1["i"], "'=1+1", "{from}: editing keeps it as text");
        assert_eq!(a1["v"], json!({"t": "s", "v": "=1+1"}), "{from}");
        let b1 = find_cell(cells, None, 0, 1).unwrap();
        assert_eq!(b1["i"], "'123", "{from}");
        assert_eq!(
            b1["v"],
            json!({"t": "s", "v": "123"}),
            "{from}: text, not a number"
        );
        let c1 = find_cell(cells, None, 0, 2).unwrap();
        assert_eq!(
            c1["v"],
            json!({"t": "s", "v": "=1+1"}),
            "{from}: refs see the text"
        );
    };
    check(&b["changed"], "changed");

    // A fresh model (another viewer's cache entry) rebuilds from the stored inputs.
    let (s, o) = open(&f, &f.owner_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "{o}");
    check(&o["sheet"]["cells"], "open");
    let session = o["session"].as_str().unwrap().to_string();
    let (s, _, r) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/in/cells/read", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "session": session, "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 2 } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    check(&r["cells"], "cells/read");
}

#[tokio::test]
async fn from_data_tab_must_name_a_data_tab_of_this_workbook() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let paste = |from: &str| {
        json!([{ "op": "set_range", "r": 0, "c": 0,
                 "inputs": [["Region", "Revenue"], ["EU", "12"]], "from_data_tab": from }])
    };
    for bad in ["in", "nope", "D", ""] {
        let (s, _, b) = ops(&f, id, "in", &etag, paste(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "from_data_tab `{bad}`: {b}");
        assert_eq!(b["code"], "invalid_op", "{b}");
        assert_eq!(b["details"]["index"], 0, "{b}");
        let (_, now) = get(&f, id).await;
        assert_eq!(now, etag, "nothing was written for `{bad}`");
    }
    let (s, _, b) = ops(&f, id, "in", &etag, paste("d")).await;
    assert_eq!(s, StatusCode::OK, "the data tab's key: {b}");
    assert_eq!(find_cell(&b["changed"], None, 1, 1).unwrap()["i"], "12");
}

// ── Limits ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn over_the_filled_cell_limit_is_413_with_counts() {
    let f = fixture_with(SheetLimits {
        max_filled_cells: 3,
        ..SheetLimits::default()
    })
    .await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([{ "op": "set_range", "r": 0, "c": 0, "inputs": [["1", "2"], ["3", "4"]] }]),
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["code"], "sheet_too_large");
    assert_eq!(b["details"]["limit"], 3);
    assert_eq!(b["details"]["would"], 4);
    let (_, now) = get(&f, id).await;
    assert_eq!(now, etag);
}

#[tokio::test]
async fn over_the_per_request_cell_limit_is_413() {
    let f = fixture_with(SheetLimits {
        max_cells_per_request: 2,
        ..SheetLimits::default()
    })
    .await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([{ "op": "clear", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 2 }, "what": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(b["code"], "sheet_too_large");
}

#[tokio::test]
async fn an_evaluation_over_the_time_cap_is_503() {
    let mut f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    // 20,000 formulas: building the model takes far longer than the 1 ms cap below.
    let inputs: Vec<Vec<String>> = (0..100)
        .map(|r| (0..200).map(|c| format!("={}+{c}", r + 1)).collect())
        .collect();
    let (s, h, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([{ "op": "set_range", "r": 0, "c": 0, "inputs": inputs }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", b["code"]);
    let etag = etag_of(&h);
    f.app = f.with_limits(SheetLimits {
        eval_timeout: Duration::from_millis(1),
        ..SheetLimits::default()
    });
    let (s, _, b) = ops(&f, id, "in", &etag, json!([set(0, 0, "=1+1")])).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert_eq!(b["code"], "sheet_eval_timeout");
    assert_eq!(b["error"], "This workbook took too long to calculate");
    let (_, now) = get(&f, id).await;
    assert_eq!(now, etag, "nothing was written");
    let (s, b) = open(&f, &f.owner_tok, id, "in").await;
    assert_eq!(
        s,
        StatusCode::SERVICE_UNAVAILABLE,
        "open too: {}",
        b["code"]
    );
}

// ── Open and read ───────────────────────────────────────────────────────────

#[tokio::test]
async fn open_returns_a_snapshot_and_read_returns_a_range() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (_, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([
            set(0, 0, "2"),
            set(0, 1, "=A1*10"),
            { "op": "format", "range": { "r0": 0, "c0": 1, "r1": 0, "c1": 1 }, "style": { "num_fmt": "#,##0.00" } },
            { "op": "resize", "cols": { "1": 200 } },
            { "op": "freeze", "rows": 1, "columns": 0 }
        ]),
    )
    .await;
    assert!(b["rev"].is_i64(), "{b}");
    let (s, b) = open(&f, &f.owner_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["kind"], "sheet");
    assert_eq!(b["columns"], json!([]));
    assert_eq!(b["pinned"], false);
    let sheet = &b["sheet"];
    assert_eq!(sheet["truncated"], false);
    assert_eq!(sheet["rows"], 1000);
    assert_eq!(sheet["cols"], 26);
    assert_eq!(sheet["col_widths"], json!({ "1": 200 }));
    assert_eq!(sheet["frozen"], json!({ "rows": 1, "columns": 0 }));
    let b1 = find_cell(&sheet["cells"], None, 0, 1).unwrap();
    assert_eq!(b1["v"], json!({"t": "n", "v": "20"}));
    assert_eq!(b1["f"], "20.00");
    let style = sheet["styles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == b1["s"])
        .unwrap();
    assert_eq!(style["num_fmt"], "#,##0.00");

    let session = b["session"].as_str().unwrap().to_string();
    let (s, _, r) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/in/cells/read", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "session": session, "range": { "r0": 0, "c0": 1, "r1": 5, "c1": 5 } })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let cells = r["cells"].as_array().unwrap();
    assert_eq!(
        cells.len(),
        1,
        "only filled or styled cells in the range: {r}"
    );
    assert_eq!(cells[0]["c"], 1);

    // A reversed range is a 400.
    let (s, _, r) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/tabs/in/cells/read", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "range": { "r0": 3, "c0": 0, "r1": 1, "c1": 0 } })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
}

#[tokio::test]
async fn open_truncates_the_snapshot_at_50000_cells() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let inputs: Vec<Vec<String>> = (0..251).map(|_| vec!["1".to_string(); 200]).collect();
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([{ "op": "set_range", "r": 0, "c": 0, "inputs": inputs }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", b["code"]);
    assert_eq!(b["reload"], true, "50,200 changed cells ask for a reload");
    let (s, b) = open(&f, &f.owner_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "{}", b["code"]);
    assert_eq!(b["sheet"]["truncated"], true);
    let cells = b["sheet"]["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 50_000);
    assert_eq!(cells.last().unwrap()["r"], 249, "cut by row");
}

#[tokio::test]
async fn the_model_cache_is_keyed_by_viewer() {
    let f = fixture().await;
    let (id, _) = two_sheet_workbook(&f).await;
    let (wb, etag) = get(&f, id).await;
    let rev: i64 = etag.trim_matches('"').parse().unwrap();
    assert_eq!(wb["rev"].as_i64().unwrap_or(rev), rev);
    let (s, b) = open(&f, &f.editor_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let session = b["session"].as_str().unwrap();
    let key = |viewer| CacheKey::new(id, rev, viewer, Some(session), &Default::default());
    assert!(
        f.sheets.cache.contains(&key(f.editor)),
        "the opener's model is cached"
    );
    assert!(
        !f.sheets.cache.contains(&key(f.owner)),
        "never under another viewer"
    );
    let _ = f.outsider;
}

// ── QA fixes (B6 review of dbd393812) ───────────────────────────────────────

#[tokio::test]
async fn put_refuses_tab_names_the_tab_strip_refuses_with_the_field_path() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let long = "n".repeat(32);
    for (name, why) in [
        ("inputs", "Another tab"),
        ("__x", "two underscores"),
        ("a:b", "characters"),
        ("a[1]", "characters"),
        ("a*b", "characters"),
        ("a?b", "characters"),
        ("a/b", "characters"),
        ("a\\b", "characters"),
        ("", "Type a name"),
        ("   ", "Type a name"),
        (long.as_str(), "31 characters"),
        ("'Inputs", "apostrophe"),
        ("Summary'", "apostrophe"),
        ("  __x", "two underscores"),
        ("  Inputs ", "Another tab"),
    ] {
        let doc = doc_with_tabs(vec![
            sheet_tab("in", "Inputs", None),
            sheet_tab("sum", name, None),
            data_tab("d"),
        ]);
        let (s, _, b) = put_doc(&f, id, &etag, doc).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{name:?}: {b}");
        assert_eq!(b["code"], "invalid_input", "{name:?}");
        assert_eq!(b["details"]["field"], "tabs[1].name", "{name:?}: {b}");
        assert!(
            b["details"]["message"].as_str().unwrap_or("").contains(why)
                || b["error"].as_str().unwrap_or("").contains(why),
            "{name:?}: {b}"
        );
    }
    // A sheet tab may not take a data tab's name in another case either.
    let doc = doc_with_tabs(vec![
        sheet_tab("in", "orders", None),
        sheet_tab("sum", "Summary", None),
        data_tab("d"),
    ]);
    let (s, _, b) = put_doc(&f, id, &etag, doc).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["details"]["field"], "tabs[2].name", "{b}");
    // Allowed: 31 letters, one underscore, Vietnamese, decomposed letters counted once.
    let ok31 = "a".repeat(31);
    let decomposed: String = "ệ"
        .repeat(31)
        .chars()
        .flat_map(|c| match c {
            'ệ' => vec!['e', '\u{323}', '\u{302}'],
            x => vec![x],
        })
        .collect();
    let mut etag = etag;
    for name in [
        ok31.as_str(),
        "_x",
        "Doanh thu quý 1 — Hà Nội",
        decomposed.as_str(),
    ] {
        let doc = doc_with_tabs(vec![
            sheet_tab("in", "Inputs", None),
            sheet_tab("sum", name, None),
            data_tab("d"),
        ]);
        let (s, h, b) = put_doc(&f, id, &etag, doc).await;
        assert_eq!(s, StatusCode::OK, "{name:?}: {b}");
        etag = etag_of(&h);
    }
}

#[tokio::test]
async fn a_stored_doc_with_names_build_cannot_take_still_opens_and_edits() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, h, b) = ops(&f, id, "sum", &etag, json!([set(0, 0, "7")])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut etag = etag_of(&h);
    // Names written before the PUT rules existed (or by another client): bypass the API.
    for (inputs, summary) in [
        ("Data", "data"),
        ("__x", "a:b"),
        ("a[1]", "a*b"),
        ("", &*"n".repeat(40)),
    ] {
        sqlx::query(
            "UPDATE sheets.workbook_versions v SET doc = jsonb_set(jsonb_set(doc, '{tabs,0,name}', to_jsonb($2::text)), '{tabs,1,name}', to_jsonb($3::text)) \
             FROM sheets.workbooks w WHERE w.id = v.workbook_id AND v.version = w.version AND w.id = $1",
        )
        .bind(id)
        .bind(inputs)
        .bind(summary)
        .execute(&f.db.pool)
        .await
        .unwrap();
        let (s, b) = open(&f, &f.owner_tok, id, "sum").await;
        assert_eq!(s, StatusCode::OK, "open with {inputs:?}/{summary:?}: {b}");
        let (s, h, b) = ops(&f, id, "in", &etag, json!([set(0, 0, "=1+1")])).await;
        assert_eq!(s, StatusCode::OK, "ops with {inputs:?}/{summary:?}: {b}");
        assert_eq!(find_cell(&b["changed"], None, 0, 0).unwrap()["v"]["v"], "2");
        etag = etag_of(&h);
    }
}

#[tokio::test]
async fn whitespace_and_sign_prefixed_calls_of_refused_functions_compute_to_errors() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([
            set(0, 1, "secret"),
            set(1, 0, "=INDIRECT (\"B1\")"),
            set(2, 0, "=INDIRECT\t(\"B1\")"),
            set(3, 0, "=INDIRECT\n(\"B1\")"),
            set(4, 0, "=INDIRECT\u{a0}(\"B1\")"),
            set(5, 0, "=indirect (\"B1\")"),
            set(6, 0, "+INDIRECT(\"B1\")"),
            set(7, 0, "-OFFSET(B1,0,0)"),
            set(8, 0, "=SUM(1,IF(TRUE,INDIRECT (\"B1\"),0))"),
            set(9, 0, "=_xlfn.LET (x,1,x)"),
            set(10, 0, "=INDEX(__x!A:A,1)"),
            set(11, 0, "=__x!A1"),
            set(12, 0, "=INDIRECT(\"__x!A1\""),
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for r in 1..=12u32 {
        let c = find_cell(&b["changed"], None, r, 0).unwrap();
        assert_eq!(c["v"]["t"], "e", "row {r}: {c}");
        assert!(c["v"]["m"].is_string(), "row {r} carries a sentence: {c}");
        assert_ne!(c["v"]["v"], "secret");
    }
}

#[tokio::test]
async fn a_formula_over_a_huge_range_answers_fast_with_value_error() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let started = std::time::Instant::now();
    let (s, _, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([set(0, 0, "=SUM(A2:ZZ100000)"), set(1, 0, "=AVERAGE(A:ZZ)")]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    for r in [0, 1] {
        let c = find_cell(&b["changed"], None, r, 0).unwrap();
        assert_eq!(c["v"]["v"], "#VALUE!", "{c}");
        assert!(
            c["v"]["m"].as_str().unwrap().contains("4,194,304 cells"),
            "{c}"
        );
    }
}

#[tokio::test]
async fn a_formula_that_panics_ironcalc_is_a_refused_cell_not_a_500() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, h, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([
            set(0, 0, "=Inputs!INDIRECT(\"A1\")"),
            set(1, 0, "='Summary'!$OFFSET(A1,1,1)"),
            set(2, 0, "=A1")
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for r in [0, 1] {
        assert_eq!(
            find_cell(&b["changed"], None, r, 0).unwrap()["v"],
            json!({"t": "e", "v": "#ERROR!", "m": "This formula could not be read"}),
            "row {r}"
        );
    }
    // The server keeps answering: the next edit and a fresh open both work.
    let (s, _, b) = ops(&f, id, "in", &etag_of(&h), json!([set(3, 0, "=2+3")])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(find_cell(&b["changed"], None, 3, 0).unwrap()["v"]["v"], "5");
    let (s, b) = open(&f, &f.owner_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn a_saved_cell_that_panics_ironcalc_when_evaluated_cannot_brick_the_workbook() {
    let f = fixture().await;
    let (id, etag) = two_sheet_workbook(&f).await;
    let (s, h, b) = ops(
        &f,
        id,
        "in",
        &etag,
        json!([
            set(0, 0, "=DATE(2020,99999999,1)"),
            set(1, 0, "=EDATE(1,99999999)"),
            set(2, 0, "=2+3"),
            set(3, 0, "=A3*2")
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for r in [0, 1] {
        let c = find_cell(&b["changed"], None, r, 0).unwrap();
        assert_eq!(c["v"]["v"], "#NUM!", "row {r}: {c}");
    }
    assert_eq!(find_cell(&b["changed"], None, 2, 0).unwrap()["v"]["v"], "5");
    // A fresh open (a rebuild from the saved cells) is a 200 with the same cells.
    let (s, b) = open(&f, &f.owner_tok, id, "in").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let _ = h;
}

// ── A save that prunes contents between a request's row read and its content load ──────────

/// Takes every global evaluation permit (each on a lane of its own), so a sheet request that
/// has read its workbook row stops in `with_model` before it loads the tab contents.
struct HeldGate {
    gate: Arc<egret_sheets::sheet::gate::EvalGate>,
    _held: Vec<egret_sheets::sheet::gate::Permits>,
    tracked: usize,
}

impl HeldGate {
    async fn take(f: &Fixture) -> Self {
        let gate = f.sheets.gate.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut held = Vec::new();
        while gate.available() > 0 {
            let p = gate
                .acquire(Uuid::new_v4(), Uuid::new_v4(), deadline)
                .await
                .expect("a free global permit");
            held.push(p);
        }
        let tracked = gate.tracked();
        Self {
            gate,
            _held: held,
            tracked,
        }
    }

    /// Wait (on a condition, not a timer) until a request waits for the workbook's permits: it
    /// has read the row and not loaded any content yet.
    async fn wait_for_waiter(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.gate.tracked() < self.tracked + 2 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no request reached the gate"
            );
            tokio::task::yield_now().await;
        }
    }
}

async fn workspace_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .expect("workspace id")
}

/// An owner autosave that coalesces into the latest version and sets tab `in` back to the empty
/// content, so the content the request read the ref of is pruned (store.rs `prune_contents`).
async fn autosave_pruning_in(f: &Fixture, ws: Uuid, id: Uuid, lease: Option<Uuid>) -> String {
    autosave_pruning_with(&f.db, f.owner, ws, id, lease).await
}

async fn autosave_pruning(db: &Db, owner: Uuid, ws: Uuid, id: Uuid) -> String {
    autosave_pruning_with(db, owner, ws, id, None).await
}

async fn autosave_pruning_with(
    db: &Db,
    owner: Uuid,
    ws: Uuid,
    id: Uuid,
    lease: Option<Uuid>,
) -> String {
    use egret_core::ids::{UserId, WorkspaceId};
    use egret_sheets::store::{self, NewContent, UpdateOutcome};
    let mut guard = egret_sheets::collab::lease::WriteGuard::none(UserId(owner));
    guard.lease = lease;
    // A coalescing save pins the content it replaces for a minute (S5 B3), so the pin ends
    // first and a later coalescing save prunes it: a request that read the row long before.
    let mut rev = 0;
    for round in 0..2 {
        let wb = store::get(db, WorkspaceId(ws), id).await.unwrap().unwrap();
        let mut doc = wb.doc.clone();
        let empty = NewContent::empty();
        for t in doc.tabs.iter_mut().filter(|t| t.key == "in") {
            t.content = Some(empty_ref());
        }
        let saved = store::update_contents(
            db,
            WorkspaceId(ws),
            id,
            &guard,
            &doc,
            wb.rev,
            &[empty],
            false,
        )
        .await
        .unwrap()
        .0;
        let UpdateOutcome::Updated(saved) = saved else {
            panic!("autosave: {saved:?}")
        };
        assert_eq!(saved.version, wb.version, "the autosave coalesced");
        rev = saved.rev;
        if round == 0 {
            sqlx::query(
                "UPDATE sheets.tab_contents SET pinned_until = now() - interval '1 second' \
                  WHERE workbook_id = $1",
            )
            .bind(id)
            .execute(&db.pool)
            .await
            .unwrap();
        }
    }
    format!("\"{rev}\"")
}

/// A workbook whose tab `in` holds A1 = "1" in content only version 2 refers to.
async fn raced_workbook(f: &Fixture) -> (Uuid, Uuid, String, String) {
    let (id, etag) = two_sheet_workbook(f).await;
    let (s, h, b) = ops(f, id, "in", &etag, json!([set(0, 0, "1")])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (wb, _) = get(f, id).await;
    let raced = tab_content(&wb, "in").unwrap();
    (workspace_id(f).await, id, etag_of(&h), raced)
}

/// Run `req` (as the editor: the owner's model is cached) up to the gate, autosave-and-prune,
/// then let it load the contents.
async fn race(
    f: &Fixture,
    ws: Uuid,
    id: Uuid,
    raced: &str,
    req: Request<Body>,
) -> (StatusCode, Value) {
    race_as(f, ws, id, raced, req, None).await
}

/// [`race`] with the pruning save made under the lease `lease` (its holder's own).
async fn race_as(
    f: &Fixture,
    ws: Uuid,
    id: Uuid,
    raced: &str,
    req: Request<Body>,
    lease: Option<Uuid>,
) -> (StatusCode, Value) {
    let held = HeldGate::take(f).await;
    let app = f.app.clone();
    let task = tokio::spawn(async move { app.oneshot(req).await.unwrap() });
    held.wait_for_waiter().await;
    autosave_pruning_in(f, ws, id, lease).await;
    assert!(
        !content_rows(f, id).await.iter().any(|(h, _)| h == raced),
        "the read content was pruned"
    );
    drop(held);
    let resp = task.await.unwrap();
    let status = resp.status();
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

fn editor_req(f: &Fixture, uri: String, if_match: Option<&str>, body: Value) -> Request<Body> {
    let mut req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("Cookie", format!("egret_session={}", f.editor_tok))
        .header("Content-Type", "application/json");
    if let Some(v) = if_match {
        req = req.header("If-Match", v);
    }
    req.body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

#[tokio::test]
async fn an_edit_whose_content_was_pruned_after_its_row_read_is_409_not_500() {
    let f = fixture().await;
    let (ws, id, etag, raced) = raced_workbook(&f).await;
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/in/cells", f.slug);
    let req = editor_req(&f, uri, Some(&etag), json!({ "ops": [set(1, 0, "2")] }));
    let (s, b) = race(&f, ws, id, &raced, req).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "version_conflict");
    let (_, now) = get(&f, id).await;
    assert_eq!(
        b["details"]["current_version"].to_string(),
        now.trim_matches('"')
    );
}

#[tokio::test]
async fn an_open_whose_content_was_pruned_after_its_row_read_reads_the_fresh_row() {
    let f = fixture().await;
    let (ws, id, _, raced) = raced_workbook(&f).await;
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/in/open", f.slug);
    let (s, b) = race(&f, ws, id, &raced, editor_req(&f, uri, None, json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        find_cell(&b["sheet"]["cells"], None, 0, 0).is_none(),
        "the fresh (emptied) tab: {b}"
    );
}

#[tokio::test]
async fn a_range_read_whose_content_was_pruned_after_its_row_read_reads_the_fresh_row() {
    let f = fixture().await;
    let (ws, id, _, raced) = raced_workbook(&f).await;
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/sum/cells/read", f.slug);
    let body = json!({ "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 9 } });
    let (s, b) = race(&f, ws, id, &raced, editor_req(&f, uri, None, body)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn content_missing_while_the_row_is_unchanged_stays_an_internal_error() {
    let f = fixture().await;
    let (_, id, _, raced) = raced_workbook(&f).await;
    let hash = content::parse_ref(&raced).unwrap();
    sqlx::query("DELETE FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = $2")
        .bind(id)
        .bind(hash.to_vec())
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, b) = open(&f, &f.editor_tok, id, "in").await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{b}");
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/in/cells", f.slug);
    let (_, etag) = get(&f, id).await;
    let req = editor_req(&f, uri, Some(&etag), json!({ "ops": [set(1, 0, "2")] }));
    let resp = f.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

// ── A duplicate whose source is saved between its row read and its content copy ────────────

fn wide_caps() -> egret_sheets::store::DocCaps {
    egret_sheets::store::DocCaps {
        doc: egret_sheets::doc::Limits::default(),
        max_filled_cells: u64::MAX,
        max_sheet_rows: content::MAX_ROWS,
    }
}

/// Lock the workspace row: inserting a workbook (its `workspace_id` key) waits until the
/// returned transaction ends. Returns it with its backend pid.
async fn lock_workspace(
    f: &Fixture,
    ws: Uuid,
) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    let mut tx = f.db.pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM workspaces WHERE id = $1 FOR UPDATE")
        .bind(ws)
        .execute(&mut *tx)
        .await
        .unwrap();
    (tx, pid)
}

/// Backends waiting on a lock that backend `pid` holds.
async fn blocked_by(f: &Fixture, pid: i32) -> Vec<i32> {
    sqlx::query_scalar("SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))")
        .bind(pid)
        .fetch_all(&f.db.pool)
        .await
        .unwrap()
}

/// Wait (on a condition, not a timer): fails the test past 10 s.
fn deadline_check(start: tokio::time::Instant, what: &str) {
    assert!(start.elapsed() < Duration::from_secs(10), "{what}");
}

#[tokio::test]
async fn a_duplicate_whose_source_is_saved_mid_copy_copies_one_whole_state() {
    use egret_core::ids::{UserId, WorkspaceId};
    use egret_sheets::store::{self, DuplicateOutcome};
    let f = fixture().await;
    let (ws, id, _, raced) = raced_workbook(&f).await;

    // The duplicate reads the source, then stops at its workbook insert.
    let (lock, lock_pid) = lock_workspace(&f, ws).await;
    let db = f.db.clone();
    let owner = f.owner;
    let dup = tokio::spawn(async move {
        let caps = wide_caps();
        store::duplicate(&db, WorkspaceId(ws), UserId(owner), id, "Copy", None, &caps).await
    });
    let start = tokio::time::Instant::now();
    let dup_pid = loop {
        if let Some(p) = blocked_by(&f, lock_pid).await.first() {
            break *p;
        }
        deadline_check(start, "the duplicate never reached its insert");
        tokio::task::yield_now().await;
    };

    // A real coalescing autosave prunes the content the duplicate's document names: it either
    // finishes now or waits for the duplicate.
    let db = f.db.clone();
    let save = tokio::spawn(async move { autosave_pruning(&db, owner, ws, id).await });
    let start = tokio::time::Instant::now();
    while !save.is_finished() && blocked_by(&f, dup_pid).await.is_empty() {
        deadline_check(start, "the autosave neither finished nor waited");
        tokio::task::yield_now().await;
    }
    lock.rollback().await.unwrap();
    let copied = dup.await.unwrap();
    save.await.unwrap();
    assert!(
        !content_rows(&f, id).await.iter().any(|(h, _)| *h == raced),
        "the autosave pruned the content"
    );

    // The save waits for the duplicate's share lock, so the copy is the whole state it read:
    // not the empty sheet in place of A1, and not a 500 for a content the save pruned.
    let copy = match copied {
        Ok(DuplicateOutcome::Created(copy)) => copy,
        other => panic!("duplicate: {other:?}"),
    };
    let (s, b) = open(&f, &f.owner_tok, copy.id, "in").await;
    assert_eq!(s, StatusCode::OK, "open copy: {b}");
    assert_eq!(
        find_cell(&b["sheet"]["cells"], None, 0, 0).map(|c| c["v"].clone()),
        Some(json!({"t": "n", "v": "1"})),
        "the copy lost the source's A1: {b}"
    );
}

#[tokio::test]
async fn a_duplicate_whose_content_is_missing_while_the_row_is_unchanged_is_an_error() {
    let f = fixture().await;
    let (ws, id, _, raced) = raced_workbook(&f).await;
    let hash = content::parse_ref(&raced).unwrap();
    sqlx::query("DELETE FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = $2")
        .bind(id)
        .bind(hash.to_vec())
        .execute(&f.db.pool)
        .await
        .unwrap();
    let count = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM sheets.workbooks WHERE workspace_id = $1",
        )
        .bind(ws)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
    };
    let before = count().await;
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/duplicate", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": "Copy" })),
    )
    .await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{b}");
    assert_eq!(count().await, before, "no partial copy was left behind");
}

#[tokio::test]
async fn a_duplicate_of_tabs_that_share_one_content_succeeds() {
    let f = fixture().await;
    // A new workbook's sheet tabs all refer to the one empty content.
    let (id, _) = two_sheet_workbook(&f).await;
    let (s, _, b) = send(
        &f.app,
        "POST",
        &format!("/v1/ws/{}/sheets/{id}/duplicate", f.slug),
        Some(&f.owner_tok),
        &[],
        Some(json!({ "name": "Copy" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(
        b["doc"]["tabs"][0]["content"],
        b["doc"]["tabs"][1]["content"]
    );
}

/// S5 spec §4.5: the lease answers before the version. A write that met a pruned content is
/// refused by the lease when somebody else holds it, like one with a stale `If-Match`.
#[tokio::test]
async fn an_edit_whose_content_was_pruned_is_refused_by_the_lease_first() {
    use egret_core::ids::{UserId, WorkspaceId};
    let f = fixture().await;
    let (ws, id, etag, raced) = raced_workbook(&f).await;
    let started = egret_sheets::collab::lease::start(
        &f.db,
        WorkspaceId(ws),
        id,
        UserId(f.owner),
        Uuid::new_v4(),
    )
    .await
    .unwrap();
    let egret_sheets::collab::lease::StartOutcome::Granted { lease_id, .. } = started else {
        panic!("start: {started:?}")
    };
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/in/cells", f.slug);
    let req = editor_req(&f, uri, Some(&etag), json!({ "ops": [set(1, 0, "2")] }));
    let (s, b) = race_as(&f, ws, id, &raced, req, Some(lease_id)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "edit_locked", "{b}");
}

/// The 409 of a pruned content says whether this very write was the last accepted one, like the
/// 409 of a stale `If-Match`: here it was not (the write id is new).
#[tokio::test]
async fn a_pruned_content_409_carries_applied_false_for_a_new_write() {
    let f = fixture().await;
    let (ws, id, etag, raced) = raced_workbook(&f).await;
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/in/cells", f.slug);
    let mut req = editor_req(&f, uri, Some(&etag), json!({ "ops": [set(1, 0, "2")] }));
    req.headers_mut().insert(
        "X-Egret-Sheet-Write",
        Uuid::new_v4().to_string().parse().unwrap(),
    );
    let (s, b) = race(&f, ws, id, &raced, req).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "version_conflict");
    assert_eq!(b["details"]["applied"], false, "{b}");
}
