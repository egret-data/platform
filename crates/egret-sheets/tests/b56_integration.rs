//! B5 + B6 integration: count, summary, edge and refresh sharing the window
//! route's boundary index (spec §6, S1-4…S1-10).
//!
//! DB-gated on `egret_test`; a real `CedarPdp` and a fake engine that simulates a
//! 1,000,000-row table `(id bigint, name varchar)` with `id = 0..N-1`. Sorted by
//! `id desc`, the row at ordinal `k` has `id = N-1-k`, so a window's rows prove the
//! boundary chosen, the skip and the upper bound are right.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::AuditSink;
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{EngineQueryState, Limits, Param, QueryExecPort, TrackedQueryPort};
use egret_sheets::cancel::{CancelError, CancelPolicy, QueryControl, QueryState};
use egret_sheets::deep::{BuildEngine, PortBuildEngine, WindowService};
use egret_sheets::session::SessionSigner;
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

const N: i64 = 1_000_000;
const STEP: i64 = 10_000;

#[derive(Default)]
struct Gate {
    closed: StdMutex<bool>,
    open: Notify,
}

impl Gate {
    fn close(&self) {
        *self.closed.lock().unwrap() = true;
    }
    fn release(&self) {
        *self.closed.lock().unwrap() = false;
        self.open.notify_waiters();
    }
    async fn pass(&self) {
        loop {
            let notified = self.open.notified();
            if !*self.closed.lock().unwrap() {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Default)]
struct FakeEngine {
    /// (principal, sql, params) for every execute.
    log: StdMutex<Vec<(Uuid, String, Vec<Param>)>>,
    snap: StdMutex<i64>,
    /// Boundary builds wait here while closed.
    gate: Gate,
    // Cancellable-build engine (BuildEngine / QueryControl).
    state_polls: AtomicU32,
    deletes: StdMutex<Vec<QueryState>>,
    cancelled: Notify,
    is_cancelled: StdMutex<bool>,
    builds_started: AtomicUsize,
    /// The key probe finds `id` unique and non-null (a keyed source).
    id_unique: AtomicBool,
    /// Key probes run (`count(DISTINCT …)`).
    probes: AtomicUsize,
    /// The key probe fails with an engine error (a timeout, say).
    probe_fail: AtomicBool,
    /// The boundary build fails as the engine running out of memory.
    build_oom: AtomicBool,
    /// Query ids `cancel_query` was called with.
    cancelled_ids: StdMutex<Vec<String>>,
    /// Boundary rows come back in no particular order, as from a real engine
    /// (the statement has no ORDER BY).
    boundaries_unordered: AtomicBool,
    /// One boundary row in the middle is missing.
    boundary_gap: AtomicBool,
    /// The last boundary rows are missing (a truncated result).
    boundary_truncated: AtomicBool,
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

fn columns() -> Vec<ColumnMeta> {
    vec![col("id", "bigint"), col("name", "varchar")]
}

fn row(id: i64) -> Vec<Value> {
    vec![json!(id), json!(format!("r{id}"))]
}

/// First integer after `pat` in `sql`.
fn num_after(sql: &str, pat: &str) -> Option<i64> {
    let i = sql.find(pat)? + pat.len();
    let digits: String = sql[i..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

impl FakeEngine {
    fn new() -> Self {
        let f = Self::default();
        *f.snap.lock().unwrap() = 42;
        f
    }

    fn boundary_calls(&self) -> Vec<(Uuid, String, Vec<Param>)> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s, _)| s.contains("row_number()"))
            .cloned()
            .collect()
    }

    fn statements(&self) -> Vec<(Uuid, String, Vec<Param>)> {
        self.log.lock().unwrap().clone()
    }

    fn window_calls(&self) -> Vec<(Uuid, String, Vec<Param>)> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s, _)| s.starts_with("SELECT * FROM") && s.contains("ORDER BY"))
            .cloned()
            .collect()
    }

    /// Boundary entries for the build's key list: `(id[, name], rn, total, dup)`.
    fn boundary_result(&self, sql: &str) -> TabularResult {
        let with_name = sql.contains("\"name\" ASC");
        let mut rows: Vec<Vec<Value>> = (0..N / STEP)
            .map(|i| {
                let k = i * STEP;
                let id = N - 1 - k;
                let mut r = vec![json!(id)];
                if with_name {
                    r.push(json!(format!("r{id}")));
                }
                r.extend([json!(k + 1), json!(N), json!(0)]);
                r
            })
            .collect();
        if self.boundaries_unordered.load(Ordering::SeqCst) {
            rows.rotate_left(37);
            rows.swap(3, 60);
        }
        if self.boundary_gap.load(Ordering::SeqCst) {
            rows.remove(40);
        }
        if self.boundary_truncated.load(Ordering::SeqCst) {
            rows.truncate(70);
        }
        let mut cols = vec![col("id", "bigint")];
        if with_name {
            cols.push(col("name", "varchar"));
        }
        cols.extend([
            col("rn", "bigint"),
            col("total", "bigint"),
            col("dup", "bigint"),
        ]);
        TabularResult {
            columns: cols,
            row_count: rows.len() as u64,
            rows,
            ..Default::default()
        }
    }

    /// Simulate `SELECT * … ORDER BY id DESC, name … OFFSET s LIMIT l` with the
    /// seek's inclusive lower id bound (ids are unique: no ties) and inclusive upper id bound.
    fn window_result(&self, sql: &str) -> TabularResult {
        let lower = num_after(sql, "(\"id\" < ").or_else(|| num_after(sql, "(\"id\" <= "));
        let upper_incl = num_after(sql, "\"id\" >= ");
        let skip = num_after(sql, " OFFSET ").unwrap_or(0);
        let limit = num_after(sql, " LIMIT ").unwrap_or(0);
        let start = lower.unwrap_or(N - 1) - skip;
        let floor = upper_incl.unwrap_or(0);
        let rows: Vec<Vec<Value>> = (0..limit)
            .map(|i| start - i)
            .take_while(|id| *id >= floor && *id >= 0)
            .map(row)
            .collect();
        TabularResult {
            columns: columns(),
            row_count: rows.len() as u64,
            rows,
            ..Default::default()
        }
    }

    async fn run(
        &self,
        principal: Uuid,
        sql: &str,
        params: &[Param],
    ) -> Result<TabularResult, Error> {
        self.log
            .lock()
            .unwrap()
            .push((principal, sql.to_string(), params.to_vec()));
        if sql.contains("$history") {
            let id = *self.snap.lock().unwrap();
            return Ok(TabularResult {
                columns: vec![col("snapshot_id", "bigint")],
                rows: vec![vec![json!(id)]],
                row_count: 1,
                ..Default::default()
            });
        }
        if sql.contains("count(DISTINCT") {
            self.probes.fetch_add(1, Ordering::SeqCst);
            if self.probe_fail.load(Ordering::SeqCst) {
                return Err(Error::InvalidInput("probe timed out".into()));
            }
            let d = if self.id_unique.load(Ordering::SeqCst) {
                N
            } else {
                N - 7
            };
            return Ok(TabularResult {
                columns: vec![col("n", "bigint"), col("nn", "bigint"), col("d", "bigint")],
                rows: vec![vec![json!(N), json!(N), json!(d)]],
                row_count: 1,
                ..Default::default()
            });
        }
        if sql.contains("row_number()") {
            self.gate.pass().await;
            if self.build_oom.load(Ordering::SeqCst) {
                return Err(Error::InvalidInput(
                    "Query exceeded per-node memory limit of 307MB [Allocated: 306.9MB]".into(),
                ));
            }
            return Ok(self.boundary_result(sql));
        }
        if sql.starts_with("SELECT count(*)") {
            return Ok(TabularResult {
                columns: vec![col("n", "bigint")],
                rows: vec![vec![json!(N)]],
                row_count: 1,
                ..Default::default()
            });
        }
        if sql.starts_with("SELECT count(\"") {
            return Ok(TabularResult {
                columns: vec![col("c", "bigint")],
                rows: vec![vec![
                    json!(3),
                    json!("6"),
                    json!("2"),
                    json!("1"),
                    json!("3"),
                ]],
                row_count: 1,
                ..Default::default()
            });
        }
        if sql.contains(") AS w ORDER BY") {
            return Ok(TabularResult {
                columns: vec![col("name", "varchar")],
                rows: (0..64).map(|i| vec![json!(format!("r{i}"))]).collect(),
                row_count: 64,
                ..Default::default()
            });
        }
        if sql.starts_with("SELECT * FROM") {
            return Ok(self.window_result(sql));
        }
        Ok(TabularResult {
            columns: columns(),
            rows: vec![row(N - 1)],
            row_count: 1,
            ..Default::default()
        })
    }
}

