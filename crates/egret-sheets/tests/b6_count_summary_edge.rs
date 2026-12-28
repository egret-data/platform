//! B6 — count, summary, edge and refresh routes (spec §6, S1-5, S1-8).
//! DB-gated on `egret_test`; a real `CedarPdp`, and a fake `QueryExecPort` that
//! records every statement, its bound params and the principal it ran as.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::AuditSink;
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::index::BoundaryIndexCache;
use egret_sheets::session::{SessionClaims, SessionSigner, SESSION_TTL_SECS};
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const SECRET: &[u8] = b"b6-test-secret";

/// The `name` column of the eight visible rows, in sort order.
fn name_column() -> Vec<Value> {
    vec![
        json!("a"),
        json!("b"),
        json!("c"),
        json!(null),
        json!(""),
        json!("f"),
        json!("g"),
        json!("h"),
    ]
}

#[derive(Debug, Clone)]
struct Call {
    principal: Uuid,
    sql: String,
    params: Vec<Param>,
    /// `(max_rows, timeout)` the statement ran under; `None` for DESCRIBE.
    limits: Option<(usize, std::time::Duration)>,
}

struct FakeEngine {
    log: StdMutex<Vec<Call>>,
    snap: StdMutex<i64>,
    count: StdMutex<Value>,
    summary: StdMutex<Vec<Value>>,
    hang_boundaries: StdMutex<bool>,
    /// When set, the boundary index build fails with an engine error.
    fail_boundaries: StdMutex<bool>,
    /// When set, count/summary/probe statements fail with this engine text.
    fail: StdMutex<Option<String>>,
    /// When set, count/summary/probe statements are refused by engine policy
    /// (the port turns Trino `PERMISSION_DENIED` into `Error::Forbidden`).
    forbid: StdMutex<bool>,
    columns: Vec<ColumnMeta>,
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            log: StdMutex::new(Vec::new()),
            snap: StdMutex::new(42),
            count: StdMutex::new(json!(99)),
            summary: StdMutex::new(vec![
                json!(3),
                json!("6.60"),
                json!("2.200000"),
                json!("-0.10"),
                json!("5.00"),
            ]),
            hang_boundaries: StdMutex::new(false),
            fail_boundaries: StdMutex::new(false),
            fail: StdMutex::new(None),
            forbid: StdMutex::new(false),
            columns: vec![col("amount", "decimal(12, 2)"), col("name", "varchar")],
        }
    }
    fn calls(&self) -> Vec<Call> {
        self.log.lock().unwrap().clone()
    }
    fn sqls(&self) -> Vec<String> {
        self.calls().into_iter().map(|c| c.sql).collect()
    }
    fn boundary_builds(&self) -> usize {
        self.sqls()
            .iter()
            .filter(|q| q.contains("row_number() OVER"))
            .count()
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

fn number_after(sql: &str, word: &str) -> Option<usize> {
    let at = sql.rfind(word)? + word.len();
    sql[at..]
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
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
            limits: None,
        });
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
        Ok(Some(*self.snap.lock().unwrap()))
    }

    async fn execute_as_with_params(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.log.lock().unwrap().push(Call {
            principal: principal.0,
            sql: sql.to_string(),
            params: params.to_vec(),
            limits: Some((limits.max_rows, limits.timeout)),
        });
        if sql.contains("$history") {
            // A viewer holds no grant on Iceberg metadata tables; the pin is
            // read through `current_snapshot_as_service` only.
            return Err(Error::Forbidden);
        }
        if sql.contains("row_number() OVER") {
            if *self.hang_boundaries.lock().unwrap() {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
            if *self.fail_boundaries.lock().unwrap() {
                return Err(Error::InvalidInput("index scan aborted".into()));
            }
            // One boundary (row 0) of an 8-row filtered set.
            return Ok(table(vec![vec![
                json!("1.00"),
                json!("r0"),
                json!(1),
                json!(8),
                json!(0),
            ]]));
        }
        if *self.forbid.lock().unwrap() {
            return Err(Error::Forbidden);
        }
        if let Some(text) = self.fail.lock().unwrap().clone() {
            return Err(Error::InvalidInput(text));
        }
        if sql.starts_with("SELECT count(*)") {
            return Ok(table(vec![vec![self.count.lock().unwrap().clone()]]));
        }
        if sql.starts_with("SELECT count(\"") {
            return Ok(table(vec![self.summary.lock().unwrap().clone()]));
        }
        if sql.contains(") AS w ORDER BY") {
            // A probe: rows from the row-0 boundary (inclusive `>= 'r0'`), then
            // OFFSET/LIMIT; the boundary row is row 0, so the base is 0.
            let base = 0;
            let skip = number_after(sql, " OFFSET ").unwrap_or(0);
            let limit = number_after(sql, " LIMIT ").unwrap_or(0);
            let data = name_column();
            let start = (base + skip).min(data.len());
            let end = (start + limit).min(data.len());
            return Ok(table(
                data[start..end].iter().map(|v| vec![v.clone()]).collect(),
            ));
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
    slug: String,
    owner: Uuid,
    database: Uuid,
    owner_tok: String,
    editor_tok: String,
    viewer_tok: String,
    engine: Arc<FakeEngine>,
    signer: SessionSigner,
    cache: Arc<BoundaryIndexCache>,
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
    let editor = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, editor, "ws_editor").await;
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
    let signer = SessionSigner::new(SECRET);
    let cache = Arc::new(BoundaryIndexCache::new());
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: signer.clone(),
        windows: {
            let mut w = egret_sheets::deep::WindowService::default();
            w.cache = cache.clone();
            w
        },
        sheets: Default::default(),
        hub: Default::default(),
    };
    Fixture {
        db: db.clone(),
        owner_tok: token_for(&sessions, owner).await,
        editor_tok: token_for(&sessions, editor).await,
        viewer_tok: token_for(&sessions, viewer).await,
        app: sheets_app(st),
        slug,
        owner,
        database,
        engine,
        signer,
        cache,
    }
}

