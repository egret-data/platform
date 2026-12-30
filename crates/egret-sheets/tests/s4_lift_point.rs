//! A sheet-tab formula over a data tab reads the data the data tab itself shows: the workbook's
//! refresh point when it has one (S4 spec §4.4), on every path that evaluates a sheet. DB-gated;
//! the engine is a fake whose every sum is ten times the snapshot it is read at.

mod common;

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::Json;
use common::{pinned_ids, Fixture};
use egret_analytics_api::SheetChartPort;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{ExecFailure, ExecFailureKind, Limits, Param, QueryExecPort};
use egret_sheets::viz::port::SheetsChartPort;
use egret_sheets::SheetsApiState;
use egret_workspace::context::WsContext;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

/// What an engine answers when it cannot run a statement now.
#[derive(Clone, Copy, Debug)]
enum Broken {
    Unavailable,
    /// How the query port reports a describe that ran out of time.
    TimedOut,
    NoNodes,
}

/// Trino's own words for a snapshot `expire_snapshots` removed.
fn snapshot_gone(id: i64) -> Error {
    Error::InvalidInput(format!("Iceberg snapshot ID does not exists: {id}"))
}

struct Engine {
    live: AtomicI64,
    /// Snapshots `expire_snapshots` removed.
    expired: Mutex<HashSet<i64>>,
    /// The same for one table: `orders" FOR VERSION AS OF 1`.
    gone: Mutex<Option<String>>,
    /// Statements at this snapshot fail with this error, which says nothing about the snapshot.
    broken: Mutex<Option<(i64, Broken)>>,
    /// Callers the engine refuses.
    forbidden: Mutex<HashSet<Uuid>>,
    /// This caller is refused statements that name this table.
    hidden: Mutex<Option<(Uuid, &'static str)>>,
    /// The current snapshot cannot be read.
    no_snapshot: Mutex<bool>,
    /// A describe of the latest data times out (a source with no pins).
    live_describe_times_out: Mutex<bool>,
    /// A lift query waits until its `limits.timeout` before answering.
    slow_lift: Mutex<bool>,
    /// The last timeout a lift query was given.
    lift_timeout: Mutex<Option<Duration>>,
    log: Mutex<Vec<(Uuid, String)>>,
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

impl Engine {
    fn check(&self, who: UserId, sql: &str) -> Result<i64, Error> {
        self.log.lock().unwrap().push((who.0, sql.to_string()));
        if self.forbidden.lock().unwrap().contains(&who.0) {
            return Err(Error::Forbidden);
        }
        if let Some((user, table)) = *self.hidden.lock().unwrap() {
            if user == who.0 && sql.contains(table) {
                return Err(Error::Forbidden);
            }
        }
        let at = pinned_ids(&[sql.to_string()]).first().copied();
        if at.is_some_and(|id| self.expired.lock().unwrap().contains(&id)) {
            return Err(snapshot_gone(at.unwrap()));
        }
        if let Some(what) = self.gone.lock().unwrap().as_deref() {
            if sql.contains(what) {
                return Err(snapshot_gone(at.unwrap()));
            }
        }
        if let Some((_, why)) = self.broken.lock().unwrap().filter(|b| at == Some(b.0)) {
            return Err(match why {
                Broken::Unavailable => Error::DependencyUnavailable("the engine is away".into()),
                Broken::TimedOut => Error::InvalidInput("query timed out".into()),
                Broken::NoNodes => Error::InvalidInput("No nodes available to run query".into()),
            });
        }
        Ok(at.unwrap_or_else(|| self.live.load(Ordering::SeqCst)))
    }

    /// The snapshots the lift statements were pinned to (`None` = a live read).
    fn lifted(&self) -> Vec<Option<i64>> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, s)| s.contains("\"__one\""))
            .map(|(_, s)| pinned_ids(std::slice::from_ref(s)).first().copied())
            .collect()
    }
}

