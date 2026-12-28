//! B4 — open, session pin, first-screen window (spec §5–§6, S1-8, S1-9).
//! DB-gated on `egret_test`; a real `CedarPdp`, and a fake `QueryExecPort` that
//! records every SQL text the routes send as the viewer.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, QueryExecPort};
use egret_sheets::session::{SessionClaims, SessionSigner, SESSION_TTL_SECS};
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

const SECRET: &[u8] = b"b4-test-secret";

/// Logged as the principal of the service-identity snapshot read: no user has it.
const SERVICE: Uuid = Uuid::from_u128(u128::MAX);

#[derive(Clone, Copy, PartialEq)]
enum Snap {
    Id(i64),
    StringId(i64),
    NotIceberg,
    Empty,
    /// The service identity itself is denied on `$history`.
    Forbidden,
    /// The engine is unreachable for the service read.
    Down,
}

struct FakeEngine {
    log: StdMutex<Vec<(Uuid, String)>>,
    snap: StdMutex<Snap>,
    /// `Some(id)`: the viewer may read `$history` themselves and sees `id`.
    viewer_history: StdMutex<Option<i64>>,
    forbid_reads: StdMutex<bool>,
    /// The one row the data-tab lift gets back (value and error per expression).
    lift_row: StdMutex<Vec<Value>>,
    columns: Vec<ColumnMeta>,
    rows: Vec<Vec<Value>>,
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            log: StdMutex::new(Vec::new()),
            snap: StdMutex::new(Snap::Id(42)),
            viewer_history: StdMutex::new(None),
            forbid_reads: StdMutex::new(false),
            lift_row: StdMutex::new(vec![json!("12.50"), Value::Null]),
            columns: vec![
                col("amount", "decimal(12, 2)"),
                col("shipped", "date"),
                col("at", "timestamp(3) with time zone"),
                col("select", "varchar"),
                col("we\"ird", "bigint"),
            ],
            rows: vec![
                vec![
                    json!("-0.10"),
                    json!("1995-03-14"),
                    json!("2024-01-02 10:04:05.000 Asia/Bangkok"),
                    json!("x"),
                    json!(7),
                ],
                vec![
                    json!(null),
                    json!(null),
                    json!(null),
                    json!(null),
                    json!(null),
                ],
            ],
        }
    }
    fn sqls(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(_, s)| s.clone())
            .collect()
    }
    fn principals(&self) -> Vec<Uuid> {
        self.log.lock().unwrap().iter().map(|(p, _)| *p).collect()
    }
    fn clear(&self) {
        self.log.lock().unwrap().clear();
    }
    /// The service identity ran only the snapshot read; every other statement
    /// (describe, window, count…) ran as `viewer`.
    fn assert_data_as(&self, viewer: Uuid) {
        let log = self.log.lock().unwrap().clone();
        assert!(
            log.iter().any(|(p, _)| *p != SERVICE),
            "no data statement: {log:?}"
        );
        for (p, sql) in &log {
            if *p == SERVICE {
                assert!(
                    sql.starts_with("SELECT snapshot_id FROM ") && sql.ends_with("$history\" WHERE is_current_ancestor ORDER BY made_current_at DESC LIMIT 1"),
                    "service identity ran a data statement: {sql}"
                );
            } else {
                assert_eq!(*p, viewer, "{sql:?} ran as {p}, not the viewer {viewer}");
            }
        }
    }
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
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
        self.log
            .lock()
            .unwrap()
            .push((principal.0, format!("DESCRIBE {sql}")));
        if *self.forbid_reads.lock().unwrap() {
            return Err(Error::Forbidden);
        }
        Ok(self.columns.clone())
    }

    async fn current_snapshot_as_service(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        catalog: &str,
        schema: &str,
        table: &str,
        _timeout: std::time::Duration,
    ) -> Result<Option<i64>, Error> {
        self.log.lock().unwrap().push((
            SERVICE,
            egret_query_api::iceberg_snapshot_sql(catalog, schema, table),
        ));
        match *self.snap.lock().unwrap() {
            Snap::Id(id) | Snap::StringId(id) => Ok(Some(id)),
            Snap::Empty => Ok(None),
            Snap::NotIceberg => Err(Error::NotFound("orders$history".into())),
            Snap::Forbidden => Err(Error::Forbidden),
            Snap::Down => Err(Error::Internal(anyhow::anyhow!("connect refused"))),
        }
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.log
            .lock()
            .unwrap()
            .push((principal.0, sql.to_string()));
        if sql.contains("$history") {
            // By default like the demo stack's Ranger policy: a viewer holds no
            // grant on Iceberg metadata tables, only on the table itself.
            return match *self.viewer_history.lock().unwrap() {
                Some(id) => Ok(TabularResult {
                    columns: vec![col("snapshot_id", "bigint")],
                    rows: vec![vec![json!(id.to_string())]],
                    row_count: 1,
                    ..Default::default()
                }),
                None => Err(Error::Forbidden),
            };
        }
        if *self.forbid_reads.lock().unwrap() {
            return Err(Error::Forbidden);
        }
        if sql.contains("\"c0__v\"") {
            return Ok(TabularResult {
                columns: Vec::new(),
                rows: vec![self.lift_row.lock().unwrap().clone()],
                row_count: 1,
                ..Default::default()
            });
        }
        let rows: Vec<Vec<Value>> = self.rows.iter().take(limits.max_rows).cloned().collect();
        Ok(TabularResult {
            columns: self.columns.clone(),
            row_count: rows.len() as u64,
            rows,
            ..Default::default()
        })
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
    ws: Uuid,
    slug: String,
    owner: Uuid,
    database: Uuid,
    other_ws_database: Uuid,
    owner_tok: String,
    editor_tok: String,
    viewer_tok: String,
    /// The `viewer_tok` user: every source statement must run as this id.
    viewer: Uuid,
    limited: Uuid,
    limited_tok: String,
    /// `sheet:read` + `sheet:write`, no `query:run`.
    writer_tok: String,
    engine: Arc<FakeEngine>,
    signer: SessionSigner,
    audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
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

/// A workspace role holding `sheet:read` and `sheet:write` but not `query:run`.
async fn sheet_writer_role(db: &Db) -> String {
    let name = format!("sheet_writer_{}", Uuid::new_v4().simple());
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    for perm in ["sheet:read", "sheet:write"] {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(perm)
            .execute(&db.pool)
            .await
            .expect("grant");
    }
    name
}

async fn fixture() -> Fixture {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let editor = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let limited = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    let (other_ws, _) = seed_workspace(&db, owner).await;
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, editor, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let role = sheet_only_role(&db).await;
    add_member(&db, ws, limited, &role).await;
    let writer = seed_user(&db).await;
    let writer_role = sheet_writer_role(&db).await;
    add_member(&db, ws, writer, &writer_role).await;
    let database = insert_database(&db, ws, "trino").await;
    let other_ws_database = insert_database(&db, other_ws, "trino").await;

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
    let signer = SessionSigner::new(SECRET);
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: signer.clone(),
        windows: Default::default(),
        sheets: Default::default(),
        hub: Default::default(),
    };
    Fixture {
        owner_tok: token_for(&sessions, owner).await,
        editor_tok: token_for(&sessions, editor).await,
        viewer_tok: token_for(&sessions, viewer).await,
        viewer,
        limited_tok: token_for(&sessions, limited).await,
        writer_tok: token_for(&sessions, writer).await,
        db,
        app: sheets_app(st),
        ws,
        slug,
        owner,
        database,
        other_ws_database,
        limited,
        engine,
        signer,
        audit_rx: Arc::new(Mutex::new(rx)),
    }
}