#[async_trait::async_trait]
impl QueryExecPort for FakeEngine {
    /// The pin is read as the service (production's path); the viewer never
    /// touches `$history` here. Not logged: only viewer statements are.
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

    async fn describe_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        _p: UserId,
        _sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        Ok(columns())
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        p: UserId,
        sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.run(p.0, sql, &[]).await
    }

    async fn execute_as_with_params(
        &self,
        _ws: Uuid,
        _db: Uuid,
        p: UserId,
        sql: &str,
        params: &[Param],
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.run(p.0, sql, params).await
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

#[async_trait::async_trait]
impl QueryControl for FakeEngine {
    /// QUEUED for the first two polls, then RUNNING; FAILED once cancelled.
    async fn query_state(&self, _id: &str) -> Result<QueryState, CancelError> {
        if *self.is_cancelled.lock().unwrap() {
            return Ok(QueryState::Failed);
        }
        let n = self.state_polls.fetch_add(1, Ordering::SeqCst);
        Ok(if n < 2 {
            QueryState::Queued
        } else {
            QueryState::Running
        })
    }

    async fn cancel_query(&self, id: &str) -> Result<(), CancelError> {
        self.cancelled_ids.lock().unwrap().push(id.to_string());
        let state = QueryControl::query_state(self, id).await?;
        self.deletes.lock().unwrap().push(state);
        if state == QueryState::Running {
            *self.is_cancelled.lock().unwrap() = true;
            self.cancelled.notify_waiters();
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl BuildEngine for FakeEngine {
    async fn run_boundary(
        &self,
        _ws: Uuid,
        _db: Uuid,
        p: UserId,
        sql: &str,
        params: &[Param],
        _limits: Limits,
        started: &(dyn Fn(String) + Send + Sync),
    ) -> Result<TabularResult, Error> {
        self.log
            .lock()
            .unwrap()
            .push((p.0, sql.to_string(), params.to_vec()));
        self.builds_started.fetch_add(1, Ordering::SeqCst);
        started("q-build-1".into());
        loop {
            let notified = self.cancelled.notified();
            if *self.is_cancelled.lock().unwrap() {
                return Err(Error::Internal(anyhow::anyhow!("query was cancelled")));
            }
            notified.await;
        }
    }
}

/// The production adapter's port: tracked execution with engine query ids.
#[async_trait::async_trait]
impl TrackedQueryPort for FakeEngine {
    async fn execute_tracked(
        &self,
        _ws: Uuid,
        _db: Uuid,
        p: UserId,
        sql: &str,
        params: &[Param],
        _limits: Limits,
        started: &(dyn Fn(String) + Send + Sync),
    ) -> Result<TabularResult, Error> {
        self.log
            .lock()
            .unwrap()
            .push((p.0, sql.to_string(), params.to_vec()));
        self.builds_started.fetch_add(1, Ordering::SeqCst);
        started(format!("q_port_{}", p.0.simple()));
        loop {
            let notified = self.cancelled.notified();
            if *self.is_cancelled.lock().unwrap() {
                return Err(Error::Internal(anyhow::anyhow!("query was cancelled")));
            }
            notified.await;
        }
    }

    async fn query_state(&self, id: &str) -> Result<EngineQueryState, Error> {
        Ok(match QueryControl::query_state(self, id).await.unwrap() {
            QueryState::Queued => EngineQueryState::Queued,
            QueryState::Running => EngineQueryState::Running,
            QueryState::Failed => EngineQueryState::Failed,
            QueryState::Finished => EngineQueryState::Finished,
        })
    }

    async fn cancel_query(&self, id: &str) -> Result<(), Error> {
        QueryControl::cancel_query(self, id).await.unwrap();
        Ok(())
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq)]
enum Builds {
    /// Through `QueryExecPort`; no engine ids.
    Plain,
    /// A `BuildEngine` fake.
    Engine,
    /// The production adapter (`PortBuildEngine`) over a `TrackedQueryPort`.
    Port,
}

#[allow(dead_code)]
struct Fixture {
    app: Router,
    slug: String,
    database: Uuid,
    owner: Uuid,
    viewer: Uuid,
    owner_tok: String,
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
         VALUES ($1, 'Sheets B56', $2, 'active') RETURNING id",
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

async fn insert_database(db: &Db, ws: Uuid, engine: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         VALUES ($1, $2, $3, 'localhost', 8080) RETURNING id",
    )
    .bind(ws)
    .bind(format!("db_{}", Uuid::new_v4().simple()))
    .bind(engine)
    .fetch_one(&db.pool)
    .await
    .expect("insert database")
}

async fn fixture_with(builds: Builds) -> Fixture {
    fixture_full(builds, None).await
}

async fn fixture_full(builds: Builds, key_ttl: Option<Duration>) -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let database = insert_database(&db, ws, "trino").await;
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
    let mut windows = WindowService::default().with_build_budget(Duration::from_millis(150), 1);
    let policy = CancelPolicy {
        interval: Duration::from_millis(10),
        max: Duration::from_secs(5),
        call_timeout: Duration::from_secs(1),
    };
    if let Some(ttl) = key_ttl {
        windows = windows.with_key_ttl(ttl);
    }
    match builds {
        Builds::Plain => {}
        Builds::Engine => windows = windows.with_build_engine(engine.clone(), policy),
        Builds::Port => {
            windows =
                windows.with_build_engine(Arc::new(PortBuildEngine::new(engine.clone())), policy)
        }
    }
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: SessionSigner::new(b"b56-int-secret"),
        windows,
        sheets: Default::default(),
        hub: Default::default(),
    };
    Fixture {
        owner_tok: token_for(&sessions, owner).await,
        viewer_tok: token_for(&sessions, viewer).await,
        app: sheets_app(st),
        slug,
        database,
        owner,
        viewer,
        engine,
    }
}

async fn fixture() -> Fixture {
    fixture_with(Builds::Plain).await
}

impl Fixture {
    async fn call(
        &self,
        method: &str,
        path: &str,
        tok: &str,
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut req = Request::builder()
            .method(method)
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
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, headers, v)
    }

    fn tab(&self, sort: Value, filters: Value) -> Value {
        json!({ "key": "t1", "name": "Big", "kind": "data",
                "source": { "type": "table", "database_id": self.database, "catalog": "iceberg",
                            "schema": "sales", "table": "big" },
                "columns": [], "order": [], "frozen": { "columns": 0 },
                "sort": sort, "filters": filters })
    }

    async fn workbook(&self, sort: Value, filters: Value) -> Uuid {
        let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [self.tab(sort, filters)] });
        let (s, _, v) = self
            .call(
                "POST",
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        // Share read with the workspace viewer through the role (ws_viewer has sheet:read,
        // and a workbook is readable by workspace readers in S1 like apps).
        Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
    }

    async fn sorted_workbook(&self) -> Uuid {
        self.workbook(json!([{ "column": "id", "dir": "desc" }]), json!([]))
            .await
    }

    async fn open(&self, wb: Uuid, tok: &str) -> Option<String> {
        let (s, _, v) = self
            .call("POST", &format!("/{wb}/tabs/t1/open"), tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["session"].as_str().map(str::to_string)
    }

    async fn window(
        &self,
        wb: Uuid,
        tok: &str,
        session: &Option<String>,
        offset: u64,
        limit: u32,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        self.call(
            "POST",
            &format!("/{wb}/tabs/t1/window"),
            tok,
            Some(json!({ "offset": offset, "limit": limit, "session": session })),
        )
        .await
    }

    /// Poll a window until it is not `202`, at most ~5 s.
    async fn window_ready(
        &self,
        wb: Uuid,
        tok: &str,
        session: &Option<String>,
        offset: u64,
        limit: u32,
    ) -> (StatusCode, Value) {
        for _ in 0..50 {
            let (s, _, v) = self.window(wb, tok, session, offset, limit).await;
            if s != StatusCode::ACCEPTED {
                return (s, v);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("window still building");
    }
}

fn ids(v: &Value) -> Vec<i64> {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[0]["v"].as_str().unwrap().parse().unwrap())
        .collect()
}

impl Fixture {
    async fn route(&self, wb: Uuid, name: &str, tok: &str, body: Value) -> (StatusCode, Value) {
        let (s, _, v) = self
            .call("POST", &format!("/{wb}/tabs/t1/{name}"), tok, Some(body))
            .await;
        (s, v)
    }

    async fn count(&self, wb: Uuid, tok: &str, session: &Option<String>) -> (StatusCode, Value) {
        self.route(wb, "count", tok, json!({ "session": session }))
            .await
    }

    async fn summary(
        &self,
        wb: Uuid,
        tok: &str,
        session: &Option<String>,
        from: u64,
        to: u64,
    ) -> (StatusCode, Value) {
        self.route(
            wb,
            "summary",
            tok,
            json!({ "session": session, "column": "id", "rows": { "from": from, "to": to } }),
        )
        .await
    }

    async fn edge(
        &self,
        wb: Uuid,
        tok: &str,
        session: &Option<String>,
        from_row: u64,
    ) -> (StatusCode, Value) {
        self.route(
            wb,
            "edge",
            tok,
            json!({ "session": session, "column": "name", "from_row": from_row, "dir": "down" }),
        )
        .await
    }

    async fn rev(&self, wb: Uuid) -> i64 {
        let (_, h, _) = self
            .call("GET", &format!("/{wb}"), &self.owner_tok, None)
            .await;
        h["etag"]
            .to_str()
            .unwrap()
            .trim_matches('"')
            .parse()
            .unwrap()
    }

    /// Save `tab` as the workbook's only tab (If-Match = the current rev).
    async fn save_tab(&self, wb: Uuid, tab: Value) -> Value {
        let rev = self.rev(wb).await;
        let req = Request::builder()
            .method("PUT")
            .uri(format!("/v1/ws/{}/sheets/{wb}", self.slug))
            .header("Cookie", format!("egret_session={}", self.owner_tok))
            .header("content-type", "application/json")
            .header("if-match", format!("\"{rev}\""))
            .body(Body::from(
                json!({ "doc": { "schema": 1, "active_tab": "t1", "tabs": [tab] } }).to_string(),
            ))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

fn after(sql: &str, pat: &str) -> String {
    sql[sql
        .find(pat)
        .unwrap_or_else(|| panic!("{pat:?} not in {sql}"))..]
        .to_string()
}

fn order_by(sql: &str) -> String {
    let tail = after(sql, " ORDER BY ");
    tail.split(" OFFSET ")
        .next()
        .unwrap()
        .split(" LIMIT ")
        .next()
        .unwrap()
        .to_string()
}

fn where_of(sql: &str) -> String {
    let tail = after(sql, " WHERE ");
    tail.split(" ORDER BY ").next().unwrap().to_string()
}

fn filtered_sorted(f: &Fixture) -> (Value, Value) {
    let _ = f;
    (
        json!([{ "column": "id", "dir": "desc" }]),
        json!([{ "column": "name", "op": "contains", "values": ["r"] }]),
    )
}

// ── (a) count / summary / edge agree with the window ────────────────────────

#[tokio::test]
async fn count_summary_and_edge_on_a_sorted_filtered_keyed_session_match_the_window() {
    let f = fixture().await;
    f.engine.id_unique.store(true, Ordering::SeqCst);
    let (sort, filters) = filtered_sorted(&f);
    let wb = f.workbook(sort, filters).await;
    let session = f.open(wb, &f.owner_tok).await;

    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 3).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), vec![499_999, 499_998, 499_997]);
    let (_, win_sql, win_params) = f.engine.window_calls().pop().expect("window ran");

    // The window's index is the one count reads: exact total, no recount.
    let (s, v) = f.count(wb, &f.owner_tok, &session).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "total": N, "exact": true }));

    // Summary and edge read the same rows in the same order under the same filter.
    let (s, v) = f
        .summary(wb, &f.owner_tok, &session, 500_000, 500_003)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = f.edge(wb, &f.owner_tok, &session, 500_000).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let log = f.engine.statements();
    let aggregate = log
        .iter()
        .find(|(_, q, _)| q.starts_with("SELECT count(\"id\")"))
        .expect("summary ran");
    assert_eq!(order_by(&aggregate.1), order_by(&win_sql), "same order");
    assert_eq!(where_of(&aggregate.1), where_of(&win_sql), "same filter");
    assert_eq!(aggregate.2, win_params, "same bound filter values");
    let edge_probe = log
        .iter()
        .find(|(_, q, _)| q.starts_with("SELECT \"name\" FROM ("))
        .expect("edge ran");
    assert_eq!(order_by(&edge_probe.1), order_by(&win_sql));
    assert_eq!(edge_probe.2, win_params);
    // One index serves all four routes.
    assert_eq!(f.engine.boundary_calls().len(), 1, "no second index build");
    assert!(log.iter().all(|(p, _, _)| *p == f.owner));
}

