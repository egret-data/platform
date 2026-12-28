//! B5 wired into the window route: sorted, filtered and deep windows over the
//! boundary index, `202 building`, and `DELETE …/window-build` (spec §6, S1-4…S1-10).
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
    /// The boundary build fails as the engine running out of memory.
    build_oom: AtomicBool,
    /// The window statement itself (not describe, not the build) fails with
    /// this engine text.
    window_fail: StdMutex<Option<String>>,
    /// Query ids `cancel_query` was called with.
    cancelled_ids: StdMutex<Vec<String>>,
    /// Boundary rows come back in no particular order, as from a real engine
    /// (the statement has no ORDER BY).
    boundaries_unordered: AtomicBool,
    /// One boundary row in the middle is missing.
    boundary_gap: AtomicBool,
    /// The last boundary rows are missing (a truncated result).
    boundary_truncated: AtomicBool,
    /// Semantic mode: a real in-memory table `(v bigint[, m map])`, sorted by `v`,
    /// that evaluates the seek's comparisons, OFFSET and LIMIT, so duplicate rows
    /// across a boundary can be told from a wrong skip.
    data: StdMutex<Option<Data>>,
    /// The source's only column is a map (nothing can order a window).
    only_map: AtomicBool,
    /// Production-port builds run the boundary statement (behind `gate`) instead
    /// of waiting to be cancelled.
    port_serves: AtomicBool,
    /// Fractions `query_progress` answers in turn; the last one repeats.
    /// `None` entries and an empty script mean "no stats".
    progress_script: StdMutex<Vec<Option<f32>>>,
    progress_calls: AtomicUsize,
    progress_ids: StdMutex<Vec<String>>,
    /// `id` is described as `timestamp(6)` (a sort key the wire may round).
    ts_id: AtomicBool,
}

/// The semantic table: `v` ascending (duplicates allowed), plus an unorderable `m`.
struct Data {
    rows: Vec<i64>,
    with_map: bool,
}

fn data_columns(d: &Data) -> Vec<ColumnMeta> {
    let mut c = vec![col("v", "bigint")];
    if d.with_map {
        c.push(col("m", "map(integer, integer)"));
    }
    c
}

/// Every `"v" <op> <int>` comparison in `sql` (the seek ANDs them all).
fn v_comparisons(sql: &str) -> Vec<(&'static str, i64)> {
    let mut out = Vec::new();
    let mut rest = sql;
    while let Some(i) = rest.find("\"v\" ") {
        rest = &rest[i + 4..];
        for op in [">=", "<=", ">", "<"] {
            if let Some(tail) = rest.strip_prefix(op) {
                if let Some(n) = num_after(tail, " ") {
                    out.push((op, n));
                }
                break;
            }
        }
    }
    out
}

impl FakeEngine {
    fn data_run(&self, sql: &str) -> Option<Result<TabularResult, Error>> {
        let guard = self.data.lock().unwrap();
        let d = guard.as_ref()?;
        if sql.contains("\"m\" ASC") || sql.contains("\"m\" DESC") {
            return Some(Err(Error::InvalidInput(
                "Type map(integer, integer) is not orderable".into(),
            )));
        }
        let total = d.rows.len() as i64;
        if sql.contains("row_number()") {
            let rows: Vec<Vec<Value>> = (0..total)
                .filter(|i| i % STEP == 0)
                .map(|i| {
                    let v = d.rows[i as usize];
                    let first = d.rows.partition_point(|x| *x < v) as i64;
                    vec![json!(v), json!(i + 1), json!(total), json!(i - first)]
                })
                .collect();
            return Some(Ok(TabularResult {
                columns: vec![
                    col("v", "bigint"),
                    col("rn", "bigint"),
                    col("total", "bigint"),
                    col("dup", "bigint"),
                ],
                row_count: rows.len() as u64,
                rows,
                ..Default::default()
            }));
        }
        // An engine owes no order to a statement that asks for none: the last rows come first.
        let unordered = !sql.contains("ORDER BY");
        let cmps = v_comparisons(sql);
        let skip = num_after(sql, " OFFSET ").unwrap_or(0) as usize;
        let limit = num_after(sql, " LIMIT ")
            .or_else(|| num_after(sql, "\nLIMIT "))
            .unwrap_or(0) as usize;
        let mut source = d.rows.clone();
        if unordered {
            source.reverse();
        }
        let rows: Vec<Vec<Value>> = source
            .iter()
            .filter(|v| {
                cmps.iter().all(|(op, n)| match *op {
                    ">=" => **v >= *n,
                    "<=" => **v <= *n,
                    ">" => **v > *n,
                    _ => **v < *n,
                })
            })
            .skip(skip)
            .take(limit)
            .map(|v| {
                let mut r = vec![json!(v)];
                if d.with_map {
                    r.push(Value::Null);
                }
                r
            })
            .collect();
        Some(Ok(TabularResult {
            columns: data_columns(d),
            row_count: rows.len() as u64,
            rows,
            ..Default::default()
        }))
    }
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