impl Fixture {
    async fn call(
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
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, v)
    }

    fn table_source(&self) -> Value {
        json!({ "type": "table", "database_id": self.database, "catalog": "iceberg",
                "schema": "sales", "table": "orders" })
    }

    fn tab(&self, key: &str, source: Value) -> Value {
        json!({ "key": key, "name": "Orders", "kind": "data", "source": source,
                "columns": [{ "id": "amount", "label": "Amount", "hidden": false, "width": 120,
                              "format": { "kind": "general" } }],
                "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] })
    }

    async fn workbook(&self, tabs: Vec<Value>) -> (Uuid, i64) {
        let doc = json!({ "schema": 1, "active_tab": tabs[0]["key"], "tabs": tabs });
        let (s, v) = self
            .call(
                "POST",
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        // The create read each source as the owner (G3 A6); a test looks at what follows.
        self.engine.clear();
        (
            Uuid::parse_str(v["id"].as_str().unwrap()).unwrap(),
            v["version"].as_i64().unwrap(),
        )
    }

    async fn table_workbook(&self) -> Uuid {
        self.workbook(vec![self.tab("t1", self.table_source())])
            .await
            .0
    }

    async fn open(&self, wb: Uuid, tab: &str, tok: &str) -> (StatusCode, Value) {
        self.call("POST", &format!("/{wb}/tabs/{tab}/open"), tok, None)
            .await
    }

    async fn window(&self, wb: Uuid, tab: &str, tok: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", &format!("/{wb}/tabs/{tab}/window"), tok, Some(body))
            .await
    }

    async fn drain_audit(&self) -> Vec<AuditEvent> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            out.push(e);
        }
        out
    }

    fn token(
        &self,
        wb: Uuid,
        tab: &str,
        usr: Uuid,
        ver: i64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> String {
        let mut snaps = BTreeMap::new();
        snaps.insert("iceberg.sales.orders".to_string(), 42_i64);
        // Bound to the tab `table_workbook` saves.
        let sheet_tab: egret_sheets::dto::SheetTab =
            serde_json::from_value(self.tab(tab, self.table_source())).unwrap();
        self.signer
            .encode(&SessionClaims::new(wb, tab.into(), usr, ver, snaps, now).for_tab(&sheet_tab))
    }
}

fn sheet_mutation(events: &[AuditEvent], action: &str, workbook: Uuid) -> Option<Value> {
    events.iter().find_map(|e| match e {
        AuditEvent::Mutation {
            action: a,
            resource_type,
            resource_id,
            detail,
            ..
        } if a == action
            && resource_type == "sheet"
            && resource_id.as_deref() == Some(workbook.to_string().as_str()) =>
        {
            Some(detail.clone())
        }
        _ => None,
    })
}

async fn seed_dataset(f: &Fixture, table: Option<&str>, sql: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.datasets (workspace_id, database_id, name, catalog, schema_name, table_name, sql) \
         VALUES ($1, $2, $3, 'iceberg', 'sales', $4, $5) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.database)
    .bind(format!("ds_{}", Uuid::new_v4().simple()))
    .bind(table)
    .bind(sql)
    .fetch_one(&f.db.pool)
    .await
    .expect("insert dataset")
}

async fn seed_saved_query(f: &Fixture, sql: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.saved_queries (workspace_id, database_id, name, sql) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.database)
    .bind(format!("q_{}", Uuid::new_v4().simple()))
    .bind(sql)
    .fetch_one(&f.db.pool)
    .await
    .expect("insert saved query")
}