// ── (b) a stale session is refused by every route ───────────────────────────

#[tokio::test]
async fn a_session_whose_tab_changed_is_expired_on_window_count_summary_and_edge() {
    let f = fixture().await;
    let (sort, filters) = filtered_sorted(&f);
    let wb = f.workbook(sort, filters.clone()).await;
    // Two saves: the second is rewritten in place under the version the
    // session will name.
    let mut tab = f.tab(json!([{ "column": "id", "dir": "desc" }]), filters.clone());
    tab["name"] = json!("A");
    f.save_tab(wb, tab.clone()).await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, _) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 1).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(f.count(wb, &f.owner_tok, &session).await.0, StatusCode::OK);

    // Now the sort and filter change under that same version.
    let changed = f.tab(json!([{ "column": "id", "dir": "asc" }]), json!([]));
    f.save_tab(wb, changed).await;

    f.engine.log.lock().unwrap().clear();
    let (ws, _, wv) = f.window(wb, &f.owner_tok, &session, 500_000, 1).await;
    assert_eq!(ws, StatusCode::GONE, "{wv}");
    assert_eq!(wv["code"], "session_expired");
    let routes = [
        f.count(wb, &f.owner_tok, &session).await,
        f.summary(wb, &f.owner_tok, &session, 0, 3).await,
        f.edge(wb, &f.owner_tok, &session, 0).await,
    ];
    for (name, (s, v)) in ["count", "summary", "edge"].into_iter().zip(routes) {
        assert_eq!(s, StatusCode::GONE, "{name}: {v}");
        assert_eq!(v["code"], "session_expired", "{name}");
    }
    assert!(
        f.engine.statements().is_empty(),
        "a stale session reaches no engine: {:?}",
        f.engine.statements()
    );
}

