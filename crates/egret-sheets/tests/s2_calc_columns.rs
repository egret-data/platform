//! S2 B5 — calculated columns wired into data tabs (spec §4.3, §5, §6.5, §7).
//! DB-gated on `egret_test`; a real `CedarPdp` and a fake `QueryExecPort` that records every
//! statement and its bound params and answers by statement shape.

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

#[derive(Debug, Clone)]
struct Call {
    sql: String,
    params: Vec<Param>,
    describe: bool,
}

struct FakeEngine {
    log: StdMutex<Vec<Call>>,
    /// Rows a window statement answers (already in the shape the statement selects).
    rows: StdMutex<Vec<Vec<Value>>>,
    /// Current snapshot of the `prices` table (a lookup tab's source).
    prices_snap: std::sync::atomic::AtomicI64,
}

impl FakeEngine {
    fn calls(&self) -> Vec<Call> {
        self.log.lock().unwrap().clone()
    }
    fn executed(&self) -> Vec<Call> {
        self.calls().into_iter().filter(|c| !c.describe).collect()
    }
    fn boundary_builds(&self) -> usize {
        self.executed()
            .iter()
            .filter(|c| c.sql.contains(" AS dup FROM ("))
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

#[async_trait::async_trait]
impl QueryExecPort for FakeEngine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.log.lock().unwrap().push(Call {
            sql: sql.to_string(),
            params: Vec::new(),
            describe: true,
        });
        if sql.contains("prices") {
            return Ok(vec![col("sku", "varchar"), col("price", "decimal(10, 2)")]);
        }
        Ok(vec![
            col("amount", "decimal(12, 2)"),
            col("name", "varchar"),
        ])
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
        _principal: UserId,
        sql: &str,
        params: &[Param],
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.log.lock().unwrap().push(Call {
            sql: sql.to_string(),
            params: params.to_vec(),
            describe: false,
        });
        // A placeholder without a bound value would fail on Trino: count them.
        let holes = sql.matches('?').count();
        if holes != params.len() {
            return Err(Error::InvalidInput(format!(
                "{holes} placeholders, {} params: {sql}",
                params.len()
            )));
        }
        if sql.contains("$history") && sql.contains("prices") {
            let snap = self.prices_snap.load(std::sync::atomic::Ordering::SeqCst);
            return Ok(table(vec![vec![json!(snap)]]));
        }
        if sql.contains("$history") {
            return Ok(table(vec![vec![json!(7)]]));
        }
        if sql.contains(" AS dup FROM (") {
            // One boundary (row 0) of a 900-row set ordered by `amount, name`.
            return Ok(table(vec![vec![
                json!("1.00"),
                json!("a"),
                json!(1),
                json!(900),
                json!(0),
            ]]));
        }
        if sql.starts_with("SELECT count(*)") {
            return Ok(table(vec![vec![json!(5)]]));
        }
        if sql.starts_with("SELECT count(\"") {
            return Ok(table(vec![vec![
                json!(2),
                json!("3.00"),
                json!("1.50"),
                json!("1.00"),
                json!("2.00"),
            ]]));
        }
        Ok(table(self.rows.lock().unwrap().clone()))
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
    slug: String,
    owner: Uuid,
    database: Uuid,
    starrocks: Uuid,
    owner_tok: String,
    viewer_tok: String,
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
         VALUES ($1, 'Calc Test', $2, 'active') RETURNING id",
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
    insert_engine_database(db, ws, "trino").await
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
    let db = connect().await;
    let owner = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let stranger = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    let (ws2, other_slug) = seed_workspace(&db, stranger).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    add_member(&db, ws2, stranger, "ws_editor").await;
    let database = insert_database(&db, ws).await;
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
    let engine = Arc::new(FakeEngine {
        log: StdMutex::new(Vec::new()),
        rows: StdMutex::new(Vec::new()),
        prices_snap: std::sync::atomic::AtomicI64::new(70),
    });
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: egret_sheets::session::SessionSigner::new(b"calc-test-secret"),
        windows: egret_sheets::deep::WindowService::default(),
        sheets: Default::default(),
        hub: Default::default(),
    };
    Fixture {
        owner_tok: token_for(&sessions, owner).await,
        viewer_tok: token_for(&sessions, viewer).await,
        other_tok: token_for(&sessions, stranger).await,
        app: sheets_app(st),
        slug,
        owner,
        other_slug,
        database,
        starrocks,
        engine,
    }
}