    fn window_calls(&self) -> Vec<(Uuid, String, Vec<Param>)> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s, _)| s.starts_with("SELECT * FROM") && s.contains("ORDER BY"))
            .cloned()
            .collect()
    }

    /// Boundary entries for the build's key list: `(id[, name], rn, total)`.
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
    /// seek's inclusive lower id bound (no ties here: every id is unique) and
    /// inclusive upper id bound.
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
        if let Some(answer) = self.data_run(sql) {
            return answer;
        }
        if sql.contains("count(DISTINCT") {
            self.probes.fetch_add(1, Ordering::SeqCst);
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
        // The first screen is a plain projection with no seek: `SELECT "id", … FROM … LIMIT n`.
        let first_screen = sql.starts_with("SELECT \"") && sql.contains("\nLIMIT ");
        if sql.starts_with("SELECT * FROM") || first_screen {
            if let Some(text) = self.window_fail.lock().unwrap().clone() {
                return Err(Error::InvalidInput(text));
            }
            if !first_screen {
                return Ok(self.window_result(sql));
            }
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
        if let Some(d) = self.data.lock().unwrap().as_ref() {
            return Ok(data_columns(d));
        }
        if self.only_map.load(Ordering::SeqCst) {
            return Ok(vec![col("m", "map(integer, integer)")]);
        }
        if self.ts_id.load(Ordering::SeqCst) {
            return Ok(vec![col("id", "timestamp(6)"), col("name", "varchar")]);
        }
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
        if self.port_serves.load(Ordering::SeqCst) {
            return self.run(p.0, sql, params).await;
        }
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

    async fn query_progress(&self, id: &str) -> Result<Option<f32>, Error> {
        self.progress_calls.fetch_add(1, Ordering::SeqCst);
        self.progress_ids.lock().unwrap().push(id.to_string());
        let mut script = self.progress_script.lock().unwrap();
        Ok(if script.len() > 1 {
            script.remove(0)
        } else {
            script.first().copied().flatten()
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Builds {
    /// Through `QueryExecPort`; no engine ids.
    Plain,
    /// A `BuildEngine` fake.
    Engine,
    /// The production adapter (`PortBuildEngine`) over a `TrackedQueryPort`.
    Port,
}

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
         VALUES ($1, 'Sheets B5', $2, 'active') RETURNING id",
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
    match builds {
        Builds::Plain => {}
        Builds::Engine => windows = windows.with_build_engine(engine.clone(), policy),
        Builds::Port => {
            windows =
                windows.with_build_engine(Arc::new(PortBuildEngine::new(engine.clone())), policy)
        }
    }
    // An index is rebuilt in the next 10-minute policy window. These tests count builds and the
    // stats calls of one build, so the window must not turn while one runs.
    windows.policy_clock = || chrono::DateTime::UNIX_EPOCH;
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: SessionSigner::new(b"b5-wire-secret"),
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

// ── deep, sorted windows ────────────────────────────────────────────────────

#[tokio::test]
async fn sorted_window_at_row_500000_lands_exact() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    assert!(session.is_some(), "table source is pinned");

    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 5).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // Row k of `id desc` is id N-1-k.
    assert_eq!(ids(&v), vec![499_999, 499_998, 499_997, 499_996, 499_995]);
    assert_eq!(v["offset"], json!(500_000));
    assert_eq!(v["total"], json!(N));
    assert_eq!(v["total_exact"], json!(true));
    assert_eq!(v["session"], json!(session));
    assert_eq!(v["rows"][0][1], json!({ "t": "s", "v": "r499999" }));

    // One boundary build, pinned to the session snapshot, expanded-OR seek.
    let builds = f.engine.boundary_calls();
    assert_eq!(builds.len(), 1);
    assert!(
        builds[0].1.contains("FOR VERSION AS OF 42"),
        "{}",
        builds[0].1
    );
    assert!(builds[0].1.contains("rn % 10000 = 1"), "{}", builds[0].1);
    let windows = f.engine.window_calls();
    let seek = &windows.last().unwrap().1;
    assert!(seek.contains("FOR VERSION AS OF 42"), "{seek}");
    assert!(!seek.contains("ROW("), "{seek}");
    assert!(!seek.contains(") > ("), "{seek}");
    // Bounded: an upper bound from the next entry and a skip under one step.
    // The inclusive bound is the boundary row itself, so an aligned offset skips nothing.
    assert!(seek.contains("\"id\" >= "), "{seek}");
    assert!(num_after(seek, " OFFSET ").unwrap_or(0) < STEP, "{seek}");
    assert!(seek.contains("ORDER BY"), "{seek}");

    // A warm index: more jumps, no second build.
    for (offset, first) in [
        (500, N - 1 - 500),
        (10_000, N - 1 - 10_000),
        (999_998, 1),
        (123_457, N - 1 - 123_457),
    ] {
        let (s, _, v) = f.window(wb, &f.owner_tok, &session, offset, 3).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let got = ids(&v);
        assert_eq!(got[0], first, "offset {offset}");
        assert!(
            got.windows(2).all(|w| w[0] - 1 == w[1]),
            "offset {offset}: {got:?}"
        );
    }
    let (_, _, v) = f.window(wb, &f.owner_tok, &session, 999_998, 5).await;
    assert_eq!(ids(&v), vec![1, 0], "last rows");
    let (s, _, v) = f.window(wb, &f.owner_tok, &session, 1_000_000, 5).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["rows"], json!([]));
    assert_eq!(v["total"], json!(N));
    assert_eq!(f.engine.boundary_calls().len(), 1, "index reused");
}

#[tokio::test]
async fn unsorted_window_past_the_first_screen_uses_the_index() {
    let f = fixture().await;
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500, 2).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // Keyless: every column is the tie-breaker, in order (S1-7).
    let build = &f.engine.boundary_calls()[0].1;
    assert!(build.contains("ORDER BY \"id\" ASC"), "{build}");
    assert!(build.contains("\"name\" ASC"), "{build}");
}

#[tokio::test]
async fn a_keyed_source_uses_only_its_key_as_tie_breaker() {
    let f = fixture().await;
    f.engine.id_unique.store(true, Ordering::SeqCst);
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 3).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let build = &f.engine.boundary_calls()[0].1;
    assert!(build.contains("ORDER BY \"id\" ASC"), "{build}");
    assert!(
        !build.contains("\"name\""),
        "keyed: no other column sorts: {build}"
    );
    let probe = f
        .engine
        .log
        .lock()
        .unwrap()
        .iter()
        .find(|(_, s, _)| s.contains("count(DISTINCT"))
        .map(|(_, s, _)| s.clone())
        .expect("key probe ran");
    assert!(
        probe.contains("FOR VERSION AS OF 42"),
        "probe is pinned: {probe}"
    );
    // The first screen does not wait for the key: the same order, spelled out to the end.
    let seek = f.engine.window_calls().last().unwrap().1.clone();
    assert!(!seek.contains("\"name\" ASC"), "{seek}");
    let (s, _, _) = f.window(wb, &f.owner_tok, &session, 0, 3).await;
    assert_eq!(s, StatusCode::OK);
    let first = f.engine.window_calls().last().unwrap().1.clone();
    assert!(
        first.contains("ORDER BY \"id\" ASC NULLS LAST, \"name\" ASC NULLS LAST LIMIT 3"),
        "{first}"
    );
    // One probe per (source, viewer): cached.
    let (s, _, _) = f.window(wb, &f.owner_tok, &session, 700_000, 3).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(f.engine.probes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_sorted_keyed_source_appends_only_the_key() {
    let f = fixture().await;
    f.engine.id_unique.store(true, Ordering::SeqCst);
    let wb = f
        .workbook(json!([{ "column": "name", "dir": "desc" }]), json!([]))
        .await;
    let session = f.open(wb, &f.owner_tok).await;
    let _ = f.window_ready(wb, &f.owner_tok, &session, 500_000, 3).await;
    let build = &f.engine.boundary_calls()[0].1;
    assert!(
        build.contains("ORDER BY \"name\" DESC NULLS LAST, \"id\" ASC NULLS LAST)"),
        "{build}"
    );
}

#[tokio::test]
async fn an_engine_out_of_memory_build_is_a_clear_503() {
    let f = fixture().await;
    f.engine.build_oom.store(true, Ordering::SeqCst);
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 3).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], json!("window_build_too_large"));
    assert!(!v["error"].as_str().unwrap().contains("307MB"), "{v}");
}

