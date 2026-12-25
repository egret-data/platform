//! S3 B3 — the exit matrix on a live Trino, as two users (spec §11), and the pivot timing.
//!
//! Skipped, with the reason printed, unless `EGRET_TRINO_URL` is set (for example
//! `http://172.21.0.6:8080`, the demo Trino). Run one test at a time:
//!
//! `EGRET_TRINO_URL=http://… cargo test -p egret-sheets --test s3_pivot_live -- --test-threads=1 --nocapture`
//!
//! What it does, through the real route (`POST …/viz/run`, real `CedarPdp`, DB-gated on
//! `egret_test`):
//!  - seeds `s3_orders_base` (60,000 rows: DECIMAL `amount`, NULL regions, 730 days of dates,
//!    status, a calc-error source `qty`, an email) and a `SECURITY INVOKER` view `s3_orders`
//!    that applies a different row filter to each Trino user and masks `email` for one of them.
//!    The view stands in for the engine's policy: egret must run the pivot as the viewer and
//!    return exactly what the engine returns to that viewer.
//!  - runs each exit-matrix row as two users and compares the grand total and every subtotal to
//!    direct SQL run as the same Trino user, as text.
//!  - `EGRET_TRINO_CATALOG` (default `iceberg`; the demo Trino has `memory`) holds the seed.
//!
//! The demo Trino has no Iceberg catalog, so the source is read unpinned (empty session): the
//! snapshot pins are covered by `s3_viz_run` with a recording engine.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

// ── Trino over HTTP (curl keeps the dev-dependencies as they are) ────────────

type Rows = Vec<Vec<Value>>;

fn trino(url: &str, user: &str, sql: &str) -> Result<(Vec<(String, String)>, Rows), String> {
    let mut next = format!("{url}/v1/statement");
    let mut first = true;
    let mut cols: Vec<(String, String)> = Vec::new();
    let mut rows: Rows = Vec::new();
    loop {
        let mut cmd = Command::new("curl");
        cmd.args(["-sS", "-m", "600", "-H", &format!("X-Trino-User: {user}")]);
        cmd.args(["-H", "X-Trino-Source: egret-live-test"]);
        if first {
            cmd.args(["--data-binary", sql]);
        }
        cmd.arg(&next);
        let out = cmd.output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let v: Value = serde_json::from_slice(&out.stdout)
            .map_err(|e| format!("{e}: {}", String::from_utf8_lossy(&out.stdout)))?;
        if let Some(e) = v.get("error") {
            return Err(e["message"].as_str().unwrap_or("error").to_string());
        }
        if cols.is_empty() {
            if let Some(c) = v["columns"].as_array() {
                cols = c
                    .iter()
                    .map(|c| {
                        (
                            c["name"].as_str().unwrap_or_default().to_string(),
                            c["type"].as_str().unwrap_or_default().to_string(),
                        )
                    })
                    .collect();
            }
        }
        if let Some(d) = v["data"].as_array() {
            rows.extend(d.iter().map(|r| r.as_array().cloned().unwrap_or_default()));
        }
        match v["nextUri"].as_str() {
            Some(u) => {
                next = u.to_string();
                first = false;
            }
            None => return Ok((cols, rows)),
        }
    }
}

fn inline(sql: &str, params: &[Param]) -> String {
    let mut it = params.iter();
    let mut out = String::new();
    let mut quoted = false;
    for ch in sql.chars() {
        match ch {
            '\'' => {
                quoted = !quoted;
                out.push(ch);
            }
            '?' if !quoted => {
                out.push_str(&match it.next().expect("a parameter per placeholder") {
                    Param::Null => "NULL".into(),
                    Param::Bool(b) => b.to_string(),
                    Param::I64(n) => n.to_string(),
                    Param::F64(f) => format!("DOUBLE '{f}'"),
                    Param::Decimal(d) => format!("DECIMAL '{d}'"),
                    Param::Str(s) => format!("'{}'", s.replace('\'', "''")),
                    Param::Date(d) => format!("DATE '{d}'"),
                    Param::Timestamp(t) => format!("TIMESTAMP '{t}'"),
                })
            }
            _ => out.push(ch),
        }
    }
    assert!(it.next().is_none(), "more parameters than placeholders");
    out
}