impl Fixture {
    async fn req(
        &self,
        method: &str,
        slug: &str,
        path: &str,
        tok: &str,
        body: Option<Value>,
        if_match: Option<i64>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{slug}/sheets{path}"))
            .header("Cookie", format!("egret_session={tok}"));
        if let Some(rev) = if_match {
            req = req.header("If-Match", format!("\"{rev}\""));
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
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn post(&self, path: &str, tok: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.req("POST", &self.slug, path, tok, body, None).await
    }

    fn source(&self, table: &str) -> Value {
        json!({ "type": "table", "database_id": self.database, "catalog": "iceberg",
                "schema": "sales", "table": table })
    }

    fn data_tab(&self, key: &str, name: &str, calculated: Value) -> Value {
        json!({ "key": key, "name": name, "kind": "data", "source": self.source("orders"),
                "calculated": calculated, "columns": [], "order": [],
                "frozen": { "columns": 0 }, "sort": [], "filters": [] })
    }

    async fn create(&self, tabs: Value) -> (StatusCode, Value) {
        let doc = json!({ "schema": 1, "active_tab": tabs[0]["key"], "tabs": tabs });
        self.post(
            "",
            &self.owner_tok,
            Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
        )
        .await
    }

    async fn workbook(&self, tabs: Value) -> (Uuid, i64) {
        let (s, v) = self.create(tabs).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        (
            Uuid::parse_str(v["id"].as_str().unwrap()).unwrap(),
            v["version"].as_i64().unwrap(),
        )
    }

    async fn get(&self, wb: Uuid) -> Value {
        let (s, v) = self
            .req(
                "GET",
                &self.slug,
                &format!("/{wb}"),
                &self.owner_tok,
                None,
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    async fn put_doc(&self, wb: Uuid, tok: &str, doc: Value, rev: i64) -> (StatusCode, Value) {
        self.req(
            "PUT",
            &self.slug,
            &format!("/{wb}"),
            tok,
            Some(json!({ "doc": doc })),
            Some(rev),
        )
        .await
    }

    async fn open(&self, wb: Uuid, tab: &str) -> Value {
        let (s, v) = self
            .post(&format!("/{wb}/tabs/{tab}/open"), &self.owner_tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }
}

fn net() -> Value {
    json!([{ "id": "c_net", "name": "Net", "formula": "=[@amount]*2" }])
}

// ── doc validation (spec §5) ────────────────────────────────────────────────

#[tokio::test]
async fn doc_rejects_bad_calc_ids_names_and_formulas() {
    let f = fixture().await;
    let bad_id = json!([{ "id": "C-Net", "name": "Net", "formula": "=1" }]);
    let (s, v) = f.create(json!([f.data_tab("t1", "Orders", bad_id)])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], "tabs[0].calculated[0].id", "{v}");

    let dup_id = json!([
        { "id": "c_a", "name": "A", "formula": "=1" },
        { "id": "c_a", "name": "B", "formula": "=1" }
    ]);
    let (s, v) = f.create(json!([f.data_tab("t1", "Orders", dup_id)])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], "tabs[0].calculated[1].id", "{v}");

    let dup_name = json!([
        { "id": "c_a", "name": "Net", "formula": "=1" },
        { "id": "c_b", "name": " net ", "formula": "=1" }
    ]);
    let (s, v) = f
        .create(json!([f.data_tab("t1", "Orders", dup_name)]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], "tabs[0].calculated[1].name", "{v}");

    // A source column the doc knows about (in `order`), case-insensitively.
    let mut tab = f.data_tab(
        "t1",
        "Orders",
        json!([{ "id": "c_a", "name": "AMOUNT", "formula": "=1" }]),
    );
    tab["order"] = json!(["amount", "c_a"]);
    let (s, v) = f.create(json!([tab])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], "tabs[0].calculated[0].name", "{v}");

    let no_eq = json!([{ "id": "c_a", "name": "A", "formula": "1+1" }]);
    let (s, v) = f.create(json!([f.data_tab("t1", "Orders", no_eq)])).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(
        v["details"]["field"], "tabs[0].calculated[0].formula",
        "{v}"
    );

    // Calc on a sheet tab (B1 rule) and 51 calc columns (B9 limit) still refused.
    let sheet = json!({ "key": "t2", "name": "S", "kind": "sheet", "calculated": net(),
                        "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] });
    let (s, v) = f
        .create(json!([f.data_tab("t1", "Orders", json!([])), sheet]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], "tabs[1].calculated", "{v}");
    let many: Vec<Value> = (0..51)
        .map(|i| json!({ "id": format!("c_{i}"), "name": format!("N{i}"), "formula": "=1" }))
        .collect();
    let (s, v) = f
        .create(json!([f.data_tab("t1", "Orders", Value::Array(many))]))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], "tabs[0].calculated", "{v}");

    // Sort and filter on a calc id are accepted.
    let mut tab = f.data_tab("t1", "Orders", net());
    tab["sort"] = json!([{ "column": "c_net", "dir": "desc" }]);
    tab["filters"] = json!([{ "column": "c_net", "op": "is_error" }]);
    let (s, v) = f.create(json!([tab])).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
}

#[tokio::test]
async fn viewer_cannot_add_a_calc_column() {
    let f = fixture().await;
    let (wb, rev) = f
        .workbook(json!([f.data_tab("t1", "Orders", json!([]))]))
        .await;
    let doc = json!({ "schema": 1, "active_tab": "t1",
                      "tabs": [f.data_tab("t1", "Orders", net())] });
    let (s, v) = f.put_doc(wb, &f.viewer_tok, doc, rev).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
}

// ── functions and formula check (spec §7.1) ─────────────────────────────────

#[tokio::test]
async fn functions_lists_the_registry() {
    let f = fixture().await;
    let (s, v) = f
        .req("GET", &f.slug, "/functions", &f.viewer_tok, None, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), egret_sheets_formula::registry::all().len());
    // G6 T1: 64 on both paths plus 74 cells-only; T3a adds 37, T3d 37, T3c 33 and T3b 85 cells-only.
    assert_eq!(items.len(), 330);
    let median = items.iter().find(|i| i["name"] == "MEDIAN").unwrap();
    assert_eq!(median["paths"], serde_json::json!(["sheet"]));
    let sumifs = items.iter().find(|i| i["name"] == "SUMIFS").unwrap();
    assert_eq!(sumifs["category"], "aggregate");
    assert!(sumifs["syntax"].as_str().unwrap().starts_with("SUMIFS("));
    assert!(sumifs["args"].as_array().unwrap().len() >= 3);
    assert!(sumifs["paths"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "data"));
    assert!(items.iter().all(|i| i["name"] != "WEBSERVICE"));
}

#[tokio::test]
async fn formula_check_returns_refs_type_and_utf16_spans() {
    let f = fixture().await;
    let (wb, _) = f.workbook(json!([f.data_tab("t1", "Orders", net())])).await;
    let check = |formula: &str| {
        let body = json!({ "tab": "t1", "formula": formula, "at": null });
        let path = format!("/{wb}/formula/check");
        let f = &f;
        async move { f.post(&path, &f.viewer_tok, Some(body)).await }
    };

    let (s, v) = check("=[@amount]*2+[@Net]").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["kind"], "row");
    assert_eq!(v["type"], "n");
    assert_eq!(v["error"], Value::Null);
    assert_eq!(
        v["refs"],
        json!([
            { "text": "[@amount]", "start": 1, "end": 10, "target": "column", "tab": null },
            { "text": "[@Net]", "start": 13, "end": 19, "target": "column", "tab": null }
        ])
    );