#[tokio::test]
async fn an_engine_failure_on_the_window_statement_leaks_no_engine_text() {
    const SECRET: &str = "line 1:15: Table 'finance.salaries.q4' does not exist";
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    // Index first, so a deep window's own statement is what fails.
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 600_000, 5).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    *f.engine.window_fail.lock().unwrap() = Some(SECRET.into());
    for offset in [0u64, 600_000] {
        let (s, _, v) = f.window(wb, &f.owner_tok, &session, offset, 5).await;
        assert!(s.is_server_error(), "offset {offset}: {s} {v}");
        let body = v.to_string();
        assert!(!body.contains("finance"), "offset {offset}: {body}");
        assert!(!body.contains("salaries"), "offset {offset}: {body}");
        assert!(!body.contains("line 1:15"), "offset {offset}: {body}");
    }
}

#[tokio::test]
async fn an_engine_failure_on_the_first_screen_leaks_no_engine_text() {
    const SECRET: &str = "line 1:15: Table 'finance.salaries.q4' does not exist";
    let f = fixture().await;
    // No sort, no filters, offset 0: the plain first-screen statement.
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    *f.engine.window_fail.lock().unwrap() = Some(SECRET.into());
    let (s, _, v) = f.window(wb, &f.owner_tok, &session, 0, 5).await;
    assert!(s.is_server_error(), "{s} {v}");
    let body = v.to_string();
    for needle in ["finance", "salaries", "line 1:15", "does not exist"] {
        assert!(!body.contains(needle), "{body}");
    }
}