// ── open ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn open_table_pins_the_iceberg_snapshot_and_window_reads_it() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    f.drain_audit().await;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(true));
    let session = v["session"].as_str().expect("session").to_string();
    assert_eq!(
        v["columns"][0],
        json!({ "id": "amount", "title": "Amount", "type": "n", "key": false, "masked": null,
                "calc": false, "formula": null, "error": null })
    );
    assert_eq!(v["kind"], json!("data"));
    assert!(v.get("sheet").is_none(), "a data tab carries no sheet: {v}");
    assert_eq!(v["columns"][1]["type"], json!("d"));
    assert_eq!(v["columns"][2]["type"], json!("ts"));
    assert_eq!(v["columns"][3]["title"], json!("select"));
    assert!(v["data_as_of"].is_string());
    let sqls = f.engine.sqls();
    // The viewer's access is checked first (#1307), then the pin is read.
    assert_eq!(
        sqls[0],
        "DESCRIBE SELECT * FROM \"iceberg\".\"sales\".\"orders\""
    );
    assert_eq!(sqls[1], "SELECT snapshot_id FROM \"iceberg\".\"sales\".\"orders$history\" WHERE is_current_ancestor ORDER BY made_current_at DESC LIMIT 1");
    assert_eq!(
        sqls[2],
        "DESCRIBE SELECT * FROM \"iceberg\".\"sales\".\"orders\" FOR VERSION AS OF 42"
    );
    // The pin was read as the service; the describes ran as the viewer, never
    // the workbook's creator.
    assert_eq!(f.engine.principals()[1], SERVICE);
    f.engine.assert_data_as(f.viewer);
    let events = f.drain_audit().await;
    let open = sheet_mutation(&events, "sheet.open", wb).expect("sheet.open audited");
    assert_eq!(open["version"], json!(1));
    assert_eq!(open["tab"], json!("t1"));
    assert_eq!(open["pinned"], json!(true));

    // The table moves on: the session still reads snapshot 42.
    *f.engine.snap.lock().unwrap() = Snap::Id(99);
    f.engine.clear();
    let (s, w) = f
        .window(
            wb,
            "t1",
            &f.viewer_tok,
            json!({ "offset": 0, "limit": 50, "session": session }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    // The window statement ran as the viewer (row filters and masks are per
    // viewer), and the service identity was not used at all.
    assert!(!f.engine.principals().contains(&SERVICE));
    f.engine.assert_data_as(f.viewer);
    let sqls = f.engine.sqls();
    assert!(
        sqls.iter().all(|q| !q.contains("$history")),
        "window must not re-read the snapshot: {sqls:?}"
    );
    assert_eq!(
        sqls.last().unwrap(),
        "SELECT * FROM \"iceberg\".\"sales\".\"orders\" FOR VERSION AS OF 42 ORDER BY \"amount\" ASC NULLS LAST, \"shipped\" ASC NULLS LAST, \"at\" ASC NULLS LAST, \"select\" ASC NULLS LAST, \"we\"\"ird\" ASC NULLS LAST LIMIT 50"
    );
    assert_eq!(
        w["rows"][0],
        json!([
            { "t": "n", "v": "-0.10" },
            { "t": "d", "v": "1995-03-14" },
            { "t": "ts", "v": "2024-01-02T03:04:05Z" },
            { "t": "s", "v": "x" },
            { "t": "n", "v": "7" }
        ])
    );
    assert_eq!(
        w["rows"][1],
        json!([{ "t": "null" }, { "t": "null" }, { "t": "null" }, { "t": "null" }, { "t": "null" }])
    );
    assert_eq!(w["offset"], json!(0));
    assert_eq!(w["session"], json!(session));
    assert_eq!(w["total"], Value::Null);
    // Decimal stays a JSON string, never a number.
    assert!(w["rows"][0][0]["v"].is_string());

    // Refresh issues a new session at the new snapshot and is audited.
    let (s, r) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/t1/refresh"),
            &f.viewer_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_ne!(r["session"], json!(session));
    assert!(f
        .engine
        .sqls()
        .iter()
        .any(|q| q.contains("FOR VERSION AS OF 99")));
    f.engine.assert_data_as(f.viewer);
    assert!(sheet_mutation(&f.drain_audit().await, "sheet.refresh", wb).is_some());
}

#[tokio::test]
async fn snapshot_id_as_string_and_offsets_use_the_dialect() {
    let f = fixture().await;
    *f.engine.snap.lock().unwrap() = Snap::StringId(7);
    let wb = f.table_workbook().await;
    let (_, v) = f.open(wb, "t1", &f.viewer_tok).await;
    let session = v["session"].as_str().unwrap();
    f.engine.clear();
    let (s, _) = f
        .window(
            wb,
            "t1",
            &f.viewer_tok,
            json!({ "offset": 100, "limit": 25, "session": session }),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let last = f.engine.sqls().last().unwrap().clone();
    assert!(last.contains("FOR VERSION AS OF 7 ORDER BY "), "{last}");
    assert!(last.ends_with(" OFFSET 100 LIMIT 25"), "{last}");
}

#[tokio::test]
async fn non_iceberg_or_empty_tables_open_live() {
    for snap in [Snap::NotIceberg, Snap::Empty] {
        let f = fixture().await;
        *f.engine.snap.lock().unwrap() = snap;
        let wb = f.table_workbook().await;
        let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["pinned"], json!(false));
        assert_eq!(v["session"], Value::Null);
        assert!(f
            .engine
            .sqls()
            .iter()
            .all(|q| !q.contains("FOR VERSION AS OF")));
        let (s, w) = f
            .window(wb, "t1", &f.viewer_tok, json!({ "offset": 0, "limit": 10 }))
            .await;
        assert_eq!(s, StatusCode::OK, "{w}");
        assert_eq!(f.engine.sqls().last().unwrap(), "SELECT * FROM \"iceberg\".\"sales\".\"orders\" ORDER BY \"amount\" ASC NULLS LAST, \"shipped\" ASC NULLS LAST, \"at\" ASC NULLS LAST, \"select\" ASC NULLS LAST, \"we\"\"ird\" ASC NULLS LAST LIMIT 10");
    }
}

#[tokio::test]
async fn sql_source_is_checked_read_only_wrapped_and_not_pinned() {
    let f = fixture().await;
    let (wb, _) = f
        .workbook(vec![f.tab(
            "t1",
            json!({ "type": "sql", "database_id": f.database, "sql": "SELECT a FROM t;" }),
        )])
        .await;
    let (s, v) = f.open(wb, "t1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(false));
    assert_eq!(v["session"], Value::Null);
    let sqls = f.engine.sqls();
    assert!(sqls.iter().all(|q| !q.contains("$history")), "{sqls:?}");
    assert_eq!(
        sqls[0],
        "DESCRIBE SELECT * FROM (\nSELECT a FROM t\n) AS _egret_sql"
    );
    let (s, _) = f
        .window(wb, "t1", &f.owner_tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(f
        .engine
        .sqls()
        .last()
        .unwrap()
        .contains("FROM (\nSELECT a FROM t\n) AS _egret_sql ORDER BY "));
}

#[tokio::test]
async fn sql_source_that_writes_is_refused_before_the_engine() {
    let f = fixture().await;
    for bad in [
        "DELETE FROM sales.orders",
        "SELECT 1; DROP TABLE sales.orders",
        "SELECT * FROM TABLE(system.query(query => 'DELETE FROM t'))",
        "/* /* */ DELETE FROM t -- */ SELECT 1",
    ] {
        let (wb, _) = f
            .workbook(vec![f.tab(
                "t1",
                json!({ "type": "sql", "database_id": f.database, "sql": bad }),
            )])
            .await;
        f.engine.clear();
        let (s, v) = f.open(wb, "t1", &f.owner_tok).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {v}");
        assert_eq!(v["code"], json!("invalid_input"));
        assert_eq!(v["details"]["field"], json!("source.sql"));
        let (s, _) = f
            .window(wb, "t1", &f.owner_tok, json!({ "offset": 0, "limit": 5 }))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        assert!(
            f.engine.sqls().is_empty(),
            "{bad} reached the engine: {:?}",
            f.engine.sqls()
        );
    }
}

#[tokio::test]
async fn saved_query_source_is_read_only_checked() {
    let f = fixture().await;
    let good = seed_saved_query(&f, "SELECT 1 AS x").await;
    let bad = seed_saved_query(&f, "UPDATE sales.orders SET x = 1").await;
    let (wb, _) = f
        .workbook(vec![
            f.tab("t1", json!({ "type": "saved_query", "query_id": good })),
            f.tab("t2", json!({ "type": "saved_query", "query_id": bad })),
            f.tab(
                "t3",
                json!({ "type": "saved_query", "query_id": Uuid::new_v4() }),
            ),
        ])
        .await;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(false));
    assert_eq!(
        f.engine.sqls()[0],
        "DESCRIBE SELECT * FROM (\nSELECT 1 AS x\n) AS _egret_q"
    );
    f.engine.clear();
    let (s, v) = f.open(wb, "t2", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], json!("source.query_id"));
    assert!(f.engine.sqls().is_empty());
    let (s, _) = f.open(wb, "t3", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn dataset_sources_physical_pinned_virtual_live_and_need_dataset_read() {
    let f = fixture().await;
    let phys = seed_dataset(&f, Some("orders"), None).await;
    let virt = seed_dataset(&f, None, Some("SELECT o.* FROM sales.orders o")).await;
    let bad = seed_dataset(&f, None, Some("DELETE FROM sales.orders")).await;
    let (wb, _) = f
        .workbook(vec![
            f.tab("t1", json!({ "type": "dataset", "dataset_id": phys })),
            f.tab("t2", json!({ "type": "dataset", "dataset_id": virt })),
            f.tab("t3", json!({ "type": "dataset", "dataset_id": bad })),
        ])
        .await;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(true));
    assert!(f.engine.sqls().iter().any(
        |q| q == "DESCRIBE SELECT * FROM \"iceberg\".\"sales\".\"orders\" FOR VERSION AS OF 42"
    ));
    f.engine.clear();
    let (s, v) = f.open(wb, "t2", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(false));
    assert_eq!(
        f.engine.sqls()[0],
        "DESCRIBE SELECT * FROM (\nSELECT o.* FROM sales.orders o\n) AS _egret_ds"
    );
    let (s, v) = f.open(wb, "t3", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // sheet:read alone does not read the dataset: 403 source_forbidden naming it.
    f.engine.clear();
    let (s, v) = f.open(wb, "t1", &f.limited_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("source_forbidden"));
    assert!(v["details"]["object"]
        .as_str()
        .unwrap()
        .starts_with("dataset ds_"));
    assert!(
        f.engine.sqls().is_empty(),
        "a forbidden dataset must not reach the engine"
    );
    // …and the window route enforces the same.
    let (s, v) = f
        .window(wb, "t1", &f.limited_tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("source_forbidden"));
    let _ = f.limited;

    // A trashed dataset is gone.
    sqlx::query("UPDATE analytics.datasets SET deleted_at = now() WHERE id = $1")
        .bind(phys)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, _) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn viewer_without_history_grant_gets_a_pinned_session() {
    // The fake denies the viewer on `$history` (as Ranger does on the demo
    // stack); the open must still pin, because the id is read as the service.
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(true));
    let session = v["session"].as_str().expect("pinned session").to_string();
    // No statement asked the viewer's identity for `$history`.
    let log = f.engine.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .all(|(p, q)| !q.contains("$history") || *p == SERVICE),
        "{log:?}"
    );
    f.engine.assert_data_as(f.viewer);
    f.engine.clear();
    let (s, w) = f
        .window(
            wb,
            "t1",
            &f.viewer_tok,
            json!({ "offset": 0, "limit": 5, "session": session }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    assert!(f
        .engine
        .sqls()
        .last()
        .unwrap()
        .contains("FOR VERSION AS OF 42"));
    f.engine.assert_data_as(f.viewer);
}

#[tokio::test]
async fn a_failed_service_read_opens_unpinned_and_reads_live_as_the_viewer() {
    for snap in [Snap::Forbidden, Snap::Down] {
        let f = fixture().await;
        *f.engine.snap.lock().unwrap() = snap;
        let wb = f.table_workbook().await;
        f.drain_audit().await;
        let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["pinned"], json!(false));
        assert_eq!(v["session"], Value::Null);
        let open = sheet_mutation(&f.drain_audit().await, "sheet.open", wb).expect("audited");
        assert_eq!(open["pinned"], json!(false));
        let (s, w) = f
            .window(wb, "t1", &f.viewer_tok, json!({ "offset": 0, "limit": 10 }))
            .await;
        assert_eq!(s, StatusCode::OK, "{w}");
        assert!(f
            .engine
            .sqls()
            .iter()
            .all(|q| !q.contains("FOR VERSION AS OF")));
        f.engine.assert_data_as(f.viewer);
    }
}

#[tokio::test]
async fn a_failed_service_read_falls_back_to_the_viewers_own_history_grant() {
    let f = fixture().await;
    *f.engine.snap.lock().unwrap() = Snap::Forbidden;
    *f.engine.viewer_history.lock().unwrap() = Some(77);
    let wb = f.table_workbook().await;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(true));
    assert!(v["session"].is_string());
    let log = f.engine.log.lock().unwrap().clone();
    // log[0] is the viewer's access check (#1307).
    assert_eq!(log[0].0, f.viewer, "{log:?}");
    assert_eq!(log[1].0, SERVICE, "{log:?}");
    assert_eq!(log[2].0, f.viewer, "{log:?}");
    assert!(log[2].1.contains("$history"), "{log:?}");
    assert!(log
        .iter()
        .any(|(_, q)| q.starts_with("DESCRIBE ") && q.ends_with("FOR VERSION AS OF 77")));
    f.engine.assert_data_as(f.viewer);
}

#[tokio::test]
async fn engine_403_is_source_forbidden_with_the_object() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    // The viewer's own read is denied: refused before any pin read (#1307).
    *f.engine.forbid_reads.lock().unwrap() = true;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("source_forbidden"));
    assert_eq!(v["details"]["object"], json!("iceberg.sales.orders"));
    assert!(
        v.get("session").is_none(),
        "no session for a denied viewer: {v}"
    );

    // The table itself is refused: source_forbidden, whatever `$history` says.
    *f.engine.snap.lock().unwrap() = Snap::Forbidden;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("source_forbidden"));
    assert!(v.get("session").is_none(), "{v}");

    *f.engine.snap.lock().unwrap() = Snap::NotIceberg;
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["details"]["object"], json!("iceberg.sales.orders"));
    let (s, v) = f
        .window(wb, "t1", &f.viewer_tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("source_forbidden"));
}