    // UTF-16 offsets: `=` 0, `"` 1, `ệ` 2 (one unit), `😀` 3–4 (two), `"` 5, `&` 6, `[` 7.
    let (_, v) = check("=\"ệ😀\"&[@name]").await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["type"], "s");
    assert_eq!(v["refs"][0]["start"], 7, "{v}");
    assert_eq!(v["refs"][0]["end"], 14, "{v}");

    let (_, v) = check("=SUM(Orders[amount])").await;
    assert_eq!(v["kind"], "aggregate", "{v}");
    assert_eq!(v["refs"][0]["target"], "tab_column");
    assert_eq!(v["refs"][0]["tab"], "Orders");

    let (_, v) = check("=😀+[@nope]").await;
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(v["error"]["code"], "#REF!");
    assert_eq!(v["error"]["message"], "There is no column named nope");
    assert_eq!(
        (v["error"]["start"].as_u64(), v["error"]["end"].as_u64()),
        (Some(4), Some(11)),
        "{v}"
    );

    let (_, v) = check("=FOO(1)").await;
    assert_eq!(v["error"]["code"], "#NAME?", "{v}");
    assert_eq!(v["error"]["message"], "Egret does not support FOO yet");

    let (_, v) = check("=SUM(").await;
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"]["end"].as_u64().unwrap() <= 5, "{v}");

    let (_, v) = check("=IF([@name]=\"a\",1,\"x\")").await;
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(v["error"]["code"], "#VALUE!");

    // No statement runs: only metadata reads.
    f.engine.clear();
    let (s, v) = check("=IF([@name]=\"'; DROP TABLE x; --\",1,0)").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert!(f.engine.executed().is_empty(), "{:?}", f.engine.executed());
}