// ── (c) refresh evicts the index; a later window rebuilds without a twin ────

#[tokio::test]
async fn refresh_evicts_a_ready_index_and_keeps_a_building_slot() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let s1 = f.open(wb, &f.owner_tok).await;

    // A build in flight (gate closed): window 202, refresh, window again on the
    // new session — the same slot, so still one build.
    f.engine.gate.close();
    let (s, _, v) = f.window(wb, &f.owner_tok, &s1, 800_000, 2).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (s, _, r) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/t1/refresh"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let s2 = r["session"].as_str().map(str::to_string);
    let (s, _, v) = f.window(wb, &f.owner_tok, &s2, 800_000, 2).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (s, v) = f.summary(wb, &f.owner_tok, &s2, 800_000, 800_002).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    f.engine.gate.release();
    let (s, v) = f.window_ready(wb, &f.owner_tok, &s2, 800_000, 2).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The refresh left the running build alone (no twin while it ran) but its
    // result predates the refresh, so it is dropped and the window after it
    // builds fresh: two statements, never concurrent.
    assert_eq!(
        f.engine.boundary_calls().len(),
        2,
        "the stale build is not written back; one fresh build follows"
    );

    // A Ready index is evicted by refresh, and the next sorted window rebuilds it.
    let (s, _, r) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/t1/refresh"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let s3 = r["session"].as_str().map(str::to_string);
    let (s, v) = f.window_ready(wb, &f.owner_tok, &s3, 800_000, 2).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.engine.boundary_calls().len(),
        3,
        "rebuilt once after refresh"
    );
    // Count then reads that rebuilt index.
    let (s, v) = f.count(wb, &f.owner_tok, &s3).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "total": N, "exact": true }));
    assert_eq!(f.engine.boundary_calls().len(), 3);
}