/// The engine port over a real Trino: each viewer is a Trino user, so the engine's own policy
/// (here an INVOKER view) applies to what they run.
struct LiveEngine {
    url: Mutex<String>,
    users: Mutex<HashMap<Uuid, String>>,
    queries: AtomicI64,
}

impl LiveEngine {
    fn new(url: &str) -> Self {
        Self {
            url: Mutex::new(url.to_string()),
            users: Mutex::new(HashMap::new()),
            queries: AtomicI64::new(0),
        }
    }
    fn user(&self, id: Uuid) -> String {
        self.users
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "live_nobody".into())
    }
    async fn go(&self, user: String, sql: String) -> Result<(Vec<(String, String)>, Rows), Error> {
        self.queries.fetch_add(1, Ordering::SeqCst);
        let url = self.url.lock().unwrap().clone();
        tokio::task::spawn_blocking(move || trino(&url, &user, &sql))
            .await
            .map_err(|e| Error::Internal(anyhow::anyhow!(e.to_string())))?
            .map_err(|e| {
                eprintln!("engine error: {e}");
                Error::Internal(anyhow::anyhow!(e))
            })
    }
}

#[async_trait::async_trait]
impl QueryExecPort for LiveEngine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        let (cols, _) = self
            .go(
                self.user(principal.0),
                format!("SELECT * FROM ({sql}) AS d LIMIT 0"),
            )
            .await?;
        Ok(cols
            .into_iter()
            .map(|(name, ty)| ColumnMeta { name, ty })
            .collect())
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
        let (cols, mut rows) = self.go(self.user(principal.0), inline(sql, params)).await?;
        let truncated = rows.len() > limits.max_rows;
        rows.truncate(limits.max_rows);
        Ok(TabularResult {
            columns: cols
                .into_iter()
                .map(|(name, ty)| ColumnMeta { name, ty })
                .collect(),
            row_count: rows.len() as u64,
            rows,
            truncated,
            ..Default::default()
        })
    }
}

// ── the seed ────────────────────────────────────────────────────────────────

fn base_url() -> Option<String> {
    std::env::var("EGRET_TRINO_URL")
        .ok()
        .filter(|u| !u.is_empty())
}

fn catalog() -> String {
    std::env::var("EGRET_TRINO_CATALOG").unwrap_or_else(|_| "iceberg".into())
}

const SCHEMA: &str = "s3_live";

fn orders() -> String {
    format!("{}.{SCHEMA}.s3_orders", catalog())
}