#[tokio::test]
async fn formula_check_on_another_workspace_or_unknown_tab_is_404() {
    let f = fixture().await;
    let (wb, _) = f.workbook(json!([f.data_tab("t1", "Orders", net())])).await;
    let body = json!({ "tab": "t1", "formula": "=1", "at": null });
    let (s, v) = f
        .req(
            "POST",
            &f.other_slug,
            &format!("/{wb}/formula/check"),
            &f.other_tok,
            Some(body),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let body = json!({ "tab": "zz", "formula": "=1", "at": null });
    let (s, v) = f
        .post(&format!("/{wb}/formula/check"), &f.owner_tok, Some(body))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
}

// ── open, window, count, summary (spec §4.3, §6.5) ──────────────────────────

#[tokio::test]
async fn open_describes_calc_columns_and_broken_ones() {
    let f = fixture().await;
    let calcs = json!([
        { "id": "c_net", "name": "Net", "formula": "=[@amount]*2" },
        { "id": "c_bad", "name": "Bad", "formula": "=[@nope]+1" }
    ]);
    let (wb, _) = f.workbook(json!([f.data_tab("t1", "Orders", calcs)])).await;
    let v = f.open(wb, "t1").await;
    let cols = v["columns"].as_array().unwrap();
    let ids: Vec<&str> = cols.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["amount", "name", "c_net", "c_bad"]);
    assert_eq!(cols[0]["calc"], false);
    assert_eq!(cols[2]["calc"], true);
    assert_eq!(cols[2]["title"], "Net");
    assert_eq!(cols[2]["formula"], "=[@amount]*2");
    assert_eq!(cols[2]["type"], "n");
    assert_eq!(cols[2]["error"], Value::Null);
    // The source's mask flags are unknown here (no profile): the calc flag follows.
    assert_eq!(cols[2]["masked"], Value::Null);
    assert_eq!(cols[3]["error"]["code"], "#REF!");
    assert_eq!(cols[3]["error"]["message"], "There is no column named nope");
}

fn window_body(session: &Value, offset: u64) -> Value {
    json!({ "session": session, "offset": offset, "limit": 50 })
}