/// No `$history` statement, as the service or as anyone else.
fn no_history_read(f: &Fixture) {
    let log = f.engine.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .all(|(p, q)| *p != SERVICE && !q.contains("$history")),
        "a denied caller triggered a $history read: {log:?}"
    );
}

// #1307: the caller's own access is checked before any snapshot read.
#[tokio::test]
async fn a_caller_denied_by_the_engine_triggers_no_history_read() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    *f.engine.forbid_reads.lock().unwrap() = true;
    f.engine.clear();
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("source_forbidden"));
    assert_eq!(v["details"]["object"], json!("iceberg.sales.orders"));
    no_history_read(&f);
}

#[tokio::test]
async fn a_caller_denied_by_the_pdp_triggers_no_history_read() {
    let f = fixture().await;
    // A physical (pinnable) dataset: `sheet:read` alone is refused by the PDP.
    let phys = seed_dataset(&f, Some("orders"), None).await;
    let (wb, _) = f
        .workbook(vec![
            f.tab("t1", json!({ "type": "dataset", "dataset_id": phys }))
        ])
        .await;
    f.engine.clear();
    let (s, v) = f.open(wb, "t1", &f.limited_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("source_forbidden"));
    no_history_read(&f);
}

#[tokio::test]
async fn an_allowed_caller_is_checked_first_and_still_gets_the_pin() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    f.engine.clear();
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(true));
    let log = f.engine.log.lock().unwrap().clone();
    let first_history = log
        .iter()
        .position(|(_, q)| q.contains("$history"))
        .expect("the allowed caller's open reads the snapshot");
    assert_eq!(log[first_history].0, SERVICE, "{log:?}");
    assert!(
        log[..first_history]
            .iter()
            .any(|(p, q)| *p == f.viewer && q.starts_with("DESCRIBE ")),
        "the viewer's describe must run before the $history read: {log:?}"
    );
    f.engine.assert_data_as(f.viewer);
}