/// Users the view knows: `live_a` sees east and north with real emails, `live_b` sees west,
/// south and the rows with no region, with emails masked; `live_owner` sees everything.
fn seed(url: &str) {
    let c = catalog();
    let run = |sql: &str| {
        trino(url, "live_owner", sql).unwrap_or_else(|e| panic!("seed failed: {e}\n{sql}"));
    };
    run(&format!("CREATE SCHEMA IF NOT EXISTS {c}.{SCHEMA}"));
    let have = trino(
        url,
        "live_owner",
        &format!("SELECT count(*) FROM {c}.{SCHEMA}.s3_orders_base"),
    );
    if matches!(&have, Ok((_, r)) if r[0][0] == json!(60000)) {
        return;
    }
    run(&format!("DROP VIEW IF EXISTS {c}.{SCHEMA}.s3_orders"));
    run(&format!("DROP TABLE IF EXISTS {c}.{SCHEMA}.s3_orders_base"));
    run(&format!(
        "CREATE TABLE {c}.{SCHEMA}.s3_orders_base AS \
         SELECT id, \
           CASE id % 6 WHEN 0 THEN NULL WHEN 1 THEN 'east' WHEN 2 THEN 'west' \
                       WHEN 3 THEN 'north' WHEN 4 THEN 'south' ELSE 'east' END AS region, \
           CASE (id / 7) % 4 WHEN 0 THEN 'open' WHEN 1 THEN 'paid' WHEN 2 THEN 'shipped' \
                       ELSE 'void' END AS status, \
           date_add('day', CAST(id % 730 AS integer), DATE '2024-01-01') AS order_date, \
           CAST((id % 97) * 0.5 AS decimal(12, 2)) AS amount, \
           CAST(CASE id % 5 WHEN 0 THEN 0 WHEN 1 THEN 1 WHEN 2 THEN 2 WHEN 3 THEN 4 ELSE 5 END \
                AS integer) AS qty, \
           'user' || CAST(id % 500 AS varchar) || '@x.test' AS email, \
           CAST(id % 1000 AS bigint) AS customer \
         FROM (SELECT x * 10 + y AS id FROM UNNEST(sequence(0, 5999)) AS a(x) \
               CROSS JOIN UNNEST(sequence(1, 10)) AS b(y)) AS t"
    ));
    run(&format!(
        "CREATE VIEW {c}.{SCHEMA}.s3_orders SECURITY INVOKER AS \
         SELECT id, region, status, order_date, amount, qty, \
                CASE WHEN current_user = 'live_b' THEN 'masked' ELSE email END AS email, \
                customer \
         FROM {c}.{SCHEMA}.s3_orders_base \
         WHERE current_user = 'live_owner' \
            OR (current_user = 'live_a' AND region IN ('east', 'north')) \
            OR (current_user = 'live_b' AND (region IN ('west', 'south') OR region IS NULL))"
    ));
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
    other_slug: String,
    other_tok: String,
    engine: Arc<LiveEngine>,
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
    let (ws, slug) = seed_workspace(&db, owner).await;
    let (ws2, other_slug) = seed_workspace(&db, stranger).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, a, "ws_viewer").await;
    add_member(&db, ws, b, "ws_viewer").await;
    let role = no_sheet_role(&db).await;
    add_member(&db, ws, noread, &role).await;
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
    let engine = Arc::new(LiveEngine::new(""));
    engine.users.lock().unwrap().extend([
        (owner, "live_owner".to_string()),
        (a, "live_a".to_string()),
        (b, "live_b".to_string()),
    ]);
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

    fn data_tab_in(
        &self,
        key: &str,
        name: &str,
        db: Uuid,
        calculated: Value,
        columns: Value,
        at: (&str, &str, &str),
    ) -> Value {
        json!({ "key": key, "name": name, "kind": "data",
                "source": { "type": "table", "database_id": db, "catalog": at.0,
                            "schema": at.1, "table": at.2 },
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

// ── the exit matrix ─────────────────────────────────────────────────────────

struct Case {
    name: &'static str,
    /// (field id, the same expression in direct SQL)
    dims: Vec<(&'static str, &'static str)>,
    temporal: Value,
    /// (metric token, the same aggregate in direct SQL)
    metrics: Vec<(&'static str, &'static str)>,
    filters: Value,
    where_sql: &'static str,
    /// (calc field id, direct SQL condition that is an error row)
    probes: Vec<(&'static str, &'static str)>,
}

fn pivot_spec(case: &Case) -> Value {
    let dims: Vec<&str> = case.dims.iter().map(|d| d.0).collect();
    let metrics: Vec<&str> = case.metrics.iter().map(|m| m.0).collect();
    json!({ "metrics": metrics, "dimensions": dims, "columns": [], "filters": [],
            "orderby": [], "row_limit": 10000,
            "rollup_groups": dims.iter().map(|d| vec![*d]).collect::<Vec<_>>(),
            "temporal_units": case.temporal })
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "sum of DECIMAL, rows × columns",
            dims: vec![("region", "region"), ("status", "status")],
            temporal: json!({}),
            metrics: vec![("sum:amount", "sum(amount)"), ("count:*", "count(*)")],
            filters: json!([]),
            where_sql: "true",
            probes: vec![],
        },
        Case {
            name: "sum of a calc column, errors left out",
            dims: vec![("status", "status")],
            temporal: json!({}),
            metrics: vec![
                ("sum:c_net", "sum(CAST(amount AS double) * 2)"),
                ("sum:c_ratio", "sum(100e0 / nullif(qty, 0))"),
            ],
            filters: json!([]),
            where_sql: "true",
            probes: vec![("c_ratio", "qty = 0")],
        },
        Case {
            name: "count distinct",
            dims: vec![("region", "region")],
            temporal: json!({}),
            metrics: vec![("count_distinct:customer", "count(DISTINCT customer)")],
            filters: json!([]),
            where_sql: "true",
            probes: vec![],
        },
        Case {
            name: "date grouping by month",
            dims: vec![
                ("region", "region"),
                ("order_date", "date_trunc('month', order_date)"),
            ],
            temporal: json!({ "order_date": "month" }),
            metrics: vec![("sum:amount", "sum(amount)")],
            filters: json!([]),
            where_sql: "true",
            probes: vec![],
        },
        Case {
            name: "date grouping by ISO week",
            dims: vec![("order_date", "date_trunc('week', order_date)")],
            temporal: json!({ "order_date": "week" }),
            metrics: vec![("count:*", "count(*)"), ("sum:amount", "sum(amount)")],
            filters: json!([]),
            where_sql: "true",
            probes: vec![],
        },
        Case {
            name: "a filter",
            dims: vec![("region", "region")],
            temporal: json!({}),
            metrics: vec![("sum:amount", "sum(amount)")],
            filters: json!([{ "column": "status", "op": "eq", "values": ["paid"] }]),
            where_sql: "status = 'paid'",
            probes: vec![],
        },
        Case {
            name: "a masked column (both users get the engine's result)",
            dims: vec![("status", "status")],
            temporal: json!({}),
            metrics: vec![("count_distinct:email", "count(DISTINCT email)")],
            filters: json!([]),
            where_sql: "true",
            probes: vec![],
        },
    ]
}

/// The grand total of the first metric, as text, to prove the two users differ.
struct Checked {
    grand: Vec<String>,
    rows: usize,
}

async fn check(f: &Fixture, url: &str, case: &Case, wb: Uuid, user: &str, tok: &str) -> Checked {
    let draft = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        pivot_spec(case),
        case.filters.clone(),
    );
    let (s, v) = f
        .run(wb, "t2", tok, json!({ "session": "", "draft": draft }))
        .await;
    assert_eq!(s, StatusCode::OK, "{} as {user}: {v}", case.name);
    let names: Vec<String> = v["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect();
    let at = |n: &str| {
        names
            .iter()
            .position(|c| c == n)
            .unwrap_or_else(|| panic!("{} has no column {n}: {names:?}", case.name))
    };
    let grp: Vec<usize> = (0..case.dims.len())
        .map(|k| at(&format!("__grp_{k}")))
        .collect();
    let dim_at: Vec<usize> = case.dims.iter().map(|d| at(d.0)).collect();
    let met_at: Vec<usize> = case.metrics.iter().map(|m| at(m.0)).collect();
    let rows = v["rows"].as_array().unwrap();
    assert!(!rows.is_empty(), "{} as {user}: no rows", case.name);
    assert_eq!(v["truncated"], json!(false), "{} as {user}", case.name);

    // The direct SQL, once per grouping level, as the same Trino user.
    let mut levels: HashMap<Vec<usize>, BTreeMap<String, Vec<String>>> = HashMap::new();
    let mut seen: HashMap<Vec<usize>, usize> = HashMap::new();
    let mut grand: Vec<String> = Vec::new();
    for row in rows {
        let row = row.as_array().unwrap();
        let kept: Vec<usize> = (0..case.dims.len())
            .filter(|k| row[grp[*k]].as_i64() == Some(0))
            .collect();
        let expected = levels.entry(kept.clone()).or_insert_with(|| {
            let dims: Vec<&str> = kept.iter().map(|k| case.dims[*k].1).collect();
            let aggs: Vec<&str> = case.metrics.iter().map(|m| m.1).collect();
            let select: Vec<&str> = dims.iter().chain(aggs.iter()).copied().collect();
            let mut sql = format!(
                "SELECT {} FROM {} WHERE {}",
                select.join(", "),
                orders(),
                case.where_sql
            );
            if !dims.is_empty() {
                sql.push_str(&format!(" GROUP BY {}", dims.join(", ")));
            }
            let (_, direct) = trino(url, user, &sql).unwrap_or_else(|e| panic!("{e}\n{sql}"));
            direct
                .into_iter()
                .map(|r| {
                    let key = r[..dims.len()]
                        .iter()
                        .map(Value::to_string)
                        .collect::<Vec<_>>();
                    let vals = r[dims.len()..].iter().map(Value::to_string).collect();
                    (key.join("|"), vals)
                })
                .collect()
        });
        *seen.entry(kept.clone()).or_default() += 1;
        let key = kept
            .iter()
            .map(|k| row[dim_at[*k]].to_string())
            .collect::<Vec<_>>()
            .join("|");
        let want = expected.get(&key).unwrap_or_else(|| {
            panic!(
                "{} as {user}: no direct row for {key} at {kept:?}",
                case.name
            )
        });
        let got: Vec<String> = met_at.iter().map(|i| row[*i].to_string()).collect();
        assert_eq!(
            &got, want,
            "{} as {user}: {key} at level {kept:?}",
            case.name
        );
        if kept.is_empty() {
            grand = got;
        }
    }
    // Every group the engine has is in the answer: no subtotal is missing.
    for (kept, expected) in &levels {
        assert_eq!(
            seen[kept],
            expected.len(),
            "{} as {user}: level {kept:?}",
            case.name
        );
    }
    assert!(!grand.is_empty(), "{} as {user}: no grand total", case.name);
    assert_eq!(
        levels.len(),
        1 << case.dims.len(),
        "{} as {user}",
        case.name
    );

    // The error probes: the warning's count equals the direct count of error rows.
    for (field, cond) in &case.probes {
        let sql = format!(
            "SELECT count_if({cond}) FROM {} WHERE {}",
            orders(),
            case.where_sql
        );
        let (_, direct) = trino(url, user, &sql).unwrap();
        let want = direct[0][0].as_u64().unwrap();
        let got = v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["code"] == "calc_errors" && w["field"] == *field)
            .map(|w| w["count"].as_u64().unwrap())
            .unwrap_or(0);
        assert_eq!(got, want, "{} as {user}: probe count of {field}", case.name);
    }
    Checked {
        grand,
        rows: rows.len(),
    }
}

