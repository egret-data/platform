//! S4 B2 — stale references are skipped and listed (S4 spec §4.7, decision S4-9).
//! DB-gated on `egret_test`; a real `CedarPdp`, and a fake `QueryExecPort` whose source has
//! lost the `region` column a tab's filter and sort still name.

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
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            log: StdMutex::new(Vec::new()),
            row_filtered: StdMutex::new(None),
            columns: vec![col("amount", "decimal(12, 2)"), col("name", "varchar")],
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
    Fixture {
        db: db.clone(),
        owner_tok: token_for(&sessions, owner).await,
        viewer,
        viewer_tok: token_for(&sessions, viewer).await,
        app: sheets_app(st),
        slug,
        database,
        engine,
    }
}

impl Fixture {
    async fn post(&self, path: &str, tok: &str, body: Option<Value>) -> (StatusCode, Value) {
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
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A workbook whose tab `t1` filters `region = "N"` and sorts `region desc`, plus
    /// `extra` merged into the tab.
    async fn stale_workbook(&self, extra: Value) -> Uuid {
        let mut tab = json!({ "key": "t1", "name": "Orders", "kind": "data",
            "source": { "type": "table", "database_id": self.database, "catalog": "iceberg",
                        "schema": "sales", "table": "orders" },
            "columns": [], "order": [], "frozen": { "columns": 0 },
            "sort": [{ "column": "region", "dir": "desc" }],
            "filters": [{ "column": "region", "op": "eq", "values": ["N"] }] });
        for (k, v) in extra.as_object().unwrap() {
            tab[k] = v.clone();
        }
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

    async fn open(&self, wb: Uuid, tok: &str) -> Value {
        let (s, v) = self.post(&format!("/{wb}/tabs/t1/open"), tok, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    /// `(version, doc text, version rows)` of the stored workbook.
    async fn stored(&self, wb: Uuid) -> (i64, String, i64) {
        sqlx::query_as(
            "SELECT w.version, v.doc::text, \
                    (SELECT count(*) FROM sheets.workbook_versions x WHERE x.workbook_id = w.id) \
             FROM sheets.workbooks w \
             JOIN sheets.workbook_versions v ON v.workbook_id = w.id AND v.version = w.version \
             WHERE w.id = $1",
        )
        .bind(wb)
        .fetch_one(&self.db.pool)
        .await
        .expect("stored workbook")
    }
}

fn session_of(open: &Value) -> String {
    open["session"]
        .as_str()
        .expect("pinned session")
        .to_string()
}

#[tokio::test]
async fn dropped_filter_column_is_skipped_and_listed() {
    let f = fixture().await;
    let wb = f.stale_workbook(json!({})).await;
    let open = f.open(wb, &f.viewer_tok).await;
    assert_eq!(
        open["stale"],
        json!([
            { "kind": "filter", "tab": "t1", "column": "region", "label": "region", "index": 0 },
            { "kind": "sort", "tab": "t1", "column": "region", "label": "region", "index": 0 },
        ]),
        "{open}"
    );
    assert_eq!(open["warnings"][0]["code"], json!("stale_refs"), "{open}");
    assert_eq!(
        open["warnings"][0]["message"],
        json!("2 settings refer to columns that are no longer in sales.orders."),
    );
    let session = session_of(&open);
    let t = |route: &str| format!("/{wb}/tabs/t1/{route}");
    let bodies = [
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
    ];
    for (route, body) in bodies {
        f.engine.clear();
        let (s, v) = f.post(&t(route), &f.viewer_tok, Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{route}: {v}");
        // Rows are not filtered by the skipped filter: no bound "N", no `region` anywhere.
        for c in f.engine.calls() {
            assert!(!c.sql.contains("region"), "{route}: {}", c.sql);
            assert!(
                !c.params.contains(&Param::Str("N".into())),
                "{route}: {c:?}"
            );
        }
    }
    let (_, count) = f
        .post(
            &t("count"),
            &f.viewer_tok,
            Some(json!({ "session": session })),
        )
        .await;
    assert_eq!(count["total"], json!(8), "unfiltered: {count}");
}

#[tokio::test]
async fn two_filters_the_first_stale_still_applies_the_second() {
    let f = fixture().await;
    let wb = f
        .stale_workbook(json!({
            "sort": [],
            "filters": [
                { "column": "region", "op": "eq", "values": ["N"] },
                { "column": "name", "op": "eq", "values": ["keep"] },
            ],
        }))
        .await;
    let open = f.open(wb, &f.viewer_tok).await;
    assert_eq!(
        open["stale"],
        json!([{ "kind": "filter", "tab": "t1", "column": "region", "label": "region", "index": 0 }]),
    );
    f.engine.clear();
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/count"),
            &f.viewer_tok,
            Some(json!({ "session": session_of(&open) })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let count = f
        .engine
        .calls()
        .into_iter()
        .find(|c| c.sql.starts_with("SELECT count(*)"))
        .expect("count statement");
    assert!(count.sql.contains("\"name\" = ?"), "{}", count.sql);
    assert_eq!(count.params, vec![Param::Str("keep".into())]);
}

#[tokio::test]
async fn stale_columns_and_frozen_are_listed_not_fatal() {
    let f = fixture().await;
    let wb = f
        .stale_workbook(json!({
            "sort": [], "filters": [],
            "columns": [{ "id": "region", "label": "Region", "hidden": false, "width": 90,
                          "format": { "kind": "percent", "decimals": 1 } },
                        { "id": "name", "hidden": true, "width": 90 }],
            "order": ["region", "amount", "name"],
            "frozen": { "columns": 3 },
        }))
        .await;
    let open = f.open(wb, &f.viewer_tok).await;
    assert_eq!(
        open["stale"],
        json!([
            { "kind": "column", "tab": "t1", "column": "region", "label": "Region", "index": 0 },
            { "kind": "frozen", "tab": "t1", "column": "", "label": "", "index": 1 },
        ]),
        "{open}"
    );
    let ids: Vec<&str> = open["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["amount", "name"]);
}

#[tokio::test]
async fn a_fresh_tab_has_no_stale_refs_or_warnings() {
    let f = fixture().await;
    let wb = f
        .stale_workbook(json!({ "sort": [{ "column": "name", "dir": "asc" }], "filters": [] }))
        .await;
    let open = f.open(wb, &f.viewer_tok).await;
    assert_eq!(open["stale"], json!([]));
    assert_eq!(open["warnings"], json!([]));
}

#[tokio::test]
async fn refresh_never_changes_the_doc() {
    let f = fixture().await;
    let wb = f.stale_workbook(json!({})).await;
    let before = f.stored(wb).await;
    let open = f.open(wb, &f.owner_tok).await;
    let (s, refreshed) = f
        .post(&format!("/{wb}/tabs/t1/refresh"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{refreshed}");
    assert_eq!(refreshed["stale"], open["stale"]);
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/window"),
            &f.owner_tok,
            Some(json!({ "session": session_of(&refreshed), "offset": 0, "limit": 50 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        f.stored(wb).await,
        before,
        "the server never rewrites the doc"
    );
}

#[tokio::test]
async fn skipped_filter_only_widens_within_viewer_rows() {
    let f = fixture().await;
    let wb = f.stale_workbook(json!({})).await;
    *f.engine.row_filtered.lock().unwrap() = Some(f.viewer);
    let open = f.open(wb, &f.viewer_tok).await;
    f.engine.clear();
    let (s, v) = f
        .post(
            &format!("/{wb}/tabs/t1/count"),
            &f.viewer_tok,
            Some(json!({ "session": session_of(&open) })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The engine's row filter for the viewer still bounds the rows: 3, not everyone's 8.
    assert_eq!(v["total"], json!(3), "{v}");
    let calls = f.engine.calls();
    assert!(!calls.is_empty());
    for c in &calls {
        assert_eq!(c.principal, f.viewer, "ran as someone else: {}", c.sql);
    }
}
