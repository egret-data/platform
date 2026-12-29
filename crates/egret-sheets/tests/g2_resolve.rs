//! G2 T4 — table and viz objects resolve by id in reads (plan 2026-12-24-r5-sheets-g2-doc-v3-plan.md
//! T4). DB-gated on `egret_test`; a real `CedarPdp` and a fake `QueryExecPort`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex as StdMutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::AuditSink;
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const SECRET: &[u8] = b"s4-stale-test-secret";

#[derive(Debug, Clone)]
struct Call {
    principal: Uuid,
    sql: String,
    params: Vec<Param>,
}

/// The source after `region` was dropped upstream: only `amount` and `name` are left.
/// `row_filtered` stands in for an engine row filter: that principal's count is 3, any
/// other principal's is 8.
struct FakeEngine {
    log: StdMutex<Vec<Call>>,
    row_filtered: StdMutex<Option<Uuid>>,
    columns: Vec<ColumnMeta>,
    fail_describe: std::sync::atomic::AtomicBool,
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            log: StdMutex::new(Vec::new()),
            row_filtered: StdMutex::new(None),
            columns: vec![col("amount", "decimal(12, 2)"), col("name", "varchar")],
            fail_describe: Default::default(),
        }
    }
    fn calls(&self) -> Vec<Call> {
        self.log.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.log.lock().unwrap().clear();
    }
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

fn table(rows: Vec<Vec<Value>>) -> TabularResult {
    TabularResult {
        row_count: rows.len() as u64,
        rows,
        ..Default::default()
    }
}

#[async_trait::async_trait]
impl QueryExecPort for FakeEngine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.log.lock().unwrap().push(Call {
            principal: principal.0,
            sql: format!("DESCRIBE {sql}"),
            params: Vec::new(),
        });
        if self.fail_describe.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::InvalidInput("describe failed".into()));
        }
        Ok(self.columns.clone())
    }

    async fn execute_as(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.execute_as_with_params(ws, database_id, principal, sql, &[], limits)
            .await
    }

    async fn current_snapshot_as_service(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _catalog: &str,
        _schema: &str,
        _table: &str,
        _timeout: std::time::Duration,
    ) -> Result<Option<i64>, Error> {
        Ok(Some(42))
    }

    async fn execute_as_with_params(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
        params: &[Param],
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.log.lock().unwrap().push(Call {
            principal: principal.0,
            sql: sql.to_string(),
            params: params.to_vec(),
        });
        // A skipped column must never reach the engine: it would fail to compile there.
        if sql.contains("\"region\"") {
            return Err(Error::InvalidInput(
                "Column 'region' cannot be resolved".into(),
            ));
        }
        if sql.contains("$history") {
            return Err(Error::Forbidden);
        }
        let total = if *self.row_filtered.lock().unwrap() == Some(principal.0) {
            3
        } else {
            8
        };
        if sql.contains("\"__one\"") {
            // A lift of one expression: its value and its error slot.
            return Ok(table(vec![vec![json!("6.60"), Value::Null]]));
        }
        if sql.contains("row_number() OVER") {
            // One boundary (row 0) keyed on (amount, name).
            return Ok(table(vec![vec![
                json!("1.00"),
                json!("r0"),
                json!(1),
                json!(total),
                json!(0),
            ]]));
        }
        if sql.starts_with("SELECT count(*)") {
            return Ok(table(vec![vec![json!(total)]]));
        }
        if sql.starts_with("SELECT count(\"") {
            return Ok(table(vec![vec![
                json!(total),
                json!("6.60"),
                json!("2.20"),
                json!("-0.10"),
                json!("5.00"),
            ]]));
        }
        if sql.contains(") AS w ORDER BY") || sql.contains("LIMIT") {
            return Ok(table(vec![vec![json!("1.00"), json!("a")]]));
        }
        Err(Error::InvalidInput(format!("unexpected statement: {sql}")))
    }

    /// The columns never change here.
    async fn schema_log_as_service(
        &self,
        _: Uuid,
        _: Uuid,
        _: &str,
        _: &str,
        _: &str,
        _: std::time::Duration,
    ) -> Result<Vec<egret_query_api::SchemaLogLine>, Error> {
        let line = |id| egret_query_api::SchemaLogLine {
            snapshot: Some(id),
            schema: Some(0),
            entries: 1,
        };
        Ok((0..1_000).map(line).collect())
    }
}

