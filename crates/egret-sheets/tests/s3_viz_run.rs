//! S3 B3 — `POST …/tabs/{tab}/viz/run`: sessions, rights, cache, limits (spec §6.2, §6.3, §6.5).
//! DB-gated on `egret_test`; a real `CedarPdp` and a fake `QueryExecPort` that records every
//! statement with the viewer it ran as and answers each viewer with its own rows.
//!
//! B4 (doc rules for pivot/chart tabs) is not merged yet, so the pivot and chart tabs are written
//! straight into the stored version: the wire shape is B1's.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::AuditSink;
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::viz::run::VizService;
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct Call {
    sql: String,
    params: Vec<Param>,
    describe: bool,
    viewer: Uuid,
}

#[derive(Clone)]
enum Answer {
    Rows(TabularResult),
    Fail(String),
    /// The engine ran out of a resource (Trino `EXCEEDED_LOCAL_MEMORY_LIMIT`), as the port
    /// reports it: a typed failure whose detail is the engine's own words.
    TooHeavy(String),
}

struct FakeEngine {
    log: Mutex<Vec<Call>>,
    /// What a viz statement answers, per viewer; `default` otherwise.
    answers: Mutex<HashMap<Uuid, Answer>>,
    default: Mutex<Answer>,
    describe_cols: Mutex<Vec<ColumnMeta>>,
    /// Viewers whose describe is refused (`Error::Forbidden`).
    forbid_describe: Mutex<Vec<Uuid>>,
    /// A describe whose SQL contains this text fails (a lookup table that is down).
    fail_describe_sql: Mutex<Option<String>>,
    delay: Mutex<Duration>,
    /// When set, a describe waits for a permit here: the test decides when describes finish.
    describe_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Describes at the engine right now, and the most there ever were at once.
    describes_in_flight: AtomicUsize,
    max_describes_in_flight: AtomicUsize,
    /// When set, a viz statement (not a `$history` read) waits for a permit here: the test
    /// decides when queries finish.
    query_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Viz statements at the engine right now, and the most there ever were at once.
    queries_in_flight: AtomicUsize,
    max_queries_in_flight: AtomicUsize,
    snap: AtomicI64,
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

fn table(cols: Vec<ColumnMeta>, rows: Vec<Vec<Value>>) -> TabularResult {
    TabularResult {
        columns: cols,
        row_count: rows.len() as u64,
        rows,
        ..Default::default()
    }
}

fn totals(n: &str) -> TabularResult {
    table(
        vec![col("name", "varchar"), col("sum:amount", "decimal(38,2)")],
        vec![vec![json!("a"), json!(n)]],
    )
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            log: Mutex::new(Vec::new()),
            answers: Mutex::new(HashMap::new()),
            default: Mutex::new(Answer::Rows(totals("1.00"))),
            describe_cols: Mutex::new(vec![
                col("amount", "decimal(12, 2)"),
                col("name", "varchar"),
            ]),
            forbid_describe: Mutex::new(Vec::new()),
            fail_describe_sql: Mutex::new(None),
            delay: Mutex::new(Duration::ZERO),
            describe_gate: Mutex::new(None),
            describes_in_flight: AtomicUsize::new(0),
            max_describes_in_flight: AtomicUsize::new(0),
            query_gate: Mutex::new(None),
            queries_in_flight: AtomicUsize::new(0),
            max_queries_in_flight: AtomicUsize::new(0),
            snap: AtomicI64::new(7),
        }
    }
    fn viz_calls(&self) -> Vec<Call> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|c| !c.describe && !c.sql.contains("$history"))
            .cloned()
            .collect()
    }
    fn all(&self) -> Vec<Call> {
        self.log.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.log.lock().unwrap().clear();
    }
    fn answer_for(&self, who: Uuid, a: Answer) {
        self.answers.lock().unwrap().insert(who, a);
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
            sql: sql.to_string(),
            params: Vec::new(),
            describe: true,
            viewer: principal.0,
        });
        if self.forbid_describe.lock().unwrap().contains(&principal.0) {
            return Err(Error::Forbidden);
        }
        if let Some(text) = self.fail_describe_sql.lock().unwrap().as_deref() {
            if sql.contains(text) {
                return Err(Error::Internal(anyhow::anyhow!("describe failed")));
            }
        }
        let now = self.describes_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_describes_in_flight
            .fetch_max(now, Ordering::SeqCst);
        let gate = self.describe_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.expect("gate open").forget();
        }
        self.describes_in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(self.describe_cols.lock().unwrap().clone())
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
            sql: sql.to_string(),
            params: params.to_vec(),
            describe: false,
            viewer: principal.0,
        });
        let holes = sql.matches('?').count();
        if holes != params.len() {
            return Err(Error::InvalidInput(format!(
                "{holes} placeholders, {} params",
                params.len()
            )));
        }
        if sql.contains("$history") {
            return Ok(table(
                vec![col("snapshot_id", "bigint")],
                vec![vec![json!(self.snap.load(Ordering::SeqCst))]],
            ));
        }
        let now = self.queries_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_queries_in_flight.fetch_max(now, Ordering::SeqCst);
        let gate = self.query_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.expect("gate open").forget();
        }
        let delay = *self.delay.lock().unwrap();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        self.queries_in_flight.fetch_sub(1, Ordering::SeqCst);
        let answer = self
            .answers
            .lock()
            .unwrap()
            .get(&principal.0)
            .cloned()
            .unwrap_or_else(|| self.default.lock().unwrap().clone());
        match answer {
            Answer::Rows(t) => Ok(t),
            Answer::Fail(m) => Err(Error::Internal(anyhow::anyhow!(m))),
            Answer::TooHeavy(m) => Err(egret_query_api::ExecFailure::new(
                egret_query_api::ExecFailureKind::ResourceExhausted,
                m,
            )
            .into_error()),
        }
    }
}

struct Fixture {
    app: Router,
    db: Db,
    slug: String,
    database: Uuid,
    starrocks: Uuid,
    owner_tok: String,
    a: Uuid,
    a_tok: String,
    b: Uuid,
    b_tok: String,
    noread_tok: String,
    limited_tok: String,
    other_slug: String,
    other_tok: String,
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
         VALUES ($1, 'Viz Test', $2, 'active') RETURNING id",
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

/// A workspace role that can run queries but not read workbooks.
async fn no_sheet_role(db: &Db) -> String {
    let name = format!("no_sheet_{}", Uuid::new_v4().simple());
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, 'query:run')")
        .bind(role)
        .execute(&db.pool)
        .await
        .expect("grant");
    name
}

