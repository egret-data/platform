//! Shared fixture of the S4 export tests (B9): a real `CedarPdp` over a private test database,
//! an in-memory object store, a fake clock, and a fake engine that streams each viewer their own
//! rows, records the identity and the statement of every read, and can stall a stream or record
//! that it was dropped.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::port::{RowStream, StreamStart, Truncation};
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::export::job::ExportService;
use egret_sheets::{settings, sheets_app, SheetsApiState};
use egret_storage::MemStore;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

pub fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

/// One streamed read: who ran it, the statement, its parameters and the row limit asked for.
#[derive(Debug, Clone)]
pub struct StreamCall {
    pub viewer: Uuid,
    pub sql: String,
    pub params: Vec<Param>,
    pub max_rows: usize,
}

type Rows = Vec<Vec<Value>>;

pub struct ExportEngine {
    pub calls: Mutex<Vec<StreamCall>>,
    pub executes: Mutex<Vec<(Uuid, String)>>,
    pub columns: Mutex<Vec<ColumnMeta>>,
    /// Each viewer's rows; `default_rows` for anyone else.
    pub rows_for: Mutex<HashMap<Uuid, Vec<Vec<Value>>>>,
    pub default_rows: Mutex<Vec<Vec<Value>>>,
    /// The answer of a viz (pivot/chart) statement.
    pub viz: Mutex<Option<TabularResult>>,
    pub batch: AtomicUsize,
    /// After the first batch the stream never yields again (until dropped).
    pub stall: AtomicBool,
    /// A viz (pivot/chart) statement never answers (until its future is dropped).
    pub block_viz: AtomicBool,
    /// Streams started / streams dropped before their end.
    pub started: AtomicUsize,
    pub dropped_early: Arc<AtomicUsize>,
    /// The stream fails with this engine error after its first batch.
    pub fail_with: Mutex<Option<String>>,
    pub snap: AtomicI64,
    /// Rows of the tables whose statement contains the text, before `rows_for`: for one person,
    /// or with `None` for everyone else.
    pub rows_of: Mutex<Vec<(String, Option<Uuid>, Rows)>>,
    /// Statements with one of these texts are refused to the person when they are read (the
    /// describe works), or with `true` already when they are described.
    pub refused: Mutex<Vec<(String, Uuid, bool)>>,
    /// `stall` and `fail_with` only for statements with this text.
    pub only: Mutex<Option<String>>,
}

impl ExportEngine {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            executes: Mutex::new(Vec::new()),
            columns: Mutex::new(vec![
                col("id", "bigint"),
                col("region", "varchar"),
                col("secret", "varchar"),
            ]),
            rows_for: Mutex::new(HashMap::new()),
            default_rows: Mutex::new(Vec::new()),
            viz: Mutex::new(None),
            batch: AtomicUsize::new(500),
            stall: AtomicBool::new(false),
            block_viz: AtomicBool::new(false),
            started: AtomicUsize::new(0),
            dropped_early: Arc::new(AtomicUsize::new(0)),
            fail_with: Mutex::new(None),
            snap: AtomicI64::new(7),
            rows_of: Mutex::new(Vec::new()),
            refused: Mutex::new(Vec::new()),
            only: Mutex::new(None),
        }
    }

    pub fn set_rows_of(&self, table: &str, who: Option<Uuid>, rows: Vec<Vec<Value>>) {
        let mut all = self.rows_of.lock().unwrap();
        all.retain(|(t, w, _)| (t.as_str(), *w) != (table, who));
        all.push((table.into(), who, rows));
    }

    fn rows_in(&self, who: Uuid, sql: &str) -> Vec<Vec<Value>> {
        let all = self.rows_of.lock().unwrap();
        let of = |w: Option<Uuid>| {
            all.iter()
                .find(|(t, x, _)| *x == w && sql.contains(t.as_str()))
        };
        match of(Some(who)).or_else(|| of(None)) {
            Some((_, _, rows)) => rows.clone(),
            None => {
                drop(all);
                self.rows(who)
            }
        }
    }

    fn is_refused(&self, who: Uuid, sql: &str, describe: bool) -> bool {
        let all = self.refused.lock().unwrap();
        all.iter()
            .any(|(t, w, early)| *w == who && sql.contains(t.as_str()) && (*early || !describe))
    }

    pub fn set_rows(&self, who: Uuid, rows: Vec<Vec<Value>>) {
        self.rows_for.lock().unwrap().insert(who, rows);
    }

    pub fn calls(&self) -> Vec<StreamCall> {
        self.calls.lock().unwrap().clone()
    }

    fn rows(&self, who: Uuid) -> Vec<Vec<Value>> {
        self.rows_for
            .lock()
            .unwrap()
            .get(&who)
            .cloned()
            .unwrap_or_else(|| self.default_rows.lock().unwrap().clone())
    }

    fn table(&self, who: Uuid, sql: &str, limits: &Limits) -> TabularResult {
        if sql.contains("$history") {
            return TabularResult {
                columns: vec![col("snapshot_id", "bigint")],
                rows: vec![vec![json!(self.snap.load(Ordering::SeqCst))]],
                row_count: 1,
                ..Default::default()
            };
        }
        if sql.contains("count(") {
            let n = self.rows(who).len();
            return TabularResult {
                columns: vec![col("_col0", "bigint")],
                rows: vec![vec![json!(n)]],
                row_count: 1,
                ..Default::default()
            };
        }
        let all = apply_offset_limit(sql, self.rows(who));
        let truncated = all.len() > limits.max_rows;
        let rows: Vec<Vec<Value>> = all.into_iter().take(limits.max_rows).collect();
        TabularResult {
            columns: self.columns.lock().unwrap().clone(),
            row_count: rows.len() as u64,
            rows,
            truncated,
            ..Default::default()
        }
    }
}