fn skip() -> Option<String> {
    let url = base_url();
    if url.is_none() {
        println!("SKIPPED s3_pivot_live: EGRET_TRINO_URL is not set (a Trino to seed and query)");
    }
    url
}

async fn live_fixture(url: &str) -> Fixture {
    let f = fixture().await;
    *f.engine.url.lock().unwrap() = url.to_string();
    f
}

#[tokio::test]
async fn the_exit_matrix_holds_for_two_users() {
    let Some(url) = skip() else { return };
    {
        let url = url.clone();
        tokio::task::spawn_blocking(move || seed(&url))
            .await
            .unwrap();
    }
    let f = live_fixture(&url).await;
    let calc = json!([
        { "id": "c_net", "name": "Net", "formula": "=[@amount]*2" },
        { "id": "c_ratio", "name": "Ratio", "formula": "=100/[@qty]" }
    ]);
    let src = ("", SCHEMA, "s3_orders");
    let cat = catalog();
    let wb = f
        .workbook(
            vec![f.data_tab_in(
                "t1",
                "Orders",
                f.database,
                calc,
                json!([]),
                (&cat, src.1, src.2),
            )],
            vec![Fixture::viz_tab("t2", "Pivot", "pivot", pivot_viz())],
        )
        .await;
    let mut totals: HashMap<&str, Vec<Vec<String>>> = HashMap::new();
    for case in cases() {
        let mut grands = Vec::new();
        for (user, tok) in [("live_a", &f.a_tok), ("live_b", &f.b_tok)] {
            let c = check(&f, &url, &case, wb, user, tok).await;
            println!(
                "OK  {:<58} {user}: {} rows, grand {:?}",
                case.name, c.rows, c.grand
            );
            grands.push(c.grand);
        }
        totals.insert(case.name, grands);
    }
    // The two users really see different data: the matrix is not vacuous.
    for case in ["sum of DECIMAL, rows × columns", "a filter"] {
        let g = &totals[case];
        assert_ne!(g[0], g[1], "{case}: both users got the same totals");
    }
    // The masked column: user b sees one masked value, user a sees real emails.
    let g = &totals["a masked column (both users get the engine's result)"];
    assert_eq!(g[1], vec!["1".to_string()], "masked for b");
    assert_ne!(g[0], g[1]);
}