/// A workspace role holding only `sheet:read`: can open a workbook, cannot read datasets.
async fn sheet_only_role(db: &Db) -> String {
    let name = format!("sheet_only_{}", Uuid::new_v4().simple());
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

/// A table dataset the viewer needs `dataset:read` on.
async fn seed_dataset(db: &Db, ws: Uuid, database: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.datasets (workspace_id, database_id, name, catalog, schema_name, table_name) \
         VALUES ($1, $2, $3, 'iceberg', 'sales', 'orders') RETURNING id",
    )
    .bind(ws)
    .bind(database)
    .bind(format!("ds_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("insert dataset")
}

async fn token_for(sessions: &SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

async fn insert_engine_database(db: &Db, ws: Uuid, engine: &str) -> Uuid {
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

async fn fixture() -> Fixture {
    fixture_with(VizService::default()).await
}

async fn fixture_with(viz: VizService) -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let a = seed_user(&db).await;
    let b = seed_user(&db).await;
    let noread = seed_user(&db).await;
    let stranger = seed_user(&db).await;
    let limited = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    let (ws2, other_slug) = seed_workspace(&db, stranger).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, a, "ws_viewer").await;
    add_member(&db, ws, b, "ws_viewer").await;
    let role = no_sheet_role(&db).await;
    add_member(&db, ws, noread, &role).await;
    let limited_role = sheet_only_role(&db).await;
    add_member(&db, ws, limited, &limited_role).await;
    add_member(&db, ws2, stranger, "ws_editor").await;
    let database = insert_engine_database(&db, ws, "trino").await;
    let starrocks = insert_engine_database(&db, ws, "starrocks").await;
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
        signer: egret_sheets::session::SessionSigner::new(b"viz-run-test-secret"),
        windows: egret_sheets::deep::WindowService::default(),
        hub: Default::default(),
        sheets: egret_sheets::sheet::SheetService {
            viz,
            ..Default::default()
        },
    };
    Fixture {
        owner_tok: token_for(&sessions, owner).await,
        a_tok: token_for(&sessions, a).await,
        b_tok: token_for(&sessions, b).await,
        noread_tok: token_for(&sessions, noread).await,
        limited_tok: token_for(&sessions, limited).await,
        other_tok: token_for(&sessions, stranger).await,
        app: sheets_app(st),
        db,
        slug,
        other_slug,
        database,
        starrocks,
        a,
        b,
        engine,
    }
}

fn spec(metrics: Value, dims: Value) -> Value {
    json!({ "metrics": metrics, "dimensions": dims, "columns": [], "filters": [], "orderby": [],
            "row_limit": 10000, "rollup_groups": [], "temporal_units": {} })
}

fn viz_json(source: Value, viz_type: &str, spec: Value, filters: Value) -> Value {
    json!({ "source": source, "viz_type": viz_type,
            "params": { "version": 2, "spec": spec, "settings": {} }, "filters": filters })
}

fn pivot_viz() -> Value {
    viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:amount"]), json!(["name"])),
        json!([]),
    )
}

impl Fixture {
    async fn req(
        &self,
        method: &str,
        slug: &str,
        path: &str,
        tok: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{slug}/sheets{path}"))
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
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 24)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn source(&self, db: Uuid, catalog: &str) -> Value {
        json!({ "type": "table", "database_id": db, "catalog": catalog,
                "schema": "sales", "table": "orders" })
    }

    fn data_tab(
        &self,
        key: &str,
        name: &str,
        db: Uuid,
        calculated: Value,
        columns: Value,
    ) -> Value {
        json!({ "key": key, "name": name, "kind": "data", "source": self.source(db, "iceberg"),
                "calculated": calculated, "columns": columns, "order": [],
                "frozen": { "columns": 0 }, "sort": [], "filters": [] })
    }

    fn viz_tab(key: &str, name: &str, kind: &str, viz: Value) -> Value {
        json!({ "key": key, "name": name, "kind": kind, "calculated": [], "columns": [],
                "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [], "viz": viz })
    }

    /// A workbook of data tabs, then `viz_tabs` written straight into the stored version.
    async fn workbook(&self, data_tabs: Vec<Value>, viz_tabs: Vec<Value>) -> Uuid {
        let doc = json!({ "schema": 1, "active_tab": data_tabs[0]["key"], "tabs": data_tabs });
        let (s, v) = self
            .req(
                "POST",
                &self.slug,
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let id = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
        if !viz_tabs.is_empty() {
            let mut full = doc.clone();
            full["tabs"].as_array_mut().unwrap().extend(viz_tabs);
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

    /// `standard()`, but the data tab reads a dataset: the viewer's `dataset:read` decides.
    async fn dataset_workbook(&self) -> Uuid {
        let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
            .bind(&self.slug)
            .fetch_one(&self.db.pool)
            .await
            .expect("workspace");
        let ds = seed_dataset(&self.db, ws, self.database).await;
        let mut data = self.data_tab("t1", "Orders", self.database, json!([]), json!([]));
        data["source"] = json!({ "type": "dataset", "dataset_id": ds });
        self.workbook(
            vec![data],
            vec![
                Self::viz_tab("t2", "Revenue by name", "pivot", pivot_viz()),
                Self::viz_tab(
                    "t3",
                    "Revenue chart",
                    "chart",
                    viz_json(
                        json!({ "pivot": "t2" }),
                        "bar",
                        spec(json!(["sum:amount"]), json!(["name"])),
                        json!([]),
                    ),
                ),
                Self::viz_tab(
                    "t4",
                    "Direct chart",
                    "chart",
                    viz_json(
                        json!({ "tab": "t1" }),
                        "bar",
                        spec(json!(["sum:amount"]), json!(["name"])),
                        json!([]),
                    ),
                ),
            ],
        )
        .await
    }

    /// The usual workbook: data tab `t1` (Orders), pivot `t2`, chart on the pivot `t3`, chart on
    /// the data tab `t4`.
    async fn standard(&self) -> Uuid {
        self.workbook(
            vec![self.data_tab("t1", "Orders", self.database, json!([]), json!([]))],
            vec![
                Self::viz_tab("t2", "Revenue by name", "pivot", pivot_viz()),
                Self::viz_tab(
                    "t3",
                    "Revenue chart",
                    "chart",
                    viz_json(
                        json!({ "pivot": "t2" }),
                        "bar",
                        spec(json!(["sum:amount"]), json!(["name"])),
                        json!([]),
                    ),
                ),
                Self::viz_tab(
                    "t4",
                    "Direct chart",
                    "chart",
                    viz_json(
                        json!({ "tab": "t1" }),
                        "bar",
                        spec(json!(["sum:amount"]), json!(["name"])),
                        json!([]),
                    ),
                ),
            ],
        )
        .await
    }

    /// The session of the source data tab, as `open` returns it.
    async fn session(&self, wb: Uuid, tab: &str, tok: &str) -> String {
        let (s, v) = self
            .req(
                "POST",
                &self.slug,
                &format!("/{wb}/tabs/{tab}/open"),
                tok,
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["session"].as_str().expect("pinned session").to_string()
    }

    async fn run(&self, wb: Uuid, tab: &str, tok: &str, body: Value) -> (StatusCode, Value) {
        self.req(
            "POST",
            &self.slug,
            &format!("/{wb}/tabs/{tab}/viz/run"),
            tok,
            Some(body),
        )
        .await
    }

    /// `who` keeps the workbook (`sheet:read`) but loses `dataset:read`: their workspace grant
    /// is replaced by the fixture's sheet-only role (the PDP compiled it at build, a role made
    /// now it would not know).
    async fn leave_only_sheet_read(&self, who: Uuid) {
        let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
            .bind(&self.slug)
            .fetch_one(&self.db.pool)
            .await
            .expect("workspace");
        sqlx::query(
            "DELETE FROM access_grants WHERE principal_type = 'user' AND principal_id = $1 \
             AND scope_type = 'workspace' AND scope_id = $2",
        )
        .bind(who)
        .bind(ws)
        .execute(&self.db.pool)
        .await
        .expect("revoke");
        let role: String = sqlx::query_scalar(
            "SELECT r.name FROM roles r JOIN access_grants g ON g.role_id = r.id \
             WHERE g.scope_type = 'workspace' AND g.scope_id = $1 AND r.name LIKE 'sheet_only_%'",
        )
        .bind(ws)
        .fetch_one(&self.db.pool)
        .await
        .expect("sheet-only role");
        add_member(&self.db, ws, who, &role).await;
    }

    async fn run_saved(
        &self,
        wb: Uuid,
        tab: &str,
        tok: &str,
        session: &str,
    ) -> (StatusCode, Value) {
        self.run(wb, tab, tok, json!({ "session": session })).await
    }
}

// ── session, pins, draft ────────────────────────────────────────────────────

#[tokio::test]
async fn saved_viz_runs_on_the_source_tabs_session_pins() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["columns"][1]["name"], "sum:amount", "{v}");
    assert_eq!(v["rows"], json!([["a", "1.00"]]), "{v}");
    assert_eq!(v["truncated"], false);
    assert_eq!(v["warnings"], json!([]));
    assert_eq!(v["masked_fields"], json!([]));
    let calls = f.engine.viz_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].sql.contains("FOR VERSION AS OF 7"),
        "the pinned FROM: {}",
        calls[0].sql
    );
    assert!(calls[0].sql.contains("sum("), "{}", calls[0].sql);
    assert_eq!(calls[0].viewer, f.a, "the engine runs as the viewer");
}

#[tokio::test]
async fn draft_runs_instead_of_the_saved_viz() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let draft = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["max:amount"]), json!(["name"])),
        json!([]),
    );
    let (s, v) = f
        .run(
            wb,
            "t2",
            &f.a_tok,
            json!({ "session": sess, "draft": draft }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql = &f.engine.viz_calls()[0].sql;
    assert!(sql.contains("max(") && !sql.contains("sum("), "{sql}");
}

#[tokio::test]
async fn a_session_for_another_tab_is_refused() {
    let f = fixture().await;
    let wb = f
        .workbook(
            vec![
                f.data_tab("t1", "Orders", f.database, json!([]), json!([])),
                f.data_tab("t5", "Other", f.database, json!([]), json!([])),
            ],
            vec![Fixture::viz_tab("t2", "P", "pivot", pivot_viz())],
        )
        .await;
    let other = f.session(wb, "t5", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &other).await;
    // S1 `validate`: a token of another tab is `invalid_session`; 410 is an expired one.
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "invalid_session");
    assert!(f.engine.viz_calls().is_empty());
    // Another viewer's session is `session_forbidden`.
    let b_sess = f.session(wb, "t1", &f.b_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &b_sess).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "session_forbidden");
}