/// The selection window of a statement (`OFFSET n` / `LIMIT m`), as the engine would apply it.
fn apply_offset_limit(sql: &str, rows: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    let num_after = |kw: &str| -> Option<usize> {
        let at = sql.rfind(kw)? + kw.len();
        sql[at..]
            .trim_start()
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    };
    let off = num_after("\nOFFSET ").unwrap_or(0);
    let lim = num_after("\nLIMIT ").unwrap_or(usize::MAX);
    rows.into_iter().skip(off).take(lim).collect()
}

/// Counts the stream as dropped early unless it reached its end.
struct DropProbe {
    done: bool,
    counter: Arc<AtomicUsize>,
}

impl DropProbe {
    /// The stream reached its end (or its error): dropping it now is not an early drop.
    fn finish(&mut self) {
        self.done = true;
    }
}

impl Drop for DropProbe {
    fn drop(&mut self) {
        if !self.done {
            self.counter.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[async_trait::async_trait]
impl QueryExecPort for ExportEngine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        if self.is_refused(principal.0, sql, true) {
            return Err(Error::Forbidden);
        }
        Ok(self.columns.lock().unwrap().clone())
    }

    async fn current_snapshot_as_service(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _catalog: &str,
        _schema: &str,
        _table: &str,
        _timeout: Duration,
    ) -> Result<Option<i64>, Error> {
        Ok(Some(self.snap.load(Ordering::SeqCst)))
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.executes
            .lock()
            .unwrap()
            .push((principal.0, sql.to_string()));
        Ok(self.table(principal.0, sql, &limits))
    }

    async fn execute_as_with_params(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        _params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.execute_as(ws, database_id, principal, sql, limits)
            .await
    }

    async fn execute_viz_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
        _params: &[Param],
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.executes
            .lock()
            .unwrap()
            .push((principal.0, sql.to_string()));
        if self.block_viz.load(Ordering::SeqCst) {
            futures_util::future::pending::<()>().await;
        }
        Ok(self.viz.lock().unwrap().clone().unwrap_or_default())
    }