struct Fixture {
    db: Db,
    app: Router,
    /// The same state with the rollout switch at 2 (the other app has it at 1).
    app2: Router,
    slug: String,
    database: Uuid,
    owner_tok: String,
    viewer: Uuid,
    viewer_tok: String,
    engine: Arc<FakeEngine>,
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

async fn token_for(sessions: &SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

async fn insert_database(db: &Db, ws: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         VALUES ($1, $2, 'trino', 'localhost', 8080) RETURNING id",
    )
    .bind(ws)
    .bind(format!("db_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("insert database")
}

async fn fixture() -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let database = insert_database(&db, ws).await;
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
    let (sink, _rx) = AuditSink::new(4096);
    let engine = Arc::new(FakeEngine::new());
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: egret_sheets::session::SessionSigner::new(SECRET),
        windows: egret_sheets::deep::WindowService::default(),
        sheets: Default::default(),
        hub: Default::default(),
    };
    let st2 = SheetsApiState {
        sheets: egret_sheets::sheet::SheetService {
            doc_schema: 2,
            ..Default::default()
        },
        ..st.clone()
    };
    Fixture {
        db: db.clone(),
        owner_tok: token_for(&sessions, owner).await,
        viewer,
        viewer_tok: token_for(&sessions, viewer).await,
        app: sheets_app(st),
        app2: sheets_app(st2),
        slug,
        database,
        engine,
    }
}

impl Fixture {
    async fn post_on(
        &self,
        app: &Router,
        path: &str,
        tok: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(format!("/v1/ws/{}/sheets{path}", self.slug))
            .header("Cookie", format!("egret_session={tok}"));
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A workbook with one data tab `t1` (schema 1), created through the switch-1 app so it
    /// is stored as schema 1.
    async fn workbook(&self) -> Uuid {
        let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [{
            "key": "t1", "name": "Orders", "kind": "data",
            "source": { "type": "table", "database_id": self.database, "catalog": "iceberg",
                        "schema": "sales", "table": "orders" },
            "columns": [], "order": [], "frozen": { "columns": 0 },
            "sort": [], "filters": [] }] });
        let (s, v) = self
            .post_on(
                &self.app,
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        assert_eq!(v["doc"]["schema"], 1);
        Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
    }