/// A pivot by `name` and month of `order_date`, and a chart on it whose dimension is `dim`.
async fn month_pivot_with_chart(f: &Fixture, dim: &str) -> Uuid {
    month_pivot_with_chart_spec(f, "bar", spec(json!(["sum:amount"]), json!([dim]))).await
}

/// The same pivot, and a chart of `viz_type` with the given spec.
async fn month_pivot_with_chart_spec(f: &Fixture, viz_type: &str, chart_spec: Value) -> Uuid {
    *f.engine.describe_cols.lock().unwrap() = vec![
        col("amount", "decimal(12, 2)"),
        col("name", "varchar"),
        col("order_date", "date"),
    ];
    let mut pivot_spec = spec(json!(["sum:amount"]), json!(["name", "order_date"]));
    pivot_spec["temporal_units"] = json!({ "order_date": "month" });
    f.workbook(
        vec![f.data_tab("t1", "Orders", f.database, json!([]), json!([]))],
        vec![
            Fixture::viz_tab(
                "t2",
                "By month",
                "pivot",
                viz_json(json!({ "tab": "t1" }), "pivot_table", pivot_spec, json!([])),
            ),
            Fixture::viz_tab(
                "t3",
                "Chart",
                "chart",
                viz_json(json!({ "pivot": "t2" }), viz_type, chart_spec, json!([])),
            ),
        ],
    )
    .await
}

#[tokio::test]
async fn a_chart_on_a_pivot_inherits_only_the_units_of_the_fields_it_uses() {
    let f = fixture().await;
    let wb = month_pivot_with_chart(&f, "name").await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    // The pivot groups by month of order_date; the chart shows only `name`: no unit to apply.
    let (s, v) = f.run_saved(wb, "t3", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql = &f.engine.viz_calls()[0].sql;
    assert!(!sql.contains("date_trunc"), "{sql}");
}

#[tokio::test]
async fn a_chart_on_a_pivot_still_inherits_the_unit_of_a_date_field_it_uses() {
    let f = fixture().await;
    let wb = month_pivot_with_chart(&f, "order_date").await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t3", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql = &f.engine.viz_calls()[0].sql;
    assert!(sql.contains("date_trunc('month'"), "{sql}");
}

/// A box plot reads its category outside `dimensions`: the pivot's unit still applies to it.
#[tokio::test]
async fn a_boxplot_on_a_pivot_inherits_the_unit_of_its_category() {
    let f = fixture().await;
    let mut bp = spec(json!([]), json!([]));
    bp["boxplot"] = json!({ "category": "order_date", "value": "amount" });
    let wb = month_pivot_with_chart_spec(&f, "boxplot", bp).await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t3", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql = &f.engine.viz_calls()[0].sql;
    assert!(sql.contains("date_trunc('month'"), "{sql}");
}

/// A box plot's order-by names its category, which is not a dimension: it must be accepted, and
/// the category still gets the pivot's unit.
#[tokio::test]
async fn a_boxplot_ordered_by_its_category_runs_with_the_pivots_unit() {
    let f = fixture().await;
    let mut bp = spec(json!([]), json!([]));
    bp["boxplot"] = json!({ "category": "order_date", "value": "amount" });
    bp["orderby"] = json!([{ "field": "order_date", "desc": true }]);
    let wb = month_pivot_with_chart_spec(&f, "boxplot", bp).await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t3", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql = &f.engine.viz_calls()[0].sql;
    assert!(sql.contains("date_trunc('month'"), "{sql}");
    assert!(sql.contains("DESC"), "{sql}");
}

/// A box plot whose category is not the pivot's date field gets no unit.
#[tokio::test]
async fn a_boxplot_on_a_pivot_gets_no_unit_on_a_category_that_is_not_a_date_field() {
    let f = fixture().await;
    let mut bp = spec(json!([]), json!([]));
    bp["boxplot"] = json!({ "category": "name", "value": "amount" });
    let wb = month_pivot_with_chart_spec(&f, "boxplot", bp).await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t3", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql = &f.engine.viz_calls()[0].sql;
    assert!(!sql.contains("date_trunc"), "{sql}");
}

#[tokio::test]
async fn a_tab_that_is_not_pivot_or_chart_is_invalid_input() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t1", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "invalid_input");
    let (s, _) = f.run_saved(wb, "nope", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ── rights ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_viewer_without_read_gets_403_and_the_engine_is_never_called() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine.clear();
    // An empty session (live read) so only the read check can refuse: a token of another viewer
    // would be refused as `session_forbidden` whether or not the read check ran.
    let (s, v) = f.run_saved(wb, "t2", &f.noread_tok, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_ne!(v["code"], "session_forbidden", "{v}");
    assert!(f.engine.all().is_empty(), "{:?}", f.engine.all());
    // A user of another workspace: no such workbook.
    let (s, _) = f
        .req(
            "POST",
            &f.other_slug,
            &format!("/{wb}/tabs/t2/viz/run"),
            &f.other_tok,
            Some(json!({ "session": "" })),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(f.engine.all().is_empty());
}

#[tokio::test]
async fn a_source_the_viewer_cannot_read_is_source_forbidden() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.forbid_describe.lock().unwrap().push(f.a);
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "source_forbidden");
    assert!(f.engine.viz_calls().is_empty());
}

#[tokio::test]
async fn a_viewer_who_reads_the_workbook_but_not_its_source_gets_source_forbidden() {
    let f = fixture().await;
    let wb = f.dataset_workbook().await;
    f.engine.clear();
    // Opening a pivot, a chart on the pivot and a chart on the data tab all read the source.
    for tab in ["t2", "t3", "t4"] {
        let (s, v) = f
            .req(
                "POST",
                &f.slug,
                &format!("/{wb}/tabs/{tab}/open"),
                &f.limited_tok,
                None,
            )
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "open {tab}: {v}");
        assert_eq!(v["code"], "source_forbidden", "open {tab}: {v}");
    }
    // …and so does a run, with or without a session.
    for tab in ["t2", "t3", "t4"] {
        let (s, v) = f.run_saved(wb, tab, &f.limited_tok, "").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "run {tab}: {v}");
        assert_eq!(v["code"], "source_forbidden", "run {tab}: {v}");
    }
    assert!(f.engine.all().is_empty(), "{:?}", f.engine.all());
    // A viewer with the dataset right still gets the pivot.
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn each_viewer_gets_their_own_numbers() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine.answer_for(f.a, Answer::Rows(totals("100.00")));
    f.engine.answer_for(f.b, Answer::Rows(totals("200.00")));
    let sa = f.session(wb, "t1", &f.a_tok).await;
    let sb = f.session(wb, "t1", &f.b_tok).await;
    f.engine.clear();
    let (_, va) = f.run_saved(wb, "t2", &f.a_tok, &sa).await;
    let (_, vb) = f.run_saved(wb, "t2", &f.b_tok, &sb).await;
    assert_eq!(va["rows"], json!([["a", "100.00"]]));
    assert_eq!(vb["rows"], json!([["a", "200.00"]]));
    let calls = f.engine.viz_calls();
    assert_eq!(
        calls.iter().map(|c| c.viewer).collect::<Vec<_>>(),
        vec![f.a, f.b]
    );
}