    async fn execute_stream_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
    ) -> Result<StreamStart, Error> {
        self.calls.lock().unwrap().push(StreamCall {
            viewer: principal.0,
            sql: sql.to_string(),
            params: params.to_vec(),
            max_rows: limits.max_rows,
        });
        if self.is_refused(principal.0, sql, false) {
            return Err(Error::Forbidden);
        }
        self.started.fetch_add(1, Ordering::SeqCst);
        let all = apply_offset_limit(sql, self.rows_in(principal.0, sql));
        let truncated = Truncation::new();
        if all.len() > limits.max_rows {
            truncated.mark();
        }
        let rows: Vec<Vec<Value>> = all.into_iter().take(limits.max_rows).collect();
        let batch = self.batch.load(Ordering::SeqCst).max(1);
        let batches: Vec<Vec<Vec<Value>>> = rows.chunks(batch).map(|c| c.to_vec()).collect();
        let hit = |t: &String| sql.contains(t.as_str());
        let mine = self.only.lock().unwrap().as_ref().is_none_or(hit);
        let stall = self.stall.load(Ordering::SeqCst) && mine;
        let fail = self.fail_with.lock().unwrap().clone().filter(|_| mine);
        let probe = DropProbe {
            done: false,
            counter: self.dropped_early.clone(),
        };
        let state = (batches.into_iter(), probe, 0usize);
        let stream = futures_util::stream::unfold(state, move |(mut it, mut probe, n)| {
            let fail = fail.clone();
            async move {
                if n >= 1 && stall {
                    futures_util::future::pending::<()>().await;
                }
                if n >= 1 {
                    if let Some(m) = fail {
                        probe.finish();
                        return Some((
                            Err(Error::Internal(anyhow::anyhow!(m))),
                            (it, probe, n + 1),
                        ));
                    }
                }
                match it.next() {
                    Some(b) => Some((Ok(b), (it, probe, n + 1))),
                    None => {
                        probe.finish();
                        None
                    }
                }
            }
        });
        let rows: RowStream = Box::pin(stream);
        Ok(StreamStart {
            columns: self.columns.lock().unwrap().clone(),
            rows,
            query_id: Some("q1".into()),
            truncated,
        })
    }

    /// The columns never change here. Only snapshots below 1,000 are known.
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

/// The same engine without a streaming override: exports take the port's default path.
pub struct PlainEngine(pub Arc<ExportEngine>);

#[async_trait::async_trait]
impl QueryExecPort for PlainEngine {
    async fn describe_as(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.0.describe_as(ws, database_id, principal, sql).await
    }

    async fn current_snapshot_as_service(
        &self,
        ws: Uuid,
        database_id: Uuid,
        catalog: &str,
        schema: &str,
        table: &str,
        timeout: Duration,
    ) -> Result<Option<i64>, Error> {
        self.0
            .current_snapshot_as_service(ws, database_id, catalog, schema, table, timeout)
            .await
    }

    async fn execute_as(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.0
            .execute_as(ws, database_id, principal, sql, limits)
            .await
    }

    async fn execute_as_with_params(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: UserId,
        sql: &str,
        _params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.0
            .execute_as(ws, database_id, principal, sql, limits)
            .await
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

/// [`MemStore`] whose `put_stream` never returns, and says it was entered.
pub struct StallingStore(pub Arc<MemStore>);

#[async_trait::async_trait]
impl egret_storage::ObjectStore for StallingStore {
    async fn put(&self, uri: &str, bytes: Vec<u8>) -> Result<(), egret_storage::StorageError> {
        self.0.put(uri, bytes).await
    }
    async fn get(&self, uri: &str) -> Result<Vec<u8>, egret_storage::StorageError> {
        self.0.get(uri).await
    }
    async fn delete(&self, uri: &str) -> Result<(), egret_storage::StorageError> {
        self.0.delete(uri).await
    }
    async fn copy(&self, src: &str, dst: &str) -> Result<(), egret_storage::StorageError> {
        self.0.copy(src, dst).await
    }
    async fn list(
        &self,
        prefix: &str,
        delimiter: Option<&str>,
    ) -> Result<egret_storage::Listing, egret_storage::StorageError> {
        self.0.list(prefix, delimiter).await
    }
    async fn put_stream(
        &self,
        _uri: &str,
        _body: &mut (dyn tokio::io::AsyncRead + Send + Unpin),
        _size_hint: Option<u64>,
    ) -> Result<u64, egret_storage::StorageError> {
        std::future::pending().await
    }
}

pub struct Opts {
    /// The port's default `execute_stream_as` instead of the fake's stream.
    pub plain: bool,
    pub timeout: Duration,
    /// No object store: exports answer 503.
    pub no_store: bool,
    /// The store's `put_stream` never returns (a stuck upload).
    pub stall_upload: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            plain: false,
            timeout: Duration::from_secs(30),
            no_store: false,
            stall_upload: false,
        }
    }
}