impl Fixture {
    async fn call_h(
        &self,
        path: &str,
        tok: &str,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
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
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, v)
    }

    async fn post(&self, path: &str, tok: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, v) = self.call_h(path, tok, body).await;
        (s, v)
    }

    async fn workbook_with(&self, source: Value, filters: Value) -> Uuid {
        let tab = json!({ "key": "t1", "name": "Orders", "kind": "data", "source": source,
                          "columns": [], "order": [], "frozen": { "columns": 0 },
                          "sort": [{ "column": "amount", "dir": "asc" }], "filters": filters });
        let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [tab] });
        let (s, v) = self
            .post(
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
    }

    fn table_source(&self) -> Value {
        json!({ "type": "table", "database_id": self.database, "catalog": "iceberg",
                "schema": "sales", "table": "orders" })
    }

    async fn table_workbook(&self) -> Uuid {
        self.workbook_with(self.table_source(), json!([])).await
    }

    async fn open(&self, wb: Uuid, tok: &str) -> String {
        let (s, v) = self.post(&format!("/{wb}/tabs/t1/open"), tok, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["session"].as_str().expect("pinned session").to_string()
    }

    async fn count(&self, wb: Uuid, tok: &str, body: Value) -> (StatusCode, Value) {
        self.post(&format!("/{wb}/tabs/t1/count"), tok, Some(body))
            .await
    }

    async fn summary(&self, wb: Uuid, tok: &str, body: Value) -> (StatusCode, Value) {
        self.post(&format!("/{wb}/tabs/t1/summary"), tok, Some(body))
            .await
    }

    async fn edge(&self, wb: Uuid, tok: &str, body: Value) -> (StatusCode, Value) {
        self.post(&format!("/{wb}/tabs/t1/edge"), tok, Some(body))
            .await
    }

    fn token(&self, wb: Uuid, usr: Uuid, now: chrono::DateTime<chrono::Utc>) -> String {
        let mut snaps = BTreeMap::new();
        snaps.insert("iceberg.sales.orders".to_string(), 42_i64);
        self.signer
            .encode(&SessionClaims::new(wb, "t1".into(), usr, 1, snaps, now))
    }
}

const PINNED: &str = "\"iceberg\".\"sales\".\"orders\" FOR VERSION AS OF 42";