#[tokio::test]
async fn cache_never_serves_another_viewer() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine.answer_for(f.a, Answer::Rows(totals("100.00")));
    f.engine.answer_for(f.b, Answer::Rows(totals("200.00")));
    let sa = f.session(wb, "t1", &f.a_tok).await;
    let sb = f.session(wb, "t1", &f.b_tok).await;
    // A runs twice (warm cache), then B opens right after A.
    let (_, a1) = f.run_saved(wb, "t2", &f.a_tok, &sa).await;
    let (_, a2) = f.run_saved(wb, "t2", &f.a_tok, &sa).await;
    let (s, b1) = f.run_saved(wb, "t2", &f.b_tok, &sb).await;
    assert_eq!(s, StatusCode::OK, "{b1}");
    assert_eq!(a1["rows"], a2["rows"]);
    assert_eq!(
        b1["rows"],
        json!([["a", "200.00"]]),
        "B got A's cached rows"
    );
}

// ── cache ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn same_viewer_same_pins_same_viz_hits_the_cache_and_new_pins_miss() {
    let f = fixture().await;
    let wb = f.standard().await;
    let s1 = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (_, first) = f.run_saved(wb, "t2", &f.a_tok, &s1).await;
    let (_, second) = f.run_saved(wb, "t2", &f.a_tok, &s1).await;
    assert_eq!(first, second);
    assert_eq!(f.engine.viz_calls().len(), 1, "second run is a cache hit");
    // Refresh: the source moved to snapshot 8, a new session pins it.
    f.engine.snap.store(8, Ordering::SeqCst);
    let (s, v) = f
        .req(
            "POST",
            &f.slug,
            &format!("/{wb}/tabs/t1/refresh"),
            &f.a_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let s2 = v["session"].as_str().unwrap().to_string();
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &s2).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let calls = f.engine.viz_calls();
    assert_eq!(calls.len(), 1, "new pins miss the cache");
    assert!(
        calls[0].sql.contains("FOR VERSION AS OF 8"),
        "{}",
        calls[0].sql
    );
}

/// L1: a re-run of the same viz on the same session is served before the column probes. Not a
/// describe, not a `$history` read, not a viz statement: the engine sees nothing at all.
#[tokio::test]
async fn a_cache_hit_makes_no_engine_call() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, first) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    f.engine.clear();
    let (s, second) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{second}");
    assert_eq!(first, second);
    assert!(
        f.engine.all().is_empty(),
        "a hit must make zero engine calls: {:?}",
        f.engine.all()
    );
    // A chart on the pivot and a chart on the data tab are hits of their own, also with none.
    for tab in ["t3", "t4"] {
        let (s, v) = f.run_saved(wb, tab, &f.a_tok, &sess).await;
        assert_eq!(s, StatusCode::OK, "{tab}: {v}");
        f.engine.clear();
        let (s, v) = f.run_saved(wb, tab, &f.a_tok, &sess).await;
        assert_eq!(s, StatusCode::OK, "{tab}: {v}");
        assert!(f.engine.all().is_empty(), "{tab}: {:?}", f.engine.all());
    }
}

/// Permission is checked on every hit: a viewer whose source grant was revoked gets 403, never
/// the answer the cache still holds for them.
#[tokio::test]
async fn a_viewer_whose_source_grant_was_revoked_gets_403_not_the_cached_answer() {
    let f = fixture().await;
    let wb = f.dataset_workbook().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "warm: {v}");
    f.leave_only_sheet_read(f.a).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "the cached answer was served: {v}"
    );
    assert_eq!(v["code"], "source_forbidden", "{v}");
    assert!(v.get("rows").is_none(), "{v}");
    assert!(f.engine.all().is_empty(), "{:?}", f.engine.all());
}

/// What the probes feed and the key does not hold is re-checked on a hit: the viewer's mask
/// flags. A mask that stops applying is not answered from the cache as still masked.
#[tokio::test]
async fn a_changed_mask_flag_is_not_served_from_the_cache() {
    let f = fixture().await;
    let catalog = mask_email_for_a_not_b(&f).await;
    *f.engine.describe_cols.lock().unwrap() =
        vec![col("amount", "decimal(12, 2)"), col("email", "varchar")];
    f.engine.answer_for(
        f.a,
        Answer::Rows(table(
            vec![col("email", "varchar"), col("sum:amount", "decimal(38,2)")],
            vec![vec![json!("x"), json!("1.00")]],
        )),
    );
    let tab = json!({ "key": "t1", "name": "Orders", "kind": "data",
        "source": f.source(f.database, &catalog), "calculated": [], "columns": [], "order": [],
        "frozen": { "columns": 0 }, "sort": [], "filters": [] });
    let viz = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:amount"]), json!(["email"])),
        json!([]),
    );
    let wb = f
        .workbook(vec![tab], vec![Fixture::viz_tab("t2", "P", "pivot", viz)])
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["masked_fields"], json!(["email"]), "{v}");
    // The connection stops being delegated: the viewer's mask is no longer known to apply.
    sqlx::query("UPDATE query.databases SET delegated = false WHERE id = $1")
        .bind(f.database)
        .execute(&f.db.pool)
        .await
        .expect("undelegate");
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["masked_fields"],
        json!([]),
        "a stale mask was served: {v}"
    );
}

/// The workspace's `viz_max_rows` is part of the answer (the cut and its warning): a change of
/// it is not served from the cache.
#[tokio::test]
async fn a_changed_viz_max_rows_is_not_served_from_the_cache() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    sqlx::query(
        "UPDATE workspaces SET settings = jsonb_set(COALESCE(settings, '{}'::jsonb), '{sheets}', \
         COALESCE(settings -> 'sheets', '{}'::jsonb) || '{\"viz_max_rows\": 500}'::jsonb) \
         WHERE slug = $1",
    )
    .bind(&f.slug)
    .execute(&f.db.pool)
    .await
    .expect("viz_max_rows");
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.engine.viz_calls().len(),
        1,
        "a new row cap must miss the cache"
    );
}

/// A data tab whose calculated column `c_tot` reads lookup tab `Prices` (`prices`, a table of
/// its own, or `prices_source` when given), with pivot `t2` of `sum:c_tot` by `name`.
async fn lookup_workbook(f: &Fixture, prices_source: Option<Value>, formula: &str) -> Uuid {
    let orders = f.data_tab(
        "t1",
        "Orders",
        f.database,
        json!([{ "id": "c_tot", "name": "Tot", "formula": formula }]),
        json!([]),
    );
    let mut prices = f.data_tab("t5", "Prices", f.database, json!([]), json!([]));
    prices["source"] = prices_source.unwrap_or_else(|| {
        json!({ "type": "table", "database_id": f.database, "catalog": "iceberg",
                "schema": "sales", "table": "prices" })
    });
    let viz = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:c_tot"]), json!(["name"])),
        json!([]),
    );
    f.workbook(
        vec![orders, prices],
        vec![Fixture::viz_tab("t2", "P", "pivot", viz)],
    )
    .await
}

/// QA M3: the lookups as they resolve for the viewer now are part of a re-run's key. A viewer
/// who lost the lookup's source (a dataset they no longer read) keeps the session and the data
/// tab, but their formula no longer reads the lookup: the hit must miss, and the field is missing.
#[tokio::test]
async fn a_lookup_the_viewer_lost_is_not_served_from_the_cache() {
    let f = fixture().await;
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .expect("workspace");
    let ds = seed_dataset(&f.db, ws, f.database).await;
    let wb = lookup_workbook(
        &f,
        Some(json!({ "type": "dataset", "dataset_id": ds })),
        "=SUM(Prices[amount])+[@amount]",
    )
    .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "warm: {v}");
    assert!(
        f.engine.all().is_empty(),
        "warm re-run: {:?}",
        f.engine.all()
    );

    f.leave_only_sheet_read(f.a).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    // The formula no longer reaches `Prices`: the field cannot be calculated for this viewer.
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "the answer computed with the lost lookup was served from the cache: {v}"
    );
    assert_eq!(v["code"], "viz_field_missing", "{v}");
    assert!(v.get("rows").is_none(), "{v}");
}