pub struct Fixture {
    pub db: Db,
    pub app: Router,
    pub ws: Uuid,
    pub slug: String,
    pub other_slug: String,
    pub database: Uuid,
    pub owner: Uuid,
    pub a: Uuid,
    pub b: Uuid,
    pub owner_tok: String,
    pub a_tok: String,
    pub b_tok: String,
    /// `ws_viewer`: reads workbooks, holds no `sheet:export`.
    pub viewer_tok: String,
    /// A custom role holding only `sheet:read`.
    pub limited_tok: String,
    pub admin_tok: String,
    /// An editor of another workspace.
    pub other_tok: String,
    pub engine: Arc<ExportEngine>,
    pub store: Arc<MemStore>,
    /// Seconds added to the export service's clock.
    pub clock: Arc<AtomicI64>,
    pub st: SheetsApiState,
    audit_rx: Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
    /// This fixture's private database, when the test asked for one of its own.
    _test_db: Option<egret_test_db::TestDatabase>,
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
         VALUES ($1, 'Export Test', $2, 'active') RETURNING id",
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

/// A workspace role holding only `sheet:read`: opens workbooks, cannot export them.
async fn sheet_read_only_role(db: &Db) -> String {
    let name = format!("sheet_read_{}", Uuid::new_v4().simple());
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, 'sheet:read')")
        .bind(role)
        .execute(&db.pool)
        .await
        .expect("grant sheet:read");
    name
}