// ── count ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn count_follows_filters_as_the_viewer_with_bound_params() {
    let f = fixture().await;
    let wb = f
        .workbook_with(
            f.table_source(),
            json!([{ "column": "name", "op": "eq", "values": ["'; DROP TABLE sales.orders; --"] }]),
        )
        .await;
    let session = f.open(wb, &f.viewer_tok).await;
    f.engine.clear();
    *f.engine.count.lock().unwrap() = json!("12");
    let (s, v) = f
        .count(wb, &f.viewer_tok, json!({ "session": session }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "total": 12, "exact": true }));
    let calls = f.engine.calls();
    let count = calls
        .iter()
        .find(|c| c.sql.starts_with("SELECT count(*)"))
        .expect("count ran");
    assert_eq!(
        count.sql,
        format!("SELECT count(*) FROM {PINNED} WHERE (\"name\" = ?)")
    );
    assert_eq!(
        count.params,
        vec![Param::Str("'; DROP TABLE sales.orders; --".into())]
    );
    assert!(calls.iter().all(|c| !c.sql.contains("DROP")));
    // Every statement ran as the viewer, none as the workbook owner.
    assert!(calls.iter().all(|c| c.principal != f.owner));
    assert!(calls.iter().all(|c| c.principal == calls[0].principal));
}

#[tokio::test]
async fn count_without_a_session_reads_live_and_reuses_a_built_index() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let (s, v) = f.count(wb, &f.viewer_tok, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], json!(99));
    assert!(f
        .engine
        .sqls()
        .contains(&"SELECT count(*) FROM \"iceberg\".\"sales\".\"orders\"".to_string()));
    // Once the viewer's boundary index is built, its exact total answers.
    let session = f.open(wb, &f.viewer_tok).await;
    let (s, _) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "amount", "rows": { "from": 0, "to": 2 } }),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    f.engine.clear();
    let (s, v) = f
        .count(wb, &f.viewer_tok, json!({ "session": session }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "total": 8, "exact": true }));
    assert!(f
        .engine
        .sqls()
        .iter()
        .all(|q| !q.starts_with("SELECT count(*)")));
}

// ── summary ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn summary_over_a_row_range_uses_the_index_and_keeps_decimal_strings() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    f.engine.clear();
    let (s, v) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "amount", "rows": { "from": 2, "to": 5 } }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "count": 3, "sum": "6.60", "avg": "2.200000", "min": "-0.10", "max": "5.00" })
    );
    let sqls = f.engine.sqls();
    assert_eq!(f.engine.boundary_builds(), 1, "{sqls:?}");
    let summary = sqls
        .iter()
        .find(|q| q.starts_with("SELECT count(\"amount\")"))
        .expect("summary ran");
    assert!(summary.contains(PINNED), "{summary}");
    assert!(summary.ends_with("OFFSET 2 LIMIT 3) AS w"), "{summary}");
}

#[tokio::test]
async fn summary_all_needs_no_index_and_non_numeric_gives_only_count() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    f.engine.clear();
    *f.engine.summary.lock().unwrap() = vec![json!(7)];
    let (s, v) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "name", "rows": "all" }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "count": 7, "sum": null, "avg": null, "min": null, "max": null })
    );
    assert_eq!(f.engine.boundary_builds(), 0);
    assert!(f
        .engine
        .sqls()
        .contains(&format!("SELECT count(\"name\") FROM {PINNED}")));
}

#[tokio::test]
async fn summary_follows_the_tabs_filters_with_bound_params() {
    let f = fixture().await;
    let wb = f
        .workbook_with(
            f.table_source(),
            json!([{ "column": "name", "op": "eq", "values": ["'; DROP TABLE x; --"] }]),
        )
        .await;
    let session = f.open(wb, &f.viewer_tok).await;
    for rows in [json!("all"), json!({ "from": 0, "to": 2 })] {
        f.engine.clear();
        *f.engine.summary.lock().unwrap() = vec![json!(3)];
        let (s, v) = f
            .summary(
                wb,
                &f.viewer_tok,
                json!({ "session": session, "column": "name", "rows": rows }),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{rows}: {v}");
        let calls = f.engine.calls();
        let sum = calls
            .iter()
            .find(|c| c.sql.starts_with("SELECT count(\""))
            .expect("summary ran");
        assert!(
            sum.sql.contains("WHERE (\"name\" = ?)"),
            "{rows}: {}",
            sum.sql
        );
        assert_eq!(sum.params, vec![Param::Str("'; DROP TABLE x; --".into())]);
        assert!(calls.iter().all(|c| !c.sql.contains("DROP")));
    }
}

#[tokio::test]
async fn masked_summary_passes_the_engine_aggregate_through() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    // The engine applies the viewer's mask; the route never computes a value.
    *f.engine.summary.lock().unwrap() = vec![
        json!(8),
        json!(null),
        json!(null),
        json!("XXXX"),
        json!("XXXX"),
    ];
    let (s, v) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "amount", "rows": "all" }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "count": 8, "sum": null, "avg": null, "min": "XXXX", "max": "XXXX" })
    );
}