/// QA M3, with the lookup mask re-read in place: a lookup that still resolves under the same
/// name, to another table (its dataset re-pointed), is another answer even when its mask flags
/// read the same. The lookup as resolved now, in the request key, is what misses.
#[tokio::test]
async fn a_lookup_whose_dataset_now_reads_another_table_is_not_served_from_the_cache() {
    let f = fixture().await;
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .expect("workspace");
    let ds = seed_dataset(&f.db, ws, f.database).await;
    let wb = lookup_workbook(
        &f,
        Some(json!({ "type": "dataset", "dataset_id": ds })),
        "=SUM(Prices[amount])+[@amount]",
    )
    .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "warm: {v}");
    assert!(
        f.engine.all().is_empty(),
        "warm re-run: {:?}",
        f.engine.all()
    );

    sqlx::query("UPDATE analytics.datasets SET table_name = 'prices_v2' WHERE id = $1")
        .bind(ds)
        .execute(&f.db.pool)
        .await
        .expect("re-point the dataset");
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let calls = f.engine.viz_calls();
    assert_eq!(
        calls.len(),
        1,
        "the answer over the old lookup table was served from the cache"
    );
    assert!(calls[0].sql.contains("prices_v2"), "{}", calls[0].sql);
}

/// QA M6: without a session, a formula reads its lookups at their *current* snapshot, which
/// only the engine knows. Such a run keeps the probes: new data in the lookup table is read,
/// never a re-run's cached answer over the old snapshot.
#[tokio::test]
async fn without_a_session_new_lookup_data_is_not_served_from_the_cache() {
    let f = fixture().await;
    let wb = lookup_workbook(&f, None, "=SUM(Prices[amount])+[@amount]").await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql = f
        .engine
        .viz_calls()
        .last()
        .expect("a viz statement")
        .sql
        .clone();
    assert!(
        sql.contains("\"prices\" FOR VERSION AS OF 7"),
        "the lookup is read at its current snapshot: {sql}"
    );
    f.engine.snap.store(8, Ordering::SeqCst);
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let calls = f.engine.viz_calls();
    assert_eq!(
        calls.len(),
        1,
        "the answer over the old lookup snapshot was served: {:?}",
        f.engine.all()
    );
    assert!(
        calls[0].sql.contains("\"prices\" FOR VERSION AS OF 8"),
        "{}",
        calls[0].sql
    );
}

/// QA item 4: a lookup table's mask flags feed the calculated columns that read it (their
/// `masked` flag, so `masked_fields`), like the data tab's own. They are re-read on every hit
/// too: a lookup mask that stops applying is not answered from the cache as still masked.
#[tokio::test]
async fn a_changed_mask_on_a_lookup_table_is_not_served_from_the_cache() {
    let f = fixture().await;
    let catalog = mask_email_for_a_not_b(&f).await;
    *f.engine.describe_cols.lock().unwrap() = vec![
        col("amount", "decimal(12, 2)"),
        col("name", "varchar"),
        col("email", "varchar"),
    ];
    // Only the lookup is on the masked catalog; the data tab's own flags stay unknown.
    let wb = lookup_workbook(
        &f,
        Some(f.source(f.database, &catalog)),
        "=COUNTIF(Prices[email],\"x\")",
    )
    .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["masked_fields"], json!(["c_tot"]), "{v}");
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["masked_fields"], json!(["c_tot"]), "warm: {v}");
    // The connection stops being delegated: the viewer's lookup mask is no longer known.
    sqlx::query("UPDATE query.databases SET delegated = false WHERE id = $1")
        .bind(f.database)
        .execute(&f.db.pool)
        .await
        .expect("undelegate");
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["masked_fields"],
        json!([]),
        "a stale lookup mask was served: {v}"
    );
}

/// #1316: a lookup is found by its tab key, not its name. Two data tabs called `Prices`, one of
/// them on a masked catalog: the hit re-reads each tab's own flags, so a warm re-run is still a hit.
#[tokio::test]
async fn two_lookup_tabs_with_one_name_are_each_checked_on_their_own_source() {
    let f = fixture().await;
    let catalog = mask_email_for_a_not_b(&f).await;
    *f.engine.describe_cols.lock().unwrap() = vec![
        col("amount", "decimal(12, 2)"),
        col("name", "varchar"),
        col("email", "varchar"),
    ];
    let orders = f.data_tab(
        "t1",
        "Orders",
        f.database,
        json!([{ "id": "c_tot", "name": "Tot", "formula": "=COUNTIF(Prices[email],\"x\")" }]),
        json!([]),
    );
    let plain = f.data_tab("t5", "Prices", f.database, json!([]), json!([]));
    let mut masked = f.data_tab("t6", "Prices", f.database, json!([]), json!([]));
    masked["source"] = f.source(f.database, &catalog);
    let viz = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:c_tot"]), json!(["name"])),
        json!([]),
    );
    let wb = f
        .workbook(
            vec![orders, plain, masked],
            vec![Fixture::viz_tab("t2", "P", "pivot", viz)],
        )
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, first) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    f.engine.clear();
    let (s, second) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{second}");
    assert_eq!(first, second);
    assert!(
        f.engine.all().is_empty(),
        "an unchanged re-run must hit: {:?}",
        f.engine.all()
    );
}

/// #1316: a lookup table whose describe fails makes the formulas that read it `#REF!`, and a viz
/// that reads such a column is a 400 (never stored). Once the describe works again the same
/// request reads the lookup: no `#REF!` answer outlives the failure in the cache or the index.
#[tokio::test]
async fn a_lookup_whose_describe_failed_is_read_again_once_it_works() {
    let f = fixture().await;
    let wb = lookup_workbook(&f, None, "=SUM(Prices[amount])+[@amount]").await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    *f.engine.fail_describe_sql.lock().unwrap() = Some("prices".into());
    for _ in 0..2 {
        let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["code"], "viz_field_missing", "{v}");
    }
    *f.engine.fail_describe_sql.lock().unwrap() = None;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let calls = f.engine.viz_calls();
    assert_eq!(calls.len(), 1, "no engine run after the lookup came back");
    assert!(calls[0].sql.contains("prices"), "{}", calls[0].sql);
    // The other way: the answer over the working lookup is a hit, and a lookup that fails
    // later changes nothing for it (it is the answer of a run that read the lookup).
    f.engine.clear();
    let (s, again) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{again}");
    assert_eq!(again, v);
    assert!(f.engine.all().is_empty(), "{:?}", f.engine.all());
}

// ── field errors ────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_saved_pivot_with_a_dropped_column_returns_viz_field_missing() {
    let f = fixture().await;
    let labels = json!([{ "id": "amount", "label": "Revenue", "hidden": false, "width": 100,
                          "format": { "kind": "general" } }]);
    let wb = f
        .workbook(
            vec![f.data_tab("t1", "Orders", f.database, json!([]), labels)],
            vec![Fixture::viz_tab("t2", "P", "pivot", pivot_viz())],
        )
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    // Upstream drops `amount`.
    *f.engine.describe_cols.lock().unwrap() = vec![col("name", "varchar")];
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "viz_field_missing");
    assert_eq!(
        v["error"],
        "This pivot uses Revenue, which is no longer in Orders. Remove it or pick another field."
    );
    assert_eq!(v["details"]["fields"], json!(["amount"]));
    assert!(f.engine.viz_calls().is_empty());
}