#[async_trait::async_trait]
impl QueryExecPort for Engine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        who: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        let at = self.check(who, sql)?;
        if *self.live_describe_times_out.lock().unwrap()
            && pinned_ids(&[sql.to_string()]).is_empty()
        {
            let _ = at;
            return Err(Error::InvalidInput("query timed out".into()));
        }
        Ok(vec![
            col("amount", "decimal(12, 2)"),
            col("name", "varchar"),
        ])
    }

    async fn current_snapshot_as_service(
        &self,
        _ws: Uuid,
        _db: Uuid,
        _catalog: &str,
        _schema: &str,
        _table: &str,
        _timeout: Duration,
    ) -> Result<Option<i64>, Error> {
        if *self.no_snapshot.lock().unwrap() {
            return Err(Error::DependencyUnavailable("no snapshot".into()));
        }
        Ok(Some(self.live.load(Ordering::SeqCst)))
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        who: UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        if sql.contains("$history") {
            return Err(Error::DependencyUnavailable("no history".into()));
        }
        let amount = json!(format!("{}.00", self.check(who, sql)? * 10));
        if sql.contains("\"__one\"") {
            *self.lift_timeout.lock().unwrap() = Some(limits.timeout);
            if *self.slow_lift.lock().unwrap() {
                tokio::time::sleep(limits.timeout).await;
                return Err(ExecFailure::new(
                    ExecFailureKind::Timeout,
                    "the engine hit the lift query time limit",
                )
                .into_error());
            }
        }
        let (cols, row) = if sql.contains("\"__one\"") {
            // One `(value, error)` pair per expression of the lift's outer select.
            let exprs = sql.split(" FROM ").next().unwrap().split(", ").count() / 2;
            let pair = [amount, Value::Null];
            (
                vec![col("v", "varchar"); exprs * 2],
                pair.iter().cycle().take(exprs * 2).cloned().collect(),
            )
        } else if sql.starts_with("SELECT count(\"") {
            (
                vec![col("c", "bigint")],
                vec![
                    json!(1),
                    amount.clone(),
                    amount.clone(),
                    amount.clone(),
                    amount,
                ],
            )
        } else {
            (vec![col("c", "bigint")], vec![json!(1)])
        };
        Ok(TabularResult {
            columns: cols,
            rows: vec![row],
            row_count: 1,
            ..Default::default()
        })
    }

    /// A chart or pivot: one group whose sum is ten times the snapshot.
    async fn execute_as_with_params(
        &self,
        ws: Uuid,
        db: Uuid,
        who: UserId,
        sql: &str,
        _params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        if !sql.contains("GROUP BY") {
            return self.execute_as(ws, db, who, sql, limits).await;
        }
        let amount = self.check(who, sql)? * 10;
        Ok(TabularResult {
            columns: vec![col("name", "varchar"), col("v", "decimal(38, 2)")],
            rows: vec![vec![json!("all"), json!(amount)]],
            row_count: 1,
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

struct T {
    f: Fixture,
    e: Arc<Engine>,
    wb: Uuid,
}

const FORMULA: &str = "=SUM(Orders[amount])";

/// A viz over the data tab or pivot `source`: the sum of `amount` by name.
fn viz(ty: &str, source: Value) -> Value {
    json!({ "viz_type": ty, "filters": [], "source": source,
        "params": { "version": 2, "settings": {},
                    "spec": { "dimensions": ["name"], "metrics": ["sum:amount"], "columns": [],
                              "filters": [], "orderby": [], "row_limit": 100,
                              "rollup_groups": [], "temporal_units": {} } } })
}

impl T {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    /// Data tabs `t1` (Orders), `t2` (Again, the same table) and `t3` (Customers); sheet tabs
    /// `s1` (S), `s2` (Other) and `s3` (Plain); chart tab `c1` on the range `s1!A1:B2`, pivot
    /// tab `p1` and chart tab `c2` on Orders, chart tab `c3` on the pivot.
    async fn with(configure: impl FnOnce(&mut SheetsApiState)) -> Self {
        let e = Arc::new(Engine {
            live: AtomicI64::new(1),
            expired: Default::default(),
            gone: Default::default(),
            broken: Default::default(),
            forbidden: Default::default(),
            hidden: Default::default(),
            no_snapshot: Default::default(),
            live_describe_times_out: Default::default(),
            slow_lift: Default::default(),
            lift_timeout: Default::default(),
            log: Default::default(),
        });
        let engine = e.clone();
        let f = common::fixture_with(move |st| {
            st.exec = engine;
            st.sheets.exports = egret_sheets::export::job::ExportService::new(
                Arc::new(egret_storage::MemStore::default()),
                "test-bucket",
            );
            configure(st);
        })
        .await;
        let empty = |key: &str, name: &str, kind: &str| {
            json!({ "key": key, "name": name, "kind": kind, "columns": [], "order": [],
                    "frozen": { "columns": 0 }, "sort": [], "filters": [], "calculated": [] })
        };
        let mut orders = f.tab("t1", "orders");
        orders["name"] = json!("Orders");
        orders["calculated"] =
            json!([{ "id": "c_dbl", "name": "Double", "formula": "=[@amount]*2" }]);
        let mut chart = empty("c1", "Chart", "chart");
        chart["viz"] = json!({ "viz_type": "bar", "filters": [],
            "source": { "range": { "tab": "s1", "headers": true,
                                    "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 } } },
            "params": { "version": 2, "settings": {},
                        "spec": { "dimensions": ["Region"], "metrics": ["sum:Amount"], "columns": [],
                                  "filters": [], "orderby": [], "row_limit": 100,
                                  "rollup_groups": [], "temporal_units": {} } } });
        let mut again = f.tab("t2", "orders");
        again["name"] = json!("Again");
        let mut customers = f.tab("t3", "customers");
        customers["name"] = json!("Customers");
        customers["calculated"] = json!([{ "id": "c_look", "name": "Look",
            "formula": "=XLOOKUP([@name], Orders[name], Orders[amount])" }]);
        let on = |key: &str, name: &str, kind: &str, ty: &str, source: Value| {
            let mut t = empty(key, name, kind);
            t["viz"] = viz(ty, source);
            t
        };
        let mut looked = on("c4", "Looked up", "chart", "bar", json!({ "tab": "t3" }));
        looked["viz"]["params"]["spec"]["metrics"] = json!(["sum:c_look"]);
        let doc = json!({ "schema": 1, "active_tab": "s1",
                          "tabs": [orders, empty("s1", "S", "sheet"), chart, again, customers,
                                   empty("s2", "Other", "sheet"), empty("s3", "Plain", "sheet"),
                                   on("p1", "Pivot", "pivot", "pivot_table", json!({ "tab": "t1" })),
                                   on("c2", "Orders chart", "chart", "bar", json!({ "tab": "t1" })),
                                   looked,
                                   on("c3", "Pivot chart", "chart", "bar", json!({ "pivot": "p1" }))] });
        let (s, v) = f
            .call(
                "POST",
                "",
                &f.owner_tok,
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let wb = v["id"].as_str().unwrap().parse().unwrap();
        Self { f, e, wb }
    }

    fn live(&self, snapshot: i64) {
        self.e.live.store(snapshot, Ordering::SeqCst);
    }

    /// Applies `ops` to `s1` at the current rev; the reply.
    async fn cells(&self, tok: &str, session: Option<&str>, ops: Value) -> Value {
        self.cells_on("s1", tok, session, ops).await
    }

    async fn cells_on(&self, tab: &str, tok: &str, session: Option<&str>, ops: Value) -> Value {
        let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
            .bind(self.wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap();
        let body = json!({ "ops": ops, "session": session });
        let req = Request::post(format!(
            "/v1/ws/{}/sheets/{}/tabs/{tab}/cells",
            self.f.slug, self.wb
        ))
        .header("Cookie", format!("egret_session={tok}"))
        .header("If-Match", rev.to_string())
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
        let resp = self.f.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(status, StatusCode::OK, "{v}");
        v
    }

    async fn write_formula(&self, session: Option<&str>) -> Value {
        let v = self
            .cells(
                &self.f.owner_tok,
                session,
                json!([
                    { "op": "set", "r": 0, "c": 0, "input": "Region" },
                    { "op": "set", "r": 0, "c": 1, "input": "Amount" },
                    { "op": "set", "r": 1, "c": 0, "input": "all" },
                    { "op": "set", "r": 1, "c": 1, "input": FORMULA }
                ]),
            )
            .await;
        at(&v["changed"], 1, 1)
    }

    async fn open_sheet(&self, tok: &str) -> (Value, String) {
        let (s, v) = self.f.open(self.wb, "s1", tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let session = v["session"].as_str().unwrap().to_string();
        (at(&v["sheet"]["cells"], 1, 1), session)
    }

    async fn read(&self, session: Option<&str>) -> Value {
        self.read_as(&self.f.owner_tok, session).await
    }

    async fn read_as(&self, tok: &str, session: Option<&str>) -> Value {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/s1/cells/read", self.wb),
                tok,
                Some(
                    json!({ "range": { "r0": 0, "c0": 0, "r1": 5, "c1": 5 }, "session": session }),
                ),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        at(&v["cells"], 1, 1)
    }

    /// The sum the data tab shows, through its own open; and that open's reply.
    async fn table(&self) -> (Value, Value) {
        let (s, open) = self.f.open(self.wb, "t1", &self.f.owner_tok).await;
        assert_eq!(s, StatusCode::OK, "{open}");
        let (s, sum) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/t1/summary", self.wb),
                &self.f.owner_tok,
                Some(json!({ "session": open["session"], "column": "amount", "rows": "all" })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{sum}");
        let n = sum["sum"].as_str().unwrap().trim_end_matches(".00");
        (json!({ "t": "n", "v": n }), open)
    }

    /// The warnings an open of `tab` answers with.
    async fn warnings(&self, tab: &str) -> Vec<Value> {
        let (s, v) = self.f.open(self.wb, tab, &self.f.owner_tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["warnings"].as_array().unwrap().clone()
    }

    /// The rows of chart `tab` as a dashboard tile shows them.
    async fn tile(&self, tab: &str) -> Value {
        async fn run(
            State(st): State<SheetsApiState>,
            WsContext(ctx): WsContext,
            Path((_ws, wb, tab)): Path<(String, Uuid, String)>,
        ) -> Json<Value> {
            let ran = SheetsChartPort::new(st)
                .run(&ctx, Uuid::nil(), wb, &tab)
                .await;
            Json(match ran {
                Ok(r) => json!(r.rows),
                Err(e) => json!(format!("{e:?}")),
            })
        }
        let app = axum::Router::new()
            .route("/ws/{workspace}/tile/{wb}/{tab}", axum::routing::post(run))
            .with_state(self.f.state.clone());
        let req = Request::post(format!("/ws/{}/tile/{}/{tab}", self.f.slug, self.wb))
            .header("Cookie", format!("egret_session={}", self.f.owner_tok))
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// The reply of `viz/run` on `tab` without a session.
    async fn viz_run(&self, tab: &str) -> Value {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/{tab}/viz/run", self.wb),
                &self.f.owner_tok,
                Some(json!({ "session": "" })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    /// The file a CSV export of `tab` writes.
    async fn export(&self, tab: &str, tok: &str, session: Option<&str>) -> String {
        let (s, job) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/{tab}/export", self.wb),
                tok,
                Some(json!({ "format": "csv", "scope": "tab", "session": session })),
            )
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{job}");
        let id = job["id"].as_str().unwrap();
        let mut state = Value::Null;
        for _ in 0..500 {
            let path = format!("/{}/exports/{id}", self.wb);
            state = self.f.call("GET", &path, tok, None).await.1["state"].clone();
            if state != "queued" && state != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(state, json!("done"));
        let req = Request::get(format!(
            "/v1/ws/{}/sheets/{}/exports/{id}/file",
            self.f.slug, self.wb
        ))
        .header("Cookie", format!("egret_session={tok}"))
        .body(Body::empty())
        .unwrap();
        let resp = self.f.app.clone().oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Moves the point to the latest data ("Update for everyone").
    async fn update_point(&self) {
        let (s, v) = self.f.run(self.wb, &self.f.owner_tok).await;
        assert_eq!((s, &v["state"]), (StatusCode::OK, &json!("ok")), "{v}");
    }
}

/// The value of cell `(r, c)` in a list of cells.
fn at(cells: &Value, r: u32, c: u32) -> Value {
    cells
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["r"] == r && x["c"] == c)
        .map(|x| x["v"].clone())
        .unwrap_or_default()
}

fn n(v: i64) -> Value {
    json!({ "t": "n", "v": v.to_string() })
}

#[tokio::test]
async fn every_read_of_a_sheet_reads_the_refresh_point() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await; // the point: snapshot 1
    t.live(2);
    assert_eq!(t.table().await.0, n(10), "the table, at the point");

    assert_eq!(
        t.write_formula(None).await,
        n(10),
        "a write without a session"
    );
    let (cell, session) = t.open_sheet(&t.f.owner_tok).await;
    assert_eq!(cell, n(10), "the open");
    assert_eq!(t.read(Some(&session)).await, n(10), "a read with a session");
    assert_eq!(t.read(None).await, n(10), "a read without a session");
    let v = t
        .cells(
            &t.f.owner_tok,
            Some(&session),
            json!([{ "op": "set", "r": 5, "c": 0, "input": "=SUM(Orders[Double])" }]),
        )
        .await;
    assert_eq!(
        at(&v["changed"], 5, 0),
        n(10),
        "an edit recalculates at the point"
    );
    // A range chart without a session: how a dashboard tile runs it.
    let (s, v) =
        t.f.call(
            "POST",
            &format!("/{}/tabs/c1/viz/run", t.wb),
            &t.f.owner_tok,
            Some(json!({ "session": "" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([["all", 10]]), "a range chart: {v}");

    let lifted = t.e.lifted();
    assert!(lifted.len() >= 4, "{lifted:?}");
    assert!(lifted.iter().all(|s| *s == Some(1)), "{lifted:?}");
}

#[tokio::test]
async fn an_export_writes_the_points_number() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    t.live(2);
    let (_, session) = t.open_sheet(&t.f.owner_tok).await;
    // The editor has no cached model: the export without a session evaluates the sheet itself.
    for (tok, session) in [
        (&t.f.owner_tok, Some(session.as_str())),
        (&t.f.editor_tok, None),
    ] {
        let csv = t.export("s1", tok, session).await;
        assert!(csv.contains("all,10"), "{csv}");
    }
}

#[tokio::test]
async fn a_restored_version_reads_the_workbooks_point() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    t.live(2);
    let (s, v) =
        t.f.call("GET", &format!("/{}/versions", t.wb), &t.f.owner_tok, None)
            .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let version = v["items"][0]["version"].as_i64().unwrap();
    let (s, v) =
        t.f.call(
            "POST",
            &format!("/{}/versions/{version}/restore", t.wb),
            &t.f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(t.open_sheet(&t.f.owner_tok).await.0, n(10));
    assert_eq!(t.read(None).await, n(10));
}

#[tokio::test]
async fn a_live_workbook_reads_the_latest_as_before() {
    let t = T::new().await;
    assert_eq!(t.write_formula(None).await, n(10));
    t.live(2);
    let (cell, _) = t.open_sheet(&t.f.owner_tok).await;
    assert_eq!(cell, n(20));
    assert_eq!(t.table().await.0, n(20));
    assert_eq!(t.tile("c2").await, json!([["all", 20]]));
}

#[tokio::test]
async fn a_new_point_is_not_answered_from_a_cached_model() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    assert_eq!(t.read(None).await, n(10));
    t.live(2);
    assert_eq!(t.read(None).await, n(10), "the point did not move");
    t.update_point().await;
    // The workbook's rev is the same: only the point differs from the cached model's key.
    assert_eq!(t.read(None).await, n(20), "a read without a session");
    assert_eq!(t.open_sheet(&t.f.owner_tok).await.0, n(20), "an open");
    assert_eq!(t.table().await.0, n(20));
}

#[tokio::test]
async fn a_source_the_point_does_not_know_reads_the_latest_like_its_table() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    // A point from before this table was added.
    sqlx::query("UPDATE sheets.refresh_policies SET point = jsonb_set(point, '{pins}', '{}') WHERE workbook_id = $1")
        .bind(t.wb)
        .execute(&t.f.db.pool)
        .await
        .unwrap();
    t.live(2);
    let (table, open) = t.table().await;
    assert_eq!(table, n(20));
    assert_eq!(
        open["warnings"][0]["code"],
        json!("point_partial"),
        "{open}"
    );
    assert_eq!(
        json!(t.warnings("s1").await),
        open["warnings"],
        "the sheet says what its table says"
    );
    assert!(t.warnings("s3").await.is_empty(), "it reads no table");
    assert_eq!(t.open_sheet(&t.f.owner_tok).await.0, n(20));
    assert_eq!(t.read(None).await, n(20));
}

/// A session that does not hold a source the point knows (opened before the source came back)
/// reads it at the point, not live.
#[tokio::test]
async fn a_session_without_a_source_the_point_knows_reads_it_at_the_point() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    // Snapshots cannot be read for a moment and the point is not there: a session with no pin.
    let point: Value =
        sqlx::query_scalar("SELECT point FROM sheets.refresh_policies WHERE workbook_id = $1")
            .bind(t.wb)
            .fetch_one(&t.f.db.pool)
            .await
            .unwrap();
    let set = |p: Value| {
        sqlx::query("UPDATE sheets.refresh_policies SET point = $2 WHERE workbook_id = $1")
            .bind(t.wb)
            .bind(p)
            .execute(&t.f.db.pool)
    };
    let mut none = point.clone();
    none["pins"] = json!({});
    set(none).await.unwrap();
    *t.e.no_snapshot.lock().unwrap() = true;
    t.live(2);
    let (cell, session) = t.open_sheet(&t.f.owner_tok).await;
    assert_eq!(cell, n(20), "nothing to pin yet");
    *t.e.no_snapshot.lock().unwrap() = false;
    set(point).await.unwrap();
    assert_eq!(t.read(Some(&session)).await, n(10));
}

/// The point holds the snapshot, so a failed read of the *current* one must not make the formula
/// read live.
#[tokio::test]
async fn an_unreadable_current_snapshot_never_turns_the_point_into_live_data() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    t.live(2);
    *t.e.no_snapshot.lock().unwrap() = true;
    assert_eq!(t.open_sheet(&t.f.owner_tok).await.0, n(10));
    assert_eq!(t.table().await.0, n(10), "the table, at the point too");
}

/// The engine no longer keeps the point's snapshot: the table and the formula both move to the
/// latest data, and both opens say so with the same warning (S4 spec §4.4).
#[tokio::test]
async fn an_expired_point_moves_the_formula_and_its_table_to_the_same_data() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    t.live(2);
    t.e.expired.lock().unwrap().insert(1);
    let (table, open) = t.table().await;
    assert_eq!(table, n(20));
    assert_eq!(open["warnings"][0]["code"], json!("point_expired"));

    t.e.log.lock().unwrap().clear();
    let (cell, session) = t.open_sheet(&t.f.owner_tok).await;
    assert_eq!(cell, table, "the formula shows what the table shows");
    assert_eq!(
        t.warnings("s1").await,
        open["warnings"].as_array().unwrap().clone(),
        "the sheet says what the table says"
    );
    assert_eq!(t.read(Some(&session)).await, table);
    // The editor has no cached model, so this read without a session evaluates now.
    assert_eq!(t.read_as(&t.f.editor_tok, None).await, table);
    let v = t
        .cells(
            &t.f.owner_tok,
            Some(&session),
            json!([{ "op": "set", "r": 5, "c": 0, "input": "=SUM(Orders[Double])" }]),
        )
        .await;
    assert_eq!(at(&v["changed"], 5, 0), table, "an edit");
    assert!(t
        .export("s1", &t.f.editor_tok, None)
        .await
        .contains("all,20"));
    // A chart on the sheet's cells opens the sheet's session: it carries the warning too.
    assert_eq!(t.warnings("c1").await.len(), 1);
    let lifted = t.e.lifted();
    assert!(
        !lifted.is_empty() && lifted.iter().all(|s| *s == Some(2)),
        "{lifted:?}"
    );
    // A new point holds a snapshot the engine keeps: the warning goes.
    t.update_point().await;
    assert!(t.warnings("s1").await.is_empty());
}

/// The warning is on the sheets whose numbers come from an expired source, through other sheets
/// too, once per source; a sheet that only shares the workbook stays quiet.
#[tokio::test]
async fn the_expired_warning_is_on_the_sheets_that_read_the_source_once_per_source() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    let set = |tab: &'static str, inputs: &'static [&'static str]| {
        let ops: Vec<Value> = inputs
            .iter()
            .enumerate()
            .map(|(r, i)| json!({ "op": "set", "r": r + 6, "c": 0, "input": i }))
            .collect();
        let t = &t;
        async move { t.cells_on(tab, &t.f.owner_tok, None, json!(ops)).await }
    };
    set("s1", &["=SUM(Again[amount])", "=SUM(Orders[amount])*2"]).await;
    // `S!A1` is typed text; the numbers of `S` are read by nobody here.
    set("s3", &["=S!A1", "Orders[amount]", "=\"Orders[amount]\""]).await;
    set("s2", &["=SUM(S!A1:B2)"]).await;
    t.live(2);
    t.e.expired.lock().unwrap().insert(1);
    let codes = |w: Vec<Value>| w.iter().map(|x| x["code"].clone()).collect::<Vec<_>>();
    let expired = json!("point_expired");
    assert_eq!(codes(t.warnings("s1").await), vec![expired.clone()]);
    assert_eq!(codes(t.warnings("s2").await), vec![expired.clone()]);
    assert!(t.warnings("s3").await.is_empty());
    // A second source on the same sheet has its own warning.
    set("s2", &["=SUM(S!A1:B2)", "=SUM(Customers[amount])"]).await;
    assert_eq!(
        codes(t.warnings("s2").await),
        vec![expired.clone(), expired]
    );
    // Two sources, two sentences: each names its table.
    let texts: Vec<String> = t
        .warnings("s2")
        .await
        .iter()
        .map(|w| w["message"].as_str().unwrap().to_string())
        .collect();
    assert_ne!(texts[0], texts[1]);
    for table in ["orders", "customers"] {
        assert_eq!(
            texts.iter().filter(|m| m.contains(table)).count(),
            1,
            "{texts:?}"
        );
    }
    // A personal Refresh asks for the latest data: nothing is missing.
    let (s, v) = t.f.personal_refresh(t.wb, "s1", &t.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(at(&v["sheet"]["cells"], 1, 1), n(20));
    assert_eq!(v["warnings"], json!([]));
}

/// Neither the point's snapshot nor the latest one can be read: no number anywhere.
#[tokio::test]
async fn without_the_point_and_the_latest_the_formula_and_its_table_both_fail() {
    for latest_expired in [true, false] {
        let t = T::new().await;
        t.f.set_manual(t.wb).await;
        t.write_formula(None).await;
        t.live(2);
        t.e.expired.lock().unwrap().insert(1);
        if latest_expired {
            t.e.expired.lock().unwrap().insert(2);
        } else {
            *t.e.no_snapshot.lock().unwrap() = true;
        }
        let (s, open) = t.f.open(t.wb, "t1", &t.f.owner_tok).await;
        assert!(!s.is_success(), "{open}");
        t.e.log.lock().unwrap().clear();
        let (cell, _) = t.open_sheet(&t.f.owner_tok).await;
        assert_eq!(cell["t"], json!("e"), "{cell}");
        assert!(
            cell["m"]
                .as_str()
                .unwrap_or_default()
                .contains("cannot be read"),
            "{cell}"
        );
        assert!(t.e.lifted().is_empty());
        assert!(t.warnings("s1").await.is_empty(), "no latest data is shown");
    }
}

/// Charts and pivots over a data tab without a session (a dashboard tile, an export) read what
/// the tab reads: the point, and the latest once the point expired.
#[tokio::test]
async fn charts_and_pivots_without_a_session_read_the_point() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    let point_at = t.f.open(t.wb, "t1", &t.f.owner_tok).await.1["point_at"].clone();
    assert!(point_at.is_string());
    t.live(2);
    for (expired, rows) in [(false, json!([["all", 10]])), (true, json!([["all", 20]]))] {
        if expired {
            t.e.expired.lock().unwrap().insert(1);
        }
        for tab in ["c2", "c3"] {
            assert_eq!(t.tile(tab).await, rows, "tile {tab}, expired {expired}");
        }
        for tab in ["p1", "c2", "c3"] {
            let v = t.viz_run(tab).await;
            assert_eq!(v["rows"], rows, "run {tab}, expired {expired}");
            assert_eq!(v["data_as_of"] == point_at, !expired, "{v}");
            // The app exports a pivot or chart tab with `"session": null`.
            for session in [Some(""), None] {
                let csv = t.export(tab, &t.f.owner_tok, session).await;
                assert!(
                    csv.contains(if expired { "all,20" } else { "all,10" }),
                    "export {tab}, session {session:?}, expired {expired}: {csv}"
                );
            }
        }
    }
}

/// A formula typed long after the sheet was opened gets the full calculation time, not what was
/// left of the open's.
#[tokio::test]
async fn a_formula_typed_after_the_calculation_time_of_the_open_is_answered() {
    let t = T::with(|st| st.sheets.limits.eval_timeout = Duration::from_millis(1500)).await;
    let (s, v) = t.f.open(t.wb, "s1", &t.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert_eq!(t.write_formula(v["session"].as_str()).await, n(10));
}

#[tokio::test]
async fn a_slow_lift_query_leaves_time_to_build_the_reply() {
    let t = T::with(|st| st.sheets.limits.eval_timeout = Duration::from_millis(1600)).await;
    *t.e.slow_lift.lock().unwrap() = true;
    let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(t.wb)
        .fetch_one(&t.f.db.pool)
        .await
        .unwrap();
    let rev = rev.to_string();
    let ops = json!([{ "op": "set", "r": 0, "c": 0, "input": FORMULA }]);
    let (s, _, v) =
        t.f.call_with(
            "POST",
            &format!("/{}/tabs/s1/cells", t.wb),
            &t.f.owner_tok,
            &[("If-Match", &rev)],
            Some(json!({ "ops": ops, "session": null })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let cell = at(&v["changed"], 0, 0);
    assert_eq!(cell["t"], json!("e"), "{cell}");
    assert!(
        cell["m"]
            .as_str()
            .unwrap_or_default()
            .contains("ran out of time"),
        "{cell}"
    );
    let timeout = t.e.lift_timeout.lock().unwrap().unwrap();
    assert!(
        timeout <= Duration::from_millis(1100),
        "the query got {timeout:?}"
    );
}

#[tokio::test]
async fn the_point_gives_no_access() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await; // the owner takes the point
    t.write_formula(None).await;
    t.e.forbidden.lock().unwrap().insert(t.f.viewer);
    t.e.log.lock().unwrap().clear();
    let (cell, _) = t.open_sheet(&t.f.viewer_tok).await;
    assert_eq!(cell["t"], json!("e"), "{cell}");
    assert!(
        cell["m"].as_str().unwrap_or_default().contains("access"),
        "{cell}"
    );
    assert!(t.e.lifted().is_empty());
    let log = t.e.log.lock().unwrap().clone();
    assert!(log.iter().all(|(who, _)| *who == t.f.viewer), "{log:?}");
}

/// An expired source is named only to a reader the engine lets read it.
#[tokio::test]
async fn the_expired_warning_never_names_a_source_the_reader_may_not_read() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    t.live(2);
    t.e.expired.lock().unwrap().insert(1);
    t.e.forbidden.lock().unwrap().insert(t.f.viewer);
    let (s, v) = t.f.open(t.wb, "s1", &t.f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["warnings"], json!([]), "{v}");
    let (s, v) = t.f.open(t.wb, "t1", &t.f.viewer_tok).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(!v.to_string().contains("no longer kept"), "{v}");
}

impl T {
    /// Every statement that read `orders` during `path` on `tab` without a session: the
    /// snapshots it named, and the reply.
    async fn sessionless(&self, tab: &str, path: &str, body: Value) -> (Vec<Option<i64>>, Value) {
        self.e.log.lock().unwrap().clear();
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/{tab}/{path}", self.wb),
                &self.f.owner_tok,
                Some(body),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{path}: {v}");
        let log = self.e.log.lock().unwrap();
        // The last statement is the read itself; the ones before it look for the columns.
        let read = log
            .iter()
            .rev()
            .take(1)
            .map(|(_, s)| pinned_ids(std::slice::from_ref(s)).first().copied())
            .collect();
        (read, v)
    }
}

/// The API without a session reads what the app shows: the point, then the latest once the
/// engine no longer keeps the point, and the live table when the workbook has no point.
#[tokio::test]
async fn data_tab_reads_without_a_session_read_the_point() {
    let t = T::new().await;
    let first = json!({ "offset": 0, "limit": 10 });
    let sum = json!({ "column": "amount", "rows": "all" });
    // `t2` has no calculated column: its first window is one plain statement.
    let (at, _) = t.sessionless("t2", "window", first.clone()).await;
    assert_eq!(at, vec![None], "no point: live");

    t.f.set_manual(t.wb).await;
    let point_at = t.f.open(t.wb, "t1", &t.f.owner_tok).await.1["point_at"].clone();
    assert!(point_at.is_string());
    t.live(2);
    for (expired, snap) in [(false, 1), (true, 2)] {
        if expired {
            t.e.expired.lock().unwrap().insert(1);
        }
        let (at, v) = t.sessionless("t2", "window", first.clone()).await;
        assert_eq!(at, vec![Some(snap)], "window, expired {expired}");
        assert_eq!(v["data_as_of"] == point_at, !expired, "{v}");
        let (at, _) = t.sessionless("t1", "count", json!({})).await;
        assert_eq!(at, vec![Some(snap)], "count, expired {expired}");
        let (_, v) = t.sessionless("t1", "summary", sum.clone()).await;
        assert_eq!(v["sum"], json!(format!("{snap}0.00")), "{v}");
        t.e.log.lock().unwrap().clear();
        t.export("t1", &t.f.owner_tok, None).await;
        let log = t.e.log.lock().unwrap().clone();
        let read = pinned_ids(&[log.last().unwrap().1.clone()]);
        assert_eq!(read, vec![snap], "export, expired {expired}: {log:?}");
    }
    // A looked-up table is read at the point too, not at its latest data.
    t.e.expired.lock().unwrap().clear();
    t.e.log.lock().unwrap().clear();
    t.export("t3", &t.f.owner_tok, None).await;
    let log = t.e.log.lock().unwrap().clone();
    assert_eq!(
        pinned_ids(&[log.last().unwrap().1.clone()]),
        vec![1, 1],
        "{log:?}"
    );
}

/// Only the snapshot of a looked-up table is gone: the column that reads it falls back to that
/// table's latest data and the open says so, as the looked-up table's own open does. Its own
/// source stays at the point.
#[tokio::test]
async fn an_expired_lookup_falls_back_alone_and_says_so() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.live(2);
    *t.e.gone.lock().unwrap() = Some("\"orders\" FOR VERSION AS OF 1".into());
    let (s, open) = t.f.open(t.wb, "t3", &t.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    let look = open["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "c_look")
        .unwrap();
    assert_eq!(look["error"], Value::Null, "{look}");
    let w = open["warnings"].as_array().unwrap();
    assert_eq!(w.len(), 1, "{open}");
    assert_eq!(w[0]["code"], json!("point_expired"));
    assert!(
        w[0]["message"].as_str().unwrap().contains("orders"),
        "{open}"
    );
    assert!(
        open["point_at"].is_string(),
        "the tab's own source is at the point"
    );
    for session in [open["session"].as_str(), None] {
        t.e.log.lock().unwrap().clear();
        t.export("t3", &t.f.owner_tok, session).await;
        let log = t.e.log.lock().unwrap().clone();
        let sql = &log.last().unwrap().1;
        assert!(sql.contains("\"customers\" FOR VERSION AS OF 1"), "{sql}");
        assert!(sql.contains("\"orders\" FOR VERSION AS OF 2"), "{sql}");
    }
    // The other way round: the source is at its latest, the lookup still at the point, as the
    // looked-up table's own tab shows it.
    *t.e.gone.lock().unwrap() = Some("\"customers\" FOR VERSION AS OF 1".into());
    t.e.log.lock().unwrap().clear();
    t.export("t3", &t.f.owner_tok, None).await;
    let sql = t.e.log.lock().unwrap().last().unwrap().1.clone();
    assert!(sql.contains("\"customers\" FOR VERSION AS OF 2"), "{sql}");
    assert!(sql.contains("\"orders\" FOR VERSION AS OF 1"), "{sql}");
}

/// A looked-up table the reader may not read is neither named nor warned about.
#[tokio::test]
async fn an_expired_lookup_is_not_named_to_a_reader_who_may_not_read_it() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.live(2);
    *t.e.gone.lock().unwrap() = Some("\"orders\" FOR VERSION AS OF 1".into());
    *t.e.hidden.lock().unwrap() = Some((t.f.viewer, "\"orders\""));
    let (s, open) = t.f.open(t.wb, "t3", &t.f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    assert_eq!(open["warnings"], json!([]), "{open}");
}

/// An engine that fails for a moment has not lost the snapshot: nobody is told it has, and
/// nobody gets the latest data in its place. The next read is right again.
#[tokio::test]
async fn a_passing_failure_at_the_point_is_not_an_expired_point() {
    for why in [Broken::Unavailable, Broken::TimedOut, Broken::NoNodes] {
        let t = T::new().await;
        t.f.set_manual(t.wb).await;
        t.write_formula(None).await;
        t.live(2);
        *t.e.broken.lock().unwrap() = Some((1, why));
        let (s, v) = t.f.open(t.wb, "t1", &t.f.owner_tok).await;
        assert!(s.is_server_error(), "{why:?}: {s} {v}");
        assert!(!v.to_string().contains("no longer kept"), "{v}");
        let (cell, session) = t.open_sheet(&t.f.owner_tok).await;
        assert_eq!(cell["t"], json!("e"), "{why:?}: {cell}");
        assert!(!cell.to_string().contains("no longer kept"), "{cell}");
        assert!(t.warnings("s1").await.is_empty(), "{why:?}");
        // A tile fails too; it never shows the latest data in place of the point's.
        t.e.log.lock().unwrap().clear();
        assert!(t.tile("c2").await.is_string(), "{why:?}");
        assert!(!t
            .e
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|(_, s)| s.contains("GROUP BY")));

        *t.e.broken.lock().unwrap() = None;
        assert_eq!(t.table().await.0, n(10), "{why:?}");
        assert_eq!(
            t.read(Some(&session)).await,
            n(10),
            "the same session, {why:?}"
        );
        assert_eq!(t.open_sheet(&t.f.owner_tok).await.0, n(10), "{why:?}");
    }
}

/// A describe of the latest data that times out is a passing failure, not a source that is gone:
/// the model of that open is not kept, and the same session reads right once the source recovers.
#[tokio::test]
async fn a_describe_timeout_on_the_latest_data_is_not_kept_for_the_session() {
    let t = T::new().await;
    assert_eq!(t.write_formula(None).await, n(10));
    *t.e.live_describe_times_out.lock().unwrap() = true;
    let (cell, session) = t.open_sheet(&t.f.owner_tok).await;
    assert_ne!(cell, n(10), "{cell}");
    *t.e.live_describe_times_out.lock().unwrap() = false;
    assert_eq!(t.read(Some(&session)).await, n(10), "the same session");
    assert_eq!(t.open_sheet(&t.f.owner_tok).await.0, n(10));
}

/// A source that could not be pinned when the sheet was opened is read live by that session, so
/// its number may be as old as the values a model keeps, and no older: the next read after that
/// agrees with a table opened since.
#[tokio::test]
async fn a_session_that_could_not_pin_a_source_catches_up_when_its_values_age_out() {
    let ttl = Duration::from_millis(400);
    let t = T::with(|st| {
        st.sheets.cache = Arc::new(egret_sheets::sheet::cache::ModelCache::with_lift_ttl(
            usize::MAX,
            ttl,
        ))
    })
    .await;
    t.write_formula(None).await;
    *t.e.no_snapshot.lock().unwrap() = true;
    let (cell, session) = t.open_sheet(&t.f.owner_tok).await;
    assert_eq!(cell, n(10));
    *t.e.no_snapshot.lock().unwrap() = false;
    t.live(2);
    assert_eq!(t.table().await.0, n(20));
    tokio::time::sleep(ttl).await;
    assert_eq!(t.read(Some(&session)).await, n(20));
}

/// A dashboard tile over a calculated column reads the looked-up table at the point too.
#[tokio::test]
async fn a_tile_reads_its_lookups_at_the_point() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.live(2);
    t.e.log.lock().unwrap().clear();
    assert_eq!(t.tile("c4").await, json!([["all", 10]]));
    let log = t.e.log.lock().unwrap().clone();
    let run: Vec<String> = log
        .iter()
        .filter(|(_, s)| s.contains("GROUP BY"))
        .map(|(_, s)| s.clone())
        .collect();
    assert_eq!(run.len(), 1);
    let mut ids = pinned_ids(&run);
    ids.dedup();
    assert!(run[0].contains("\"orders\"") && ids == vec![1], "{run:?}");
}
