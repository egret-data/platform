//! Fixture of the G6 extract tests: the real `CedarPdp`, a delegated Trino connection whose
//! column masks come from real permission rules (as in `mask_flags.rs`), and a fake engine that
//! gives each person their own rows, refuses chosen people and records who ran what.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::ids::{UserId, WorkspaceId};
use egret_core::{ColumnMeta, Error, TabularResult};
use egret_metastore::Db;
use egret_perm::PermStore;
use egret_perm_compile::{perm_router, PermState};
use egret_policy::PolicyStore;
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::extract::links;
use egret_sheets::session::{SessionClaims, SessionSigner};
use egret_sheets::sheet::content::Grid;
use egret_sheets::{settings, sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

pub type Row = Vec<Value>;

pub struct Engine {
    pub columns: Mutex<Vec<ColumnMeta>>,
    pub rows: Mutex<Vec<Row>>,
    pub rows_for: Mutex<HashMap<Uuid, Vec<Row>>>,
    pub forbidden: Mutex<HashSet<Uuid>>,
    pub snap: Mutex<i64>,
    /// `(who, statement)`, describes and the service's snapshot read left out.
    pub log: Mutex<Vec<(Uuid, String)>>,
    /// The next read of rows says it started, then waits.
    pub hold: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    /// Rows the next read has beyond the ones counted.
    pub late_rows: Mutex<Vec<Row>>,
    /// The next read misses the last row.
    pub short: Mutex<bool>,
}

pub fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

impl Engine {
    fn new() -> Self {
        Self {
            columns: Mutex::new(vec![
                col("id", "bigint"),
                col("region", "varchar"),
                col("salary", "decimal(12, 2)"),
            ]),
            rows: Mutex::new(
                (1..=6)
                    .map(|i| {
                        let region = if i <= 2 { "north" } else { "south" };
                        vec![json!(i), json!(region), json!(format!("{i}00.50"))]
                    })
                    .collect(),
            ),
            rows_for: Mutex::default(),
            forbidden: Mutex::default(),
            snap: Mutex::new(1),
            log: Mutex::default(),
            hold: Mutex::default(),
            late_rows: Mutex::default(),
            short: Mutex::default(),
        }
    }

    pub fn set(&self, columns: Vec<ColumnMeta>, rows: Vec<Row>) {
        *self.columns.lock().unwrap() = columns;
        *self.rows.lock().unwrap() = rows;
    }

    /// Statements that read rows (no count, no describe).
    pub fn reads(&self) -> Vec<(Uuid, String)> {
        let log = self.log.lock().unwrap();
        log.iter()
            .filter(|(_, s)| s.contains("ORDER BY") && !s.contains("count("))
            .cloned()
            .collect()
    }

    pub fn calls(&self) -> usize {
        self.log.lock().unwrap().len()
    }

    fn rows_of(&self, who: Uuid) -> Vec<Row> {
        let own = self.rows_for.lock().unwrap().get(&who).cloned();
        own.unwrap_or_else(|| self.rows.lock().unwrap().clone())
    }

    fn check(&self, who: UserId) -> Result<(), Error> {
        match self.forbidden.lock().unwrap().contains(&who.0) {
            true => Err(Error::Forbidden),
            false => Ok(()),
        }
    }
}

/// The answer to a pivot (G4): the ids of each region added up, then the grand total.
fn by_region(rows: &[Row]) -> TabularResult {
    let mut sums: std::collections::BTreeMap<&str, i64> = Default::default();
    for r in rows {
        *sums.entry(r[1].as_str().unwrap()).or_default() += r[0].as_i64().unwrap();
    }
    let total: i64 = sums.values().sum();
    let mut out: Vec<Row> = sums
        .iter()
        .map(|(k, v)| vec![json!(k), json!(v.to_string()), json!(0)])
        .collect();
    out.push(vec![Value::Null, json!(total.to_string()), json!(1)]);
    TabularResult {
        columns: vec![
            col("region", "varchar"),
            col("sum:id", "bigint"),
            col("__grp_0", "bigint"),
        ],
        row_count: out.len() as u64,
        rows: out,
        ..Default::default()
    }
}

#[async_trait::async_trait]
impl QueryExecPort for Engine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        _sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.check(principal)?;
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
        Ok(Some(*self.snap.lock().unwrap()))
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

    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.log.lock().unwrap().push((principal.0, sql.into()));
        self.check(principal)?;
        let mut rows = self.rows_of(principal.0);
        if sql.contains("GROUP BY") {
            return Ok(by_region(&rows));
        }
        // The window's boundary index: its one entry, the first row's keys.
        if let Some((keys, _)) = sql.split_once(", rn, total") {
            let names = keys.trim_start_matches("SELECT ").split(", ");
            let columns = self.columns.lock().unwrap().clone();
            let mut first: Row = names
                .map(|n| {
                    let at = columns.iter().position(|c| c.name == n.trim_matches('"'));
                    at.map_or(Value::Null, |i| rows[0][i].clone())
                })
                .collect();
            first.extend([json!(1), json!(rows.len()), json!(0)]);
            return Ok(TabularResult {
                columns,
                row_count: 1,
                rows: vec![first],
                ..Default::default()
            });
        }
        if sql.contains("count(DISTINCT") {
            // The key probe of the row order: every value is distinct.
            rows = vec![vec![json!(rows.len()); 3]];
        } else if sql.contains("count(") {
            rows = vec![vec![json!(rows.len())]];
        } else {
            let hold = self.hold.lock().unwrap().take();
            if let Some((entered, release)) = hold {
                entered.notify_one();
                release.notified().await;
            }
            rows.append(&mut self.late_rows.lock().unwrap());
            if std::mem::take(&mut *self.short.lock().unwrap()) {
                rows.pop();
            }
        }
        rows.truncate(limits.max_rows);
        Ok(TabularResult {
            columns: self.columns.lock().unwrap().clone(),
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

pub struct F {
    pub db: Db,
    pub app: Router,
    pub st: SheetsApiState,
    pub ws: Uuid,
    pub slug: String,
    pub database: Uuid,
    pub catalog: String,
    catalog_id: Uuid,
    perm: Router,
    admin_tok: String,
    pub owner: Uuid,
    pub a: Uuid,
    pub b: Uuid,
    pub owner_tok: String,
    pub a_tok: String,
    pub b_tok: String,
    /// `sheet:read` and `sheet:write` without `sheet:export`.
    pub writer_tok: String,
    pub writer: Uuid,
    pub viewer_tok: String,
    /// `sheet:read` and `sheet:export` without `sheet:write`.
    pub exporter_tok: String,
    pub engine: Arc<Engine>,
    pub audit_rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>,
}

async fn id(db: &Db, sql: &'static str, args: &[&str]) -> Uuid {
    let mut q = sqlx::query_scalar(sql);
    for a in args {
        q = q.bind(a.to_string());
    }
    q.fetch_one(&db.pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

async fn user(db: &Db, name: &str) -> Uuid {
    id(
        db,
        "INSERT INTO users (provider, email, name, username) \
         VALUES ('local', $1 || '@x.local', $1, $1) RETURNING id",
        &[name],
    )
    .await
}

async fn role(db: &Db, ws: Uuid, user: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3",
    )
    .bind(ws)
    .bind(user)
    .bind(role)
    .execute(&db.pool)
    .await
    .expect("grant");
}

pub async fn fixture() -> F {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 8).await.expect("connect");
    db.migrate().await.expect("migrate");
    let t = Uuid::new_v4().simple().to_string()[..12].to_string();
    let n = |p: &str| format!("{p}_{t}");
    let (owner, a, b) = (
        user(&db, &n("owner")).await,
        user(&db, &n("a")).await,
        user(&db, &n("b")).await,
    );
    let exporter = user(&db, &n("exporter")).await;
    let (writer, viewer, admin) = (
        user(&db, &n("writer")).await,
        user(&db, &n("viewer")).await,
        user(&db, &n("admin")).await,
    );
    let slug = format!("ws-{t}");
    let ws = id(
        &db,
        "INSERT INTO workspaces (slug, name, status) VALUES ($1, $1, 'active') RETURNING id",
        &[&slug],
    )
    .await;
    for u in [owner, a, b] {
        role(&db, ws, u, "ws_editor").await;
    }
    role(&db, ws, viewer, "ws_viewer").await;
    for (who, name, second) in [
        (writer, n("sheet_write"), "sheet:write"),
        (exporter, n("sheet_export"), "sheet:export"),
    ] {
        let role_id = id(
            &db,
            "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
            &[&name],
        )
        .await;
        sqlx::query(
            "INSERT INTO role_permissions (role_id, permission) VALUES ($1, 'sheet:read'), ($1, $2)",
        )
        .bind(role_id)
        .bind(second)
        .execute(&db.pool)
        .await
        .unwrap();
        role(&db, ws, who, &name).await;
    }
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles \
          WHERE scope = 'platform' AND name = 'platform_admin'",
    )
    .bind(admin)
    .execute(&db.pool)
    .await
    .unwrap();

    // One governed engine serving one catalog, so masks have a definite answer.
    let policy = PolicyStore::new(db.clone());
    egret_policy::seed_starrocks(&policy).await.expect("seed");
    let service = policy
        .create_service(&n("sr"), "starrocks", &json!({}))
        .await
        .expect("service");
    let storage = id(
        &db,
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1, 'us-east-1', 'egret-g6-test', 'AKIATEST') RETURNING id",
        &[&n("sc")],
    )
    .await;
    let warehouse = id(
        &db,
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1, $2::uuid, $3::uuid) RETURNING id",
        &[&n("wh"), &ws.to_string(), &storage.to_string()],
    )
    .await;
    let engine_id = id(
        &db,
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1, 'starrocks', 'egret', '{\"starrocksConfig\":{\"feImage\":\
         \"ghcr.io/egret-data/egret-starrocks-fe:4.2.0-egret.2\"}}'::jsonb, $2::bigint) RETURNING id",
        &[&n("eng"), &service.id.to_string()],
    )
    .await;
    let catalog = n("cat");
    let catalog_id = id(
        &db,
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1, 'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type', 'egret', 'warehouse_id', $2)), $2::uuid) RETURNING id",
        &[&catalog, &warehouse.to_string()],
    )
    .await;
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) VALUES ($1, $2)",
    )
    .bind(engine_id)
    .bind(catalog_id)
    .execute(&db.pool)
    .await
    .unwrap();
    let database = id(
        &db,
        "INSERT INTO query.databases (workspace_id, name, engine, host, port, delegated) \
         VALUES ($1::uuid, $2, 'trino', 'localhost', 8080, true) RETURNING id",
        &[&ws.to_string(), &n("db")],
    )
    .await;

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("pdp"),
    );
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let perm = perm_router().with_state(PermState {
        opa_cache: None,
        perm: PermStore::new(db.pool.clone()),
        policy,
        sessions: sessions.clone(),
        pdp: pdp.clone(),
    });
    let (sink, rx) = AuditSink::new(4096);
    let engine = Arc::new(Engine::new());
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: engine.clone(),
        signer: SessionSigner::new(b"g6-extract-test-secret"),
        sheets: egret_sheets::sheet::SheetService {
            doc_schema: 2,
            // A debug build evaluates 100,000 cells slower than the 5 s of a release one.
            limits: egret_sheets::sheet::SheetLimits {
                eval_timeout: Duration::from_secs(60),
                ..Default::default()
            },
            ..Default::default()
        },
        ..SheetsApiState::default()
    };
    let tok = |u: Uuid| {
        let s = sessions.clone();
        async move {
            s.create(UserId(u), "test", "127.0.0.1")
                .await
                .expect("session")
                .token
        }
    };
    F {
        owner_tok: tok(owner).await,
        a_tok: tok(a).await,
        b_tok: tok(b).await,
        writer_tok: tok(writer).await,
        writer,
        viewer_tok: tok(viewer).await,
        exporter_tok: tok(exporter).await,
        admin_tok: tok(admin).await,
        app: sheets_app(st.clone()),
        db,
        st,
        ws,
        slug,
        database,
        catalog,
        catalog_id,
        perm,
        owner,
        a,
        b,
        engine,
        audit_rx: tokio::sync::Mutex::new(rx),
    }
}