#[tokio::test]
async fn aggregate_not_allowed_is_a_plain_400() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let draft = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:name"]), json!([])),
        json!([]),
    );
    let (s, v) = f
        .run(
            wb,
            "t2",
            &f.a_tok,
            json!({ "session": sess, "draft": draft }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "viz_aggregate_not_allowed");
    assert_eq!(
        v["error"],
        "Sum works on numbers; name is text. Use Count or Count distinct."
    );
}

#[tokio::test]
async fn a_hidden_column_is_still_usable() {
    // Spec §4.1: hiding is a display choice; the field list marks it "hidden in Orders".
    let f = fixture().await;
    let cols = json!([{ "id": "amount", "label": null, "hidden": true, "width": 100,
                        "format": { "kind": "general" } }]);
    let wb = f
        .workbook(
            vec![f.data_tab("t1", "Orders", f.database, json!([]), cols)],
            vec![Fixture::viz_tab("t2", "P", "pivot", pivot_viz())],
        )
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(f.engine.viz_calls()[0].sql.contains("sum("));
}

#[tokio::test]
async fn a_chart_on_a_pivot_merges_the_pivot_filters() {
    let f = fixture().await;
    let pivot = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:amount"]), json!(["name"])),
        json!([{ "column": "name", "op": "eq", "values": ["east"] }]),
    );
    let wb = f
        .workbook(
            vec![f.data_tab("t1", "Orders", f.database, json!([]), json!([]))],
            vec![
                Fixture::viz_tab("t2", "P", "pivot", pivot),
                Fixture::viz_tab(
                    "t3",
                    "C",
                    "chart",
                    viz_json(
                        json!({ "pivot": "t2" }),
                        "bar",
                        spec(json!(["sum:amount"]), json!(["name"])),
                        json!([]),
                    ),
                ),
            ],
        )
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t3", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let c = &f.engine.viz_calls()[0];
    assert!(
        c.params.contains(&Param::Str("east".into())),
        "{:?}",
        c.params
    );
    assert!(
        !c.sql.contains("east"),
        "values are bound, never inlined: {}",
        c.sql
    );
}

#[tokio::test]
async fn a_chart_whose_pivot_source_was_deleted_is_viz_source_missing() {
    let f = fixture().await;
    let wb = f
        .workbook(
            vec![f.data_tab("t1", "Orders", f.database, json!([]), json!([]))],
            vec![Fixture::viz_tab(
                "t3",
                "C",
                "chart",
                viz_json(
                    json!({ "pivot": "t9" }),
                    "bar",
                    spec(json!(["sum:amount"]), json!(["name"])),
                    json!([]),
                ),
            )],
        )
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t3", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "viz_source_missing");
    assert_eq!(v["error"], "The data tab this chart uses was deleted.");
}

/// `open`, `run` and `drill` say the same thing about a deleted source: 400 `viz_source_missing`
/// with the fixed sentence (never `invalid_input`).
#[tokio::test]
async fn open_run_and_drill_agree_on_a_deleted_source() {
    let f = fixture().await;
    let gone_pivot = Fixture::viz_tab(
        "t3",
        "C",
        "chart",
        viz_json(
            json!({ "pivot": "t9" }),
            "bar",
            spec(json!(["sum:amount"]), json!(["name"])),
            json!([]),
        ),
    );
    let gone_tab = Fixture::viz_tab(
        "t2",
        "P",
        "pivot",
        viz_json(
            json!({ "tab": "t9" }),
            "pivot_table",
            spec(json!(["sum:amount"]), json!(["name"])),
            json!([]),
        ),
    );
    let wb = f
        .workbook(
            vec![f.data_tab("t1", "Orders", f.database, json!([]), json!([]))],
            vec![gone_pivot, gone_tab],
        )
        .await;
    for tab in ["t2", "t3"] {
        let (s, v) = f
            .req(
                "POST",
                &f.slug,
                &format!("/{wb}/tabs/{tab}/open"),
                &f.a_tok,
                None,
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "open {tab}: {v}");
        assert_eq!(v["code"], "viz_source_missing", "open {tab}: {v}");
        assert_eq!(v["error"], "The data tab this chart uses was deleted.");
    }
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, "").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "run: {v}");
    assert_eq!(v["code"], "viz_source_missing", "run: {v}");
    let (s, v) = f
        .req(
            "POST",
            &f.slug,
            &format!("/{wb}/tabs/t2/viz/drill"),
            &f.a_tok,
            Some(json!({ "session": "", "cell": {} })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "drill: {v}");
    assert_eq!(v["code"], "viz_source_missing", "drill: {v}");
    assert_eq!(v["error"], "The data tab this chart uses was deleted.");
}

// ── warnings ────────────────────────────────────────────────────────────────

fn rows_n(n: usize) -> TabularResult {
    table(
        vec![col("name", "varchar"), col("sum:amount", "decimal(38,2)")],
        (0..n)
            .map(|i| vec![json!(format!("n{i}")), json!("1.00")])
            .collect(),
    )
}

#[tokio::test]
async fn a_result_at_the_row_limit_is_truncated_with_a_warning() {
    // `row_limit` is `max_rows + 1` capped at Explore's ceiling (10,000), so at the default
    // max a result of exactly 10,000 rows cannot be told from a cut one: it is reported cut.
    // That edge is documented and pinned here.
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    for (n, truncated) in [(9_999usize, false), (10_000, true)] {
        f.engine.answer_for(f.a, Answer::Rows(rows_n(n)));
        // A new draft each time defeats the cache.
        let draft = viz_json(
            json!({ "tab": "t1" }),
            "pivot_table",
            spec(json!(["sum:amount"]), json!(["name"])),
            json!([{ "column": "name", "op": "ne", "values": [format!("x{n}")] }]),
        );
        let (s, v) = f
            .run(
                wb,
                "t2",
                &f.a_tok,
                json!({ "session": sess, "draft": draft }),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["truncated"], truncated, "n={n}");
        assert_eq!(v["rows"].as_array().unwrap().len(), n);
        let codes: Vec<&Value> = v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| &w["code"])
            .collect();
        assert_eq!(codes.contains(&&json!("too_many_rows")), truncated, "{v}");
    }
    let (_, v) = {
        let draft = viz_json(
            json!({ "tab": "t1" }),
            "pivot_table",
            spec(json!(["sum:amount"]), json!(["name"])),
            json!([{ "column": "name", "op": "ne", "values": ["zz"] }]),
        );
        f.engine.answer_for(f.a, Answer::Rows(rows_n(10_000)));
        f.run(
            wb,
            "t2",
            &f.a_tok,
            json!({ "session": sess, "draft": draft }),
        )
        .await
    };
    let w = v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["code"] == "too_many_rows")
        .unwrap();
    assert_eq!(
        w["message"],
        "This pivot has more than 10,000 rows. Add a filter or remove a field."
    );
}

fn calc_tab(f: &Fixture) -> Value {
    f.data_tab(
        "t1",
        "Orders",
        f.database,
        json!([{ "id": "c_net", "name": "Net", "formula": "=[@amount]*2" }]),
        json!([]),
    )
}

#[tokio::test]
async fn calc_errors_in_a_value_become_a_warning_with_count_and_field() {
    let f = fixture().await;
    let viz = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:c_net"]), json!(["name"])),
        json!([]),
    );
    let wb = f
        .workbook(
            vec![calc_tab(&f)],
            vec![Fixture::viz_tab("t2", "P", "pivot", viz)],
        )
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.answer_for(
        f.a,
        Answer::Rows(table(
            vec![
                col("name", "varchar"),
                col("sum:c_net", "double"),
                col("__err:c_net", "bigint"),
            ],
            vec![
                vec![json!("a"), json!(10.0), json!(7)],
                vec![json!("b"), json!(5.0), json!(5)],
            ],
        )),
    );
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let w = &v["warnings"][0];
    assert_eq!(w["code"], "calc_errors", "{v}");
    assert_eq!(w["count"], 12);
    assert_eq!(w["field"], "c_net");
    assert_eq!(w["message"], "12 rows of Net have errors and are left out");
    // The probe column stays in the result; the client hides it.
    assert_eq!(v["columns"][2]["name"], "__err:c_net");
}