    async fn put_doc_on(
        &self,
        app: &Router,
        wb: Uuid,
        rev: i64,
        doc: Value,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("PUT")
            .uri(format!("/v1/ws/{}/sheets/{wb}", self.slug))
            .header("Cookie", format!("egret_session={}", self.owner_tok))
            .header("content-type", "application/json")
            .header("If-Match", rev.to_string())
            .body(Body::from(json!({ "doc": doc }).to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// `set` one cell of a sheet tab through the cell-ops route and return the response.
    async fn set_cell(
        &self,
        app: &Router,
        wb: Uuid,
        tab: &str,
        rev: i64,
        r: u32,
        input: &str,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("POST")
            .uri(format!("/v1/ws/{}/sheets/{wb}/tabs/{tab}/cells", self.slug))
            .header("Cookie", format!("egret_session={}", self.owner_tok))
            .header("content-type", "application/json")
            .header("If-Match", rev.to_string())
            .body(Body::from(
                json!({ "ops": [{ "op": "set", "r": r, "c": 6, "input": input }] }).to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get_wb_on(&self, app: &Router, wb: Uuid) -> (i64, Value) {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/v1/ws/{}/sheets/{wb}", self.slug))
            .header("Cookie", format!("egret_session={}", self.owner_tok))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let rev = resp.headers()["etag"]
            .to_str()
            .unwrap()
            .trim_matches('"')
            .parse()
            .expect("etag is a rev");
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (rev, serde_json::from_slice(&bytes).unwrap())
    }

    async fn open(&self, app: &Router, wb: Uuid, tab: &str, tok: &str) -> (StatusCode, Value) {
        self.post_on(app, &format!("/{wb}/tabs/{tab}/open"), tok, None)
            .await
    }
}

/// The four data routes for one tab key or object id and a session.
fn reads(session: &str) -> [(&'static str, Value); 4] {
    [
        (
            "window",
            json!({ "session": session, "offset": 0, "limit": 50 }),
        ),
        ("count", json!({ "session": session })),
        (
            "summary",
            json!({ "session": session, "column": "amount", "rows": "all" }),
        ),
        (
            "edge",
            json!({ "session": session, "column": "name", "from_row": 0, "dir": "down" }),
        ),
    ]
}

/// The session token and the time it was minted at change when the two opens cross a second;
/// everything a read returns about the data stays the same.
fn without_session_time(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.remove("session");
        o.remove("data_as_of");
    }
    v
}

#[tokio::test]
async fn reads_by_object_id_match_reads_by_tab_key() {
    let f = fixture().await;
    let wb = f.workbook().await;
    // Schema 1, switch 1: the data tab `t1`.
    let (s, open1) = f.open(&f.app, wb, "t1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{open1}");
    // Same stored doc, switch 2: the table object `t1` (inside a new host sheet).
    let (s, open2) = f.open(&f.app2, wb, "t1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{open2}");
    assert_eq!(open1["columns"], open2["columns"]);
    let (s1, s2) = (
        open1["session"].as_str().unwrap(),
        open2["session"].as_str().unwrap(),
    );
    for ((route, b1), (_, b2)) in reads(s1).into_iter().zip(reads(s2)) {
        let (st1, v1) = f
            .post_on(
                &f.app,
                &format!("/{wb}/tabs/t1/{route}"),
                &f.owner_tok,
                Some(b1),
            )
            .await;
        let (st2, v2) = f
            .post_on(
                &f.app2,
                &format!("/{wb}/tabs/t1/{route}"),
                &f.owner_tok,
                Some(b2),
            )
            .await;
        assert_eq!(st1, StatusCode::OK, "{route}: {v1}");
        assert_eq!(st2, StatusCode::OK, "{route}: {v2}");
        assert_eq!(
            without_session_time(v1),
            without_session_time(v2),
            "{route}"
        );
    }
}

#[tokio::test]
async fn a_session_minted_before_the_upgrade_still_reads() {
    let f = fixture().await;
    let wb = f.workbook().await;
    let (_, open1) = f.open(&f.app, wb, "t1", &f.owner_tok).await;
    let session = open1["session"].as_str().unwrap();
    // The switch flips to 2: the old session still reads the same rows.
    let (_, before) = f
        .post_on(
            &f.app,
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(json!({ "session": session, "offset": 0, "limit": 50 })),
        )
        .await;
    let (s, after) = f
        .post_on(
            &f.app2,
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(json!({ "session": session, "offset": 0, "limit": 50 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{after}");
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_host_sheet_key_is_not_its_table() {
    let f = fixture().await;
    let wb = f.workbook().await;
    let (_, open2) = f.open(&f.app2, wb, "t1", &f.owner_tok).await;
    let session = open2["session"].as_str().unwrap();
    // The host of `t1` is the first free key: `s1`.
    let (s, v) = f
        .post_on(
            &f.app2,
            &format!("/{wb}/tabs/s1/window"),
            &f.owner_tok,
            Some(json!({ "session": session, "offset": 0, "limit": 50 })),
        )
        .await;
    assert_ne!(s, StatusCode::OK, "a host key must not read its table: {v}");
}

#[tokio::test]
async fn opening_the_host_lists_the_table_header_for_the_viewer() {
    let f = fixture().await;
    let wb = f.workbook().await;
    f.engine.clear();
    let (s, v) = f.open(&f.app2, wb, "s1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let h = &v["objects"][0];
    assert_eq!(h["id"], "t1");
    assert_eq!(h["type"], "table");
    assert_eq!(h["name"], "Orders");
    let ids: Vec<&str> = h["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["amount", "name"], "{v}");
    assert!(h["data_as_of"].is_string());
    // The describe ran as the viewer, not the owner.
    let calls = f.engine.calls();
    let describes: Vec<_> = calls
        .iter()
        .filter(|c| c.sql.starts_with("DESCRIBE"))
        .collect();
    assert!(!describes.is_empty(), "{calls:?}");
    assert!(
        describes.iter().all(|c| c.principal == f.viewer),
        "{calls:?}"
    );
}

#[tokio::test]
async fn a_failed_describe_leaves_the_header_columns_empty_and_the_sheet_opens() {
    let f = fixture().await;
    let wb = f.workbook().await;
    f.engine
        .fail_describe
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (s, v) = f.open(&f.app2, wb, "s1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["objects"][0]["columns"], json!([]));
    assert!(v["objects"][0]["data_as_of"].is_null());
}

#[tokio::test]
async fn a_row_filtered_viewer_reads_only_their_rows_through_the_object_id() {
    let f = fixture().await;
    let wb = f.workbook().await;
    *f.engine.row_filtered.lock().unwrap() = Some(f.viewer);
    let (_, open) = f.open(&f.app2, wb, "t1", &f.viewer_tok).await;
    let session = open["session"].as_str().unwrap();
    let (s, v) = f
        .post_on(
            &f.app2,
            &format!("/{wb}/tabs/t1/count"),
            &f.viewer_tok,
            Some(json!({ "session": session })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 3, "{v}");
    let (_, own) = f.open(&f.app2, wb, "t1", &f.owner_tok).await;
    let (_, vo) = f
        .post_on(
            &f.app2,
            &format!("/{wb}/tabs/t1/count"),
            &f.owner_tok,
            Some(json!({ "session": own["session"].as_str().unwrap() })),
        )
        .await;
    assert_eq!(vo["total"], 8, "{vo}");
}

// ── lift against a table object ─────────────────────────────────────────────

/// `=SUM(Orders[amount])` on a sheet reads the table object `Orders` (the lift sees objects as
/// data sources), and after the table is renamed the lift follows the new name: the old name is
/// no longer a table.
#[tokio::test]
async fn a_lift_over_a_table_object_follows_its_name_and_its_rename() {
    let f = fixture().await;
    let wb = f.workbook().await;
    // Save once at switch 2: the data tab upgrades to host sheet `s1` + table object `t1`.
    // The migrated table fills its host sheet, so the formulas go on a second sheet.
    let (rev, got) = f.get_wb_on(&f.app2, wb).await;
    let mut doc = got["doc"].clone();
    assert_eq!(doc["tabs"][0]["objects"][0]["id"], "t1", "{doc}");
    doc["tabs"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "key": "calc", "name": "Calc", "kind": "sheet" }));
    let (s, saved) = f.put_doc_on(&f.app2, wb, rev, doc).await;
    assert_eq!(s, StatusCode::OK, "{saved}");
    let host = "calc".to_string();
    let rev = f.get_wb_on(&f.app2, wb).await.0;
    f.engine.clear();
    let (s, v) = f
        .set_cell(&f.app2, wb, &host, rev, 40, "=SUM(Orders[amount])")
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let cell = &v["changed"][0];
    assert_eq!(
        cell["v"],
        json!({ "t": "n", "v": "6.6" }),
        "{v}\n{:?}",
        f.engine.calls()
    );
    // Rename the table object (the host keeps its name): `Sales[amount]` now resolves ...
    let (rev, mut doc) = {
        let (rev, got) = f.get_wb_on(&f.app2, wb).await;
        (rev, got["doc"].clone())
    };
    doc["tabs"][0]["objects"][0]["name"] = json!("Sales");
    let (s, v) = f.put_doc_on(&f.app2, wb, rev, doc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let rev = f.get_wb_on(&f.app2, wb).await.0;
    let (s, v) = f
        .set_cell(&f.app2, wb, &host, rev, 41, "=SUM(Sales[amount])")
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"][0]["v"], json!({ "t": "n", "v": "6.6" }), "{v}");
    // ... and `Orders[amount]` is not a table any more.
    let rev = f.get_wb_on(&f.app2, wb).await.0;
    let (s, v) = f
        .set_cell(&f.app2, wb, &host, rev, 42, "=SUM(Orders[amount])")
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_ne!(v["changed"][0]["v"], json!({ "t": "n", "v": "6.6" }), "{v}");
}

// ── renames see table objects ───────────────────────────────────────────────

impl Fixture {
    /// A schema-2 document: sheet `s1` with the tables `Orders` (t1) and `Other` (t2), and an
    /// empty sheet `calc`. The tables are plain objects (not `fill_sheet`).
    fn two_tables(&self, t1_calc: Value, t2_calc: Value) -> Value {
        let src = json!({ "type": "table", "database_id": self.database, "catalog": "iceberg",
                          "schema": "sales", "table": "orders" });
        json!({ "schema": 2, "active_tab": "s1", "tabs": [
            { "key": "s1", "name": "Tables", "kind": "sheet", "objects": [
              { "type": "table", "id": "t1", "name": "Orders", "anchor": {"r":0,"c":0},
                "size": {"rows":15,"cols":4}, "source": src, "calculated": t1_calc },
              { "type": "table", "id": "t2", "name": "Other", "anchor": {"r":0,"c":10},
                "size": {"rows":15,"cols":4}, "source": src, "calculated": t2_calc }] },
            { "key": "calc", "name": "Calc", "kind": "sheet" }] })
    }

    async fn make_v2(&self, doc: Value) -> (Uuid, i64) {
        // Created at switch 2, so it is stored as schema 2.
        let (s, v) = self
            .post_on(
                &self.app2,
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let wb = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
        (wb, self.get_wb_on(&self.app2, wb).await.0)
    }

    async fn input_at(&self, wb: Uuid, tab: &str, r: u32) -> Value {
        let (s, v) = self
            .post_on(
                &self.app2,
                &format!("/{wb}/tabs/{tab}/cells/read"),
                &self.owner_tok,
                Some(json!({ "range": { "r0": r, "c0": 6, "r1": r, "c1": 6 } })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["cells"][0]["i"].clone()
    }
}

/// The schema-1 rule (spec §4.1) holds for table objects: renaming a calculated column or a
/// table rewrites `Tab[Col]` references in the calculated columns of every table.
#[tokio::test]
async fn renaming_a_table_object_or_its_calc_column_rewrites_calc_formulas() {
    let f = fixture().await;
    let doc = f.two_tables(
        json!([
            { "id": "c_net", "name": "Net", "formula": "=[@amount]*2" },
            { "id": "c_dbl", "name": "Double", "formula": "=[@Net]*2+SUM(Orders[Net])" }
        ]),
        json!([{ "id": "c_x", "name": "X", "formula": "=SUM(Orders[amount])+SUM(Orders[Net])" }]),
    );
    let (wb, rev) = f.make_v2(doc).await;
    let (_, got) = f.get_wb_on(&f.app2, wb).await;
    let mut doc = got["doc"].clone();
    doc["tabs"][0]["objects"][0]["calculated"][0]["name"] = json!("Margin");
    let (s, v) = f.put_doc_on(&f.app2, wb, rev, doc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let objs = &v["doc"]["tabs"][0]["objects"];
    assert_eq!(
        objs[0]["calculated"][1]["formula"], "=[@Margin]*2+SUM(Orders[Margin])",
        "own-table references follow a column rename"
    );
    assert_eq!(
        objs[1]["calculated"][0]["formula"], "=SUM(Orders[amount])+SUM(Orders[Margin])",
        "other tables' references follow a column rename"
    );
    let (rev, _) = f.get_wb_on(&f.app2, wb).await;
    let mut doc = v["doc"].clone();
    doc["tabs"][0]["objects"][0]["name"] = json!("Sales 2026");
    let (s, v) = f.put_doc_on(&f.app2, wb, rev, doc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let objs = &v["doc"]["tabs"][0]["objects"];
    assert_eq!(
        objs[1]["calculated"][0]["formula"],
        "=SUM('Sales 2026'[amount])+SUM('Sales 2026'[Margin])"
    );
    assert_eq!(
        objs[0]["calculated"][1]["formula"],
        "=[@Margin]*2+SUM('Sales 2026'[Margin])"
    );
}

/// A formula in a grid cell that reads `Orders[amount]` follows the table's rename, as it did
/// for a data tab.
#[tokio::test]
async fn renaming_a_table_object_rewrites_cell_formulas_that_name_it() {
    let f = fixture().await;
    let (wb, rev) = f.make_v2(f.two_tables(json!([]), json!([]))).await;
    let (s, v) = f
        .set_cell(&f.app2, wb, "calc", rev, 3, "=SUM(Orders[amount])")
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (rev, got) = f.get_wb_on(&f.app2, wb).await;
    let mut doc = got["doc"].clone();
    doc["tabs"][0]["objects"][0]["name"] = json!("Sales");
    let (s, v) = f.put_doc_on(&f.app2, wb, rev, doc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.input_at(wb, "calc", 3).await,
        json!("=SUM(Sales[amount])")
    );
}

// ── pure resolvers ──────────────────────────────────────────────────────────

fn doc2() -> egret_sheets::WorkbookDoc {
    let p = json!({ "version": 2,
        "spec": { "metrics": ["sum:amount"], "dimensions": ["name"], "columns": [], "filters": [],
                  "orderby": [], "row_limit": 10000, "rollup_groups": [["name"], []],
                  "temporal_units": {} },
        "settings": { "pivot.rows": ["name"], "pivot.cols": [], "pivot.metrics": ["sum:amount"] } });
    egret_sheets::doc::parse(json!({ "schema": 2, "active_tab": "s1", "tabs": [{
        "key": "s1", "name": "Sheet", "kind": "sheet", "objects": [
          { "type": "table", "id": "t1", "name": "Orders", "anchor": {"r":0,"c":0},
            "size": {"rows":15,"cols":2},
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001", "sql": "SELECT 1" } },
          { "type": "pivot", "id": "p1", "name": "P", "anchor": {"r":0,"c":10},
            "viz": { "source": {"tab":"t1"}, "viz_type": "pivot_table", "params": p, "filters": [] } },
          { "type": "chart", "id": "c1", "name": "C", "anchor": {"r":20,"c":0},
            "px": {"w":640,"h":360},
            "viz": { "source": {"pivot":"p1"}, "viz_type": "bar", "params": p, "filters": [] } }
        ] }] }))
    .expect("valid")
}

#[test]
fn resolve_source_finds_tables_only_by_object_id() {
    use egret_sheets::doc::{resolve_source, SourceRef};
    let d = doc2();
    assert!(matches!(
        resolve_source(&d, "t1"),
        Some(SourceRef::Table { .. })
    ));
    assert!(
        resolve_source(&d, "s1").is_none(),
        "a host key is not its table"
    );
    assert!(resolve_source(&d, "p1").is_none());
    assert!(resolve_source(&d, "c1").is_none());
    assert!(resolve_source(&d, "nope").is_none());
}

#[test]
fn resolve_viz_finds_pivots_and_charts_with_their_host() {
    use egret_sheets::doc::resolve_viz;
    let d = doc2();
    let (host, viz) = resolve_viz(&d, "c1").expect("chart");
    assert_eq!(host.key, "s1");
    assert_eq!(viz.viz_type, "bar");
    assert!(resolve_viz(&d, "p1").is_some());
    assert!(resolve_viz(&d, "t1").is_none(), "a table is not a viz");
    assert!(resolve_viz(&d, "s1").is_none());
}

#[test]
fn resolve_tab_reads_objects_as_tabs_of_their_own_kind() {
    use egret_sheets::doc::resolve_tab;
    use egret_sheets::TabKind;
    let d = doc2();
    assert_eq!(resolve_tab(&d, "t1").unwrap().kind, TabKind::Data);
    assert_eq!(resolve_tab(&d, "p1").unwrap().kind, TabKind::Pivot);
    assert_eq!(resolve_tab(&d, "c1").unwrap().kind, TabKind::Chart);
    assert_eq!(resolve_tab(&d, "s1").unwrap().kind, TabKind::Sheet);
}

#[test]
fn data_sources_lists_table_objects_as_data_tabs() {
    let d = doc2();
    let keys: Vec<String> = egret_sheets::doc::data_sources(&d)
        .into_iter()
        .map(|t| t.key)
        .collect();
    assert_eq!(keys, ["t1"]);
}