#[tokio::test]
async fn a_microsecond_sort_key_is_read_back_as_text_by_the_boundary_build() {
    let f = fixture().await;
    f.engine.ts_id.store(true, Ordering::SeqCst);
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    // The answer does not matter here (the fake's rows are integers); the
    // build statement must not hand a timestamp(6) key to a client that rounds it.
    let _ = f.window_ready(wb, &f.owner_tok, &session, 500_000, 3).await;
    let build = &f.engine.boundary_calls()[0].1;
    assert!(
        build.starts_with("SELECT CAST(\"id\" AS varchar) AS \"id\""),
        "{build}"
    );
}

#[tokio::test]
async fn boundary_rows_in_any_order_still_seek_exactly() {
    let f = fixture().await;
    f.engine.boundaries_unordered.store(true, Ordering::SeqCst);
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 5).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), vec![499_999, 499_998, 499_997, 499_996, 499_995]);
    for offset in [10_000, 123_457, 999_998] {
        let (s, _, v) = f.window(wb, &f.owner_tok, &session, offset, 1).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(ids(&v), vec![N - 1 - offset as i64], "offset {offset}");
    }
}

#[tokio::test]
async fn a_boundary_index_with_a_gap_is_refused_not_seeked() {
    let f = fixture().await;
    f.engine.boundary_gap.store(true, Ordering::SeqCst);
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 5).await;
    // A 503 `window_build_unavailable`, never wrong rows.
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], "window_build_unavailable", "{v}");
    assert!(v.get("rows").is_none(), "{v}");
}

#[tokio::test]
async fn a_truncated_boundary_index_is_refused_not_seeked() {
    let f = fixture().await;
    f.engine.boundary_truncated.store(true, Ordering::SeqCst);
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 500_000, 5).await;
    // A 503 `window_build_unavailable`, never wrong rows.
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], "window_build_unavailable", "{v}");
    assert!(v.get("rows").is_none(), "{v}");
}

#[tokio::test]
async fn sorted_first_screen_needs_no_index_and_no_202() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    f.engine.gate.close();
    let (s, _, v) = f.window(wb, &f.owner_tok, &None, 0, 3).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), vec![N - 1, N - 2, N - 3]);
    assert_eq!(v["total"], Value::Null);
    assert!(f.engine.boundary_calls().is_empty());
    f.engine.gate.release();
}

// ── filters and sort validation ─────────────────────────────────────────────

#[tokio::test]
async fn filter_values_are_bound_parameters_on_every_statement() {
    let f = fixture().await;
    let evil = "x'; DROP TABLE big; --";
    let wb = f
        .workbook(
            json!([{ "column": "id", "dir": "desc" }]),
            json!([{ "column": "name", "op": "eq", "values": [evil] }]),
        )
        .await;
    let (s, _, v) = f.window(wb, &f.owner_tok, &None, 0, 3).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = f.window_ready(wb, &f.owner_tok, &None, 20_000, 3).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let log = f.engine.log.lock().unwrap().clone();
    let filtered: Vec<_> = log
        .iter()
        .filter(|(_, sql, _)| sql.contains("\"name\" = ?"))
        .collect();
    assert!(filtered.len() >= 3, "first screen, build and seek: {log:?}");
    for (_, sql, _) in &log {
        assert!(!sql.contains("DROP"), "value leaked into SQL: {sql}");
    }
    for (_, sql, params) in filtered {
        assert_eq!(params, &vec![Param::Str(evil.into())], "{sql}");
    }
    // The build ran over the filtered rows.
    let build = &f.engine.boundary_calls()[0].1;
    assert!(build.contains("WHERE (\"name\" = ?)"), "{build}");
}

#[tokio::test]
async fn unknown_sort_or_filter_column_is_skipped_not_invalid() {
    // S4 spec §4.7 (S4-9) supersedes S1's 400: a sort key or filter naming a column the
    // source no longer has is skipped, and no statement names it.
    let f = fixture().await;
    let wb = f
        .workbook(json!([{ "column": "nope", "dir": "asc" }]), json!([]))
        .await;
    for offset in [0, 600_000] {
        let (s, _, v) = f.window(wb, &f.owner_tok, &None, offset, 3).await;
        assert!(
            s == StatusCode::OK || s == StatusCode::ACCEPTED,
            "{offset}: {s} {v}"
        );
    }
    let wb = f
        .workbook(json!([]), json!([{ "column": "ghost", "op": "is_null" }]))
        .await;
    let (s, _, v) = f.window(wb, &f.owner_tok, &None, 0, 3).await;
    assert!(s == StatusCode::OK || s == StatusCode::ACCEPTED, "{s} {v}");
    let calls = [f.engine.boundary_calls(), f.engine.window_calls()].concat();
    assert!(!calls.is_empty());
    for (_, sql, _) in calls {
        assert!(!sql.contains("nope") && !sql.contains("ghost"), "{sql}");
    }
}

