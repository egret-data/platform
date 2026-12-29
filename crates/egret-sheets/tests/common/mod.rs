//! Shared fixture of the S4 refresh tests: a real `CedarPdp` over a private test database and a
//! fake `QueryExecPort` that records every statement with the identity that ran it, can move the
//! table's snapshot, refuse one snapshot id, and fail the validation `count(*)` of one table.
#![allow(dead_code)]

use std::sync::{Arc, Mutex as StdMutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, QueryExecPort, SchemaLogLine};
use egret_sheets::session::SessionSigner;
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

/// Logged as the principal of the service-identity snapshot read.
pub const SERVICE: Uuid = Uuid::from_u128(u128::MAX);

#[derive(Clone, Copy, PartialEq)]
pub enum Snap {
    Id(i64),
    NotIceberg,
}

pub struct FakeEngine {
    log: StdMutex<Vec<(Uuid, String)>>,
    snap: StdMutex<Snap>,
    /// Statements reading `FOR VERSION AS OF <id>` fail (an expired snapshot).
    pub reject_snapshot: StdMutex<Option<i64>>,
    /// The table's metadata log; `None`: Egret may not read it.
    pub schema_log: StdMutex<Option<Vec<SchemaLogLine>>>,
    /// The validation count of a source whose SQL contains this text fails with this error.
    pub fail_count: StdMutex<Option<(String, Error)>>,
    /// The validation count waits here: `(entered, release)`. A test sets it to look at the
    /// system while a run is mid-validation.
    pub hold_count: StdMutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            log: StdMutex::new(Vec::new()),
            snap: StdMutex::new(Snap::Id(1)),
            reject_snapshot: StdMutex::new(None),
            schema_log: StdMutex::new(Some((0..1_000).map(|id| log_line(id, 0, 1)).collect())),
            fail_count: StdMutex::new(None),
            hold_count: StdMutex::new(None),
        }
    }
    pub fn set_snapshot(&self, snap: Snap) {
        *self.snap.lock().unwrap() = snap;
    }
    pub fn log(&self) -> Vec<(Uuid, String)> {
        self.log.lock().unwrap().clone()
    }
    pub fn clear(&self) {
        self.log.lock().unwrap().clear();
    }
    /// Statements that ran as `who`.
    pub fn sqls_as(&self, who: Uuid) -> Vec<String> {
        self.log()
            .into_iter()
            .filter(|(p, _)| *p == who)
            .map(|(_, s)| s)
            .collect()
    }
    fn refuse_if_rejected(&self, sql: &str) -> Result<(), Error> {
        if let Some(id) = *self.reject_snapshot.lock().unwrap() {
            if sql.contains(&format!("FOR VERSION AS OF {id}")) {
                return Err(Error::InvalidInput(format!(
                    "Iceberg snapshot ID does not exists: {id}"
                )));
            }
        }
        Ok(())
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
        self.refuse_if_rejected(sql)?;
        Ok(vec![
            col("amount", "decimal(12, 2)"),
            col("name", "varchar"),
        ])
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
            Snap::Id(id) => Ok(Some(id)),
            Snap::NotIceberg => Err(Error::NotFound("orders$history".into())),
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
            return Err(Error::NotFound("history".into()));
        }
        self.refuse_if_rejected(sql)?;
        if sql.contains("count(*)") {
            // One-shot: only the first count waits, so a second count can never hang a test.
            let hold = self.hold_count.lock().unwrap().take();
            if let Some((entered, release)) = hold {
                entered.notify_one();
                release.notified().await;
            }
            if let Some((needle, err)) = &*self.fail_count.lock().unwrap() {
                if sql.contains(needle.as_str()) {
                    return Err(match err {
                        Error::Forbidden => Error::Forbidden,
                        Error::NotFound(s) => Error::NotFound(s.clone()),
                        other => Error::Internal(anyhow::anyhow!("{other}")),
                    });
                }
            }
            return Ok(TabularResult {
                columns: vec![col("_col0", "bigint")],
                rows: vec![vec![json!(2)]],
                row_count: 1,
                ..Default::default()
            });
        }
        let rows: Vec<Vec<Value>> = vec![vec![json!("1.00"), json!("a")]]
            .into_iter()
            .take(limits.max_rows)
            .collect();
        Ok(TabularResult {
            columns: vec![col("amount", "decimal(12, 2)"), col("name", "varchar")],
            row_count: rows.len() as u64,
            rows,
            ..Default::default()
        })
    }

    async fn schema_log_as_service(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        catalog: &str,
        schema: &str,
        table: &str,
        _timeout: std::time::Duration,
    ) -> Result<Vec<SchemaLogLine>, Error> {
        self.log.lock().unwrap().push((
            SERVICE,
            egret_query_api::iceberg_schema_log_sql(catalog, schema, table),
        ));
        let log = self.schema_log.lock().unwrap().clone();
        log.ok_or(Error::Forbidden)
    }
}