async fn token_for(sessions: &SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

pub async fn fixture() -> Fixture {
    fixture_with(Opts::default()).await
}

/// A fixture on a database cloned for this test alone, for the export sweeps that reach every
/// job in the database.
pub async fn fixture_fresh() -> Fixture {
    fixture_fresh_with(Opts::default()).await
}

pub async fn fixture_fresh_with(opts: Opts) -> Fixture {
    let test_db = egret_test_db::fresh().await.expect("DATABASE_URL");
    let url = test_db.url().to_string();
    fixture_on(url, Some(test_db), opts).await
}

pub async fn fixture_with(opts: Opts) -> Fixture {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    fixture_on(url, None, opts).await
}

async fn fixture_on(
    url: String,
    test_db: Option<egret_test_db::TestDatabase>,
    opts: Opts,
) -> Fixture {
    let db = Db::connect(&url, 8).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner = seed_user(&db).await;
    let a = seed_user(&db).await;
    let b = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let limited = seed_user(&db).await;
    let admin = seed_user(&db).await;
    let stranger = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    let (ws2, other_slug) = seed_workspace(&db, stranger).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, a, "ws_editor").await;
    add_member(&db, ws, b, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    add_member(&db, ws, admin, "ws_admin").await;
    let role = sheet_read_only_role(&db).await;
    add_member(&db, ws, limited, &role).await;
    add_member(&db, ws2, stranger, "ws_editor").await;
    let database: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         VALUES ($1, $2, 'trino', 'localhost', 8080) RETURNING id",
    )
    .bind(ws)
    .bind(format!("db_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("insert database");
    // The PDP compiles roles at build: every custom role exists by now.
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
    let engine = Arc::new(ExportEngine::new());
    let exec: Arc<dyn QueryExecPort> = if opts.plain {
        Arc::new(PlainEngine(engine.clone()))
    } else {
        engine.clone()
    };
    let store = Arc::new(MemStore::default());
    let clock = Arc::new(AtomicI64::new(0));
    let mut exports = if opts.no_store {
        ExportService::default()
    } else if opts.stall_upload {
        ExportService::new(Arc::new(StallingStore(store.clone())), "test-bucket")
    } else {
        ExportService::new(store.clone(), "test-bucket")
    };
    exports.timeout = opts.timeout;
    let temp = std::env::temp_dir().join(format!("egret-b9-test-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&temp).expect("temp dir");
    exports.temp_dir = temp;
    let offset = clock.clone();
    exports.clock = Some(Arc::new(move || {
        chrono::Utc::now() + chrono::Duration::seconds(offset.load(Ordering::SeqCst))
    }));
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec,
        signer: egret_sheets::session::SessionSigner::new(b"s4-export-test-secret"),
        windows: Default::default(),
        sheets: egret_sheets::sheet::SheetService {
            exports,
            ..Default::default()
        },
        hub: Default::default(),
    };
    Fixture {
        owner_tok: token_for(&sessions, owner).await,
        a_tok: token_for(&sessions, a).await,
        b_tok: token_for(&sessions, b).await,
        viewer_tok: token_for(&sessions, viewer).await,
        limited_tok: token_for(&sessions, limited).await,
        admin_tok: token_for(&sessions, admin).await,
        other_tok: token_for(&sessions, stranger).await,
        app: sheets_app(st.clone()),
        st,
        db,
        ws,
        slug,
        other_slug,
        database,
        owner,
        a,
        b,
        engine,
        store,
        clock,
        audit_rx: Arc::new(tokio::sync::Mutex::new(rx)),
        _test_db: test_db,
    }
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub bytes: Vec<u8>,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
    pub fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or_default().to_string()
    }
}

impl Fixture {
    pub async fn raw(
        &self,
        method: &str,
        slug: &str,
        path: &str,
        tok: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Resp {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{slug}/sheets{path}"))
            .header("Cookie", format!("egret_session={tok}"));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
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
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 28)
            .await
            .unwrap()
            .to_vec();
        Resp {
            status,
            headers,
            bytes,
        }
    }

    pub async fn call(&self, method: &str, path: &str, tok: &str, body: Option<Value>) -> Resp {
        self.raw(method, &self.slug, path, tok, &[], body).await
    }

    pub fn source(&self) -> Value {
        json!({ "type": "table", "database_id": self.database, "catalog": "iceberg",
                "schema": "sales", "table": "orders" })
    }

    /// Data tab `key` over the orders table: `secret` is labelled, `region` hidden when asked.
    pub fn data_tab(&self, key: &str, name: &str) -> Value {
        json!({ "key": key, "name": name, "kind": "data", "source": self.source(),
                "calculated": [],
                "columns": [{ "id": "secret", "label": "Secret", "hidden": false, "width": 120,
                              "format": { "kind": "general" } }],
                "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] })
    }

    pub fn sheet_tab(key: &str, name: &str) -> Value {
        json!({ "key": key, "name": name, "kind": "sheet", "columns": [], "order": [],
                "frozen": { "columns": 0 }, "sort": [], "filters": [] })
    }

    pub fn pivot_tab(key: &str, source_tab: &str) -> Value {
        json!({ "key": key, "name": "By region", "kind": "pivot", "calculated": [],
                "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [],
                "filters": [],
                "viz": { "source": { "tab": source_tab }, "viz_type": "pivot_table",
                         "params": { "version": 2, "spec": {
                             "metrics": ["sum:id"], "dimensions": ["region"], "columns": [],
                             "filters": [], "orderby": [], "row_limit": 10000,
                             "rollup_groups": [["region"]], "temporal_units": {} }, "settings": {} },
                         "filters": [] } })
    }

    /// A workbook the owner creates from `tabs`; pivot/chart tabs are written straight into the
    /// stored version, as the S3 tests do.
    pub async fn workbook(&self, name: &str, tabs: Vec<Value>) -> Uuid {
        let (plain, viz): (Vec<Value>, Vec<Value>) = tabs
            .into_iter()
            .partition(|t| t["kind"] == "data" || t["kind"] == "sheet");
        let doc = json!({ "schema": 1, "active_tab": plain[0]["key"], "tabs": plain });
        let r = self
            .call(
                "POST",
                "",
                &self.owner_tok,
                Some(json!({ "name": name, "doc": doc })),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
        let id = Uuid::parse_str(r.json()["id"].as_str().unwrap()).unwrap();
        if !viz.is_empty() {
            let mut full = doc.clone();
            full["tabs"].as_array_mut().unwrap().extend(viz);
            sqlx::query(
                "UPDATE sheets.workbook_versions SET doc = $2 \
                 WHERE workbook_id = $1 AND version = (SELECT version FROM sheets.workbooks WHERE id = $1)",
            )
            .bind(id)
            .bind(&full)
            .execute(&self.db.pool)
            .await
            .expect("write viz tabs");
        }
        id
    }

    /// A connected table object over `sales.<table>` of `size` (rows, columns) at `at`.
    pub fn table_object(
        &self,
        id: &str,
        name: &str,
        table: &str,
        at: (u32, u32),
        size: (u32, u32),
    ) -> Value {
        let mut source = self.source();
        source["table"] = json!(table);
        json!({ "type": "table", "id": id, "name": name, "anchor": { "r": at.0, "c": at.1 },
                "size": { "rows": size.0, "cols": size.1 }, "source": source })
    }

    /// Workbook "Sales" with one sheet `s1` named "Report": the typed `cells`, then `objects`.
    pub async fn sheet_with(&self, cells: &[(u32, u32, &str)], objects: Vec<Value>) -> Uuid {
        let wb = self
            .workbook("Sales", vec![Self::sheet_tab("s1", "Report")])
            .await;
        if !cells.is_empty() {
            let set =
                |(r, c, v): &(u32, u32, &str)| json!({ "op": "set", "r": r, "c": c, "input": v });
            self.ops(wb, "s1", cells.iter().map(set).collect()).await;
        }
        self.store_objects(wb, objects).await;
        wb
    }

    /// Put `objects` on the first sheet of the stored document, at schema 2.
    pub async fn store_objects(&self, wb: Uuid, objects: Vec<Value>) {
        sqlx::query(
            "UPDATE sheets.workbook_versions \
             SET doc = jsonb_set(jsonb_set(doc, '{schema}', '2'), '{tabs,0,objects}', $2) \
             WHERE workbook_id = $1 AND version = (SELECT version FROM sheets.workbooks WHERE id = $1)",
        )
        .bind(wb)
        .bind(json!(objects))
        .execute(&self.db.pool)
        .await
        .expect("store objects");
    }

    /// The finished export of sheet `s1` (`body` as the route takes it), and its file.
    pub async fn exported(&self, wb: Uuid, tok: &str, body: Value) -> (Value, Vec<u8>) {
        let id = self.start_ok(wb, "s1", tok, body).await;
        let done = self.wait(wb, id, tok).await;
        assert_eq!(done["state"], "done", "{done}");
        (done, self.file(wb, id, tok).await.bytes)
    }

    pub async fn etag(&self, wb: Uuid) -> String {
        let r = self
            .call("GET", &format!("/{wb}"), &self.owner_tok, None)
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json());
        r.headers["etag"].to_str().unwrap().to_string()
    }

    /// Apply cell ops to sheet tab `tab` as the owner.
    pub async fn ops(&self, wb: Uuid, tab: &str, ops: Value) {
        let etag = self.etag(wb).await;
        let r = self
            .raw(
                "POST",
                &self.slug,
                &format!("/{wb}/tabs/{tab}/cells"),
                &self.owner_tok,
                &[("If-Match", etag.as_str())],
                Some(json!({ "ops": ops })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    }

    pub async fn open(&self, wb: Uuid, tab: &str, tok: &str) -> String {
        let r = self
            .call("POST", &format!("/{wb}/tabs/{tab}/open"), tok, None)
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json());
        r.json()["session"].as_str().expect("session").to_string()
    }

    pub async fn start(&self, wb: Uuid, tab: &str, tok: &str, body: Value) -> Resp {
        self.call("POST", &format!("/{wb}/tabs/{tab}/export"), tok, Some(body))
            .await
    }

    /// Start an export and return its job id (asserting 202).
    pub async fn start_ok(&self, wb: Uuid, tab: &str, tok: &str, body: Value) -> Uuid {
        let r = self.start(wb, tab, tok, body).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json());
        Uuid::parse_str(r.json()["id"].as_str().unwrap()).unwrap()
    }

    pub async fn job(&self, wb: Uuid, job: Uuid, tok: &str) -> Resp {
        self.call("GET", &format!("/{wb}/exports/{job}"), tok, None)
            .await
    }

    pub async fn file(&self, wb: Uuid, job: Uuid, tok: &str) -> Resp {
        self.call("GET", &format!("/{wb}/exports/{job}/file"), tok, None)
            .await
    }

    pub async fn cancel(&self, wb: Uuid, job: Uuid, tok: &str) -> Resp {
        self.call("DELETE", &format!("/{wb}/exports/{job}"), tok, None)
            .await
    }

    /// Poll the job until it leaves `queued`/`running` (5 s at most).
    pub async fn wait(&self, wb: Uuid, job: Uuid, tok: &str) -> Value {
        for _ in 0..500 {
            let v = self.job(wb, job, tok).await.json();
            match v["state"].as_str() {
                Some("queued") | Some("running") => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                _ => return v,
            }
        }
        panic!("export {job} did not finish");
    }

    /// Wait until `cond` holds on the job row (5 s at most).
    pub async fn wait_for(&self, job: Uuid, cond: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let row = egret_sheets::export::job::get(&self.db, job)
                .await
                .unwrap()
                .expect("job row");
            let v = serde_json::to_value(row.to_dto()).unwrap();
            if cond(&v) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job {job} never reached the state");
    }

    pub async fn set_export_max_rows(&self, n: i64) {
        settings::set(
            &self.db,
            egret_core::ids::WorkspaceId(self.ws),
            &[("export_max_rows".to_string(), json!(n))],
        )
        .await
        .expect("set export_max_rows");
    }

    pub async fn job_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM sheets.export_jobs WHERE workspace_id = $1")
            .bind(self.ws)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    pub async fn drain_audit(&self) -> Vec<AuditEvent> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            out.push(e);
        }
        out
    }

    /// The `detail` of every `sheet.export` audit row.
    pub async fn exports_audited(&self) -> Vec<Value> {
        self.drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                AuditEvent::Mutation { action, detail, .. } if action == "sheet.export" => {
                    Some(detail)
                }
                _ => None,
            })
            .collect()
    }
}