#[tokio::test]
async fn a_starrocks_source_past_the_first_screen_is_invalid_not_501() {
    let f = fixture().await;
    let db = connect().await;
    let ws: Uuid = sqlx::query_scalar("SELECT workspace_id FROM query.databases WHERE id = $1")
        .bind(f.database)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let sr = insert_database(&db, ws, "starrocks").await;
    let mut tab = f.tab(json!([]), json!([]));
    tab["source"]["database_id"] = json!(sr);
    let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [tab] });
    let (s, _, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": "sr", "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb = v["id"].as_str().unwrap().to_string();
    let (s, _, v) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(json!({ "offset": 700, "limit": 5 })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], json!("source"));
}

// ── 202 building, then 200 ──────────────────────────────────────────────────

#[tokio::test]
async fn a_slow_build_answers_202_then_200() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.gate.close();
    let (s, h, v) = f.window(wb, &f.owner_tok, &session, 600_000, 5).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["building"], json!(true));
    let p = v["progress"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&p), "{v}");
    assert_eq!(h.get("retry-after").unwrap(), "1");
    // Still building: another 202, and no second build started.
    let (s, _, _) = f.window(wb, &f.owner_tok, &session, 600_000, 5).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(f.engine.boundary_calls().len(), 1);
    f.engine.gate.release();
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 600_000, 5).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v)[0], N - 1 - 600_000);
    assert_eq!(f.engine.boundary_calls().len(), 1);
}

// ── real build progress (B8) ────────────────────────────────────────────────

/// Window the build once and return the `progress` of a 202, or 1.0 for a 200.
async fn progress_now(f: &Fixture, wb: Uuid, tok: &str, session: &Option<String>) -> f64 {
    let (s, _, v) = f.window(wb, tok, session, 600_000, 5).await;
    match s {
        StatusCode::ACCEPTED => v["progress"].as_f64().unwrap(),
        StatusCode::OK => 1.0,
        other => panic!("{other}: {v}"),
    }
}

#[tokio::test]
async fn building_progress_rises_monotonically_from_engine_stats_before_the_200() {
    let f = fixture_with(Builds::Port).await;
    f.engine.port_serves.store(true, Ordering::SeqCst);
    // The engine's fraction dips once (0.5 -> 0.3): the answer must not.
    *f.engine.progress_script.lock().unwrap() = vec![Some(0.25), Some(0.5), Some(0.3), Some(0.8)];
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.gate.close();

    let started = std::time::Instant::now();
    let mut seen = vec![progress_now(&f, wb, &f.owner_tok, &session).await];
    assert_eq!(seen[0], 0.0, "no stats read yet");
    while seen.last().copied().unwrap() < 0.8 && started.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        seen.push(progress_now(&f, wb, &f.owner_tok, &session).await);
    }
    assert!(
        seen.windows(2).all(|w| w[0] <= w[1]),
        "not monotonic: {seen:?}"
    );
    assert!(seen.contains(&0.5), "{seen:?}");
    assert!(!seen.contains(&0.3), "{seen:?}");
    assert_eq!(*seen.last().unwrap(), 0.8, "{seen:?}");

    // Stats are read for the build's own engine query, at most once a second.
    let elapsed = started.elapsed().as_secs() as usize;
    let calls = f.engine.progress_calls.load(Ordering::SeqCst);
    assert!(calls <= elapsed + 1, "{calls} stats calls in {elapsed}s");
    let owner_query = format!("q_port_{}", f.owner.simple());
    assert!(f
        .engine
        .progress_ids
        .lock()
        .unwrap()
        .iter()
        .all(|id| *id == owner_query));

    // Progress went up before the 200, and the build still finishes normally.
    f.engine.gate.release();
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 600_000, 5).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn many_waiters_share_one_stats_call_per_second() {
    let f = fixture_with(Builds::Port).await;
    f.engine.port_serves.store(true, Ordering::SeqCst);
    *f.engine.progress_script.lock().unwrap() = vec![Some(0.4)];
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.gate.close();
    let started = std::time::Instant::now();
    for _ in 0..30 {
        let _ = progress_now(&f, wb, &f.owner_tok, &session).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let elapsed = started.elapsed().as_secs() as usize;
    let calls = f.engine.progress_calls.load(Ordering::SeqCst);
    let builds = f.engine.builds_started.load(Ordering::SeqCst);
    assert_eq!(builds, 1, "one build, one poller");
    assert!(calls <= elapsed + 1, "{calls} stats calls in {elapsed}s");
    f.engine.gate.release();
}

#[tokio::test]
async fn an_engine_without_stats_keeps_progress_at_zero() {
    let f = fixture_with(Builds::Port).await;
    f.engine.port_serves.store(true, Ordering::SeqCst);
    // Empty script: `query_progress` answers None, as StarRocks does.
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.gate.close();
    for _ in 0..8 {
        assert_eq!(progress_now(&f, wb, &f.owner_tok, &session).await, 0.0);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(f.engine.progress_calls.load(Ordering::SeqCst) >= 1);
    f.engine.gate.release();
}

// ── per-viewer index ────────────────────────────────────────────────────────

#[tokio::test]
async fn another_viewer_cannot_reuse_an_index_or_cancel_its_build() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let owner_session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f
        .window_ready(wb, &f.owner_tok, &owner_session, 700_000, 2)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(f.engine.boundary_calls().len(), 1);

    // The viewer's jump builds their own index, run as the viewer.
    let viewer_session = f.open(wb, &f.viewer_tok).await;
    f.engine.gate.close();
    let (s, _, v) = f
        .window(wb, &f.viewer_tok, &viewer_session, 700_000, 2)
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let builds = f.engine.boundary_calls();
    assert_eq!(builds.len(), 2);
    assert_eq!(builds[0].0, f.owner);
    assert_eq!(builds[1].0, f.viewer);

    // The owner cancelling does not touch the viewer's build.
    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    f.engine.gate.release();
    let (s, v) = f
        .window_ready(wb, &f.viewer_tok, &viewer_session, 700_000, 2)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.engine.boundary_calls().len(),
        2,
        "viewer's build finished, not restarted"
    );
}