// ── timing ──────────────────────────────────────────────────────────────────

/// 2 row dims × 1 column dim (a year), 2 values, on `tpch.sf1.orders` (1.5M rows, generated by
/// the connector, so nothing is seeded). Cold = the first run, warm = the next runs of a spec
/// that differs only in a no-op filter value (a cache miss, so the engine runs); the unchanged
/// re-run is the cache.
#[tokio::test]
async fn pivot_timing_on_a_large_table() {
    let Some(url) = skip() else { return };
    let f = live_fixture(&url).await;
    let wb = f
        .workbook(
            vec![f.data_tab_in(
                "t1",
                "Orders",
                f.database,
                json!([]),
                json!([]),
                ("tpch", "sf1", "orders"),
            )],
            vec![Fixture::viz_tab("t2", "Pivot", "pivot", pivot_viz())],
        )
        .await;
    let (_, n) = trino(&url, "live_a", "SELECT count(*) FROM tpch.sf1.orders").unwrap();
    let draft = |k: i64, metrics: Value| {
        viz_json(
            json!({ "tab": "t1" }),
            "pivot_table",
            json!({
                "metrics": metrics,
                "dimensions": ["orderstatus", "orderpriority", "orderdate"],
                "columns": [], "filters": [], "orderby": [], "row_limit": 10000,
                "rollup_groups": [["orderstatus"], ["orderpriority"], ["orderdate"]],
                "temporal_units": { "orderdate": "year" }
            }),
            json!([{ "column": "orderkey", "op": "ne", "values": [k.to_string()] }]),
        )
    };
    let mut times = Vec::new();
    for k in 0..6 {
        let t = Instant::now();
        let (s, v) = f
            .run(
                wb,
                "t2",
                &f.a_tok,
                json!({ "session": "", "draft": draft(-1 - k, json!(["sum:totalprice", "count:*"])) }),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        times.push((t.elapsed(), v["rows"].as_array().unwrap().len()));
    }
    let t = Instant::now();
    let (s, _) = f
        .run(
            wb,
            "t2",
            &f.a_tok,
            json!({ "session": "", "draft": draft(-6, json!(["sum:totalprice", "count:*"])) }),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let cached = t.elapsed();
    let mut warm: Vec<Duration> = times[1..].iter().map(|t| t.0).collect();
    warm.sort();
    println!(
        "TIMING rows={} result_rows={} cold={:?} warm_min={:?} warm_median={:?} warm_max={:?} cached_rerun={:?}",
        n[0][0], times[0].1, times[0].0, warm[0], warm[warm.len() / 2], warm[warm.len() - 1], cached
    );
    assert!(
        cached < Duration::from_millis(100),
        "cache re-run took {cached:?}"
    );
    // `count(DISTINCT)` under 8 grouping sets: informational. The demo Trino has a 307 MB
    // per-node limit and may refuse it (the answer is then the generic 500).
    let metrics = json!(["sum:totalprice", "count_distinct:custkey"]);
    let t = Instant::now();
    let (s, v) = f
        .run(
            wb,
            "t2",
            &f.a_tok,
            json!({ "session": "", "draft": draft(-7, metrics) }),
        )
        .await;
    let body = if s == StatusCode::OK {
        String::new()
    } else {
        v.to_string()
    };
    println!(
        "TIMING count_distinct status={s} took={:?} {body}",
        t.elapsed()
    );
}