/// A line of the metadata log: `snapshot` was the newest in `entries` versions of the table.
pub fn log_line(snapshot: i64, schema: i64, entries: i64) -> SchemaLogLine {
    SchemaLogLine {
        snapshot: Some(snapshot),
        schema: Some(schema),
        entries,
    }
}

pub struct Fixture {
    pub db: Db,
    pub app: Router,
    pub slug: String,
    pub database: Uuid,
    pub owner: Uuid,
    pub editor: Uuid,
    pub viewer: Uuid,
    pub admin: Uuid,
    pub owner_tok: String,
    pub editor_tok: String,
    pub viewer_tok: String,
    pub admin_tok: String,
    pub engine: Arc<FakeEngine>,
    /// The state the app was built from, for a test that runs a port directly.
    pub state: SheetsApiState,
    audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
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

pub async fn fixture() -> Fixture {
    fixture_with(|_| {}).await
}

/// A fixture on a database cloned for this test alone, for a test whose work reaches rows
/// another test in the same binary would also reach.
pub async fn fixture_fresh() -> Fixture {
    fixture_fresh_with(|_| {}).await
}

pub async fn fixture_fresh_with(configure: impl FnOnce(&mut SheetsApiState)) -> Fixture {
    let test_db = egret_test_db::fresh().await.expect("DATABASE_URL");
    let url = test_db.url().to_string();
    fixture_on(url, Some(test_db), configure).await
}

/// `configure` may change the state (install a port) before the app is built from it.
pub async fn fixture_with(configure: impl FnOnce(&mut SheetsApiState)) -> Fixture {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    fixture_on(url, None, configure).await
}

async fn fixture_on(
    url: String,
    test_db: Option<egret_test_db::TestDatabase>,
    configure: impl FnOnce(&mut SheetsApiState),
) -> Fixture {
    let db = Db::connect(&url, 8).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner = seed_user(&db).await;
    let editor = seed_user(&db).await;
    let viewer = seed_user(&db).await;
    let admin = seed_user(&db).await;
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets Test', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    add_member(&db, ws, owner, "ws_editor").await;
    add_member(&db, ws, editor, "ws_editor").await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    add_member(&db, ws, admin, "ws_admin").await;
    let database: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         VALUES ($1, $2, 'trino', 'localhost', 8080) RETURNING id",
    )
    .bind(ws)
    .bind(format!("db_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("insert database");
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
    let sheets: egret_sheets::sheet::SheetService = Default::default();
    let gate = sheets.gate.clone();
    let mut st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: SessionSigner::new(b"s4-refresh-test-secret"),
        windows: Default::default(),
        sheets,
        hub: egret_sheets::collab::hub::LiveHub::new(
            db.clone(),
            1000,
            tokio_util::sync::CancellationToken::new(),
        )
        .with_gate(gate),
    };
    configure(&mut st);
    Fixture {
        owner_tok: token_for(&sessions, owner).await,
        editor_tok: token_for(&sessions, editor).await,
        viewer_tok: token_for(&sessions, viewer).await,
        admin_tok: token_for(&sessions, admin).await,
        db,
        app: sheets_app(st.clone()),
        state: st,
        slug,
        database,
        owner,
        editor,
        viewer,
        admin,
        engine,
        audit_rx: Arc::new(Mutex::new(rx)),
        _test_db: test_db,
    }
}

impl Fixture {
    pub async fn call(
        &self,
        method: &str,
        path: &str,
        tok: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (s, _, v) = self.call_with(method, path, tok, &[], body).await;
        (s, v)
    }