#[tokio::test]
async fn a_new_snapshot_builds_a_new_index() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let s42 = f.open(wb, &f.owner_tok).await;
    f.window_ready(wb, &f.owner_tok, &s42, 800_000, 1).await;
    *f.engine.snap.lock().unwrap() = 43;
    let s43 = f.open(wb, &f.owner_tok).await;
    f.window_ready(wb, &f.owner_tok, &s43, 800_000, 1).await;
    let builds = f.engine.boundary_calls();
    assert_eq!(builds.len(), 2);
    assert!(
        builds[1].1.contains("FOR VERSION AS OF 43"),
        "{}",
        builds[1].1
    );
    // The old session still reads its own pinned index.
    f.window_ready(wb, &f.owner_tok, &s42, 800_000, 1).await;
    assert_eq!(f.engine.boundary_calls().len(), 2);
}

// ── cancel ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn cancel_waits_out_queued_deletes_once_running_and_frees_the_slot() {
    let f = fixture_with(Builds::Engine).await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, _, v) = f.window(wb, &f.owner_tok, &session, 900_000, 5).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(f.engine.builds_started.load(Ordering::SeqCst), 1);

    // Another viewer's cancel reaches nothing.
    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.viewer_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(f.engine.deletes.lock().unwrap().is_empty());

    let (s, _, v) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    // QUEUED twice, then one DELETE while RUNNING; never a DELETE while QUEUED.
    assert_eq!(*f.engine.deletes.lock().unwrap(), vec![QueryState::Running]);
    assert!(f.engine.state_polls.load(Ordering::SeqCst) >= 3);

    // The slot is free: the next window starts a fresh build (another 202).
    *f.engine.is_cancelled.lock().unwrap() = false;
    let (s, _, v) = f.window(wb, &f.owner_tok, &session, 900_000, 5).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(f.engine.builds_started.load(Ordering::SeqCst), 2);

    // Nothing running for a tab is still 204; an unknown tab is 404.
    let wb2 = f.sorted_workbook().await;
    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb2}/tabs/t1/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb2}/tabs/zz/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cancel_without_engine_query_ids_stops_the_build() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let session = f.open(wb, &f.owner_tok).await;
    f.engine.gate.close();
    let (s, _, _) = f.window(wb, &f.owner_tok, &session, 900_000, 5).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    // A fresh build, not a cached failure.
    f.engine.gate.release();
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 900_000, 5).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(f.engine.boundary_calls().len(), 2);
}

#[tokio::test]
async fn a_stranger_cannot_cancel_or_window() {
    let f = fixture().await;
    let wb = f.sorted_workbook().await;
    let db = connect().await;
    let stranger = seed_user(&db).await;
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(1),
        chrono::Duration::minutes(5),
    );
    let tok = token_for(&sessions, stranger).await;
    let (s, _, _) = f
        .call("DELETE", &format!("/{wb}/tabs/t1/window-build"), &tok, None)
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    let (s, _, _) = f.window(wb, &tok, &None, 600_000, 5).await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    assert!(f.engine.boundary_calls().is_empty());
}