/// An answer: its status and body.
#[derive(Debug, Clone)]
pub struct R {
    pub status: u16,
    pub etag: String,
    pub body: Value,
}

impl R {
    pub fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }
    pub fn is(&self, status: u16, code: &str) {
        assert_eq!((self.status, self.code()), (status, code), "{}", self.body);
    }
    pub fn ok(self) -> Value {
        assert_eq!(self.status, 200, "{}", self.body);
        self.body
    }
}

/// One table and where its extract goes.
#[derive(Debug, Clone)]
pub struct Case {
    pub wb: Uuid,
    pub tab: &'static str,
    pub object: &'static str,
    pub at: (u32, u32),
    pub header: bool,
    pub mode: &'static str,
}

impl Case {
    pub fn explode(mut self) -> Self {
        self.mode = "explode";
        self
    }
    pub fn at(mut self, r: u32, c: u32) -> Self {
        self.at = (r, c);
        self
    }
    pub fn bare(mut self) -> Self {
        self.header = false;
        self
    }
    fn preview(&self, session: &Value) -> Value {
        json!({ "object": self.object, "source_session": session, "mode": self.mode,
                "at": { "r": self.at.0, "c": self.at.1 }, "header": self.header,
                "extract_id": null })
    }
    pub fn op(&self, session: &Value, review: &str, skip: &[&str], accept: &[&str]) -> Value {
        let mut op = json!({ "op": self.mode, "object": self.object, "source_session": session,
                             "review": review, "header": self.header, "skip_columns": skip,
                             "accept_unknown": accept });
        if self.mode == "extract" {
            op["at"] = json!({ "r": self.at.0, "c": self.at.1 });
            op["link"] = json!(false);
        }
        op
    }
}