// ── (d) a build started by any route is cancellable on the engine ───────────

#[tokio::test]
async fn cancel_reaches_a_build_started_by_summary_and_a_gone_query_is_success() {
    let f = fixture_with(Builds::Port).await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    // A summary over a cold index starts the build (202 after the budget).
    let (s, v) = f
        .summary(wb, &f.owner_tok, &session, 800_000, 800_002)
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let query = format!("q_port_{}", f.owner.simple());

    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(
        *f.engine.cancelled_ids.lock().unwrap(),
        vec![query],
        "the summary's build was cancelled on the engine"
    );
    // The build is gone (the port treats an unknown query as finished): a second
    // cancel is still 204 and sends no further DELETE.
    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(f.engine.cancelled_ids.lock().unwrap().len(), 1);
}

// ── negatives ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn unknown_workbook_other_workspace_and_missing_permission_are_refused() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.log.lock().unwrap().clear();

    // Unknown workbook → 404 on every B6 route.
    let ghost = Uuid::new_v4();
    for name in ["count", "summary", "edge"] {
        let body =
            json!({ "column": "id", "rows": { "from": 0, "to": 2 }, "from_row": 0, "dir": "down" });
        let (s, v) = f.route(ghost, name, &f.owner_tok, body).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{name}: {v}");
    }
    // Another workspace cannot see this workbook: same 404.
    let other = fixture().await;
    for name in ["count", "summary", "edge"] {
        let body = json!({ "session": session, "column": "id", "rows": { "from": 0, "to": 2 }, "from_row": 0, "dir": "down" });
        let (s, v) = other.route(wb, name, &other.owner_tok, body).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{name}: {v}");
    }
    // A stranger in the same workspace without sheet:read → 403.
    let stranger = {
        let db = connect().await;
        let uid = seed_user(&db).await;
        let sessions = SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        );
        token_for(&sessions, uid).await
    };
    for name in ["count", "summary", "edge"] {
        let body = json!({ "session": session, "column": "id", "rows": { "from": 0, "to": 2 }, "from_row": 0, "dir": "down" });
        let (s, v) = f.route(wb, name, &stranger, body).await;
        assert!(
            s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
            "{name}: {s} {v}"
        );
    }
    // The viewer's own session token is not the owner's.
    let (s, v) = f.count(wb, &f.viewer_tok, &session).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "session_forbidden");
    assert!(
        f.engine.statements().is_empty(),
        "{:?}",
        f.engine.statements()
    );
}