#[tokio::test]
async fn cancel_through_the_production_port_deletes_the_viewers_engine_query() {
    let f = fixture_with(Builds::Port).await;
    let wb = f.sorted_workbook().await;
    let owner_session = f.open(wb, &f.owner_tok).await;
    let (s, _, v) = f.window(wb, &f.owner_tok, &owner_session, 900_000, 5).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let owner_query = format!("q_port_{}", f.owner.simple());

    // The viewer has no build: their cancel reaches no engine query.
    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.viewer_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(f.engine.cancelled_ids.lock().unwrap().is_empty());

    let (s, _, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/tabs/t1/window-build"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    // QUEUED is waited out; one DELETE, once RUNNING, of the owner's own query id.
    assert_eq!(*f.engine.cancelled_ids.lock().unwrap(), vec![owner_query]);
    assert_eq!(*f.engine.deletes.lock().unwrap(), vec![QueryState::Running]);
    assert_eq!(
        f.engine.boundary_calls()[0].0,
        f.owner,
        "built as the viewer"
    );
}

// ── duplicate rows, non-orderable columns, cache scope ──────────────────────

fn set_data(f: &Fixture, rows: Vec<i64>, with_map: bool) {
    *f.engine.data.lock().unwrap() = Some(Data { rows, with_map });
}

fn vs(v: &Value) -> Vec<i64> {
    ids(v)
}

/// Every offset in `offsets` must return exactly `rows[offset..offset+limit]`.
async fn assert_exact(f: &Fixture, wb: Uuid, rows: &[i64], offsets: &[usize], limit: usize) {
    let session = f.open(wb, &f.owner_tok).await;
    for &offset in offsets {
        let (s, v) = f
            .window_ready(wb, &f.owner_tok, &session, offset as u64, limit as u32)
            .await;
        assert_eq!(s, StatusCode::OK, "offset {offset}: {v}");
        let want: Vec<i64> = rows.iter().copied().skip(offset).take(limit).collect();
        assert_eq!(vs(&v), want, "offset {offset}");
    }
}

#[tokio::test]
async fn every_row_equal_across_a_bucket_boundary_is_neither_skipped_nor_shifted() {
    let f = fixture().await;
    // Each value seven times: ordinals 10_000, 20_000 and 30_000 fall inside a run
    // of equal rows (10_000 % 7 = 4), the case QA saw as `3,3,3` vs `2,2,2`.
    let rows: Vec<i64> = (0..35_000).map(|i| i / 7).collect();
    set_data(&f, rows.clone(), false);
    let wb = f.workbook(json!([]), json!([])).await;
    let mut offsets: Vec<usize> = vec![600, 9_000];
    for b in [10_000usize, 20_000, 30_000] {
        offsets.extend(b - 9..=b + 9);
    }
    offsets.extend([34_990, 34_997, 34_999]);
    assert_exact(&f, wb, &rows, &offsets, 5).await;
}

#[tokio::test]
async fn one_value_spanning_several_buckets_is_exact_at_both_edges() {
    let f = fixture().await;
    // 9_000 unique, then 12_001 equal rows over the 10_000 and 20_000 boundaries.
    let mut rows: Vec<i64> = (0..9_000).collect();
    rows.extend(std::iter::repeat_n(100_000, 12_001));
    rows.extend((0..14_000).map(|i| 200_000 + i));
    set_data(&f, rows.clone(), false);
    let wb = f
        .workbook(json!([{ "column": "v", "dir": "asc" }]), json!([]))
        .await;
    assert_exact(
        &f,
        wb,
        &rows,
        &[
            8_998, 9_000, 10_000, 15_000, 20_998, 21_000, 21_001, 21_002, 30_000,
        ],
        4,
    )
    .await;
}

#[tokio::test]
async fn a_descending_sort_with_duplicates_is_exact_too() {
    let f = fixture().await;
    let asc: Vec<i64> = (0..35_000).map(|i| i / 7).collect();
    set_data(&f, asc.clone(), false);
    let wb = f
        .workbook(json!([{ "column": "v", "dir": "desc" }]), json!([]))
        .await;
    // The fake evaluates ascending comparisons only; a desc seek is its mirror,
    // so assert the SQL shape instead: the inclusive bound, never an exclusive one.
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 10_003, 3).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let seek = f.engine.window_calls().last().unwrap().1.clone();
    assert!(seek.contains("\"v\" <= "), "{seek}");
    assert!(!seek.contains("\"v\" < "), "{seek}");
}

#[tokio::test]
async fn a_map_column_is_never_a_tie_breaker_and_deep_windows_stay_exact() {
    let f = fixture().await;
    let rows: Vec<i64> = (0..35_000).map(|i| i / 7).collect();
    set_data(&f, rows.clone(), true);
    let wb = f.workbook(json!([]), json!([])).await;
    assert_exact(&f, wb, &rows, &[10_000, 10_003, 20_001], 5).await;
    let build = &f.engine.boundary_calls()[0].1;
    assert!(!build.contains("\"m\""), "{build}");
    // A sort on the sorted column still works with the map beside it.
    let wb = f
        .workbook(json!([{ "column": "v", "dir": "asc" }]), json!([]))
        .await;
    assert_exact(&f, wb, &rows, &[10_000, 10_004], 5).await;
}

#[tokio::test]
async fn sorting_by_a_map_column_is_a_clear_400_not_an_engine_error() {
    let f = fixture().await;
    set_data(&f, (0..300).collect(), true);
    let wb = f
        .workbook(json!([{ "column": "m", "dir": "asc" }]), json!([]))
        .await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 200, 3).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "invalid_input", "{v}");
    assert_eq!(v["details"]["field"], "sort[0].column", "{v}");
    assert!(!v.to_string().contains("not orderable"), "{v}");
}

#[tokio::test]
async fn a_source_with_no_orderable_column_answers_a_clear_400() {
    let f = fixture().await;
    f.engine.only_map.store(true, Ordering::SeqCst);
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, v) = f.window_ready(wb, &f.owner_tok, &session, 600, 3).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "invalid_input", "{v}");
    assert!(!v.to_string().contains("not orderable"), "{v}");
}