#[tokio::test]
async fn summary_rejects_unknown_columns_and_bad_ranges() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    f.engine.clear();
    let (s, v) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "'; DROP TABLE x; --", "rows": "all" }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], json!("invalid_input"));
    assert_eq!(v["details"]["field"], json!("column"));
    assert!(f.engine.sqls().iter().all(|q| !q.contains("DROP")));
    let (s, v) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "amount", "rows": { "from": 5, "to": 2 } }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], json!("rows"));
    let (s, _) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "amount", "rows": "some" }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_cold_index_past_the_budget_is_202_building() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    *f.engine.hang_boundaries.lock().unwrap() = true;
    let (s, headers, v) = f
        .call_h(
            &format!("/{wb}/tabs/t1/edge"),
            &f.viewer_tok,
            Some(json!({ "session": session, "column": "name", "from_row": 0, "dir": "down" })),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["building"], json!(true));
    assert!(v["progress"].as_f64().is_some());
    assert!(headers.contains_key("retry-after"));
}

#[tokio::test]
async fn a_failed_index_build_is_503_on_summary_and_edge_and_count_reads_live() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    *f.engine.fail_boundaries.lock().unwrap() = true;
    // Both routes that need the index: a 503 `window_build_unavailable`,
    // never an answer from a missing index, and no engine text leaks.
    let (s, v) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "amount", "rows": { "from": 0, "to": 2 } }),
        )
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], json!("window_build_unavailable"), "{v}");
    assert!(!v.to_string().contains("index scan aborted"), "{v}");
    assert!(v.get("count").is_none(), "{v}");
    let (s, v) = f
        .edge(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "name", "from_row": 0, "dir": "down" }),
        )
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], json!("window_build_unavailable"), "{v}");
    assert!(!v.to_string().contains("index scan aborted"), "{v}");
    assert!(v.get("row").is_none(), "{v}");
    // Count never builds the index: a failed build leaves it on the live
    // `count(*)`, not a 503 and not a total from the failed build.
    f.engine.clear();
    let (s, v) = f
        .count(wb, &f.viewer_tok, json!({ "session": session }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "total": 99, "exact": true }));
    assert!(f
        .engine
        .sqls()
        .iter()
        .any(|q| q.starts_with("SELECT count(*)")));
    assert_eq!(f.engine.boundary_builds(), 0);
}

// ── edge ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn edge_down_and_up_follow_the_spreadsheet_rule() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    for (from_row, dir, want) in [
        (0, "down", 2), // inside a block → its last cell
        (2, "down", 5), // block end → next non-empty (NULL and "" are empty)
        (7, "up", 5),   // inside a block → its first cell
        (5, "up", 2),   // block start → next non-empty upwards
    ] {
        let (s, v) = f
            .edge(
                wb,
                &f.viewer_tok,
                json!({ "session": session, "column": "name", "from_row": from_row, "dir": dir }),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{from_row} {dir}: {v}");
        assert_eq!(v, json!({ "row": want }), "{from_row} {dir}");
    }
    // One index build served every probe; probes are bounded windows.
    assert_eq!(f.engine.boundary_builds(), 1);
    assert!(f
        .engine
        .sqls()
        .iter()
        .filter(|q| q.contains(") AS w ORDER BY"))
        .all(|q| q.contains(" LIMIT ")));
}

#[tokio::test]
async fn edge_rejects_past_the_end_and_unknown_columns() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    let (s, v) = f
        .edge(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "name", "from_row": 8, "dir": "down" }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], json!("from_row"));
    let (s, v) = f
        .edge(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "nope", "from_row": 0, "dir": "down" }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], json!("column"));
    let (s, _) = f
        .edge(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "name", "from_row": 0, "dir": "left" }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

