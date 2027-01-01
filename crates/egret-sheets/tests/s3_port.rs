//! S3 B7 — `SheetsChartPort` (spec §6.6, decisions O3 and O6): a dashboard tile runs a chart tab
//! as the dashboard viewer. DB-gated on `egret_test`; a real `CedarPdp` and a fake `QueryExecPort`
//! that records every statement with the viewer it ran as. The port is driven through a tiny
//! router so the context is the real `WsContext` of a signed-in user.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use egret_analytics_api::SheetChartPort;
use egret_audit::AuditSink;
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::viz::port::SheetsChartPort;
use egret_sheets::viz::run::VizService;
use egret_sheets::{sheets_app, SheetsApiState};
use egret_workspace::context::WsContext;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct Call {
    sql: String,
    params: Vec<Param>,
    describe: bool,
    viewer: Uuid,
    /// The statement's `Limits` (zero for a describe).
    max_rows: usize,
    timeout: Duration,
}

#[derive(Clone)]
enum Answer {
    Rows(TabularResult),
    Fail(String),
    /// A resource refusal as the port types it (Trino `EXCEEDED_LOCAL_MEMORY_LIMIT`).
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
    /// When set, a viz statement waits for a permit here: the test decides when runs finish.
    gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// When set, a describe waits for a permit here (a stage before the engine run, which has
    /// no timeout of its own), and `describing` counts the describes waiting on it.
    describe_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    describing: AtomicUsize,
    /// Viz statements at the engine right now, and the most there ever were at once.
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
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
            gate: Mutex::new(None),
            describe_gate: Mutex::new(None),
            describing: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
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
            max_rows: 0,
            timeout: Duration::ZERO,
        });
        if self.forbid_describe.lock().unwrap().contains(&principal.0) {
            return Err(Error::Forbidden);
        }
        let gate = self.describe_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            self.describing.fetch_add(1, Ordering::SeqCst);
            gate.acquire().await.expect("gate open").forget();
            self.describing.fetch_sub(1, Ordering::SeqCst);
        }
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
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.log.lock().unwrap().push(Call {
            sql: sql.to_string(),
            params: params.to_vec(),
            describe: false,
            viewer: principal.0,
            max_rows: limits.max_rows,
            timeout: limits.timeout,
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
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.expect("gate open").forget();
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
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
    app: Router,
    db: Db,
    ws: Uuid,
    slug: String,
    database: Uuid,
    starrocks: Uuid,
    owner_tok: String,
    a: Uuid,
    a_tok: String,
    b: Uuid,
    b_tok: String,
    noread: Uuid,
    noread_tok: String,
    limited_tok: String,
    other_slug: String,
    other_tok: String,
    engine: Arc<FakeEngine>,
    /// The run slots and the cache the routes and the port share.
    viz: VizService,
    port_app: Router,
    audit_rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>>,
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

/// A workspace role that can run queries and read dashboards but not read workbooks.
async fn no_sheet_role(db: &Db) -> String {
    let name = format!("no_sheet_{}", Uuid::new_v4().simple());
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    for perm in ["query:run", "dashboard:read"] {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(perm)
            .execute(&db.pool)
            .await
            .expect("grant");
    }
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
    let (sink, rx) = AuditSink::new(4096);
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
        sheets: egret_sheets::sheet::SheetService {
            viz: viz.clone(),
            ..Default::default()
        },
        hub: Default::default(),
    };
    Fixture {
        viz,
        owner_tok: token_for(&sessions, owner).await,
        a_tok: token_for(&sessions, a).await,
        b_tok: token_for(&sessions, b).await,
        noread_tok: token_for(&sessions, noread).await,
        limited_tok: token_for(&sessions, limited).await,
        noread,
        other_tok: token_for(&sessions, stranger).await,
        port_app: port_router(st.clone()),
        audit_rx: tokio::sync::Mutex::new(rx),
        app: sheets_app(st),
        db,
        ws,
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

    /// A workbook with sheet tab `s1` holding `cells` (typed through the cells route) and chart
    /// tab `c1` on the range `A1:B10` of it, written straight into the stored version.
    async fn range_workbook(&self, cells: &[(u32, u32, &str)]) -> Uuid {
        self.range_workbook_with(cells, json!(["sum:Amount"])).await
    }

    /// [`Self::range_workbook`] with the chart's metrics.
    async fn range_workbook_with(&self, cells: &[(u32, u32, &str)], metrics: Value) -> Uuid {
        let tab = json!({ "key": "s1", "name": "Clients", "kind": "sheet", "columns": [],
                          "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] });
        let doc = json!({ "schema": 1, "tabs": [tab], "active_tab": "s1" });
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
        let version = v["version"].as_i64().expect("version");
        let ops: Vec<Value> = cells
            .iter()
            .map(|(r, c, i)| json!({ "op": "set", "r": r, "c": c, "input": i }))
            .collect();
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/ws/{}/sheets/{id}/tabs/s1/cells", self.slug))
                    .header("Cookie", format!("egret_session={}", self.owner_tok))
                    .header("If-Match", format!("\"{version}\""))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "ops": ops }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "cells");
        let chart = Self::viz_tab(
            "c1",
            "Client chart",
            "chart",
            json!({ "source": { "range": { "tab": "s1",
                        "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 1 }, "headers": true } },
                    "viz_type": "bar",
                    "params": { "version": 2, "spec": spec(metrics, json!(["Client"])),
                                "settings": {} },
                    "filters": [] }),
        );
        sqlx::query(
            "UPDATE sheets.workbook_versions SET doc = jsonb_set(doc, '{tabs}', (doc->'tabs') || $2) \
             WHERE workbook_id = $1 AND version = (SELECT version FROM sheets.workbooks WHERE id = $1)",
        )
        .bind(id)
        .bind(json!([chart]))
        .execute(&self.db.pool)
        .await
        .expect("write chart tab");
        id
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

// ── the port, driven as a signed-in user ────────────────────────────────────

fn port_router(st: SheetsApiState) -> Router {
    async fn call(
        State(st): State<SheetsApiState>,
        WsContext(ctx): WsContext,
        Path((_ws, op, dash, wb, tab)): Path<(String, String, Uuid, Uuid, String)>,
    ) -> (StatusCode, Json<Value>) {
        let port = SheetsChartPort::new(st);
        let out = if op == "check" {
            port.check(&ctx, wb, &tab).await.map(|()| json!({}))
        } else {
            port.run(&ctx, dash, wb, &tab).await.map(|r| {
                json!({ "columns": r.columns.iter().map(|c| &c.name).collect::<Vec<_>>(),
                        "rows": r.rows, "info": r.info })
            })
        };
        match out {
            Ok(v) => (StatusCode::OK, Json(v)),
            Err(e) => (
                StatusCode::IM_A_TEAPOT,
                Json(json!({ "err": format!("{e:?}"), "msg": e.to_string() })),
            ),
        }
    }
    Router::new()
        .route("/ws/{workspace}/port/{op}/{dash}/{wb}/{tab}", post(call))
        .with_state(st)
}

impl Fixture {
    async fn port(
        &self,
        op: &str,
        slug: &str,
        wb: Uuid,
        tab: &str,
        tok: &str,
    ) -> (StatusCode, Value) {
        let resp = self
            .port_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/ws/{slug}/port/{op}/{}/{wb}/{tab}", Uuid::nil()))
                    .header("Cookie", format!("egret_session={tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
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
    async fn tile(&self, wb: Uuid, tab: &str, tok: &str) -> (StatusCode, Value) {
        self.port("run", &self.slug, wb, tab, tok).await
    }
    async fn check(&self, wb: Uuid, tab: &str, tok: &str) -> (StatusCode, Value) {
        self.port("check", &self.slug, wb, tab, tok).await
    }
    async fn drain(&self) -> Vec<egret_audit::AuditEvent> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }
    async fn trash(&self, wb: Uuid) {
        sqlx::query("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
            .bind(wb)
            .execute(&self.db.pool)
            .await
            .unwrap();
    }
}

fn err_of(v: &Value) -> &str {
    v["err"].as_str().unwrap_or("")
}

// ── run ─────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_tile_runs_as_each_dashboard_viewer_with_their_own_numbers() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine.answer_for(f.a, Answer::Rows(totals("100.00")));
    f.engine.answer_for(f.b, Answer::Rows(totals("200.00")));
    f.engine.clear();
    let (sa, va) = f.tile(wb, "t4", &f.a_tok).await;
    let (sb, vb) = f.tile(wb, "t4", &f.b_tok).await;
    assert_eq!((sa, sb), (StatusCode::OK, StatusCode::OK), "{va} {vb}");
    assert_eq!(va["rows"], json!([["a", "100.00"]]));
    assert_eq!(vb["rows"], json!([["a", "200.00"]]));
    let viewers: Vec<Uuid> = f.engine.viz_calls().iter().map(|c| c.viewer).collect();
    assert_eq!(viewers, vec![f.a, f.b], "each statement ran as its viewer");
    // The owner who saved the workbook (and the tile) is never the one the engine sees.
    assert_eq!(va["info"]["tab_name"], "Direct chart");
    assert_eq!(va["info"]["viz_type"], "bar");
    assert_eq!(va["info"]["workbook_id"], json!(wb));
    assert_eq!(
        va["info"]["params"]["spec"]["metrics"],
        json!(["sum:amount"])
    );
}

#[tokio::test]
async fn a_chart_on_a_pivot_runs_through_the_same_plan() {
    let f = fixture().await;
    let wb = f.standard().await;
    let (s, v) = f.tile(wb, "t3", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(f.engine.viz_calls().len(), 1, "one SQL path, one statement");
}

#[tokio::test]
async fn a_viewer_without_read_on_the_workbook_still_runs_it_as_themselves() {
    // O3: reading the dashboard is enough to see the tile; the data is still theirs.
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine.answer_for(f.noread, Answer::Rows(totals("7.00")));
    let (s, v) = f.tile(wb, "t4", &f.noread_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([["a", "7.00"]]));
    assert!(f.engine.viz_calls().iter().all(|c| c.viewer == f.noread));
    // …but they cannot add the tile: that needs read on the workbook.
    let (s, v) = f.check(wb, "t4", &f.noread_tok).await;
    assert_eq!(s, StatusCode::IM_A_TEAPOT);
    assert_eq!(err_of(&v), "Forbidden");
}

const CLIENTS: &[(u32, u32, &str)] = &[
    (0, 0, "Client"),
    (0, 1, "Amount"),
    (1, 0, "SECRET-CLIENT"),
    (1, 1, "123456"),
];

#[tokio::test]
async fn a_range_chart_tile_needs_read_on_the_workbook() {
    // Typed cells have no source rights of their own: the workbook read is what guards them.
    let f = fixture().await;
    let wb = f.range_workbook(CLIENTS).await;
    let (s, v) = f.tile(wb, "c1", &f.noread_tok).await;
    assert_eq!(s, StatusCode::IM_A_TEAPOT, "{v}");
    assert_eq!(err_of(&v), "Forbidden", "{v}");
    for secret in ["SECRET-CLIENT", "123456", "Client chart", "wb "] {
        assert!(!v.to_string().contains(secret), "{secret} in {v}");
    }
    // A viewer who reads the workbook sees the tile.
    let (s, v) = f.tile(wb, "c1", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([["SECRET-CLIENT", 123456]]));
    assert!(
        f.engine.all().is_empty(),
        "a range chart never reaches the engine"
    );
}

/// #1316: a range chart's average is the exact decimal sum over the count, as a pivot's `avg` is
/// the engine's decimal one: three 0.1s average 0.1, not 0.09999999999999999.
#[tokio::test]
async fn a_range_chart_average_of_decimals_is_exact() {
    let f = fixture().await;
    let cells = [
        (0, 0, "Client"),
        (0, 1, "Amount"),
        (1, 0, "x"),
        (1, 1, "0.1"),
        (2, 0, "x"),
        (2, 1, "0.1"),
        (3, 0, "x"),
        (3, 1, "0.1"),
        (4, 0, "y"),
        (4, 1, "1"),
        (5, 0, "y"),
        (5, 1, "2"),
    ];
    let wb = f
        .range_workbook_with(&cells, json!(["avg:Amount", "sum:Amount"]))
        .await;
    let (s, v) = f.tile(wb, "c1", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([["x", 0.1, 0.3], ["y", 1.5, 3]]), "{v}");
    // The chart tab itself, run under the sheet session of its range's tab.
    let sess = f.session(wb, "s1", &f.a_tok).await;
    let (s, v) = f.run_saved(wb, "c1", &f.a_tok, &sess).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([["x", 0.1, 0.3], ["y", 1.5, 3]]), "{v}");
}

#[tokio::test]
async fn a_viewer_without_read_on_the_workbook_gets_params_but_no_names() {
    let f = fixture().await;
    let wb = f.standard().await;
    // O3: the numbers still come, as the viewer's own…
    let (s, v) = f.tile(wb, "t4", &f.noread_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([["a", "1.00"]]));
    // …with the chart's params, so the tile can be drawn (its field names need the viewer's own
    // source rights anyway)…
    let (_, va) = f.tile(wb, "t4", &f.a_tok).await;
    assert!(va["info"]["params"]["spec"].is_object(), "{va}");
    assert_eq!(v["info"]["params"], va["info"]["params"], "{v}");
    assert_eq!(v["info"]["viz_type"], "bar");
    // …but no names the workbook alone tells: absent, not empty, so "hidden" reads as such.
    let info = v["info"].as_object().expect("info");
    assert!(!info.contains_key("workbook_name"), "{v}");
    assert!(!info.contains_key("tab_name"), "{v}");
    assert_eq!(va["info"]["tab_name"], "Direct chart", "{va}");
    // Gone without the name: a deleted tab, then a trashed workbook.
    let (_, v) = f.tile(wb, "t9", &f.noread_tok).await;
    assert_eq!(err_of(&v), "Gone { workbook: None }", "{v}");
    f.trash(wb).await;
    let (_, v) = f.tile(wb, "t4", &f.noread_tok).await;
    assert_eq!(err_of(&v), "Gone { workbook: None }", "{v}");
    // A reader still gets the name.
    let (_, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert!(err_of(&v).contains("wb "), "{v}");
}

/// Waits until `n` runs are held at the shut engine gate.
async fn until_in_flight(f: &Fixture, n: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while f.engine.in_flight.load(Ordering::SeqCst) < n {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{n} runs never reached the engine"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn six_tiles_of_one_viewer_wait_for_a_run_slot_instead_of_failing() {
    // A dashboard shows many tiles at once; past the tiles' 3 run slots they queue (spec §6.2's
    // limit still holds: never more than 4 at the engine for one viewer, and the 4th is kept for
    // the viewer's own editor). No timing is assumed: the engine holds every run until 3 are in,
    // so nothing is cached yet and the other three must queue for a slot; only then are the runs
    // let go.
    let f = fixture().await;
    let wb = f.standard().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.gate.lock().unwrap() = Some(gate.clone());
    let tiles = futures_util::future::join_all(
        (0..6).map(|i| f.tile(wb, if i % 2 == 0 { "t3" } else { "t4" }, &f.a_tok)),
    );
    let release = async {
        until_in_flight(&f, 3).await;
        // Give the other three time to reach the full slots (only matters for catching a
        // regression: a 4th tile at the engine is seen by max_in_flight).
        tokio::time::sleep(Duration::from_millis(200)).await;
        gate.add_permits(64);
    };
    let (out, ()) = tokio::join!(tiles, release);
    for (s, v) in &out {
        assert_eq!(*s, StatusCode::OK, "{v}");
    }
    assert_eq!(f.engine.max_in_flight.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_route_run_gets_the_slot_six_tiles_leave_free() {
    // 3 tiles at the engine and 3 waiting: the viewer's editor run still gets the 4th slot at
    // once, instead of the 429 of spec §6.2.
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.gate.lock().unwrap() = Some(gate.clone());
    let tiles = futures_util::future::join_all((0..6).map(|_| f.tile(wb, "t3", &f.a_tok)));
    let viz = f.viz.clone();
    let route = async {
        until_in_flight(&f, 3).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while viz.waiting() < 3 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "3 tiles never waited"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let run = f.run_saved(wb, "t4", &f.a_tok, &sess);
        let open = async {
            until_in_flight(&f, 4).await;
            gate.add_permits(64);
        };
        tokio::join!(run, open).0
    };
    let (out, (s, v)) = tokio::join!(tiles, route);
    assert_eq!(s, StatusCode::OK, "the route run: {v}");
    for (s, v) in &out {
        assert_eq!(*s, StatusCode::OK, "{v}");
    }
    assert_eq!(f.engine.max_in_flight.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn a_finished_tile_gives_its_tile_slot_back_while_the_editor_runs() {
    // The editor holds a slot through the tiles' runs, so the viewer's count never empties: each
    // finished tile must still hand its tile slot back.
    let f = fixture().await;
    let wb = f.standard().await;
    let editor = f.viz.try_slot(f.a).expect("slot");
    for tab in ["t3", "t4", "t3", "t4"] {
        let (s, v) = f.tile(wb, tab, &f.a_tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    let tiles: Vec<_> = (0..4).filter_map(|_| f.viz.try_tile_slot(f.a)).collect();
    assert_eq!(tiles.len(), 3, "a finished tile kept its tile slot");
    drop(editor);
}

#[tokio::test]
async fn four_route_runs_still_refuse_a_fifth() {
    // The editor's own runs keep all 4 slots and the single try: a 5th is a 429 at once.
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.session(wb, "t1", &f.a_tok).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.gate.lock().unwrap() = Some(gate.clone());
    let four = futures_util::future::join_all(
        (0..4).map(|i| f.run_saved(wb, if i % 2 == 0 { "t3" } else { "t4" }, &f.a_tok, &sess)),
    );
    let fifth = async {
        until_in_flight(&f, 4).await;
        let out = f.run_saved(wb, "t4", &f.a_tok, &sess).await;
        gate.add_permits(64);
        out
    };
    let (out, (s, v)) = tokio::join!(four, fifth);
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["code"], "too_many_runs", "{v}");
    for (s, v) in &out {
        assert_eq!(*s, StatusCode::OK, "{v}");
    }
}

#[tokio::test]
async fn a_source_the_viewer_cannot_read_is_forbidden_not_a_blank_tile() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine.forbid_describe.lock().unwrap().push(f.b);
    let (_, v) = f.tile(wb, "t4", &f.b_tok).await;
    assert_eq!(err_of(&v), "Forbidden", "{v}");
    let (s, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_tile_for_a_viewer_without_the_source_right_is_forbidden() {
    let f = fixture().await;
    let wb = f.dataset_workbook().await;
    f.engine.clear();
    // The tile needs no read on the workbook (O3), only the viewer's own right on the source.
    for tab in ["t3", "t4"] {
        let (_, v) = f.tile(wb, tab, &f.limited_tok).await;
        assert_eq!(err_of(&v), "Forbidden", "{tab}: {v}");
    }
    assert!(f.engine.all().is_empty(), "{:?}", f.engine.all());
    let (s, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_trashed_workbook_or_a_deleted_tab_is_gone() {
    let f = fixture().await;
    let wb = f.standard().await;
    let (_, v) = f.tile(wb, "t9", &f.a_tok).await;
    assert!(err_of(&v).starts_with("Gone"), "deleted tab: {v}");
    assert!(err_of(&v).contains("wb "), "names the workbook: {v}");
    f.trash(wb).await;
    f.engine.clear();
    let (_, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert!(err_of(&v).starts_with("Gone"), "trashed: {v}");
    assert!(err_of(&v).contains("wb "), "names the workbook: {v}");
    assert!(
        f.engine.all().is_empty(),
        "nothing ran for a trashed workbook"
    );
    let (_, v) = f.tile(Uuid::new_v4(), "t4", &f.a_tok).await;
    assert_eq!(err_of(&v), "Gone { workbook: None }", "never existed: {v}");
}

#[tokio::test]
async fn a_pivot_or_data_tab_is_not_a_chart() {
    let f = fixture().await;
    let wb = f.standard().await;
    for tab in ["t1", "t2"] {
        let (_, v) = f.tile(wb, tab, &f.a_tok).await;
        assert_eq!(err_of(&v), "NotAChart", "{tab}: {v}");
        let (_, v) = f.check(wb, tab, &f.a_tok).await;
        assert_eq!(err_of(&v), "NotAChart", "check {tab}: {v}");
    }
    assert!(f.engine.viz_calls().is_empty());
}

#[tokio::test]
async fn another_workspaces_workbook_is_never_reached() {
    let f = fixture().await;
    let wb = f.standard().await;
    // The stranger is an editor of their own workspace; the workbook is in `f.slug`'s.
    let (_, v) = f.port("run", &f.other_slug, wb, "t4", &f.other_tok).await;
    assert_eq!(err_of(&v), "Gone { workbook: None }", "{v}");
    let (_, v) = f.port("check", &f.other_slug, wb, "t4", &f.other_tok).await;
    assert_eq!(err_of(&v), "NotFound", "{v}");
    assert!(f.engine.viz_calls().is_empty());
}

#[tokio::test]
async fn check_accepts_a_chart_the_caller_may_read_and_names_what_is_missing() {
    let f = fixture().await;
    let wb = f.standard().await;
    for tab in ["t3", "t4"] {
        let (s, v) = f.check(wb, tab, &f.a_tok).await;
        assert_eq!(s, StatusCode::OK, "{tab}: {v}");
    }
    let (_, v) = f.check(wb, "nope", &f.a_tok).await;
    assert_eq!(err_of(&v), "NotFound");
    let (_, v) = f.check(Uuid::new_v4(), "t4", &f.a_tok).await;
    assert_eq!(err_of(&v), "NotFound");
    f.trash(wb).await;
    let (_, v) = f.check(wb, "t4", &f.owner_tok).await;
    assert!(err_of(&v).starts_with("Gone"));
}

#[tokio::test]
async fn a_run_is_audited_as_a_dashboard_open_without_values() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.drain().await;
    let (s, _) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK);
    let events = f.drain().await;
    let opens: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation {
                action,
                actor,
                resource_id,
                detail,
                ..
            } if action == "sheet.open" => Some((actor, resource_id, detail)),
            _ => None,
        })
        .collect();
    assert_eq!(opens.len(), 1, "{events:?}");
    let (actor, resource, detail) = opens[0];
    assert_eq!(*actor, Some(f.a), "the viewer, not the card's creator");
    assert_eq!(resource.as_deref(), Some(wb.to_string().as_str()));
    assert_eq!(detail["via"], "dashboard");
    assert_eq!(detail["tab"], "t4");
    assert!(detail["dashboard_id"].is_string());
    assert!(
        !detail.to_string().contains("1.00"),
        "no result values: {detail}"
    );
}

#[tokio::test]
async fn engine_text_never_reaches_the_tile_error() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine
        .answer_for(f.a, Answer::Fail("catalog secret_host failed".into()));
    let (_, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert!(err_of(&v).starts_with("Engine("), "{v}");
    assert!(
        v["msg"]
            .as_str()
            .unwrap()
            .contains("could not be calculated"),
        "{v}"
    );
    assert!(!v.to_string().contains("secret_host"), "{v}");
}

/// L1: a tile whose chart needs more memory than the engine allows is `TooHeavy` (the 422
/// `viz_too_heavy` of `egret-bi`) with a fixed sentence, never the engine's words.
#[tokio::test]
async fn a_tile_over_the_engine_memory_limit_is_too_heavy() {
    let f = fixture().await;
    let wb = f.standard().await;
    f.engine.answer_for(
        f.a,
        Answer::TooHeavy("Query exceeded per-node memory limit of 307.20MB secret_col".into()),
    );
    let (_, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(err_of(&v), "TooHeavy", "{v}");
    assert_eq!(
        v["msg"],
        "This chart needs more memory than the engine allows. Remove a count distinct or add a filter.",
        "{v}"
    );
    let text = v.to_string();
    assert!(
        !text.contains("307") && !text.contains("secret_col"),
        "{text}"
    );
}

#[tokio::test]
async fn a_tile_on_another_engine_says_pivots_and_charts_need_trino() {
    let f = fixture().await;
    let wb = f
        .workbook(
            vec![f.data_tab("t1", "Orders", f.starrocks, json!([]), json!([]))],
            vec![Fixture::viz_tab(
                "t4",
                "Direct chart",
                "chart",
                viz_json(
                    json!({ "tab": "t1" }),
                    "bar",
                    spec(json!(["sum:amount"]), json!(["name"])),
                    json!([]),
                ),
            )],
        )
        .await;
    let (_, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(
        err_of(&v),
        "Invalid(\"Pivots and charts need a Trino connection\")",
        "{v}"
    );
    assert!(f.engine.viz_calls().is_empty());
}

#[tokio::test]
async fn a_workspace_with_sheets_switched_off_is_not_enabled_for_tiles_too() {
    let f = fixture().await;
    let wb = f.standard().await;
    sqlx::query(
        "INSERT INTO workspace_features (workspace_id, feature, enabled) \
         SELECT id, 'sheets', false FROM workspaces WHERE slug = $1",
    )
    .bind(&f.slug)
    .execute(&f.db.pool)
    .await
    .unwrap();
    f.engine.clear();
    let (_, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(err_of(&v), "NotEnabled", "{v}");
    let (_, v) = f.check(wb, "t4", &f.a_tok).await;
    assert_eq!(err_of(&v), "NotEnabled", "{v}");
    assert!(f.engine.viz_calls().is_empty());
}

// ── G5 T3: one settings read per run, one 55 s budget per tile ──────────────

/// The SQL of every statement sqlx runs on this thread while it is the default subscriber.
#[derive(Clone, Default)]
struct Statements(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Statements {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        struct Sql(String);
        impl tracing::field::Visit for Sql {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(&format!("{v:?} "));
                }
            }
            fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(v);
                    self.0.push(' ');
                }
            }
        }
        let mut sql = Sql(String::new());
        event.record(&mut sql);
        // The pool's own check before it hands a connection out.
        if sql.0.contains("pool_check") {
            return;
        }
        self.0.lock().unwrap().push(sql.0);
    }
}

impl Statements {
    /// Runs `fut` with statement logging on; the statements it ran.
    async fn of<T>(fut: impl std::future::Future<Output = T>) -> (T, Vec<String>) {
        use tracing_subscriber::layer::SubscriberExt;
        let seen = Statements::default();
        let subscriber =
            tracing_subscriber::registry().with(tracing_subscriber::Layer::with_filter(
                seen.clone(),
                tracing_subscriber::filter::Targets::new()
                    .with_target("sqlx::query", tracing::Level::TRACE),
            ));
        let _guard = tracing::subscriber::set_default(subscriber);
        let out = fut.await;
        let stmts = seen.0.lock().unwrap().clone();
        (out, stmts)
    }
}

fn settings_reads(stmts: &[String]) -> usize {
    stmts
        .iter()
        .filter(|s| s.contains("settings -> 'sheets'"))
        .count()
}

#[tokio::test]
async fn a_tile_run_reads_the_workspace_settings_once() {
    let f = fixture().await;
    let wb = f.standard().await;
    let ((s, v), stmts) = Statements::of(f.tile(wb, "t4", &f.a_tok)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    eprintln!("tile run: {} statements", stmts.len());
    assert!(
        !stmts.is_empty(),
        "no statement was seen: the counter is broken"
    );
    assert_eq!(settings_reads(&stmts), 1, "{stmts:#?}");
}

#[tokio::test]
async fn a_route_run_reads_the_workspace_settings_once() {
    let f = fixture().await;
    let wb = f.standard().await;
    let ((s, v), stmts) = Statements::of(f.run(wb, "t4", &f.a_tok, json!({ "session": "" }))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    eprintln!("route run: {} statements", stmts.len());
    assert_eq!(settings_reads(&stmts), 1, "{stmts:#?}");
}

#[tokio::test]
async fn a_settings_change_between_two_tile_runs_applies_to_the_second() {
    let f = fixture().await;
    let wb = f.standard().await;
    let (s, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let first = f.engine.viz_calls();
    assert_eq!(first.len(), 1);
    // `max_rows + 1`, capped at Explore's ceiling.
    assert_eq!(first[0].max_rows, 10_000);
    egret_sheets::settings::set(
        &f.db,
        egret_core::WorkspaceId(f.ws),
        &[("viz_max_rows".to_string(), json!(100))],
    )
    .await
    .unwrap();
    let (s, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let calls = f.engine.viz_calls();
    assert_eq!(calls.len(), 2, "the second run must not reuse the first");
    assert_eq!(calls[1].max_rows, 101);
}

/// A tile run polled by hand while the clock is paused.
struct Driven<'a> {
    fut: std::pin::Pin<Box<dyn std::future::Future<Output = (StatusCode, Value)> + 'a>>,
    out: Option<(StatusCode, Value)>,
}

impl<'a> Driven<'a> {
    fn new(fut: impl std::future::Future<Output = (StatusCode, Value)> + 'a) -> Self {
        Self {
            fut: Box::pin(fut),
            out: None,
        }
    }
    fn finished(&self) -> bool {
        self.out.is_some()
    }
    /// Polls the run once, then sleeps 1 ms. With the clock paused, an idle runtime jumps to
    /// the next timer, also while it waits on the database: this sleep is always the nearest,
    /// so the clock creeps instead of leaping to the run's own timers (the tests pause it only
    /// once the run waits for a slot, so little database work runs on the paused clock).
    /// (A `yield_now` loop never idles, but then tokio fires no timer at all, even after
    /// `advance`.)
    async fn step(&mut self) {
        if self.out.is_none() {
            if let std::task::Poll::Ready(v) = futures_util::poll!(self.fut.as_mut()) {
                self.out = Some(v);
            }
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    /// Steps until `done` holds (or the run finished).
    async fn until(&mut self, what: &str, mut done: impl FnMut() -> bool) {
        let start = std::time::Instant::now();
        while !self.finished() && !done() {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "timed out waiting until {what}"
            );
            self.step().await;
        }
    }
}

#[tokio::test]
async fn a_tile_answers_within_55_seconds() {
    // 4 of the viewer's slots are busy for 40 s; the tile's engine run then hangs. Slot wait and
    // engine time share one budget, so the tile answers at 55 s with a timeout, the engine was
    // told the 15 s left, and the slot is free again.
    let f = fixture().await;
    let wb = f.standard().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.gate.lock().unwrap() = Some(gate.clone());
    let busy: Vec<_> = (0..4).map(|_| f.viz.try_slot(f.a).expect("slot")).collect();
    let mut tile = Driven::new(f.tile(wb, "t4", &f.a_tok));
    let viz = f.viz.clone();
    tile.until("the tile waits for a slot", || viz.waiting() == 1)
        .await;
    // Paused only now: its database work before the wait ran on the real clock.
    tokio::time::pause();
    assert!(!tile.finished(), "the tile did not wait: {:?}", tile.out);
    tokio::time::advance(Duration::from_secs(40)).await;
    drop(busy);
    let engine = f.engine.clone();
    tile.until("the run reaches the engine", || {
        engine.in_flight.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(!tile.finished(), "{:?}", tile.out);
    let call = f.engine.viz_calls().pop().expect("a viz call");
    // The budget began before the 40 s passed, so at most 15 s of it are left, however far the
    // clock crept while the run waited on the database.
    assert!(
        call.timeout > Duration::ZERO && call.timeout <= Duration::from_secs(15),
        "the engine was told {:?}",
        call.timeout
    );
    // The run on the engine ends with the budget. No database work comes in between, so the clock
    // does not creep here; it may again until the answer.
    tokio::time::advance(call.timeout).await;
    let due = tokio::time::Instant::now();
    let viz = f.viz.clone();
    let all_free = || {
        let slots: Vec<_> = (0..4).filter_map(|_| viz.try_slot(f.a)).collect();
        slots.len() == 4
    };
    tile.until("the run gives its slot back", all_free).await;
    assert!(
        due.elapsed() < Duration::from_millis(500),
        "it held the slot for {:?} more",
        due.elapsed()
    );
    tile.until("the tile answers", || false).await;
    let (s, v) = tile.out.take().unwrap();
    assert_eq!(s, StatusCode::IM_A_TEAPOT, "{v}");
    assert!(v["msg"].as_str().unwrap().contains("took more than"), "{v}");
    // The run is gone: every slot is the viewer's again.
    let again: Vec<_> = (0..4).filter_map(|_| f.viz.try_slot(f.a)).collect();
    assert_eq!(again.len(), 4, "a slot was kept after the timeout");
}

#[tokio::test]
async fn a_tile_whose_budget_ends_while_it_waits_for_a_slot_is_too_busy() {
    let f = fixture().await;
    let wb = f.standard().await;
    let busy: Vec<_> = (0..4).map(|_| f.viz.try_slot(f.a).expect("slot")).collect();
    let t0 = tokio::time::Instant::now();
    let mut tile = Driven::new(f.tile(wb, "t4", &f.a_tok));
    let viz = f.viz.clone();
    tile.until("the tile waits for a slot", || viz.waiting() == 1)
        .await;
    // Paused only now: its database work before the wait ran on the real clock.
    tokio::time::pause();
    let paused = tokio::time::Instant::now();
    assert!(!tile.finished(), "{:?}", tile.out);
    // To 54 s after a moment before the budget began, however long the run took to get here.
    tokio::time::advance(Duration::from_secs(54).saturating_sub(t0.elapsed())).await;
    for _ in 0..50 {
        tile.step().await;
    }
    assert!(
        !tile.finished(),
        "the tile gave up before 55 s: {:?}",
        tile.out
    );
    // To 55 s after the pause: the budget began before it, so it is over. No database work comes
    // before the end of the wait, so the clock does not creep until then.
    tokio::time::advance(Duration::from_secs(55).saturating_sub(paused.elapsed())).await;
    let due = tokio::time::Instant::now();
    tile.until("the wait ends", || viz.waiting() == 0).await;
    assert!(
        due.elapsed() < Duration::from_millis(500),
        "it waited on for {:?}",
        due.elapsed()
    );
    tile.until("the tile answers", || false).await;
    let (s, v) = tile.out.take().unwrap();
    assert_eq!(s, StatusCode::IM_A_TEAPOT, "{v}");
    assert!(
        v["msg"].as_str().unwrap().starts_with("Too many charts"),
        "{v}"
    );
    assert_eq!(viz.waiting(), 0);
    assert!(f.engine.viz_calls().is_empty());
    drop(busy);
}

#[tokio::test]
async fn a_tile_whose_describe_hangs_still_answers_at_55_seconds() {
    // The engine run has its own timeout; a stage before it (here the describe, which has
    // none) is bounded only by the tile's budget, and the slot it holds is freed then.
    let f = fixture().await;
    let wb = f.standard().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.describe_gate.lock().unwrap() = Some(gate.clone());
    let mut tile = Driven::new(f.tile(wb, "t4", &f.a_tok));
    let engine = f.engine.clone();
    tile.until("the describe hangs", || {
        engine.describing.load(Ordering::SeqCst) == 1
    })
    .await;
    // The budget started before the pause (on the real clock), so it ends within 55 s of it.
    tokio::time::pause();
    assert!(!tile.finished(), "{:?}", tile.out);
    let held: Vec<_> = (0..4).filter_map(|_| f.viz.try_slot(f.a)).collect();
    assert_eq!(held.len(), 3, "the run holds one slot");
    drop(held);
    tokio::time::advance(Duration::from_secs(55)).await;
    // Without the tile's own deadline the run waits on the describe for ever. The slot is free
    // the moment it stops, before any database work makes the clock creep.
    let due = tokio::time::Instant::now();
    let viz = f.viz.clone();
    let all_free = || {
        let slots: Vec<_> = (0..4).filter_map(|_| viz.try_slot(f.a)).collect();
        slots.len() == 4
    };
    tile.until("the run gives its slot back", all_free).await;
    assert!(
        due.elapsed() < Duration::from_millis(500),
        "it held the slot for {:?} more",
        due.elapsed()
    );
    tile.until("the tile answers", || false).await;
    let (s, v) = tile.out.take().unwrap();
    assert_eq!(s, StatusCode::IM_A_TEAPOT, "{v}");
    assert!(v["msg"].as_str().unwrap().contains("took more than"), "{v}");
    let again: Vec<_> = (0..4).filter_map(|_| f.viz.try_slot(f.a)).collect();
    assert_eq!(again.len(), 4, "a slot was kept after the timeout");
    assert!(f.engine.viz_calls().is_empty());
}

#[tokio::test]
async fn a_tile_dropped_at_the_engine_frees_its_slot() {
    // The client went away (its request future is dropped) while the run was at the engine.
    let f = fixture().await;
    let wb = f.standard().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *f.engine.gate.lock().unwrap() = Some(gate.clone());
    let mut tile = Driven::new(f.tile(wb, "t4", &f.a_tok));
    let engine = f.engine.clone();
    tile.until("the run reaches the engine", || {
        engine.in_flight.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(!tile.finished(), "{:?}", tile.out);
    let held: Vec<_> = (0..4).filter_map(|_| f.viz.try_slot(f.a)).collect();
    assert_eq!(held.len(), 3, "the run holds one slot");
    drop(held);
    drop(tile);
    let again: Vec<_> = (0..4).filter_map(|_| f.viz.try_slot(f.a)).collect();
    assert_eq!(again.len(), 4, "the dropped run kept its slot");
}

#[tokio::test]
async fn a_tile_dropped_while_it_waits_for_a_slot_leaves_no_waiting_place() {
    let f = fixture().await;
    let wb = f.standard().await;
    let busy: Vec<_> = (0..4).map(|_| f.viz.try_slot(f.a).expect("slot")).collect();
    let mut tile = Driven::new(f.tile(wb, "t4", &f.a_tok));
    let viz = f.viz.clone();
    tile.until("the tile waits for a slot", || viz.waiting() == 1)
        .await;
    assert!(!tile.finished(), "{:?}", tile.out);
    drop(tile);
    assert_eq!(viz.waiting(), 0, "the dropped tile still counts as waiting");
    drop(busy);
    let again: Vec<_> = (0..4).filter_map(|_| f.viz.try_slot(f.a)).collect();
    assert_eq!(again.len(), 4, "a slot was taken by a tile that is gone");
    assert!(f.engine.viz_calls().is_empty());
}

// ── G5 T1: a card keeps its chart wherever the chart is moved ───────────────────────────────

/// A write to workbook `wb` as the owner, over its current revision.
async fn write(f: &Fixture, method: &str, wb: Uuid, path: &str, body: Value) {
    let send = |method: String, path: String, rev: Option<String>, body: Body| {
        let mut req = Request::builder()
            .method(method.as_str())
            .uri(format!("/v1/ws/{}/sheets/{wb}{path}", f.slug))
            .header("Cookie", format!("egret_session={}", f.owner_tok))
            .header("content-type", "application/json");
        if let Some(rev) = rev {
            req = req.header("If-Match", rev);
        }
        f.app.clone().oneshot(req.body(body).unwrap())
    };
    let read = send("GET".into(), String::new(), None, Body::empty())
        .await
        .unwrap();
    let rev = read.headers()["etag"].to_str().unwrap().to_string();
    let body = Body::from(body.to_string());
    let resp = send(method.into(), path.into(), Some(rev), body)
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 24)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
}

#[tokio::test]
async fn a_card_survives_every_move_of_its_chart() {
    let f = fixture().await;
    let wb = f.standard().await;
    let answer = |v: &Value| (v["columns"].clone(), v["rows"].clone());
    let (s, v) = f.tile(wb, "t4", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let from_table = answer(&v);

    // The upgrade keeps the key of the chart tab as the object's id. A second chart reads cells
    // of its home sheet.
    let (_, v) = f
        .req("GET", &f.slug, &format!("/{wb}"), &f.owner_tok, None)
        .await;
    let old = serde_json::from_value(v["doc"].clone()).unwrap();
    let mut doc = serde_json::to_value(egret_sheets::doc::upgrade(old)).unwrap();
    let sheet = |key: &str, objects: Value| {
        json!({ "key": key, "name": key, "kind": "sheet", "columns": [], "order": [],
                "frozen": { "columns": 0 }, "sort": [], "filters": [], "objects": objects })
    };
    let cells = json!({ "range": { "tab": "home", "headers": true,
                                   "range": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 } } });
    let over_cells = json!({ "type": "chart", "id": "r1", "name": "Cells",
        "anchor": { "r": 5, "c": 5 }, "px": { "w": 480, "h": 300 },
        "viz": viz_json(cells, "bar", spec(json!(["sum:amount"]), json!(["name"])), json!([])) });
    let tabs = doc["tabs"].as_array_mut().unwrap();
    tabs.push(sheet("home", json!([over_cells])));
    tabs.push(sheet("other", json!([])));
    sqlx::query("UPDATE sheets.workbook_versions SET doc = $2 WHERE workbook_id = $1")
        .bind(wb)
        .bind(&doc)
        .execute(&f.db.pool)
        .await
        .expect("write the upgraded document");
    let typed = json!({ "ops": [{ "op": "set_range", "r": 0, "c": 0,
        "inputs": [["name", "amount"], ["a", "1"], ["b", "2"]] }] });
    write(&f, "POST", wb, "/tabs/home/cells", typed).await;
    let (s, v) = f.tile(wb, "r1", &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let from_cells = answer(&v);
    assert_eq!(from_cells.1.as_array().unwrap().len(), 2, "{v}");

    let same = async |when: &str| {
        for (id, want) in [("t4", &from_table), ("r1", &from_cells)] {
            let (s, v) = f.check(wb, id, &f.a_tok).await;
            assert_eq!(s, StatusCode::OK, "check {id} {when}: {v}");
            let (s, v) = f.tile(wb, id, &f.a_tok).await;
            assert_eq!(s, StatusCode::OK, "run {id} {when}: {v}");
            assert_eq!(&answer(&v), want, "{id} {when}");
        }
    };
    same("after the upgrade").await;
    for id in ["t4", "r1"] {
        let (_, v) = f
            .req("GET", &f.slug, &format!("/{wb}"), &f.owner_tok, None)
            .await;
        let start = v["doc"].clone();
        let has = |t: &Value| {
            t["objects"]
                .as_array()
                .is_some_and(|l| l.iter().any(|o| o["id"] == id))
        };
        let tabs = start["tabs"].as_array().unwrap();
        let host = tabs.iter().find(|t| has(t)).expect("its sheet")["key"].clone();
        let host = host.as_str().unwrap();
        let step = |from: &str, to: &str| {
            json!({ "ops": [{ "op": "object_move", "id": id, "tab": from, "to_tab": to,
                              "anchor": { "r": 9, "c": 9 } }] })
        };
        write(
            &f,
            "POST",
            wb,
            &format!("/tabs/{host}/cells"),
            step(host, "other"),
        )
        .await;
        same("on another sheet").await;
        write(&f, "POST", wb, "/tabs/other/cells", step("other", host)).await;

        // One save moves it to its own sheet, one moves it back.
        let mut own = start.clone();
        let mut chart = Value::Null;
        for t in own["tabs"].as_array_mut().unwrap() {
            if let Some(list) = t.get_mut("objects").and_then(Value::as_array_mut) {
                if let Some(at) = list.iter().position(|o| o["id"] == id) {
                    chart = list.remove(at);
                }
            }
        }
        chart["home"] = json!({ "tab": host, "anchor": chart["anchor"] });
        chart["fill_sheet"] = json!(true);
        own["tabs"]
            .as_array_mut()
            .unwrap()
            .push(sheet("own", json!([chart])));
        write(&f, "PUT", wb, "", json!({ "doc": own })).await;
        same("on its own sheet").await;
        write(&f, "PUT", wb, "", json!({ "doc": start })).await;
        same("back home").await;
    }
}

/// The cells of a range chart move, go and come back: its tile shows the same rows, says that the
/// source is gone, and shows them again.
#[tokio::test]
async fn a_card_follows_the_cells_of_its_chart() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sheet = |key: &str, objects: Value| {
        json!({ "key": key, "name": key, "kind": "sheet", "columns": [], "order": [],
                "frozen": { "columns": 0 }, "sort": [], "filters": [], "objects": objects })
    };
    let cells = json!({ "range": { "tab": "data", "headers": true,
                                   "range": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 } } });
    let chart = json!({ "type": "chart", "id": "r1", "name": "Cells",
        "anchor": { "r": 0, "c": 0 }, "px": { "w": 480, "h": 300 }, "fill_sheet": true,
        "home": { "tab": "data", "anchor": { "r": 9, "c": 9 } },
        "viz": viz_json(cells, "bar", spec(json!(["sum:amount"]), json!(["name"])), json!([])) });
    let doc = json!({ "schema": 2, "active_tab": "data",
                      "tabs": [sheet("data", json!([])), sheet("own", json!([chart]))] });
    sqlx::query("UPDATE sheets.workbook_versions SET doc = $2 WHERE workbook_id = $1")
        .bind(wb)
        .bind(&doc)
        .execute(&f.db.pool)
        .await
        .expect("write the document");
    let cells = |ops: Value| json!({ "ops": ops });
    let path = "/tabs/data/cells";
    let typed = json!([{ "op": "set_range", "r": 0, "c": 0,
        "inputs": [["name", "amount"], ["a", "1"], ["b", "2"]] }]);
    write(&f, "POST", wb, path, cells(typed)).await;
    let rows = async |when: &str| {
        let (s, v) = f.tile(wb, "r1", &f.a_tok).await;
        assert_eq!(s, StatusCode::OK, "{when}: {v}");
        v["rows"].clone()
    };
    let start = rows("at the start").await;
    assert_eq!(start.as_array().unwrap().len(), 2, "{start}");

    let insert = json!([{ "op": "insert_rows", "at": 0, "count": 3 }]);
    write(&f, "POST", wb, path, cells(insert)).await;
    assert_eq!(rows("below new rows").await, start);

    // The sheet under another name: the chart holds its key.
    let read = async || {
        f.req("GET", &f.slug, &format!("/{wb}"), &f.owner_tok, None)
            .await
            .1["doc"]
            .clone()
    };
    let mut doc = read().await;
    doc["tabs"][0]["name"] = json!("Numbers");
    write(&f, "PUT", wb, "", json!({ "doc": doc })).await;
    let insert = json!([{ "op": "insert_cols", "at": 0, "count": 1 }]);
    write(&f, "POST", wb, path, cells(insert)).await;
    assert_eq!(rows("in a renamed sheet").await, start);

    // Cut and pasted elsewhere, back and forth. Whoever has the workbook open is told to read the
    // document again when the chart reads other cells now, and only then.
    let revs = async || {
        sqlx::query_as::<_, (i64, i64)>("SELECT rev, doc_rev FROM sheets.workbooks WHERE id = $1")
            .bind(wb)
            .fetch_one(&f.db.pool)
            .await
            .unwrap()
    };
    let cut = |r0: u32, c0: u32, r: u32, c: u32| {
        json!([{ "op": "move", "dst": { "r": r, "c": c }, "src": { "tab": "data",
            "range": { "r0": r0, "c0": c0, "r1": r0 + 2, "c1": c0 + 1 } } }])
    };
    write(&f, "POST", wb, path, cells(cut(3, 1, 20, 4))).await;
    assert_eq!(rows("after a cut").await, start);
    let (rev, doc_rev) = revs().await;
    assert_eq!(rev, doc_rev);
    write(&f, "POST", wb, path, cells(cut(50, 0, 60, 0))).await;
    assert_eq!(revs().await, (rev + 1, doc_rev));
    write(&f, "POST", wb, path, cells(cut(20, 4, 3, 1))).await;

    let all = json!([{ "op": "delete_rows", "at": 3, "count": 3 }]);
    write(&f, "POST", wb, path, cells(all)).await;
    let (s, v) = f.tile(wb, "r1", &f.a_tok).await;
    assert_eq!(s, StatusCode::IM_A_TEAPOT, "{v}");
    assert_eq!(
        v["msg"],
        "The cells this chart uses were deleted. Pick another source."
    );
    let session = f.session(wb, "data", &f.owner_tok).await;
    let (s, v) = f.run_saved(wb, "r1", &f.owner_tok, &session).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "viz_source_missing", "{v}");

    // The workbook still saves, also without the sheet the cells were on; other fields of the
    // source are still checked.
    let kept = read().await;
    let mut doc = kept.clone();
    doc["tabs"].as_array_mut().unwrap().remove(0);
    doc["active_tab"] = json!("own");
    write(&f, "PUT", wb, "", json!({ "doc": doc })).await;
    let (s, v) = f.tile(wb, "r1", &f.a_tok).await;
    assert_eq!(s, StatusCode::IM_A_TEAPOT, "{v}");
}