#[tokio::test]
async fn window_selects_calc_values_and_turns_errors_into_sentences() {
    let f = fixture().await;
    let calcs = json!([
        { "id": "c_net", "name": "Net", "formula": "=[@amount]/0+IF([@name]=\"'; DROP\",1,0)" }
    ]);
    let (wb, _) = f.workbook(json!([f.data_tab("t1", "Orders", calcs)])).await;
    let open = f.open(wb, "t1").await;
    *f.engine.rows.lock().unwrap() = vec![
        vec![
            json!("1.00"),
            json!("a"),
            json!(null),
            json!("#DIV/0!|div_zero|amount"),
            json!(1),
        ],
        vec![json!("2.00"), json!("b"), json!("4"), json!(null), json!(0)],
        vec![
            json!("3.00"),
            json!("c"),
            json!(null),
            json!("engine said: boom"),
            json!(1),
        ],
        vec![json!(null), json!("d"), json!(null), json!(null), json!(2)],
    ];
    f.engine.clear();
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(window_body(&open["session"], 0)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["rows"][0],
        json!([{ "t": "n", "v": "1.00" }, { "t": "s", "v": "a" },
               { "t": "e", "v": "#DIV/0!", "m": "Division by zero: amount is 0" }])
    );
    assert_eq!(v["rows"][1][2], json!({ "t": "n", "v": "4" }));
    // Text that is not our error encoding never reaches the user.
    assert_eq!(v["rows"][2][2], json!({ "t": "e", "v": "#VALUE!" }));
    assert_eq!(v["rows"][3][2], json!({ "t": "null" }));
    let window = f
        .engine
        .executed()
        .into_iter()
        .find(|c| c.sql.contains("c_net__v"))
        .expect("a statement selecting the calc column");
    assert!(!window.sql.contains("DROP"), "{}", window.sql);
    assert!(
        window.params.contains(&Param::Str("'; DROP".into())),
        "{:?}",
        window.params
    );
}