#[tokio::test]
async fn calc_error_rows_in_a_dimension_land_in_the_blank_group_without_a_warning() {
    // Spec S3-8 probes values only. A calculated *dimension* is projected as
    // `CASE WHEN e IS NULL THEN v END`, so an error row is the NULL ("(blank)") group and its
    // totals still equal SQL. Pinned: no `calc_errors` warning for a dimension.
    let f = fixture().await;
    let viz = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:amount"]), json!(["c_net"])),
        json!([]),
    );
    let wb = f
        .workbook(
            vec![calc_tab(&f)],
            vec![Fixture::viz_tab("t2", "P", "pivot", viz)],
        )
        .await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["warnings"], json!([]));
    let sql = &f.engine.viz_calls()[0].sql;
    assert!(sql.contains("IS NULL THEN"), "guarded projection: {sql}");
    assert!(!sql.contains("__err:"), "no probe for a dimension: {sql}");
}

// ── engine and limits ───────────────────────────────────────────────────────

#[tokio::test]
async fn another_engine_is_unsupported_before_anything_is_planned_or_run() {
    let f = fixture().await;
    let wb = f
        .workbook(
            vec![f.data_tab("t1", "Orders", f.starrocks, json!([]), json!([]))],
            vec![Fixture::viz_tab("t2", "P", "pivot", pivot_viz())],
        )
        .await;
    // A non-Trino source has no pins, so the run goes with an empty session (live read) and
    // must fail on the engine before anything is described or planned.
    let (s, v) = f
        .run(
            wb,
            "t2",
            &f.a_tok,
            json!({ "session": "", "draft": viz_json(json!({"tab":"t1"}), "bogus", spec(json!(["sum:nope"]), json!([])), json!([])) }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "unsupported_engine", "{v}");
    assert!(f.engine.viz_calls().is_empty());
}

#[tokio::test]
async fn the_fifth_concurrent_run_of_one_viewer_is_429() {
    // No timing is assumed: the engine holds every query until 4 are in and the 5th run has
    // answered, so the 5th always meets 4 full slots; only then are the queries let go.
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.query_gate.lock().unwrap() = Some(gate.clone());
    let answered = AtomicUsize::new(0);
    let runs = futures_util::future::join_all((0..5).map(|i| {
        let draft = viz_json(
            json!({ "tab": "t1" }),
            "pivot_table",
            spec(json!(["sum:amount"]), json!(["name"])),
            json!([{ "column": "name", "op": "ne", "values": [format!("q{i}")] }]),
        );
        let answered = &answered;
        let f = &f;
        let sess = &sess;
        async move {
            let out = f
                .run(
                    wb,
                    "t2",
                    &f.a_tok,
                    json!({ "session": sess, "draft": draft }),
                )
                .await;
            answered.fetch_add(1, Ordering::SeqCst);
            out
        }
    }));
    let release = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let in_flight = f.engine.queries_in_flight.load(Ordering::SeqCst);
            // 4 held and the 5th refused; or a 5th query got in (a regression: let them all go
            // and the asserts below say what happened).
            if (in_flight == 4 && answered.load(Ordering::SeqCst) == 1) || in_flight > 4 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "never 4 queries held and one run answered: {in_flight} in flight, {} answered",
                answered.load(Ordering::SeqCst)
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        gate.add_permits(64);
    };
    let (out, ()) = tokio::join!(runs, release);
    assert_eq!(
        f.engine.max_queries_in_flight.load(Ordering::SeqCst),
        4,
        "never more than 4 queries at the engine for one viewer"
    );
    let codes: Vec<StatusCode> = out.iter().map(|(s, _)| *s).collect();
    assert_eq!(
        codes.iter().filter(|s| **s == StatusCode::OK).count(),
        4,
        "{codes:?}"
    );
    let limited = out
        .iter()
        .find(|(s, _)| *s == StatusCode::TOO_MANY_REQUESTS)
        .expect("one 429");
    assert_eq!(limited.1["code"], "too_many_runs");
    assert_eq!(
        limited.1["error"],
        "Too many pivots are calculating at once. Try again in a moment."
    );
    // The slots are free again.
    *f.engine.query_gate.lock().unwrap() = None;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // Another viewer was never limited by A's runs (checked separately: B has its own slots).
    let _ = f.b;
}

#[tokio::test]
async fn describe_runs_under_the_same_four_slots_as_the_query() {
    // A describe the test holds, an instant query: only a limiter that covers the describe can
    // refuse. No timing is assumed: the engine holds every describe until 4 are in and the 5th
    // run has answered, so the 5th always meets 4 full slots; only then are the describes let go.
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.clear();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.describe_gate.lock().unwrap() = Some(gate.clone());
    let answered = AtomicUsize::new(0);
    let runs = futures_util::future::join_all((0..5).map(|_| async {
        let out = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
        answered.fetch_add(1, Ordering::SeqCst);
        out
    }));
    let release = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let in_flight = f.engine.describes_in_flight.load(Ordering::SeqCst);
            // 4 held and the 5th refused; or a 5th describe got in (a regression: let them all
            // go and the asserts below say what happened).
            if (in_flight == 4 && answered.load(Ordering::SeqCst) == 1) || in_flight > 4 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "never 4 describes held and one run answered: {in_flight} in flight, {} answered",
                answered.load(Ordering::SeqCst)
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        gate.add_permits(64);
    };
    let (out, ()) = tokio::join!(runs, release);
    assert_eq!(
        f.engine.max_describes_in_flight.load(Ordering::SeqCst),
        4,
        "never more than 4 describes at the engine for one viewer"
    );
    let ok = out.iter().filter(|(s, _)| *s == StatusCode::OK).count();
    assert_eq!(
        ok,
        4,
        "{:?}",
        out.iter().map(|(s, _)| *s).collect::<Vec<_>>()
    );
    let limited = out
        .iter()
        .find(|(s, _)| *s == StatusCode::TOO_MANY_REQUESTS)
        .expect("one 429");
    assert_eq!(limited.1["code"], "too_many_runs");
    let describes = f.engine.all().iter().filter(|c| c.describe).count();
    assert_eq!(describes, 4, "the refused run must not describe");
}

#[tokio::test]
async fn an_engine_that_takes_too_long_is_503_viz_timeout() {
    let f = fixture_with(VizService::default().with_timeout(Duration::from_millis(150))).await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    *f.engine.delay.lock().unwrap() = Duration::from_secs(5);
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], "viz_timeout");
    assert_eq!(
        v["error"],
        "This pivot took more than 60 seconds. Add a filter or remove a field."
    );
}

#[tokio::test]
async fn engine_text_never_reaches_the_body() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.answer_for(
        f.a,
        Answer::Fail("Line 1:8: Column 'secret_col' cannot be resolved at 10.1.2.3:8080".into()),
    );
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    let text = v.to_string();
    assert!(
        !text.contains("secret_col") && !text.contains("10.1.2.3") && !text.contains("Line 1"),
        "{text}"
    );
}

/// L1: count distinct at 10M rows on a 2 GiB node stops at Trino's per-node memory limit. That
/// is the pivot being too heavy, not egret failing: a fixed 422 with a sentence, and not one word
/// of the engine's (its SQL, operator names, sizes).
#[tokio::test]
async fn an_engine_memory_limit_is_422_viz_too_heavy_without_engine_text() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.answer_for(
        f.a,
        Answer::TooHeavy(
            "EXCEEDED_LOCAL_MEMORY_LIMIT: Query exceeded per-node memory limit of 307.20MB \
             [Top Consumers: {MarkDistinctOperator=229MB}] SELECT count(DISTINCT secret_col)"
                .into(),
        ),
    );
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["code"], "viz_too_heavy", "{v}");
    assert_eq!(
        v["error"],
        "This pivot needs more memory than the engine allows. Remove a count distinct or add a filter."
    );
    let text = v.to_string();
    for word in [
        "307",
        "MarkDistinct",
        "secret_col",
        "SELECT",
        "EXCEEDED",
        "per-node",
    ] {
        assert!(!text.contains(word), "{word} reached the body: {text}");
    }
    // Nothing is cached: the next run asks the engine again.
    f.engine.clear();
    let _ = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(f.engine.viz_calls().len(), 1);
}