    /// [`Self::call`] with extra request headers; also returns the response headers.
    pub async fn call_with(
        &self,
        method: &str,
        path: &str,
        tok: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{}/sheets{path}", self.slug))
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

    pub fn table_source(&self, table: &str) -> Value {
        json!({ "type": "table", "database_id": self.database, "catalog": "iceberg",
                "schema": "sales", "table": table })
    }

    pub fn tab(&self, key: &str, table: &str) -> Value {
        json!({ "key": key, "name": key, "kind": "data", "source": self.table_source(table),
                "columns": [{ "id": "amount", "label": "Amount", "hidden": false, "width": 120,
                              "format": { "kind": "general" } }],
                "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] })
    }

    /// A workbook the owner creates from `(tab key, table)` pairs.
    pub async fn workbook(&self, tabs: &[(&str, &str)]) -> Uuid {
        let tabs: Vec<Value> = tabs.iter().map(|(k, t)| self.tab(k, t)).collect();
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
        Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
    }

    pub async fn put_refresh(&self, wb: Uuid, tok: &str, body: Value) -> (StatusCode, Value) {
        self.call("PUT", &format!("/{wb}/refresh"), tok, Some(body))
            .await
    }

    pub async fn get_refresh(&self, wb: Uuid, tok: &str) -> (StatusCode, Value) {
        self.call("GET", &format!("/{wb}/refresh"), tok, None).await
    }

    pub async fn run(&self, wb: Uuid, tok: &str) -> (StatusCode, Value) {
        self.call("POST", &format!("/{wb}/refresh/run"), tok, None)
            .await
    }

    pub async fn open(&self, wb: Uuid, tab: &str, tok: &str) -> (StatusCode, Value) {
        self.call("POST", &format!("/{wb}/tabs/{tab}/open"), tok, None)
            .await
    }

    pub async fn personal_refresh(&self, wb: Uuid, tab: &str, tok: &str) -> (StatusCode, Value) {
        self.call("POST", &format!("/{wb}/tabs/{tab}/refresh"), tok, None)
            .await
    }

    pub async fn set_manual(&self, wb: Uuid) {
        let (s, v) = self
            .put_refresh(
                wb,
                &self.owner_tok,
                json!({ "mode": "manual", "schedule": null, "enabled": true }),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    pub async fn drain_audit(&self) -> Vec<AuditEvent> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            out.push(e);
        }
        out
    }
}

/// The `detail` of the first audit mutation `action` on workbook `wb`.
pub fn sheet_mutation(events: &[AuditEvent], action: &str, wb: Uuid) -> Option<Value> {
    events.iter().find_map(|e| match e {
        AuditEvent::Mutation {
            action: a,
            resource_type,
            resource_id,
            detail,
            ..
        } if a == action
            && resource_type == "sheet"
            && resource_id.as_deref() == Some(wb.to_string().as_str()) =>
        {
            Some(detail.clone())
        }
        _ => None,
    })
}

/// The snapshot id a session token pins is not readable by a client; read it from the SQL the
/// viewer's own statements ran instead.
pub fn pinned_ids(sqls: &[String]) -> Vec<i64> {
    let mut out = Vec::new();
    for s in sqls {
        for part in s.split("FOR VERSION AS OF ").skip(1) {
            let n: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = n.parse() {
                out.push(n);
            }
        }
    }
    out
}