// ── refresh evicts an index a plain window built ────────────────────────────

#[tokio::test]
async fn refresh_evicts_an_index_built_by_a_window_alone() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let s1 = f.open(wb, &f.owner_tok).await;
    let (s, _) = f.window_ready(wb, &f.owner_tok, &s1, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(f.engine.boundary_calls().len(), 1);
    let (_, _, r) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/t1/refresh"),
            &f.owner_tok,
            None,
        )
        .await;
    let s2 = r["session"].as_str().map(str::to_string);
    let (s, _) = f.window_ready(wb, &f.owner_tok, &s2, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        f.engine.boundary_calls().len(),
        2,
        "refresh dropped the index"
    );
}

// ── key probe: failures and staleness (QA S3 #2, #3) ────────────────────────

#[tokio::test]
async fn a_failed_key_probe_is_remembered_briefly_then_retried() {
    // The TTLs run on tokio's clock, which the test moves itself: how long the requests take
    // decides nothing.
    let f = fixture_full(Builds::Plain, Some(Duration::from_secs(60))).await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.probe_fail.store(true, Ordering::SeqCst);
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let probes = f.engine.probes.load(Ordering::SeqCst);
    assert!(f.engine.boundary_calls()[0].1.contains("\"name\" ASC"));

    // Within the TTL the failure is reused: no re-probe, still keyless.
    f.engine.probe_fail.store(false, Ordering::SeqCst);
    f.engine.id_unique.store(true, Ordering::SeqCst);
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.engine.probes.load(Ordering::SeqCst),
        probes,
        "not re-probed"
    );

    // Past it the engine has recovered: the probe runs again and the window
    // orders by the key alone instead of the all-column fallback.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(f.engine.probes.load(Ordering::SeqCst) > probes, "re-probed");
}

#[tokio::test]
async fn a_proven_key_expires_after_the_ttl() {
    let f = fixture_full(Builds::Plain, Some(Duration::from_secs(60))).await;
    f.engine.id_unique.store(true, Ordering::SeqCst);
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, _) = f.window_ready(wb, &f.owner_tok, &session, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(f.engine.probes.load(Ordering::SeqCst), 1);
    let (s, _) = f.window_ready(wb, &f.owner_tok, &session, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        f.engine.probes.load(Ordering::SeqCst),
        1,
        "cached within the ttl"
    );

    // The row filter widened: `id` is no longer unique. Past the ttl the proof
    // is re-checked and the window falls back to a total order.
    f.engine.id_unique.store(false, Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    let (s, _) = f.window_ready(wb, &f.owner_tok, &session, 800_000, 1).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(f.engine.probes.load(Ordering::SeqCst), 2, "re-probed");
    let last = f.engine.boundary_calls().pop().unwrap().1;
    assert!(last.contains("\"name\" ASC"), "{last}");
}