/// S4: on a chart tab the sentence says chart, not pivot.
#[tokio::test]
async fn an_engine_memory_limit_on_a_chart_says_chart() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.answer_for(
        f.a,
        Answer::TooHeavy("EXCEEDED_LOCAL_MEMORY_LIMIT: 307.20MB".into()),
    );
    for tab in ["t3", "t4"] {
        let (s, v) = f.run_saved(wb, tab, &f.a_tok, &sess).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{tab}: {v}");
        assert_eq!(v["code"], "viz_too_heavy", "{tab}: {v}");
        assert_eq!(
            v["error"],
            "This chart needs more memory than the engine allows. Remove a count distinct or add a filter.",
            "{tab}"
        );
    }
}

/// Every other engine failure stays the redacted 500 it was: only a resource refusal is a 422.
#[tokio::test]
async fn an_engine_failure_that_is_not_a_resource_limit_stays_500() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.answer_for(
        f.a,
        Answer::Fail("Query exceeded per-node memory limit".into()),
    );
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert_ne!(v["code"], "viz_too_heavy", "{v}");
}

// ── masked columns (spec §6.2: `masked_fields`, warning `masked`) ───────────

/// A Ranger-backed catalog `sales.orders` with a mask on `email` that applies to everyone but
/// user `b` (exempt); both users get a username. Returns the catalog name.
async fn mask_email_for_a_not_b(f: &Fixture) -> String {
    let pool = &f.db.pool;
    let t = Uuid::new_v4().simple().to_string()[..12].to_string();
    let policy = egret_policy::PolicyStore::new(f.db.clone());
    egret_policy::seed_starrocks(&policy).await.expect("seed");
    let service = policy
        .create_service(&format!("sr_vm_{t}"), "starrocks", &json!({}))
        .await
        .expect("service");
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(pool)
        .await
        .expect("workspace");
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1, 'us-east-1', 'egret-vm-test', 'AKIATEST') RETURNING id",
    )
    .bind(format!("vm-sc-{t}"))
    .fetch_one(pool)
    .await
    .expect("storage connection");
    let wh: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("vm_wh_{t}"))
    .bind(ws)
    .bind(sc)
    .fetch_one(pool)
    .await
    .expect("warehouse");
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1, 'starrocks', 'egret', \
                 '{\"starrocksConfig\":{\"feImage\":\"ghcr.io/egret-data/egret-starrocks-fe:4.2.0-egret.2\"}}'::jsonb, $2) \
         RETURNING id",
    )
    .bind(format!("vm-eng-{t}"))
    .bind(service.id)
    .fetch_one(pool)
    .await
    .expect("engine");
    let catalog = format!("vm_cat_{t}");
    let catalog_id: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1, 'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type', 'egret', 'warehouse_id', $2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(&catalog)
    .bind(wh)
    .fetch_one(pool)
    .await
    .expect("catalog");
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) VALUES ($1, $2)",
    )
    .bind(engine)
    .bind(catalog_id)
    .execute(pool)
    .await
    .expect("attach");
    let (a_name, b_name) = (format!("vma_{t}"), format!("vmb_{t}"));
    for (id, name) in [(f.a, &a_name), (f.b, &b_name)] {
        sqlx::query("UPDATE users SET username = $2 WHERE id = $1")
            .bind(id)
            .bind(name)
            .execute(pool)
            .await
            .expect("username");
    }
    // The masked column is a delegated connection's: the viewer's flag is only known there.
    sqlx::query("UPDATE query.databases SET delegated = true WHERE id = $1")
        .bind(f.database)
        .execute(pool)
        .await
        .expect("delegated");

    let admin = seed_user(&f.db).await;
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles \
          WHERE scope = 'platform' AND name = 'platform_admin'",
    )
    .bind(admin)
    .execute(pool)
    .await
    .expect("platform_admin");
    let sessions = SessionService::new(
        f.db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let token = token_for(&sessions, admin).await;
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        CedarPdp::build(f.db.clone(), &egret_events::EventBus::new())
            .await
            .expect("pdp"),
    );
    let app = egret_perm_compile::perm_router().with_state(egret_perm_compile::PermState {
        opa_cache: None,
        perm: egret_perm::PermStore::new(pool.clone()),
        policy,
        sessions,
        pdp,
    });
    let body = json!({
        "name": format!("mask-email-{t}"),
        "kind": { "type": "mask", "mask_type": "MASK_HASH", "value_expr": null },
        "selector": { "type": "path", "catalog_id": catalog_id,
                      "schema": "sales", "table": "orders", "column": "email" },
        "exempt": { "include": [{ "kind": "user", "ref": b_name }], "exclude": [] }
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/perm/rules")
                .header("Cookie", format!("egret_session={token}"))
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    catalog
}

#[tokio::test]
async fn a_masked_column_in_the_viz_is_reported_as_masked_fields_and_a_warning() {
    let f = fixture().await;
    let catalog = mask_email_for_a_not_b(&f).await;
    *f.engine.describe_cols.lock().unwrap() =
        vec![col("amount", "decimal(12, 2)"), col("email", "varchar")];
    f.engine.answer_for(
        f.a,
        Answer::Rows(table(
            vec![col("email", "varchar"), col("sum:amount", "decimal(38,2)")],
            vec![vec![json!("x"), json!("1.00")]],
        )),
    );
    let tab = json!({ "key": "t1", "name": "Orders", "kind": "data",
        "source": f.source(f.database, &catalog), "calculated": [], "columns": [], "order": [],
        "frozen": { "columns": 0 }, "sort": [], "filters": [] });
    let viz = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:amount"]), json!(["email"])),
        json!([]),
    );
    let wb = f
        .workbook(vec![tab], vec![Fixture::viz_tab("t2", "P", "pivot", viz)])
        .await;
    // `a` reads email masked.
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["masked_fields"], json!(["email"]), "{v}");
    let masked: Vec<&Value> = v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["code"] == "masked")
        .collect();
    assert_eq!(masked.len(), 1, "{v}");
    // `b` is exempt: nothing is masked for them, so neither field nor warning.
    let sess = f.session(wb, "t1", &f.b_tok).await;
    let (s, v) = f.run_saved(wb, "t2", &f.b_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["masked_fields"], json!([]), "{v}");
    assert!(
        v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["code"] != "masked"),
        "{v}"
    );
}

// ── values ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_negative_zero_from_the_engine_is_answered_as_zero() {
    // Trino groups -0.0 with 0.0 (one group, as in Explore) but labels the group with the first
    // value it met, so with a second dimension one row can say -0.0 and the next 0.0. A grid
    // keyed on the label would show two columns; the run answers both as 0.
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine.answer_for(
        f.a,
        Answer::Rows(table(
            vec![
                col("name", "varchar"),
                col("score", "double"),
                col("avg:score", "double"),
            ],
            vec![
                vec![json!("a"), json!(0.0), json!(-0.0)],
                vec![json!("b"), json!(-0.0), json!(-1.5)],
            ],
        )),
    );
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // `json!(-0.0) == json!(0.0)`, so compare the text the client receives.
    assert_eq!(
        v["rows"].to_string(),
        r#"[["a",0.0,0.0],["b",0.0,-1.5]]"#,
        "{v}"
    );
}

#[tokio::test]
async fn a_decimal_from_the_engine_reaches_the_client_digit_for_digit() {
    // Trino sends DECIMAL as JSON text ("0.3", measured on /v1/statement); the run never turns
    // it into an f64, so a sum past f64's 15-17 digits is answered exactly.
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    f.engine
        .answer_for(f.a, Answer::Rows(totals("12345678901234567890.30")));
    let (s, v) = f.run_saved(wb, "t2", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([["a", "12345678901234567890.30"]]), "{v}");
}
