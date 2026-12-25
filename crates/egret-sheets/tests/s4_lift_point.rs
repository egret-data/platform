//! A sheet-tab formula over a data tab reads the data the data tab itself shows: the workbook's
//! refresh point when it has one (S4 spec §4.4), on every path that evaluates a sheet. DB-gated;
//! the engine is a fake whose every sum is ten times the snapshot it is read at.

mod common;

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{pinned_ids, Fixture};
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, QueryExecPort};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

struct Engine {
    live: AtomicI64,
    /// Snapshots `expire_snapshots` removed.
    expired: Mutex<HashSet<i64>>,
    /// Callers the engine refuses.
    forbidden: Mutex<HashSet<Uuid>>,
    /// The current snapshot cannot be read.
    no_snapshot: Mutex<bool>,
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
        let at = pinned_ids(&[sql.to_string()]).first().copied();
        if at.is_some_and(|id| self.expired.lock().unwrap().contains(&id)) {
            return Err(Error::InvalidInput("snapshot expired".into()));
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
        self.check(who, sql)?;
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
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        if sql.contains("$history") {
            return Err(Error::DependencyUnavailable("no history".into()));
        }
        let amount = json!(format!("{}.00", self.check(who, sql)? * 10));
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
}

struct T {
    f: Fixture,
    e: Arc<Engine>,
    wb: Uuid,
}

const FORMULA: &str = "=SUM(Orders[amount])";

impl T {
    /// Data tab `t1` (Orders), sheet tab `s1`, chart tab `c1` on the range `s1!A1:B2`.
    async fn new() -> Self {
        let e = Arc::new(Engine {
            live: AtomicI64::new(1),
            expired: Default::default(),
            forbidden: Default::default(),
            no_snapshot: Default::default(),
            log: Default::default(),
        });
        let engine = e.clone();
        let f = common::fixture_with(move |st| {
            st.exec = engine;
            st.sheets.exports = egret_sheets::export::job::ExportService::new(
                Arc::new(egret_storage::MemStore::default()),
                "test-bucket",
            );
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
        let doc = json!({ "schema": 1, "active_tab": "s1",
                          "tabs": [orders, empty("s1", "S", "sheet"), chart] });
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
        let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
            .bind(self.wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap();
        let body = json!({ "ops": ops, "session": session });
        let req = Request::post(format!(
            "/v1/ws/{}/sheets/{}/tabs/s1/cells",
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
        let (s, job) =
            t.f.call(
                "POST",
                &format!("/{}/tabs/s1/export", t.wb),
                tok,
                Some(json!({ "format": "csv", "scope": "tab", "session": session })),
            )
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{job}");
        let id = job["id"].as_str().unwrap();
        let mut state = Value::Null;
        for _ in 0..500 {
            let path = format!("/{}/exports/{id}", t.wb);
            state = t.f.call("GET", &path, tok, None).await.1["state"].clone();
            if state != "queued" && state != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(state, json!("done"));
        let req = Request::get(format!(
            "/v1/ws/{}/sheets/{}/exports/{id}/file",
            t.f.slug, t.wb
        ))
        .header("Cookie", format!("egret_session={tok}"))
        .body(Body::empty())
        .unwrap();
        let resp = t.f.app.clone().oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let csv = String::from_utf8_lossy(&bytes);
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
}

#[tokio::test]
async fn an_expired_point_is_an_error_not_another_snapshots_number() {
    let t = T::new().await;
    t.f.set_manual(t.wb).await;
    t.write_formula(None).await;
    t.live(2);
    t.e.expired.lock().unwrap().insert(1);
    // The data tab itself moves to the latest data and says so (`point_expired`).
    let (_, open) = t.table().await;
    assert_eq!(
        open["warnings"][0]["code"],
        json!("point_expired"),
        "{open}"
    );
    // The formula has no place for that warning next to a number: it shows the reason instead.
    t.e.log.lock().unwrap().clear();
    let (opened, session) = t.open_sheet(&t.f.owner_tok).await;
    // The editor has no cached model, so this read without a session evaluates now.
    let editors = t.read_as(&t.f.editor_tok, None).await;
    for cell in [opened, t.read(Some(&session)).await, editors] {
        assert_eq!(cell["t"], json!("e"), "{cell}");
        let m = cell["m"].as_str().unwrap_or_default();
        assert!(m.contains("no longer kept"), "{cell}");
    }
    assert!(t.e.lifted().is_empty(), "no lift ran at another snapshot");
    // The caller's own Refresh reads the latest data, for the table and the formula alike.
    let (s, v) = t.f.personal_refresh(t.wb, "s1", &t.f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(at(&v["sheet"]["cells"], 1, 1), n(20));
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