#[tokio::test]
async fn sort_and_filter_on_a_calc_column_use_its_value_and_error() {
    let f = fixture().await;
    let mut tab = f.data_tab("t1", "Orders", net());
    tab["sort"] = json!([{ "column": "c_net", "dir": "desc" }]);
    tab["filters"] = json!([
        { "column": "c_net", "op": "gt", "values": ["1"] },
        { "column": "name", "op": "eq", "values": ["x"] }
    ]);
    let (wb, _) = f.workbook(json!([tab])).await;
    let open = f.open(wb, "t1").await;
    f.engine.clear();
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(window_body(&open["session"], 0)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let w = f.engine.executed().pop().unwrap();
    assert!(w.sql.contains("\"c_net__v\" > ?"), "{}", w.sql);
    let order = &w.sql[w.sql.rfind("ORDER BY").unwrap()..];
    assert!(
        order.starts_with("ORDER BY \"c_net__s\" ASC") && order.contains("\"c_net__v\" DESC"),
        "{order}"
    );
    assert_eq!(
        &w.params[w.params.len() - 2..],
        &[Param::Decimal("1".into()), Param::Str("x".into())]
    );

    // is_error filters on `e`; count runs over the compiled relation with the same params.
    let mut tab = f.data_tab("t1", "Orders", net());
    tab["filters"] = json!([{ "column": "c_net", "op": "is_error" }]);
    let (wb, _) = f.workbook(json!([tab])).await;
    let open = f.open(wb, "t1").await;
    f.engine.clear();
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/count"),
            &f.owner_tok,
            Some(json!({ "session": open["session"] })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 5);
    let c = f.engine.executed().pop().unwrap();
    assert!(
        c.sql.starts_with("SELECT count(*) FROM (SELECT"),
        "{}",
        c.sql
    );
    // In the WHERE itself (the relation's select list also tests `c_net__e` for its rank).
    assert!(
        c.sql.ends_with(" WHERE (\"c_net__e\" IS NOT NULL)"),
        "{}",
        c.sql
    );

    // A calc id that is not on the tab is stale: skipped and listed, not a 400 (S4 spec §4.7).
    let mut tab = f.data_tab("t1", "Orders", net());
    tab["filters"] = json!([{ "column": "c_zz", "op": "is_error" }]);
    let (wb, _) = f.workbook(json!([tab])).await;
    let open = f.open(wb, "t1").await;
    assert_eq!(open["stale"][0]["column"], json!("c_zz"), "{open}");
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/count"),
            &f.owner_tok,
            Some(json!({ "session": open["session"] })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let c = f.engine.executed().pop().unwrap();
    assert!(!c.sql.contains("c_zz"), "{}", c.sql);
}

#[tokio::test]
async fn summary_over_a_calc_column_aggregates_its_value() {
    let f = fixture().await;
    let (wb, _) = f.workbook(json!([f.data_tab("t1", "Orders", net())])).await;
    let open = f.open(wb, "t1").await;
    f.engine.clear();
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/summary"),
            &f.owner_tok,
            Some(json!({ "session": open["session"], "column": "c_net", "rows": "all" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["sum"], "3.00");
    let q = f.engine.executed().pop().unwrap();
    assert!(
        q.sql
            .starts_with("SELECT count(\"c_net__v\"), sum(\"c_net__v\")"),
        "{}",
        q.sql
    );
}

#[tokio::test]
async fn changing_a_formula_does_not_reuse_the_old_boundary_index() {
    let f = fixture().await;
    let (wb, rev) = f.workbook(json!([f.data_tab("t1", "Orders", net())])).await;
    let open = f.open(wb, "t1").await;
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(window_body(&open["session"], 600)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(f.engine.boundary_builds(), 1);

    let calcs = json!([{ "id": "c_net", "name": "Net", "formula": "=[@amount]*3" }]);
    let doc = json!({ "schema": 1, "active_tab": "t1",
                      "tabs": [f.data_tab("t1", "Orders", calcs)] });
    let (s, v) = f.put_doc(wb, &f.owner_tok, doc, rev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let open = f.open(wb, "t1").await;
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(window_body(&open["session"], 600)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(f.engine.boundary_builds(), 2, "a stale index was reused");
}

#[tokio::test]
async fn changing_a_formula_does_not_reuse_the_old_index_on_edge_or_count() {
    let f = fixture().await;
    let (wb, rev) = f.workbook(json!([f.data_tab("t1", "Orders", net())])).await;
    let edge = |session: Value| {
        let f = &f;
        async move {
            let (s, v) = f
                .post(
                    &format!("/{wb}/tabs/t1/edge"),
                    &f.owner_tok,
                    Some(json!({ "session": session, "column": "c_net",
                                 "from_row": 0, "dir": "down" })),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{v}");
        }
    };
    let count = |session: Value| {
        let f = &f;
        async move {
            let (s, v) = f
                .post(
                    &format!("/{wb}/tabs/t1/count"),
                    &f.owner_tok,
                    Some(json!({ "session": session })),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{v}");
            v["total"].as_u64().unwrap()
        }
    };
    let open = f.open(wb, "t1").await;
    edge(open["session"].clone()).await;
    assert_eq!(f.engine.boundary_builds(), 1);
    edge(open["session"].clone()).await;
    assert_eq!(
        f.engine.boundary_builds(),
        1,
        "the same edge reuses its index"
    );
    // The built index holds the total (900 in the fake), so count reads it.
    assert_eq!(count(open["session"].clone()).await, 900);

    let calcs = json!([{ "id": "c_net", "name": "Net", "formula": "=[@amount]*3" }]);
    let doc = json!({ "schema": 1, "active_tab": "t1",
                      "tabs": [f.data_tab("t1", "Orders", calcs)] });
    let (s, v) = f.put_doc(wb, &f.owner_tok, doc, rev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let open = f.open(wb, "t1").await;
    // Another formula: count runs (5 in the fake) instead of reading the old index's total.
    assert_eq!(
        count(open["session"].clone()).await,
        5,
        "count read the old formula's index"
    );
    edge(open["session"].clone()).await;
    assert_eq!(
        f.engine.boundary_builds(),
        2,
        "edge reused the old formula's index"
    );
}

#[tokio::test]
async fn a_session_reads_lookups_at_its_open_snapshot_and_a_new_open_rebuilds() {
    let f = fixture().await;
    let calcs =
        json!([{ "id": "c_tot", "name": "Tot", "formula": "=SUM(Prices[price])+[@amount]" }]);
    let mut prices = f.data_tab("t2", "Prices", json!([]));
    prices["source"] = f.source("prices");
    let (wb, _) = f
        .workbook(json!([f.data_tab("t1", "Orders", calcs), prices]))
        .await;
    let f = &f;
    let window = |session: Value| async move {
        let (s, v) = f
            .post(
                &format!("/{wb}/tabs/t1/window"),
                &f.owner_tok,
                Some(window_body(&session, 600)),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    };
    let builds = |snap: i64| {
        f.engine
            .executed()
            .into_iter()
            .filter(|c| c.sql.contains(" AS dup FROM ("))
            .filter(|c| {
                c.sql
                    .contains(&format!("\"prices\" FOR VERSION AS OF {snap}"))
            })
            .count()
    };
    let open = f.open(wb, "t1").await;
    window(open["session"].clone()).await;
    assert_eq!(f.engine.boundary_builds(), 1);
    assert_eq!(builds(70), 1, "{:?}", f.engine.executed());

    // New data in the lookup tab's table mid-session: the session keeps reading the lookup at
    // the snapshot of its open, so its index key and row order stay put between pages.
    f.engine
        .prices_snap
        .store(71, std::sync::atomic::Ordering::SeqCst);
    window(open["session"].clone()).await;
    assert_eq!(
        f.engine.boundary_builds(),
        1,
        "a page of the same session rebuilt its index over the new lookup snapshot"
    );
    assert_eq!(builds(71), 0);
    let lookup_reads: Vec<String> = f
        .engine
        .calls()
        .into_iter()
        .map(|c| c.sql)
        .filter(|s| s.contains("\"prices\" FOR VERSION AS OF 71"))
        .collect();
    assert!(lookup_reads.is_empty(), "{lookup_reads:?}");

    // A new open pins the new snapshot: the old index is not reused.
    let reopen = f.open(wb, "t1").await;
    window(reopen["session"].clone()).await;
    assert_eq!(
        f.engine.boundary_builds(),
        2,
        "a stale lookup index was reused"
    );
    assert_eq!(builds(71), 1);
}

#[tokio::test]
async fn a_sheet_lift_reads_now_at_the_session_open_time() {
    let f = fixture().await;
    let stamp = json!([{ "id": "c_at", "name": "At", "formula": "=NOW()" }]);
    let sheet = json!({ "key": "s", "name": "S", "kind": "sheet", "columns": [], "order": [],
                        "frozen": { "columns": 0 }, "sort": [], "filters": [] });
    let (wb, version) = f
        .workbook(json!([f.data_tab("t1", "Orders", stamp), sheet.clone()]))
        .await;
    // The lift's one answer row: the value and error columns of its one expression.
    *f.engine.rows.lock().unwrap() = vec![vec![json!(3.0), Value::Null]];
    let (s, v) = f
        .req(
            "POST",
            &f.slug,
            &format!("/{wb}/tabs/s/cells"),
            &f.owner_tok,
            Some(json!({ "ops": [{ "op": "set", "r": 0, "c": 0,
                                   "input": "=SUM(Orders[amount])" }] })),
            Some(version),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let version = v["version"].as_i64().unwrap_or(version);

    // A session opened two hours ago: its lifts read NOW() at that open, not at the request.
    let opened = chrono::Utc::now() - chrono::Duration::hours(2);
    let tab: egret_sheets::SheetTab = serde_json::from_value(sheet).unwrap();
    let claims = egret_sheets::session::SessionClaims::new(
        wb,
        "s".into(),
        f.owner,
        version,
        Default::default(),
        opened,
    )
    .for_tab(&tab);
    let session = egret_sheets::session::SessionSigner::new(b"calc-test-secret").encode(&claims);
    f.engine.clear();
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/s/cells/read"),
            &f.owner_tok,
            Some(json!({ "session": session,
                         "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 } })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let lifts: Vec<String> = f
        .engine
        .executed()
        .into_iter()
        .map(|c| c.sql)
        .filter(|s| s.contains("row_number() OVER ()"))
        .collect();
    assert!(!lifts.is_empty(), "no lift ran: {:?}", f.engine.executed());
    let at = opened.format("%Y-%m-%d %H:%M:00").to_string();
    for sql in &lifts {
        assert!(
            sql.contains(&at),
            "NOW() is not the session open time {at}: {sql}"
        );
    }
}

#[tokio::test]
async fn calc_columns_on_a_starrocks_source_say_they_need_trino() {
    let f = fixture().await;
    let mut tab = f.data_tab("t1", "Orders", net());
    tab["source"]["database_id"] = json!(f.starrocks);
    let (wb, _) = f.workbook(json!([tab])).await;
    let v = f.open(wb, "t1").await;
    let cols = v["columns"].as_array().unwrap();
    assert_eq!(cols[2]["id"], "c_net");
    assert_eq!(cols[2]["error"]["code"], "#VALUE!");
    assert_eq!(
        cols[2]["error"]["message"],
        "Calculated columns need a Trino connection"
    );
    let (s, v) = f
        .post(
            &format!("/{wb}/formula/check"),
            &f.owner_tok,
            Some(json!({ "tab": "t1", "formula": "=[@amount]+1" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], false);
    assert_eq!(
        v["error"]["message"],
        "Calculated columns need a Trino connection"
    );
    assert!(
        f.engine
            .executed()
            .iter()
            .all(|c| !c.sql.contains("c_net__v")),
        "no Trino calc SQL reaches a StarRocks engine"
    );
}

// ── renames rewrite formulas (spec §4.1) ────────────────────────────────────

#[tokio::test]
async fn renaming_a_calc_column_or_a_data_tab_rewrites_formulas() {
    let f = fixture().await;
    let t1 = f.data_tab(
        "t1",
        "Orders",
        json!([
            { "id": "c_net", "name": "Net", "formula": "=[@amount]*2" },
            { "id": "c_dbl", "name": "Double", "formula": "=[@Net]*2+[net]+SUM(Orders[Net])+LEN(\"[@Net]\")" }
        ]),
    );
    let t2 = f.data_tab(
        "t2",
        "Other",
        json!([{ "id": "c_x", "name": "X", "formula": "=SUM(Orders[amount])+SUM(Orders[Net])" }]),
    );
    let (wb, rev) = f.workbook(json!([t1, t2])).await;

    let mut doc = f.get(wb).await["doc"].clone();
    doc["tabs"][0]["calculated"][0]["name"] = json!("Margin");
    let (s, v) = f.put_doc(wb, &f.owner_tok, doc, rev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let doc = &v["doc"];
    assert_eq!(
        doc["tabs"][0]["calculated"][1]["formula"],
        "=[@Margin]*2+[Margin]+SUM(Orders[Margin])+LEN(\"[@Net]\")"
    );
    assert_eq!(
        doc["tabs"][1]["calculated"][0]["formula"],
        "=SUM(Orders[amount])+SUM(Orders[Margin])"
    );

    let rev = v["version"].as_i64().unwrap();
    let mut doc = doc.clone();
    doc["tabs"][0]["name"] = json!("Sales 2026");
    let (s, v) = f.put_doc(wb, &f.owner_tok, doc, rev).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["doc"]["tabs"][1]["calculated"][0]["formula"],
        "=SUM('Sales 2026'[amount])+SUM('Sales 2026'[Margin])"
    );
    assert_eq!(
        v["doc"]["tabs"][0]["calculated"][1]["formula"],
        "=[@Margin]*2+[Margin]+SUM('Sales 2026'[Margin])+LEN(\"[@Net]\")"
    );
}