// ── refresh ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn refresh_issues_a_new_session_and_drops_only_this_viewers_index() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let mine = f.open(wb, &f.viewer_tok).await;
    let theirs = f.open(wb, &f.editor_tok).await;
    let range = |session: &str| json!({ "session": session, "column": "amount", "rows": { "from": 0, "to": 2 } });
    assert_eq!(
        f.summary(wb, &f.viewer_tok, range(&mine)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        f.summary(wb, &f.editor_tok, range(&theirs)).await.0,
        StatusCode::OK
    );
    assert_eq!(f.engine.boundary_builds(), 2);
    assert_eq!(f.cache.entry_count(), 2);

    *f.engine.snap.lock().unwrap() = 99;
    let (s, v) = f
        .post(&format!("/{wb}/tabs/t1/refresh"), &f.viewer_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let fresh = v["session"].as_str().expect("new session").to_string();
    assert_ne!(fresh, mine);
    assert_eq!(f.cache.entry_count(), 1, "only the viewer's index is gone");

    f.engine.clear();
    // The other viewer's index still serves without a rebuild.
    assert_eq!(
        f.summary(wb, &f.editor_tok, range(&theirs)).await.0,
        StatusCode::OK
    );
    assert_eq!(f.engine.boundary_builds(), 0);
    // The old session's index is gone: using it again rebuilds.
    assert_eq!(
        f.summary(wb, &f.viewer_tok, range(&mine)).await.0,
        StatusCode::OK
    );
    assert_eq!(f.engine.boundary_builds(), 1);
    // The new session reads the new snapshot.
    assert_eq!(
        f.summary(wb, &f.viewer_tok, range(&fresh)).await.0,
        StatusCode::OK
    );
    assert!(f
        .engine
        .sqls()
        .iter()
        .any(|q| q.contains("FOR VERSION AS OF 99")));
}

// ── sessions ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn another_viewers_session_is_403_on_every_route() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.clear();
    for (route, body) in [
        ("count", json!({ "session": session })),
        (
            "summary",
            json!({ "session": session, "column": "amount", "rows": "all" }),
        ),
        (
            "edge",
            json!({ "session": session, "column": "name", "from_row": 0, "dir": "down" }),
        ),
    ] {
        let (s, v) = f
            .post(&format!("/{wb}/tabs/t1/{route}"), &f.editor_tok, Some(body))
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{route}: {v}");
        assert_eq!(v["code"], json!("session_forbidden"), "{route}");
    }
    assert!(f.engine.sqls().is_empty(), "nothing reached the engine");
}