/// `rows` as CSV text lines (BOM dropped).
pub fn csv_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8(bytes.to_vec()).expect("utf-8 csv");
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
    text.lines().map(str::to_string).collect()
}

/// Every cell of the first sheet of an XLSX file, row by row, as text.
pub fn xlsx_rows(bytes: &[u8]) -> Vec<Vec<String>> {
    use calamine::{Reader, Xlsx};
    let mut book: Xlsx<_> = Xlsx::new(std::io::Cursor::new(bytes.to_vec())).expect("xlsx");
    let name = book.sheet_names()[0].clone();
    let range = book.worksheet_range(&name).expect("sheet");
    range
        .rows()
        .map(|r| r.iter().map(|c| c.to_string()).collect())
        .collect()
}

/// The worksheets of an XLSX file in order, each with its cells from A1 on, as text.
pub fn xlsx_sheets(bytes: &[u8]) -> Vec<(String, Vec<Vec<String>>)> {
    use calamine::{Reader, Xlsx};
    let mut book: Xlsx<_> = Xlsx::new(std::io::Cursor::new(bytes.to_vec())).expect("xlsx");
    let names = book.sheet_names().to_vec();
    let mut out = Vec::new();
    for name in names {
        let range = book.worksheet_range(&name).expect("sheet");
        let Some((rows, cols)) = range.end() else {
            out.push((name, Vec::new()));
            continue;
        };
        let text = |r, c| {
            range
                .get_value((r, c))
                .map_or(String::new(), |v| v.to_string())
        };
        let row = |r| (0..=cols).map(|c| text(r, c)).collect();
        out.push((name, (0..=rows).map(row).collect()));
    }
    out
}

/// Every part of an XLSX file as text, for what must be nowhere in it.
pub fn xlsx_text(bytes: &[u8]) -> String {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
    let mut out = String::new();
    for i in 0..zip.len() {
        let mut part = String::new();
        zip.by_index(i).unwrap().read_to_string(&mut part).unwrap();
        out.push_str(&part);
    }
    out
}

/// `code: message` of every notice of a job.
pub fn notices(job: &Value) -> Vec<String> {
    let list = job["warnings"].as_array().cloned().unwrap_or_default();
    let text = |w: &Value| {
        format!(
            "{}: {}",
            w["code"].as_str().unwrap(),
            w["message"].as_str().unwrap()
        )
    };
    list.iter().map(text).collect()
}