#[tokio::test]
async fn a_database_from_another_workspace_is_not_found() {
    let f = fixture().await;
    let (wb, _) = f
        .workbook(vec![f.tab(
            "t1",
            json!({ "type": "sql", "database_id": f.other_ws_database, "sql": "SELECT 1" }),
        )])
        .await;
    let (s, _) = f.open(wb, "t1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(f.engine.sqls().is_empty());
}

// ── session ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn tampered_session_is_400_invalid_session() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let (_, v) = f.open(wb, "t1", &f.viewer_tok).await;
    let session = v["session"].as_str().unwrap().to_string();
    let (head, sig) = session.rsplit_once('.').unwrap();
    let flipped = format!(
        "{head}.{}{}",
        if sig.starts_with('A') { "B" } else { "A" },
        &sig[1..]
    );
    let forged_other_key = SessionSigner::new(b"attacker").encode(&SessionClaims::new(
        wb,
        "t1".into(),
        f.owner,
        1,
        BTreeMap::new(),
        chrono::Utc::now(),
    ));
    f.engine.clear();
    for bad in [
        flipped,
        "garbage".to_string(),
        String::new(),
        forged_other_key,
        format!("{session}x"),
    ] {
        let (s, v) = f
            .window(
                wb,
                "t1",
                &f.viewer_tok,
                json!({ "offset": 0, "limit": 5, "session": bad }),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {v}");
        assert_eq!(v["code"], json!("invalid_session"));
    }
    assert!(
        f.engine.sqls().is_empty(),
        "no engine call on a bad session"
    );
}

#[tokio::test]
async fn a_session_for_another_tab_or_workbook_is_invalid() {
    let f = fixture().await;
    let (wb, _) = f
        .workbook(vec![
            f.tab("t1", f.table_source()),
            f.tab("t2", f.table_source()),
        ])
        .await;
    let other = f.table_workbook().await;
    let (_, v) = f.open(wb, "t1", &f.viewer_tok).await;
    let session = v["session"].as_str().unwrap();
    let (s, v) = f
        .window(
            wb,
            "t2",
            &f.viewer_tok,
            json!({ "offset": 0, "limit": 5, "session": session }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], json!("invalid_session"));
    let (s, v) = f
        .window(
            other,
            "t1",
            &f.viewer_tok,
            json!({ "offset": 0, "limit": 5, "session": session }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], json!("invalid_session"));
}

#[tokio::test]
async fn another_viewers_session_is_403() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let (_, v) = f.open(wb, "t1", &f.owner_tok).await;
    let session = v["session"].as_str().unwrap();
    f.engine.clear();
    let (s, v) = f
        .window(
            wb,
            "t1",
            &f.editor_tok,
            json!({ "offset": 0, "limit": 5, "session": session }),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], json!("session_forbidden"));
    assert!(f.engine.sqls().is_empty());
}