#[tokio::test]
async fn expired_or_tampered_sessions_are_410_and_400() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let long_ago = chrono::Utc::now() - chrono::Duration::seconds(SESSION_TTL_SECS + 5);
    let expired = f.token(wb, f.owner, long_ago);
    for (route, body) in [
        ("count", json!({ "session": expired })),
        (
            "summary",
            json!({ "session": expired, "column": "amount", "rows": "all" }),
        ),
        (
            "edge",
            json!({ "session": expired, "column": "name", "from_row": 0, "dir": "down" }),
        ),
    ] {
        let (s, v) = f
            .post(&format!("/{wb}/tabs/t1/{route}"), &f.owner_tok, Some(body))
            .await;
        assert_eq!(s, StatusCode::GONE, "{route}: {v}");
        assert_eq!(v["code"], json!("session_expired"), "{route}");
    }
    let (s, v) = f
        .count(wb, &f.owner_tok, json!({ "session": "v1.e30.AAAA" }))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], json!("invalid_session"));
    // A freshly opened session works (a hand-signed token has no tab fingerprint).
    let fresh = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.count(wb, &f.owner_tok, json!({ "session": fresh })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn strangers_and_missing_tabs_get_nothing() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let (s, _) = f
        .post(
            &format!("/{wb}/tabs/zz/count"),
            &f.viewer_tok,
            Some(json!({})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = f
        .post(
            &format!("/{}/tabs/t1/count", Uuid::new_v4()),
            &f.viewer_tok,
            Some(json!({})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ── QA B6 part 1 findings ───────────────────────────────────────────────────

#[tokio::test]
async fn starrocks_sources_are_400_unsupported_engine_before_any_query() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    sqlx::query("UPDATE query.databases SET engine = 'starrocks' WHERE id = $1")
        .bind(f.database)
        .execute(&f.db.pool)
        .await
        .unwrap();
    f.engine.clear();
    for (route, body) in [
        ("count", json!({})),
        ("summary", json!({ "column": "amount", "rows": "all" })),
        (
            "summary",
            json!({ "column": "amount", "rows": { "from": 0, "to": 2 } }),
        ),
        (
            "edge",
            json!({ "column": "name", "from_row": 0, "dir": "down" }),
        ),
    ] {
        let (s, v) = f
            .post(&format!("/{wb}/tabs/t1/{route}"), &f.viewer_tok, Some(body))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{route}: {v}");
        assert_eq!(v["code"], "unsupported_engine", "{route}: {v}");
    }
    // No describe, count, summary or index build ran on the wrong dialect.
    assert!(f.engine.calls().is_empty(), "{:?}", f.engine.sqls());
}

#[tokio::test]
async fn engine_errors_reach_the_client_as_a_generic_error() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    let leak = "line 1:8: Table 'hr_private.salaries' does not exist";
    *f.engine.fail.lock().unwrap() = Some(leak.into());
    for (route, body) in [
        ("count", json!({ "session": session })),
        (
            "summary",
            json!({ "session": session, "column": "amount", "rows": "all" }),
        ),
        (
            "edge",
            json!({ "session": session, "column": "name", "from_row": 0, "dir": "down" }),
        ),
    ] {
        let (s, v) = f
            .post(&format!("/{wb}/tabs/t1/{route}"), &f.viewer_tok, Some(body))
            .await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{route}: {v}");
        let text = v.to_string();
        assert!(!text.contains("hr_private"), "{route} leaked: {text}");
        assert!(!text.contains("line 1:8"), "{route} leaked: {text}");
    }
}

#[tokio::test]
async fn an_engine_policy_denial_is_403_source_forbidden_without_column_names() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    *f.engine.forbid.lock().unwrap() = true;
    for (route, body) in [
        ("count", json!({ "session": session })),
        (
            "summary",
            json!({ "session": session, "column": "amount", "rows": "all" }),
        ),
        (
            "edge",
            json!({ "session": session, "column": "name", "from_row": 0, "dir": "down" }),
        ),
    ] {
        let (s, v) = f
            .post(&format!("/{wb}/tabs/t1/{route}"), &f.viewer_tok, Some(body))
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{route}: {v}");
        assert_eq!(v["code"], json!("source_forbidden"), "{route}");
        assert_eq!(
            v["details"]["object"],
            json!("iceberg.sales.orders"),
            "{route}"
        );
        let text = v.to_string();
        for column in ["amount", "\"name\"", "Access Denied", "Cannot select"] {
            assert!(!text.contains(column), "{route} leaked {column}: {text}");
        }
    }
}

#[tokio::test]
async fn tab_queries_run_under_the_query_limits() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    f.engine.clear();
    let (s, v) = f
        .count(wb, &f.viewer_tok, json!({ "session": session }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let calls = f.engine.calls();
    let count = calls
        .iter()
        .find(|c| c.sql.starts_with("SELECT count(*)"))
        .expect("count ran");
    assert_eq!(
        count.limits,
        Some((10_000, std::time::Duration::from_secs(60))),
        "count must carry the tab query row cap and timeout"
    );
    assert!(calls
        .iter()
        .all(|c| c.sql.starts_with("DESCRIBE") || c.limits.is_some()));
}

#[tokio::test]
async fn a_summary_range_over_the_cap_is_400_rows_without_an_index_build() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let session = f.open(wb, &f.viewer_tok).await;
    f.engine.clear();
    let (s, v) = f
        .summary(
            wb,
            &f.viewer_tok,
            json!({ "session": session, "column": "amount",
                    "rows": { "from": 10, "to": 100_011 } }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "invalid_input");
    assert_eq!(v["details"]["field"], "rows");
    assert_eq!(f.engine.boundary_builds(), 0);
}