#[tokio::test]
async fn a_tab_on_another_database_does_not_reuse_the_index() {
    let f = fixture().await;
    let rows: Vec<i64> = (0..35_000).map(|i| i / 7).collect();
    set_data(&f, rows, false);
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, _) = f.window_ready(wb, &f.owner_tok, &session, 10_000, 3).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(f.engine.boundary_calls().len(), 1);

    // Same workbook and tab id, the source moved to another database.
    let db = connect().await;
    let ws: Uuid = sqlx::query_scalar("SELECT workspace_id FROM query.databases WHERE id = $1")
        .bind(f.database)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let other = insert_database(&db, ws, "trino").await;
    let mut tab = f.tab(json!([]), json!([]));
    tab["source"]["database_id"] = json!(other);
    let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [tab] });
    let req = Request::builder()
        .method("PUT")
        .uri(format!("/v1/ws/{}/sheets/{wb}", f.slug))
        .header("Cookie", format!("egret_session={}", f.owner_tok))
        .header("content-type", "application/json")
        .header("if-match", "\"1\"")
        .body(Body::from(json!({ "doc": doc }).to_string()))
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    let s = resp.status();
    let v = String::from_utf8_lossy(
        &axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap(),
    )
    .to_string();
    assert!(s.is_success(), "{s} {v}");
    let session = f.open(wb, &f.owner_tok).await;
    let (s, _) = f.window_ready(wb, &f.owner_tok, &session, 10_000, 3).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        f.engine.boundary_calls().len(),
        2,
        "a new database, a new index"
    );
}

#[tokio::test]
async fn out_of_range_limit_or_offset_is_a_400_naming_the_field() {
    let f = fixture().await;
    let wb = f.workbook(json!([]), json!([])).await;
    // Default workspace `window_max_rows` is 500.
    let cases = [
        (json!({ "offset": 0, "limit": -1 }), "limit"),
        (json!({ "offset": -1, "limit": 10 }), "offset"),
        (json!({ "offset": 0, "limit": 0 }), "limit"),
        (json!({ "offset": 0, "limit": 4_294_967_296_u64 }), "limit"),
        (json!({ "offset": 0, "limit": 501 }), "limit"),
    ];
    for (body, field) in cases {
        let (s, _, v) = f
            .call(
                "POST",
                &format!("/{wb}/tabs/t1/window"),
                &f.owner_tok,
                Some(body.clone()),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert_eq!(v["code"], json!("invalid_input"), "{body}: {v}");
        assert_eq!(v["details"]["field"], json!(field), "{body}: {v}");
    }
    assert!(f.engine.window_calls().is_empty());
    assert!(f.engine.boundary_calls().is_empty());
}

/// Every row of the tab as a full scroll shows it, in windows of 500.
async fn scroll(f: &Fixture, wb: Uuid, session: &Option<String>, rows: usize) -> Vec<i64> {
    let mut shown = Vec::new();
    for offset in (0..rows).step_by(500) {
        let (s, v) = f
            .window_ready(wb, &f.owner_tok, session, offset as u64, 500)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        shown.extend(vs(&v));
    }
    shown
}

#[tokio::test]
async fn a_full_scroll_of_an_unsorted_tab_shows_every_row_once() {
    let f = fixture().await;
    let rows: Vec<i64> = (0..1_700).collect();
    set_data(&f, rows.clone(), false);
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let mut shown = scroll(&f, wb, &session, rows.len()).await;
    let count = shown.len();
    shown.sort_unstable();
    shown.dedup();
    assert_eq!(count - shown.len(), 0, "rows shown twice");
    assert_eq!(shown, rows, "rows never shown");
}

#[tokio::test]
async fn small_first_windows_of_an_unsorted_tab_agree_with_each_other_and_without_a_session() {
    let f = fixture().await;
    let rows: Vec<i64> = (0..600).collect();
    set_data(&f, rows, false);
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    for session in [session, None] {
        let (_, _, a) = f.window(wb, &f.owner_tok, &session, 0, 100).await;
        let (_, _, b) = f.window(wb, &f.owner_tok, &session, 100, 100).await;
        assert_eq!(vs(&a), (0..100).collect::<Vec<_>>());
        assert_eq!(vs(&b), (100..200).collect::<Vec<_>>());
    }
}

#[tokio::test]
async fn the_first_screen_does_not_wait_for_the_key_probe() {
    let f = fixture().await;
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let before = f.engine.log.lock().unwrap().len();
    let (s, _, v) = f.window(wb, &f.owner_tok, &session, 0, 500).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sqls: Vec<String> = f.engine.log.lock().unwrap()[before..]
        .iter()
        .map(|q| q.1.clone())
        .collect();
    assert!(!sqls.is_empty());
    for sql in &sqls {
        assert!(sql.contains("ORDER BY \"id\" ASC"), "{sql}");
    }
    assert_eq!(f.engine.probes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_source_with_no_orderable_column_still_shows_its_first_screen() {
    let f = fixture().await;
    f.engine.only_map.store(true, Ordering::SeqCst);
    let wb = f.workbook(json!([]), json!([])).await;
    let session = f.open(wb, &f.owner_tok).await;
    let (s, _, v) = f.window(wb, &f.owner_tok, &session, 0, 500).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}
