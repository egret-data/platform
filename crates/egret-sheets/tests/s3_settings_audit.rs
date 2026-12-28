//! S3 B8 — `sheets.viz_max_rows`, audit of pivot/chart tabs, and the workbook dashboards list
//! (spec 2026-12-23-r5-sheets-s3-design.md §6.2, §7.3, §7.4). DB-gated on `egret_test`; a real
//! `CedarPdp`, a fake engine that records each statement's `Limits`, and the audit receiver.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::settings;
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
    max_rows: usize,
}

#[derive(Clone)]
enum Answer {
    Rows(TabularResult),
    Fail(String),
}

struct FakeEngine {
    log: Mutex<Vec<Call>>,
    /// What a viz statement answers, per viewer; `default` otherwise.
    answers: Mutex<HashMap<Uuid, Answer>>,
    default: Mutex<Answer>,
    describe_cols: Mutex<Vec<ColumnMeta>>,
    /// Viewers whose describe is refused (`Error::Forbidden`).
    forbid_describe: Mutex<Vec<Uuid>>,
    delay: Mutex<Duration>,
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
            delay: Mutex::new(Duration::ZERO),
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
        });
        if self.forbid_describe.lock().unwrap().contains(&principal.0) {
            return Err(Error::Forbidden);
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
        let delay = *self.delay.lock().unwrap();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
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

struct Fixture {
    app: Router,
    db: Db,
    ws: Uuid,
    slug: String,
    database: Uuid,
    owner_tok: String,
    admin_tok: String,
    a: Uuid,
    a_tok: String,
    engine: Arc<FakeEngine>,
    sessions: SessionService,
    /// Holds a role with `sheet:read` only.
    sheets_only_tok: String,
    /// Holds a role with `dashboard:read` only.
    dash_only_tok: String,
    audit_rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>,
}

async fn fixture() -> Fixture {
    fixture_with(|pdp| pdp).await
}

/// `wrap` decorates the PDP the routes use.
async fn fixture_with(
    wrap: impl FnOnce(Arc<dyn egret_core::authz::Pdp>) -> Arc<dyn egret_core::authz::Pdp>,
) -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let admin = seed_user(&db).await;
    let a = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, admin, "ws_admin").await;
    add_member(&db, ws, a, "ws_viewer").await;
    // Custom roles exist before the PDP is built: it loads role permissions at build time.
    let sheets_only = seed_user(&db).await;
    let role = role_with(&db, &["sheet:read"]).await;
    add_member(&db, ws, sheets_only, &role).await;
    let dash_only = seed_user(&db).await;
    let role = role_with(&db, &["dashboard:read"]).await;
    add_member(&db, ws, dash_only, &role).await;
    let database = insert_engine_database(&db, ws, "trino").await;
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let pdp = wrap(pdp);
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
        signer: egret_sheets::session::SessionSigner::new(b"b8-settings-audit-secret"),
        windows: egret_sheets::deep::WindowService::default(),
        sheets: egret_sheets::sheet::SheetService::default(),
        hub: Default::default(),
    };
    Fixture {
        owner_tok: token_for(&sessions, owner).await,
        admin_tok: token_for(&sessions, admin).await,
        a_tok: token_for(&sessions, a).await,
        sheets_only_tok: token_for(&sessions, sheets_only).await,
        dash_only_tok: token_for(&sessions, dash_only).await,
        app: sheets_app(st),
        db,
        ws,
        slug,
        database,
        a,
        engine,
        sessions,
        audit_rx: tokio::sync::Mutex::new(rx),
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

/// A filter value and a cell value that must never reach an audit row.
const FILTER_SECRET: &str = "FILTER-VALUE-7f3a";
const CELL_SECRET: &str = "CELL-VALUE-91bc";
const DRILL_SECRET: &str = "DRILL-VALUE-5d20";

fn rows_n(n: usize) -> TabularResult {
    table(
        vec![col("name", "varchar"), col("sum:amount", "decimal(38,2)")],
        (0..n)
            .map(|i| vec![json!(format!("n{i}")), json!("1.00")])
            .collect(),
    )
}

impl Fixture {
    async fn req(
        &self,
        method: &str,
        path: &str,
        tok: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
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
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 24)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn drain(&self) -> Vec<AuditEvent> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// Store `viz_max_rows` the way `settings::set` does (validated first).
    async fn set_viz_max_rows(&self, n: i64) {
        settings::set(
            &self.db,
            egret_core::ids::WorkspaceId(self.ws),
            &[("viz_max_rows".to_string(), json!(n))],
        )
        .await
        .expect("set viz_max_rows");
    }

    fn data_tab(&self) -> Value {
        json!({ "key": "t1", "name": "Orders", "kind": "data",
                "source": { "type": "table", "database_id": self.database, "catalog": "iceberg",
                            "schema": "sales", "table": "orders" },
                "calculated": [], "columns": [], "order": [], "frozen": { "columns": 0 },
                "sort": [], "filters": [] })
    }

    fn viz_tab(key: &str, name: &str, kind: &str, viz: Value) -> Value {
        json!({ "key": key, "name": name, "kind": kind, "calculated": [], "columns": [],
                "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [], "viz": viz })
    }

    /// Data tab `t1`, pivot `t2` (filtered on a value), chart on the pivot `t3`, chart on the
    /// data tab `t4`, sheet tab `t5`, range chart on it `t6`; created through the API.
    async fn standard(&self) -> Uuid {
        let tabs = vec![
            self.data_tab(),
            Self::viz_tab(
                "t2",
                "Revenue by name",
                "pivot",
                viz_json(
                    json!({ "tab": "t1" }),
                    "pivot_table",
                    spec(json!(["sum:amount"]), json!(["name"])),
                    json!([{ "column": "name", "op": "eq", "values": [FILTER_SECRET] }]),
                ),
            ),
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
                    json!([{ "column": "name", "op": "ne", "values": [FILTER_SECRET] }]),
                ),
            ),
            json!({ "key": "t5", "name": "Plan", "kind": "sheet" }),
            Self::viz_tab(
                "t6",
                "Plan chart",
                "chart",
                viz_json(
                    json!({ "range": { "tab": "t5",
                                       "range": { "r0": 0, "c0": 0, "r1": 3, "c1": 1 },
                                       "headers": true } }),
                    "pie",
                    spec(json!(["sum:amount"]), json!(["name"])),
                    json!([]),
                ),
            ),
        ];
        let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": tabs });
        let (s, v) = self
            .req(
                "POST",
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
    }

    async fn open(&self, wb: Uuid, tab: &str, tok: &str) -> Value {
        let (s, v) = self
            .req("POST", &format!("/{wb}/tabs/{tab}/open"), tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "open {tab}: {v}");
        v
    }

    async fn run(&self, wb: Uuid, tab: &str, tok: &str, body: Value) -> (StatusCode, Value) {
        self.req(
            "POST",
            &format!("/{wb}/tabs/{tab}/viz/run"),
            tok,
            Some(body),
        )
        .await
    }
}

fn mutation(ev: &AuditEvent) -> (&str, Option<&str>, &Value) {
    match ev {
        AuditEvent::Mutation {
            action,
            resource_id,
            detail,
            ..
        } => (action, resource_id.as_deref(), detail),
        other => panic!("expected a mutation, got {other:?}"),
    }
}

// ── sheets.viz_max_rows ─────────────────────────────────────────────────────

#[test]
fn viz_max_rows_is_100_to_10000_with_default_10000() {
    assert_eq!(settings::SheetsSettings::default().viz_max_rows, 10_000);
    for ok in [100, 101, 5_000, 9_999, 10_000] {
        assert_eq!(
            settings::validate("viz_max_rows", &json!(ok)).unwrap(),
            json!(ok)
        );
    }
    for bad in [
        json!(0),
        json!(99),
        json!(10_001),
        json!(-1),
        json!("500"),
        json!(1.5),
    ] {
        let e = settings::validate("viz_max_rows", &bad).unwrap_err();
        assert_eq!(e.field, "viz_max_rows", "{bad}");
    }
    // A hand-written row outside the range is ignored, not obeyed.
    let s = settings::SheetsSettings::from_stored(Some(&json!({ "viz_max_rows": 50_000 })));
    assert_eq!(s.viz_max_rows, 10_000);
    let s = settings::SheetsSettings::from_stored(Some(&json!({ "viz_max_rows": 250 })));
    assert_eq!(s.viz_max_rows, 250);
}

#[tokio::test]
async fn the_settings_routes_read_validate_and_audit_viz_max_rows() {
    let f = fixture().await;
    let (s, v) = f.req("GET", "/settings", &f.a_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["viz_max_rows"], 10_000);
    for bad in [99, 10_001] {
        let (s, v) = f
            .req(
                "PUT",
                "/settings",
                &f.admin_tok,
                Some(json!({ "viz_max_rows": bad })),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {v}");
        assert_eq!(v["details"]["field"], "viz_max_rows", "{v}");
    }
    f.drain().await;
    let (s, v) = f
        .req(
            "PUT",
            "/settings",
            &f.admin_tok,
            Some(json!({ "viz_max_rows": 100 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["viz_max_rows"], 100);
    let evs = f.drain().await;
    let (action, _, detail) = mutation(&evs[0]);
    assert_eq!(action, "sheet.settings_update");
    assert_eq!(detail["before"]["viz_max_rows"], 10_000);
    assert_eq!(detail["after"]["viz_max_rows"], 100);
    // Not an admin: refused, unchanged.
    let (s, _) = f
        .req(
            "PUT",
            "/settings",
            &f.owner_tok,
            Some(json!({ "viz_max_rows": 500 })),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn run_viz_caps_rows_and_truncates_at_the_setting() {
    let f = fixture().await;
    f.set_viz_max_rows(100).await;
    let wb = f.standard().await;
    let sess = f.open(wb, "t1", &f.a_tok).await["session"]
        .as_str()
        .unwrap()
        .to_string();
    for (n, truncated) in [(100usize, false), (101, true)] {
        f.engine.answer_for(f.a, Answer::Rows(rows_n(n)));
        f.engine.clear();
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
        assert_eq!(s, StatusCode::OK, "{v}");
        // The engine is asked for one row past the setting, so a cut can be told.
        let calls = f.engine.viz_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].max_rows, 101, "{}", calls[0].sql);
        assert_eq!(v["truncated"], truncated, "n={n}");
        assert_eq!(v["rows"].as_array().unwrap().len(), n.min(100));
        let w = v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["code"] == "too_many_rows");
        assert_eq!(w.is_some(), truncated, "{v}");
        if let Some(w) = w {
            assert_eq!(
                w["message"],
                "This pivot has more than 100 rows. Add a filter or remove a field."
            );
        }
    }
}

#[tokio::test]
async fn at_the_ceiling_the_engine_limit_stays_10000() {
    // 10,000 is the setting's ceiling and Explore's: the limit sent never goes past it.
    let f = fixture().await;
    f.set_viz_max_rows(10_000).await;
    let wb = f.standard().await;
    let sess = f.open(wb, "t1", &f.a_tok).await["session"]
        .as_str()
        .unwrap()
        .to_string();
    f.engine.answer_for(f.a, Answer::Rows(rows_n(3)));
    f.engine.clear();
    let (s, v) = f.run(wb, "t4", &f.a_tok, json!({ "session": sess })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(f.engine.viz_calls()[0].max_rows, 10_000);
}

#[tokio::test]
async fn a_lowered_setting_applies_to_the_next_run() {
    let f = fixture().await;
    let wb = f.standard().await;
    let sess = f.open(wb, "t1", &f.a_tok).await["session"]
        .as_str()
        .unwrap()
        .to_string();
    f.engine.answer_for(f.a, Answer::Rows(rows_n(300)));
    let (_, v) = f.run(wb, "t4", &f.a_tok, json!({ "session": sess })).await;
    assert_eq!(v["truncated"], false, "{v}");
    f.set_viz_max_rows(250).await;
    f.engine.clear();
    let draft = viz_json(
        json!({ "tab": "t1" }),
        "bar",
        spec(json!(["sum:amount"]), json!(["name"])),
        json!([]),
    );
    let (_, v) = f
        .run(
            wb,
            "t4",
            &f.a_tok,
            json!({ "session": sess, "draft": draft }),
        )
        .await;
    assert_eq!(v["truncated"], true, "{v}");
    assert_eq!(v["rows"].as_array().unwrap().len(), 250);
    assert_eq!(f.engine.viz_calls()[0].max_rows, 251);
}

// ── audit ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn opening_a_pivot_or_chart_tab_audits_sheet_open_of_that_tab() {
    let f = fixture().await;
    let wb = f.standard().await;
    for tab in ["t2", "t3", "t4", "t6"] {
        f.drain().await;
        f.open(wb, tab, &f.a_tok).await;
        let evs = f.drain().await;
        let opens: Vec<_> = evs
            .iter()
            .map(mutation)
            .filter(|(a, _, _)| *a == "sheet.open")
            .collect();
        assert_eq!(opens.len(), 1, "{tab}: {evs:?}");
        let (_, rid, detail) = opens[0];
        assert_eq!(rid, Some(wb.to_string().as_str()));
        assert_eq!(detail["tab"], tab, "{tab}: {detail}");
    }
}

#[tokio::test]
async fn no_value_or_filter_value_reaches_any_audit_row() {
    let f = fixture().await;
    f.engine.answer_for(
        f.a,
        Answer::Rows(table(
            vec![col("name", "varchar"), col("sum:amount", "decimal(38,2)")],
            vec![vec![json!(CELL_SECRET), json!("12.50")]],
        )),
    );
    let wb = f.standard().await;
    let sess = f.open(wb, "t1", &f.a_tok).await["session"]
        .as_str()
        .unwrap()
        .to_string();
    for tab in ["t2", "t3", "t4", "t6"] {
        f.open(wb, tab, &f.a_tok).await;
    }
    for tab in ["t2", "t3", "t4"] {
        let (s, v) = f.run(wb, tab, &f.a_tok, json!({ "session": sess })).await;
        assert_eq!(s, StatusCode::OK, "{tab}: {v}");
        assert!(v.to_string().contains(CELL_SECRET), "the run returns it");
    }
    let draft = viz_json(
        json!({ "tab": "t1" }),
        "pivot_table",
        spec(json!(["sum:amount"]), json!(["name"])),
        json!([{ "column": "name", "op": "in", "values": [FILTER_SECRET, "b"] }]),
    );
    let (s, _) = f
        .run(
            wb,
            "t2",
            &f.a_tok,
            json!({ "session": sess, "draft": draft }),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = f
        .req(
            "POST",
            &format!("/{wb}/tabs/t2/viz/drill"),
            &f.a_tok,
            Some(json!({ "session": sess, "cell": { "name": DRILL_SECRET } })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let evs = f.drain().await;
    let actions: Vec<&str> = evs.iter().map(|e| mutation(e).0).collect();
    for want in ["sheet.create", "sheet.open", "sheet.drill"] {
        assert!(actions.contains(&want), "{want} in {actions:?}");
    }
    for ev in &evs {
        let text = serde_json::to_string(mutation(ev).2).unwrap();
        for secret in [FILTER_SECRET, CELL_SECRET, DRILL_SECRET] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }
}

// ── GET /{id}/dashboards ────────────────────────────────────────────────────

async fn role_with(db: &Db, perms: &[&str]) -> String {
    let name = format!("b8_{}", Uuid::new_v4().simple());
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    for p in perms {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(p)
            .execute(&db.pool)
            .await
            .expect("grant");
    }
    name
}

async fn dashboard(db: &Db, ws: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.dashboards (workspace_id, name, description) \
         VALUES ($1, $2, '') RETURNING id",
    )
    .bind(ws)
    .bind(name)
    .fetch_one(&db.pool)
    .await
    .expect("insert dashboard")
}

async fn sheet_card(db: &Db, dash: Uuid, workbook: Uuid, tab: &str) {
    sqlx::query(
        "INSERT INTO analytics.dashboard_cards \
           (dashboard_id, chart_id, card_type, grid_col, grid_row, size_x, size_y, options, ordinal) \
         VALUES ($1, NULL, 'sheet_chart', 0, 0, 6, 4, $2, 0)",
    )
    .bind(dash)
    .bind(json!({ "workbook_id": workbook, "tab_key": tab }))
    .execute(&db.pool)
    .await
    .expect("insert sheet chart card");
}

async fn block_dashboard(db: &Db, uid: Uuid, dash: Uuid) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
         SELECT 'user', $1, r.id, 'object', 'dashboard', $2, 'deny' FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_viewer'",
    )
    .bind(uid)
    .bind(dash)
    .execute(&db.pool)
    .await
    .expect("seed deny grant");
}

impl Fixture {
    async fn list(&self, wb: Uuid, tok: &str) -> (StatusCode, Value) {
        self.req("GET", &format!("/{wb}/dashboards"), tok, None)
            .await
    }
}

fn names_and_tabs(v: &Value) -> Vec<(String, Vec<String>)> {
    v["items"]
        .as_array()
        .unwrap_or_else(|| panic!("items: {v}"))
        .iter()
        .map(|i| {
            (
                i["name"].as_str().unwrap().to_string(),
                i["tab_keys"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t.as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_dashboards_list_names_each_dashboard_with_this_workbooks_tabs() {
    let f = fixture().await;
    let wb = f.standard().await;
    let other_wb = f.standard().await;
    let sales = dashboard(&f.db, f.ws, "Sales board").await;
    sheet_card(&f.db, sales, wb, "t4").await;
    sheet_card(&f.db, sales, wb, "t3").await;
    // The same tab twice is one key.
    sheet_card(&f.db, sales, wb, "t4").await;
    let ops = dashboard(&f.db, f.ws, "Ops board").await;
    sheet_card(&f.db, ops, wb, "t6").await;
    sheet_card(&f.db, ops, other_wb, "t3").await;
    // Only another workbook's tiles: absent.
    let other = dashboard(&f.db, f.ws, "Other board").await;
    sheet_card(&f.db, other, other_wb, "t4").await;
    // In the trash: absent.
    let trashed = dashboard(&f.db, f.ws, "Old board").await;
    sheet_card(&f.db, trashed, wb, "t3").await;
    sqlx::query("UPDATE analytics.dashboards SET deleted_at = now() WHERE id = $1")
        .bind(trashed)
        .execute(&f.db.pool)
        .await
        .unwrap();
    // Another workspace's dashboard naming this workbook's id: absent.
    let (other_ws, _) = seed_workspace(&f.db, f.a).await;
    let foreign = dashboard(&f.db, other_ws, "Foreign board").await;
    sheet_card(&f.db, foreign, wb, "t3").await;

    let (s, v) = f.list(wb, &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        names_and_tabs(&v),
        vec![
            ("Ops board".to_string(), vec!["t6".to_string()]),
            (
                "Sales board".to_string(),
                vec!["t3".to_string(), "t4".to_string()]
            ),
        ]
    );
    let ids: Vec<&Value> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["dashboard_id"])
        .collect();
    assert_eq!(ids, vec![&json!(ops), &json!(sales)]);

    // A workbook on no dashboard: an empty list, not 404.
    let lone = f.standard().await;
    let (s, v) = f.list(lone, &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "items": [] }));
}

#[tokio::test]
async fn a_dashboard_the_caller_cannot_read_is_absent() {
    let f = fixture().await;
    let wb = f.standard().await;
    let open = dashboard(&f.db, f.ws, "Open board").await;
    sheet_card(&f.db, open, wb, "t3").await;
    let hidden = dashboard(&f.db, f.ws, "Hidden board").await;
    sheet_card(&f.db, hidden, wb, "t4").await;
    // Blocked on one dashboard for viewer A.
    block_dashboard(&f.db, f.a, hidden).await;
    let (s, v) = f.list(wb, &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        names_and_tabs(&v),
        vec![("Open board".to_string(), vec!["t3".to_string()])]
    );
    // The owner still sees both.
    let (_, v) = f.list(wb, &f.owner_tok).await;
    assert_eq!(names_and_tabs(&v).len(), 2, "{v}");

    // A member who reads workbooks but not dashboards sees none.
    let (s, v) = f.list(wb, &f.sheets_only_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "items": [] }));
}

#[tokio::test]
async fn the_dashboards_list_needs_read_on_the_workbook() {
    let f = fixture().await;
    let wb = f.standard().await;
    let d = dashboard(&f.db, f.ws, "Sales board").await;
    sheet_card(&f.db, d, wb, "t3").await;
    // Dashboards but no workbooks: 403, and nothing about the dashboards leaks.
    let (s, v) = f.list(wb, &f.dash_only_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(!v.to_string().contains("Sales board"), "{v}");
    // No such workbook: 404.
    let (s, _) = f.list(Uuid::new_v4(), &f.a_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// Counts the dashboard read probes in flight at once, records each one's workspace, and fails
/// the probe of `fail`.
#[derive(Default)]
struct DashboardProbes {
    inner: Mutex<Option<Arc<dyn egret_core::authz::Pdp>>>,
    in_flight: std::sync::atomic::AtomicUsize,
    max_in_flight: std::sync::atomic::AtomicUsize,
    workspaces: Mutex<Vec<Uuid>>,
    fail: Mutex<Option<Uuid>>,
}

#[async_trait::async_trait]
impl egret_core::authz::Pdp for Wrapped {
    async fn authorize(
        &self,
        subject: &egret_core::authz::Subject,
        action: &str,
        resource: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        self.0.check(subject, action, resource, false).await
    }
    async fn probe(
        &self,
        subject: &egret_core::authz::Subject,
        action: &str,
        resource: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        self.0.check(subject, action, resource, true).await
    }
}

/// The PDP the routes see, around the shared [`DashboardProbes`].
struct Wrapped(Arc<DashboardProbes>);

impl DashboardProbes {
    async fn check(
        &self,
        subject: &egret_core::authz::Subject,
        action: &str,
        resource: &egret_core::authz::Resource,
        probe: bool,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        use std::sync::atomic::Ordering::SeqCst;
        let inner = self.inner.lock().unwrap().clone().unwrap();
        let dash = match resource {
            egret_core::authz::Resource::Object(o) if o.kind == "dashboard" => Some(o.clone()),
            _ => None,
        };
        let Some(o) = dash else {
            return if probe {
                inner.probe(subject, action, resource).await
            } else {
                inner.authorize(subject, action, resource).await
            };
        };
        self.workspaces.lock().unwrap().push(o.workspace_id.0);
        let now = self.in_flight.fetch_add(1, SeqCst) + 1;
        self.max_in_flight.fetch_max(now, SeqCst);
        // Let the other probes of the list start before this one answers.
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        let out = if *self.fail.lock().unwrap() == Some(o.id) {
            Err(egret_core::Error::Internal(anyhow::anyhow!("pdp down")))
        } else if probe {
            inner.probe(subject, action, resource).await
        } else {
            inner.authorize(subject, action, resource).await
        };
        self.in_flight.fetch_sub(1, SeqCst);
        out
    }
}

async fn probed_fixture() -> (Fixture, Arc<DashboardProbes>) {
    let probes = Arc::new(DashboardProbes::default());
    let p = probes.clone();
    let f = fixture_with(move |inner| {
        *p.inner.lock().unwrap() = Some(inner);
        Arc::new(Wrapped(p))
    })
    .await;
    (f, probes)
}

#[tokio::test]
async fn the_dashboards_list_probes_at_most_8_dashboards_at_once_in_order() {
    let (f, probes) = probed_fixture().await;
    let wb = f.standard().await;
    let mut boards = Vec::new();
    for i in 0..20 {
        let d = dashboard(&f.db, f.ws, &format!("Board {i:02}")).await;
        sheet_card(&f.db, d, wb, "t3").await;
        boards.push(d);
    }
    // Hidden ones stay hidden.
    block_dashboard(&f.db, f.a, boards[3]).await;
    block_dashboard(&f.db, f.a, boards[17]).await;
    let (s, v) = f.list(wb, &f.a_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let names: Vec<String> = names_and_tabs(&v).into_iter().map(|(n, _)| n).collect();
    let want: Vec<String> = (0..20)
        .filter(|i| *i != 3 && *i != 17)
        .map(|i| format!("Board {i:02}"))
        .collect();
    assert_eq!(names, want);
    let at_once = probes
        .max_in_flight
        .load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(at_once, 8, "dashboard probes at once");
    // Every probe is scoped to this workspace: its grants and Blocked rows decide.
    let seen = probes.workspaces.lock().unwrap().clone();
    assert_eq!(seen.len(), 20);
    assert!(seen.iter().all(|w| *w == f.ws), "{seen:?}");
}

#[tokio::test]
async fn a_failing_dashboard_probe_fails_the_list() {
    let (f, probes) = probed_fixture().await;
    let wb = f.standard().await;
    for i in 0..10 {
        let d = dashboard(&f.db, f.ws, &format!("Board {i}")).await;
        sheet_card(&f.db, d, wb, "t3").await;
        if i == 6 {
            *probes.fail.lock().unwrap() = Some(d);
        }
    }
    let (s, v) = f.list(wb, &f.a_tok).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert!(!v.to_string().contains("Board"), "{v}");
}