#[tokio::test]
async fn expired_session_is_410() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let long_ago = chrono::Utc::now() - chrono::Duration::seconds(SESSION_TTL_SECS + 5);
    let expired = f.token(wb, "t1", f.owner, 1, long_ago);
    let (s, v) = f
        .window(
            wb,
            "t1",
            &f.owner_tok,
            json!({ "offset": 0, "limit": 5, "session": expired }),
        )
        .await;
    assert_eq!(s, StatusCode::GONE, "{v}");
    assert_eq!(v["code"], json!("session_expired"));
    // A fresh token for the same claims works (the 410 is the expiry, not the key).
    let fresh = f.token(wb, "t1", f.owner, 1, chrono::Utc::now());
    let (s, v) = f
        .window(
            wb,
            "t1",
            &f.owner_tok,
            json!({ "offset": 0, "limit": 5, "session": fresh }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn the_session_reads_the_saved_version_it_names() {
    let f = fixture().await;
    let (wb, v1) = f.workbook(vec![f.tab("t1", f.table_source())]).await;
    let (_, v) = f.open(wb, "t1", &f.owner_tok).await;
    let session = v["session"].as_str().unwrap().to_string();
    // Save v2 pointing the tab at another table (another user, so a new version row).
    let mut src = f.table_source();
    src["table"] = json!("lineitem");
    let doc = json!({ "schema": 1, "active_tab": "t1", "tabs": [f.tab("t1", src)] });
    let (s, w) = f
        .call_with_if_match(wb, v1, &f.editor_tok, json!({ "doc": doc }))
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    f.engine.clear();
    let (s, w) = f
        .window(
            wb,
            "t1",
            &f.owner_tok,
            json!({ "offset": 0, "limit": 5, "session": session }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    let last = f.engine.sqls().last().unwrap().clone();
    assert!(last.contains("\"orders\" FOR VERSION AS OF 42"), "{last}");
    // Without a session the window reads the current version, live.
    let (s, _) = f
        .window(wb, "t1", &f.owner_tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(f
        .engine
        .sqls()
        .last()
        .unwrap()
        .contains("\"lineitem\" ORDER BY "));
    // A session naming a version that no longer exists is expired.
    let gone = f.token(wb, "t1", f.owner, 9_999, chrono::Utc::now());
    let (s, v) = f
        .window(
            wb,
            "t1",
            &f.owner_tok,
            json!({ "offset": 0, "limit": 5, "session": gone }),
        )
        .await;
    assert_eq!(s, StatusCode::GONE, "{v}");
}

// ── window bounds and object checks ─────────────────────────────────────────

#[tokio::test]
async fn window_bounds_and_later_tasks() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let (s, v) = f
        .window(
            wb,
            "t1",
            &f.viewer_tok,
            json!({ "offset": 0, "limit": 501 }),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], json!("limit"));
    let (s, _) = f
        .window(wb, "t1", &f.viewer_tok, json!({ "offset": 0, "limit": 0 }))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = f
        .window(wb, "t1", &f.viewer_tok, json!({ "offset": -1, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = f
        .window(
            wb,
            "t1",
            &f.viewer_tok,
            json!({ "offset": 499, "limit": 500 }),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    // Past the first screen, or a sorted tab: no longer 501 — the boundary
    // index serves them (B5; `tests/b5_window_wire.rs`).
    let (s, _) = f
        .window(
            wb,
            "t1",
            &f.viewer_tok,
            json!({ "offset": 500, "limit": 5 }),
        )
        .await;
    assert_ne!(s, StatusCode::NOT_IMPLEMENTED);
    let mut sorted = f.tab("t1", f.table_source());
    sorted["sort"] = json!([{ "column": "amount", "dir": "desc" }]);
    let (wb2, _) = f.workbook(vec![sorted]).await;
    let (s, v) = f
        .window(wb2, "t1", &f.viewer_tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(f
        .engine
        .sqls()
        .iter()
        .any(|q| q.contains("ORDER BY \"amount\" DESC")));
}

#[tokio::test]
async fn unknown_tab_trashed_workbook_and_strangers() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    let (s, _) = f.open(wb, "nope", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = f.open(Uuid::new_v4(), "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    f.engine.clear();
    let (s, _) = f.open(wb, "t1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = f
        .window(wb, "t1", &f.owner_tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(f.engine.sqls().is_empty());
}

#[tokio::test]
async fn a_user_without_read_on_the_workbook_cannot_open_or_window() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    // A member of the workspace with no sheet permission at all.
    let stranger = seed_user(&f.db).await;
    let tok = {
        let sessions = SessionService::new(
            f.db.clone(),
            chrono::Duration::hours(1),
            chrono::Duration::minutes(5),
        );
        token_for(&sessions, stranger).await
    };
    f.engine.clear();
    let (s, _) = f.open(wb, "t1", &tok).await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    let (s, _) = f
        .window(wb, "t1", &tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    assert!(f.engine.sqls().is_empty());
}

impl Fixture {
    async fn call_with_if_match(
        &self,
        wb: Uuid,
        version: i64,
        tok: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("PUT")
            .uri(format!("/v1/ws/{}/sheets/{wb}", self.slug))
            .header("Cookie", format!("egret_session={tok}"))
            .header("content-type", "application/json")
            .header("if-match", format!("\"{version}\""))
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

#[tokio::test]
async fn sql_sources_need_query_run_to_create_save_open_or_duplicate() {
    let f = fixture().await;
    let writer = f.writer_tok.clone();
    let sql = |text: &str| json!({ "type": "sql", "database_id": f.database, "sql": text });
    let doc = |tabs: Vec<Value>| json!({ "schema": 1, "active_tab": "t1", "tabs": tabs });

    // Create: refused without query:run, allowed with it.
    let body = json!({ "name": "sql wb", "doc": doc(vec![f.tab("t1", sql("SELECT a FROM t"))]) });
    let (s, v) = f.call("POST", "", &writer, Some(body.clone())).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["error"], json!("forbidden"), "{v}");
    let (s, v) = f.call("POST", "", &f.owner_tok, Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let sql_wb = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
    let sql_ver = v["version"].as_i64().unwrap();

    // Save: keeping the stored SQL tab is fine; changing or adding SQL is not.
    let (s, v) = f
        .call_with_if_match(
            sql_wb,
            sql_ver,
            &writer,
            json!({ "name": "renamed",
            "doc": doc(vec![f.tab("t1", sql("SELECT a FROM t"))]) }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let sql_ver = v["version"].as_i64().unwrap();
    let (s, v) = f
        .call_with_if_match(
            sql_wb,
            sql_ver,
            &writer,
            json!({
            "doc": doc(vec![f.tab("t1", sql("SELECT secret FROM t"))]) }),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let (s, v) = f
        .call_with_if_match(
            sql_wb,
            sql_ver,
            &f.owner_tok,
            json!({
            "doc": doc(vec![f.tab("t1", sql("SELECT b FROM t"))]) }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let (table_wb, table_ver) = f.workbook(vec![f.tab("t1", f.table_source())]).await;
    let (s, v) = f
        .call_with_if_match(
            table_wb,
            table_ver,
            &writer,
            json!({
            "doc": doc(vec![f.tab("t1", f.table_source()), f.tab("t2", sql("SELECT 1"))]) }),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let (s, v) = f
        .call_with_if_match(
            table_wb,
            table_ver,
            &writer,
            json!({
            "doc": doc(vec![f.tab("t1", f.table_source())]) }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // Duplicate copies the SQL: a create.
    let (s, _) = f
        .call(
            "POST",
            &format!("/{sql_wb}/duplicate"),
            &writer,
            Some(json!({ "name": "copy" })),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = f
        .call(
            "POST",
            &format!("/{sql_wb}/duplicate"),
            &f.owner_tok,
            Some(json!({ "name": "copy" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");

    // Open and window: a viewer without query:run never reaches the engine.
    f.engine.clear();
    for tok in [&writer, &f.viewer_tok] {
        let (s, v) = f.open(sql_wb, "t1", tok).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
        assert_eq!(v["error"], json!("forbidden"), "{v}");
        let (s, _) = f
            .window(sql_wb, "t1", tok, json!({ "offset": 0, "limit": 5 }))
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }
    assert!(f.engine.sqls().is_empty(), "{:?}", f.engine.sqls());
    let (s, v) = f.open(sql_wb, "t1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // A table tab still opens for a viewer without query:run.
    let (s, v) = f.open(table_wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_tab_rewritten_under_its_session_version_expires_the_session() {
    let f = fixture().await;
    let (wb, v1) = f.workbook(vec![f.tab("t1", f.table_source())]).await;
    let save = |tab: Value| json!({ "doc": { "schema": 1, "active_tab": "t1", "tabs": [tab] } });
    let named = |name: &str| {
        let mut t = f.tab("t1", f.table_source());
        t["name"] = json!(name);
        t
    };
    // Version 1 is never rewritten; the author's next save makes version 2,
    // which their later saves within the autosave window rewrite in place.
    let (s, w) = f
        .call_with_if_match(wb, v1, &f.owner_tok, save(named("A")))
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    let v2 = w["version"].as_i64().unwrap();
    assert_eq!(v2, v1 + 1, "{w}");
    let (_, v) = f.open(wb, "t1", &f.owner_tok).await;
    let session = v["session"].as_str().unwrap().to_string();
    let window = |session: &str| json!({ "offset": 0, "limit": 5, "session": session });
    let (s, w) = f.window(wb, "t1", &f.owner_tok, window(&session)).await;
    assert_eq!(s, StatusCode::OK, "{w}");

    let (s, w) = f
        .call_with_if_match(wb, w_rev(&f, wb).await, &f.owner_tok, save(named("B")))
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    assert_eq!(w["version"].as_i64(), Some(v2), "rewritten in place: {w}");
    // A name change leaves source, sort and filters alone: the session lives.
    let (s, w) = f.window(wb, "t1", &f.owner_tok, window(&session)).await;
    assert_eq!(s, StatusCode::OK, "{w}");

    let mut lineitem = f.table_source();
    lineitem["table"] = json!("lineitem");
    let (s, w) = f
        .call_with_if_match(
            wb,
            w_rev(&f, wb).await,
            &f.owner_tok,
            save(f.tab("t1", lineitem)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    assert_eq!(w["version"].as_i64(), Some(v2), "{w}");
    f.engine.clear();
    let (s, w) = f.window(wb, "t1", &f.owner_tok, window(&session)).await;
    assert_eq!(s, StatusCode::GONE, "{w}");
    assert_eq!(w["code"], json!("session_expired"), "{w}");
    assert!(f.engine.sqls().is_empty(), "{:?}", f.engine.sqls());

    // Sort and filters are part of the session too.
    for change in [
        json!({ "sort": [{ "column": "amount", "dir": "desc" }] }),
        json!({ "filters": [{ "column": "amount", "op": "gt", "values": ["5"] }] }),
    ] {
        let (_, v) = f.open(wb, "t1", &f.owner_tok).await;
        let session = v["session"].as_str().unwrap().to_string();
        let (_, cur) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
        let mut tab = cur["doc"]["tabs"][0].clone();
        for (k, val) in change.as_object().unwrap() {
            tab[k] = val.clone();
        }
        let (s, w) = f
            .call_with_if_match(wb, w_rev(&f, wb).await, &f.owner_tok, save(tab))
            .await;
        assert_eq!(s, StatusCode::OK, "{w}");
        let (s, w) = f.window(wb, "t1", &f.owner_tok, window(&session)).await;
        assert_eq!(s, StatusCode::GONE, "{change}: {w}");
    }
}

/// The workbook's current ETag (its `rev`), which `If-Match` expects.
async fn w_rev(f: &Fixture, wb: Uuid) -> i64 {
    let req = Request::builder()
        .method("GET")
        .uri(format!("/v1/ws/{}/sheets/{wb}", f.slug))
        .header("Cookie", format!("egret_session={}", f.owner_tok))
        .body(Body::empty())
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    let etag = resp.headers()["etag"].to_str().unwrap().trim_matches('"');
    etag.parse().unwrap()
}

#[tokio::test]
async fn a_forbidden_history_probe_opens_the_table_live_and_unpinned() {
    let f = fixture().await;
    let wb = f.table_workbook().await;
    // The viewer may read `orders` but not `orders$history`.
    *f.engine.snap.lock().unwrap() = Snap::Forbidden;
    f.engine.clear();
    let (s, v) = f.open(wb, "t1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], json!(false), "{v}");
    assert_eq!(v["session"], Value::Null, "{v}");
    assert!(f.engine.sqls().iter().any(|q| q.contains("$history")));
    let (s, w) = f
        .window(wb, "t1", &f.viewer_tok, json!({ "offset": 0, "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    let last = f.engine.sqls().last().unwrap().clone();
    assert!(last.contains("\"orders\" ORDER BY "), "{last}");
    assert!(!last.contains("FOR VERSION AS OF"), "{last}");
}

// ── B7: data-tab lift ───────────────────────────────────────────────────────

fn sheet_tab_json(key: &str) -> Value {
    json!({ "key": key, "name": "Calc", "kind": "sheet", "columns": [], "order": [],
            "frozen": { "columns": 0 }, "sort": [], "filters": [] })
}

#[tokio::test]
async fn a_lifted_formula_runs_as_the_viewer_on_the_pinned_snapshot_and_stores_nothing_lifted() {
    let f = fixture().await;
    let (wb, _) = f
        .workbook(vec![f.tab("d1", f.table_source()), sheet_tab_json("s1")])
        .await;
    // The owner opens the sheet tab: the session pins the data tab's snapshot.
    let (s, v) = f.open(wb, "s1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let session = v["session"].as_str().expect("session").to_string();
    let claims = f
        .signer
        .validate(&session, wb, "s1", f.owner, chrono::Utc::now())
        .expect("claims");
    assert_eq!(
        claims.snaps.get("iceberg.sales.orders"),
        Some(&42),
        "every referenced data tab is pinned: {:?}",
        claims.snaps
    );
    let etag = {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/v1/ws/{}/sheets/{wb}", f.slug))
            .header("Cookie", format!("egret_session={}", f.owner_tok))
            .body(Body::empty())
            .unwrap();
        let resp = f.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        resp.headers()["etag"].to_str().unwrap().to_string()
    };
    f.engine.clear();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/ws/{}/sheets/{wb}/tabs/s1/cells", f.slug))
        .header("Cookie", format!("egret_session={}", f.owner_tok))
        .header("content-type", "application/json")
        .header("If-Match", etag)
        .body(Body::from(
            json!({ "session": session,
                    "ops": [{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])*2" }] })
            .to_string(),
        ))
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap(),
    )
    .unwrap();
    let cell = &body["changed"][0];
    assert_eq!(cell["v"], json!({ "t": "n", "v": "25" }), "{body}");
    // The lifted statement ran as the viewer, on the pinned snapshot.
    let lifted: Vec<(Uuid, String)> = f
        .engine
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, sql)| sql.contains("\"c0__v\""))
        .cloned()
        .collect();
    assert_eq!(lifted.len(), 1, "{lifted:?}");
    assert_eq!(lifted[0].0, f.owner);
    assert!(
        lifted[0].1.contains("FOR VERSION AS OF 42"),
        "{}",
        lifted[0].1
    );
    // What is stored holds the typed formula only: no hidden sheet, no lifted value.
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT content::text FROM sheets.tab_contents WHERE workbook_id = $1")
            .bind(wb)
            .fetch_all(&f.db.pool)
            .await
            .unwrap();
    assert!(
        stored.iter().any(|c| c.contains("=SUM(Orders[amount])*2")),
        "{stored:?}"
    );
    assert!(
        stored
            .iter()
            .all(|c| !c.contains("__x") && !c.contains("25")),
        "{stored:?}"
    );
}

#[tokio::test]
async fn a_lifted_formula_can_read_a_calculated_column_of_the_data_tab() {
    let f = fixture().await;
    let (wb, _) = f
        .workbook(vec![
            {
                let mut t = f.tab("d1", f.table_source());
                t["calculated"] =
                    json!([{ "id": "c_dbl", "name": "Double", "formula": "=[amount]*2" }]);
                t
            },
            sheet_tab_json("s1"),
        ])
        .await;
    // The owner opens the sheet tab: the session pins the data tab's snapshot.
    let (s, v) = f.open(wb, "s1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let session = v["session"].as_str().expect("session").to_string();
    let claims = f
        .signer
        .validate(&session, wb, "s1", f.owner, chrono::Utc::now())
        .expect("claims");
    assert_eq!(
        claims.snaps.get("iceberg.sales.orders"),
        Some(&42),
        "every referenced data tab is pinned: {:?}",
        claims.snaps
    );
    let etag = {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/v1/ws/{}/sheets/{wb}", f.slug))
            .header("Cookie", format!("egret_session={}", f.owner_tok))
            .body(Body::empty())
            .unwrap();
        let resp = f.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        resp.headers()["etag"].to_str().unwrap().to_string()
    };
    f.engine.clear();
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/ws/{}/sheets/{wb}/tabs/s1/cells", f.slug))
        .header("Cookie", format!("egret_session={}", f.owner_tok))
        .header("content-type", "application/json")
        .header("If-Match", etag)
        .body(Body::from(
            json!({ "session": session,
                    "ops": [{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[Double])" }] })
            .to_string(),
        ))
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap(),
    )
    .unwrap();
    let cell = &body["changed"][0];
    assert_eq!(cell["v"], json!({ "t": "n", "v": "12.5" }), "{body}");
    // The lifted statement ran as the viewer, on the pinned snapshot.
    let lifted: Vec<(Uuid, String)> = f
        .engine
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, sql)| sql.contains("\"c0__v\""))
        .cloned()
        .collect();
    assert_eq!(lifted.len(), 1, "{lifted:?}");
    assert_eq!(lifted[0].0, f.owner);
    assert!(
        lifted[0].1.contains("FOR VERSION AS OF 42"),
        "{}",
        lifted[0].1
    );
    assert!(
        lifted[0].1.contains("c_dbl__v") && lifted[0].1.contains("AS \"Double\""),
        "the lift reads the calculated column: {}",
        lifted[0].1
    );
}