pub fn strs(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect()
}

impl F {
    pub async fn call(&self, method: &str, path: &str, tok: &str, body: Option<Value>) -> R {
        self.call_with(method, path, tok, &[], body).await
    }

    pub async fn call_with(
        &self,
        method: &str,
        path: &str,
        tok: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> R {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{}/sheets{path}", self.slug))
            .header("Cookie", format!("egret_session={tok}"))
            .header("content-type", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let etag = resp.headers().get("etag");
        let etag = etag.map_or(String::new(), |e| e.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 28)
            .await
            .unwrap();
        R {
            status,
            etag,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    pub fn source(&self) -> Value {
        json!({ "type": "table", "database_id": self.database, "catalog": self.catalog,
                "schema": "sales", "table": "orders" })
    }

    /// Table `id` named `name` at A1, two rows and three columns large.
    pub fn table(&self, id: &str, name: &str) -> Value {
        json!({ "type": "table", "id": id, "name": name, "anchor": { "r": 0, "c": 0 },
                "size": { "rows": 2, "cols": 3 }, "source": self.source() })
    }

    /// Pivot `p1` ("Pivot") of `orders` at (`r`, `c`): a header, a row per region and the total,
    /// two columns.
    pub fn pivot(&self, r: u32, c: u32) -> Value {
        json!({ "type": "pivot", "id": "p1", "name": "Pivot", "anchor": { "r": r, "c": c },
                "viz": { "source": { "tab": "orders" }, "viz_type": "pivot_table", "filters": [],
                    "params": { "version": 2,
                        "settings": { "pivot.rows": ["region"], "pivot.cols": [],
                                      "pivot.metrics": ["sum:id"] },
                        "spec": { "metrics": ["sum:id"], "dimensions": ["region"], "columns": [],
                                  "rollup_groups": [["region"]], "temporal_units": {},
                                  "filters": [], "orderby": [], "row_limit": 10000 } } } })
    }

    pub async fn workbook_of(&self, objects: Vec<Value>) -> Uuid {
        let sheet = |key: &str, name: &str| {
            json!({ "key": key, "name": name, "kind": "sheet", "columns": [], "order": [],
                    "frozen": { "columns": 0 }, "sort": [], "filters": [] })
        };
        let mut s1 = sheet("s1", "Sheet 1");
        s1["objects"] = json!(objects);
        let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [s1, sheet("s2", "Sheet 2")] });
        let r = self
            .call(
                "POST",
                "",
                &self.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(r.status, 201, "{}", r.body);
        Uuid::parse_str(r.body["id"].as_str().unwrap()).unwrap()
    }

    /// A workbook with table `orders` ("Orders") on `s1`; the extract goes to F1.
    pub async fn orders(&self) -> Case {
        self.case(vec![self.table("orders", "Orders")]).await
    }

    pub async fn case(&self, objects: Vec<Value>) -> Case {
        Case {
            wb: self.workbook_of(objects).await,
            tab: "s1",
            object: "orders",
            at: (0, 5),
            header: true,
            mode: "extract",
        }
    }

    pub async fn get(&self, wb: Uuid) -> Value {
        self.state(wb).await.1
    }

    pub async fn rev(&self, wb: Uuid) -> i64 {
        self.state(wb).await.0
    }

    /// What a refused extract may not change: the rev and the document (content hashes in it).
    pub async fn state(&self, wb: Uuid) -> (i64, Value) {
        let r = self
            .call("GET", &format!("/{wb}"), &self.owner_tok, None)
            .await;
        let rev = r.etag.trim_matches('"').parse().expect("a rev");
        (rev, r.ok()["doc"].clone())
    }

    pub async fn session(&self, c: &Case, tok: &str) -> Value {
        let r = self
            .call(
                "POST",
                &format!("/{}/tabs/{}/open", c.wb, c.object),
                tok,
                None,
            )
            .await;
        r.ok()["session"].clone()
    }

    pub async fn preview(&self, c: &Case, session: &Value, tok: &str) -> R {
        self.call(
            "POST",
            &format!("/{}/tabs/{}/extract/preview", c.wb, c.tab),
            tok,
            Some(c.preview(session)),
        )
        .await
    }

    pub async fn ops(&self, wb: Uuid, tab: &str, tok: &str, ops: Value) -> R {
        let rev = self.rev(wb).await.to_string();
        self.ops_at(wb, tab, tok, &rev, &[], ops).await
    }

    pub async fn ops_at(
        &self,
        wb: Uuid,
        tab: &str,
        tok: &str,
        rev: &str,
        extra: &[(&str, &str)],
        ops: Value,
    ) -> R {
        let mut h = vec![("if-match", rev)];
        h.extend(extra);
        self.call_with(
            "POST",
            &format!("/{wb}/tabs/{tab}/cells"),
            tok,
            &h,
            Some(json!({ "ops": ops })),
        )
        .await
    }

    /// Open, preview, accept what the preview lists, write.
    pub async fn extract(&self, c: &Case, tok: &str) -> R {
        let session = self.session(c, tok).await;
        self.extract_in(c, &session, tok).await
    }

    pub async fn extract_in(&self, c: &Case, session: &Value, tok: &str) -> R {
        let p = self.preview(c, session, tok).await.ok();
        let op = self.accepted(c, session, &p);
        self.ops(c.wb, c.tab, tok, json!([op])).await
    }

    /// The `extract_relink` an undo step of `user` on sheet `tab` would hold for `link`, whose
    /// block is empty.
    pub fn relink(&self, wb: Uuid, tab: &str, user: Uuid, link: &Value) -> Value {
        let range = serde_json::from_value(link["range"].clone()).expect("a range");
        let cells = links::cells_hash(&Grid::default(), &range);
        let step = json!({ "link": link, "cells": cells }).to_string();
        json!({ "op": "extract_relink", "tab": tab,
                "seal": self.st.signer.seal_undo(wb, user, tab, &step) })
    }

    /// The columns of the first link of sheet `tab`, as they are stored.
    pub async fn columns(&self, wb: Uuid, tab: &str) -> Vec<String> {
        let doc = self.get(wb).await;
        let mut tabs = doc["tabs"].as_array().unwrap().iter();
        let t = tabs.find(|t| t["key"] == tab).expect("the sheet");
        let hash = t["content"].as_str().unwrap().rsplit(':').next().unwrap();
        let content: Value = sqlx::query_scalar(
            "SELECT content FROM sheets.tab_contents \
              WHERE workbook_id = $1 AND hash = decode($2, 'hex')",
        )
        .bind(wb)
        .bind(hash)
        .fetch_one(&self.db.pool)
        .await
        .unwrap();
        serde_json::from_value(content["extracts"][0]["columns"].clone()).unwrap()
    }

    pub fn accepted(&self, c: &Case, session: &Value, p: &Value) -> Value {
        c.op(
            session,
            p["review"].as_str().unwrap(),
            &strs(&p["masked"]),
            &strs(&p["unknown"]),
        )
    }

    /// Mask `column` of the table for everyone, by a real permission rule.
    pub async fn mask(&self, column: &str) -> Value {
        let body = json!({
            "name": format!("mask-{column}-{}", self.slug),
            "kind": { "type": "mask", "mask_type": "MASK_HASH", "value_expr": null },
            "selector": { "type": "path", "catalog_id": self.catalog_id, "schema": "sales",
                          "table": "orders", "column": column },
            "exempt": { "include": [], "exclude": [] }
        });
        let req = Request::builder()
            .method("POST")
            .uri("/perm/rules")
            .header("Cookie", format!("egret_session={}", self.admin_tok))
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.perm.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()["id"].clone()
    }

    /// Take the rule of a [`Self::mask`] away.
    pub async fn unmask(&self, rule: &Value) {
        let id = rule.as_str().map_or(rule.to_string(), str::to_string);
        let req = Request::builder()
            .method("DELETE")
            .uri(format!("/perm/rules/{id}"))
            .header("Cookie", format!("egret_session={}", self.admin_tok))
            .body(Body::empty())
            .unwrap();
        let resp = self.perm.clone().oneshot(req).await.unwrap();
        assert!(resp.status().is_success(), "{}", resp.status());
    }

    /// Egret can no longer tell whether a column is masked: the connection is not delegated.
    pub async fn undelegate(&self) {
        sqlx::query("UPDATE query.databases SET delegated = false WHERE id = $1")
            .bind(self.database)
            .execute(&self.db.pool)
            .await
            .unwrap();
    }

    pub async fn setting(&self, key: &str, value: Value) {
        settings::set(&self.db, WorkspaceId(self.ws), &[(key.to_string(), value)])
            .await
            .expect("setting");
    }

    /// The inputs of sheet `tab` as `[r, c, input]`.
    pub async fn inputs(&self, wb: Uuid, tab: &str) -> Vec<(u64, u64, String)> {
        self.cells(wb, tab)
            .await
            .iter()
            .filter(|c| c["i"].is_string())
            .map(|c| {
                (
                    c["r"].as_u64().unwrap(),
                    c["c"].as_u64().unwrap(),
                    c["i"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    pub async fn cells(&self, wb: Uuid, tab: &str) -> Vec<Value> {
        let r = self
            .call(
                "POST",
                &format!("/{wb}/tabs/{tab}/cells/read"),
                &self.owner_tok,
                Some(json!({ "range": { "r0": 0, "c0": 0, "r1": 999, "c1": 25 } })),
            )
            .await;
        r.ok()["cells"].as_array().unwrap().clone()
    }

    /// Audit mutations of a workbook write since the last call: `(action, detail)`.
    pub async fn audited(&self) -> Vec<(String, Value)> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            if let AuditEvent::Mutation { action, detail, .. } = e {
                if action != "sheet.open" {
                    out.push((action, detail));
                }
            }
        }
        out
    }

    /// A session like the one `open` gives, issued `hours` ago.
    pub async fn old_session(&self, c: &Case, user: Uuid, hours: i64) -> Value {
        let fresh = self.session(c, &self.a_tok).await;
        let mut claims: SessionClaims = self.st.signer.decode(fresh.as_str().unwrap()).unwrap();
        claims.usr = user;
        claims.iat -= hours * 3600;
        claims.exp -= hours * 3600;
        json!(self.st.signer.encode(&claims))
    }
}
