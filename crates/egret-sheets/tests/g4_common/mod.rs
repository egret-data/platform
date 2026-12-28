//! Shared by the G4 route tests: a workbook with pivots over a fake engine whose rows depend on who
//! asks and on the snapshot read. DB-gated on `egret_test`.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::common::{pinned_ids, Fixture};
use axum::http::StatusCode;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::dto::PivotExtent;
use egret_sheets::pivot_engine::{viz_hash, ExtentKey};
use egret_sheets::sheet::cache::ModelCache;
use egret_sheets::viz::run::VizService;
use egret_sheets::SheetsApiState;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use uuid::Uuid;

pub type Rows = Vec<(String, i64)>;

#[derive(Default)]
pub struct Engine {
    pub live: AtomicI64,
    /// What each viewer's row filter and masks leave of the table: (region, amount).
    pub rows: Mutex<HashMap<Uuid, Rows>>,
    pub forbidden: Mutex<HashSet<Uuid>>,
    /// Tables one person is refused: (person, name).
    pub refused: Mutex<HashSet<(Uuid, String)>>,
    pub expired: Mutex<Option<i64>>,
    /// Pivot statements fail with this text, which holds a value.
    pub failing: Mutex<Option<String>>,
    /// A pivot statement waits here for a permit.
    pub gate: Mutex<Option<Arc<Semaphore>>>,
    pub delay: Mutex<Duration>,
    pub log: Mutex<Vec<(Uuid, String)>>,
    /// The table has a date column, `day`.
    pub dated: AtomicBool,
    pub now: AtomicUsize,
    pub most: AtomicUsize,
}

pub fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

pub struct InFlight<'a>(&'a AtomicUsize);
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Engine {
    pub fn check(&self, who: UserId, sql: &str) -> Result<i64, Error> {
        self.log.lock().unwrap().push((who.0, sql.to_string()));
        if self.forbidden.lock().unwrap().contains(&who.0) {
            return Err(Error::Forbidden);
        }
        let refused = self.refused.lock().unwrap();
        if refused.iter().any(|(w, t)| *w == who.0 && sql.contains(t)) {
            return Err(Error::Forbidden);
        }
        drop(refused);
        let at = pinned_ids(&[sql.to_string()]).first().copied();
        if let Some(id) = at.filter(|_| at == *self.expired.lock().unwrap()) {
            return Err(Error::InvalidInput(format!(
                "Iceberg snapshot ID does not exists: {id}"
            )));
        }
        Ok(at.unwrap_or_else(|| self.live.load(Ordering::SeqCst)))
    }

    pub fn rows_of(&self, who: UserId) -> Rows {
        let g = self.rows.lock().unwrap();
        g.get(&who.0)
            .cloned()
            .unwrap_or_else(|| vec![("north".into(), 1), ("south".into(), 2)])
    }

    pub fn pivots_of(&self, who: Uuid) -> usize {
        let log = self.log.lock().unwrap();
        let mine = log.iter().filter(|(w, s)| *w == who && is_pivot(s));
        mine.count()
    }

    pub fn pivot_pins(&self) -> Vec<i64> {
        let log = self.log.lock().unwrap();
        let mine: Vec<String> = log
            .iter()
            .filter(|(_, s)| is_pivot(s))
            .map(|(_, s)| s.clone())
            .collect();
        pinned_ids(&mine)
    }
}

/// A group's key; [`NO_KEY`] is SQL NULL.
fn key(k: &str) -> Value {
    if k == NO_KEY {
        return Value::Null;
    }
    json!(k)
}
pub const NO_KEY: &str = "<null>";

/// Keys `region/city`: a row per pair, one per region and the grand total.
fn two_levels(mine: &Rows, at: i64, total: i64) -> TabularResult {
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut sums: BTreeMap<&str, i64> = BTreeMap::new();
    for (k, v) in mine {
        let (region, city) = k.split_once('/').expect("region/city");
        rows.push(vec![
            key(region),
            key(city),
            json!((v * at).to_string()),
            json!(0),
            json!(0),
        ]);
        *sums.entry(region).or_default() += v * at;
    }
    for (region, v) in sums {
        rows.push(vec![
            json!(region),
            Value::Null,
            json!(v.to_string()),
            json!(0),
            json!(1),
        ]);
    }
    rows.push(vec![
        Value::Null,
        Value::Null,
        json!(total.to_string()),
        json!(1),
        json!(1),
    ]);
    TabularResult {
        columns: vec![
            col("region", "varchar"),
            col("city", "varchar"),
            col("sum:amount", "decimal(38, 2)"),
            col("__grp_0", "bigint"),
            col("__grp_1", "bigint"),
        ],
        row_count: rows.len() as u64,
        rows,
        ..Default::default()
    }
}

pub fn is_pivot(sql: &str) -> bool {
    sql.contains("GROUP BY")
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
        let mut cols = vec![
            col("amount", "decimal(12, 2)"),
            col("region", "varchar"),
            col("city", "varchar"),
        ];
        if self.dated.load(Ordering::SeqCst) {
            cols.push(col("day", "date"));
        }
        Ok(cols)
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
        let at = self.check(who, sql)?;
        let sum: i64 = self.rows_of(who).iter().map(|r| r.1).sum::<i64>() * at;
        let (columns, row) = if sql.contains("\"__one\"") {
            let exprs = sql.split(" FROM ").next().unwrap().split(", ").count() / 2;
            let pair = [json!(sum.to_string()), Value::Null];
            (
                vec![col("v", "varchar"); exprs * 2],
                pair.iter().cycle().take(exprs * 2).cloned().collect(),
            )
        } else {
            (vec![col("c", "bigint")], vec![json!(1)])
        };
        Ok(TabularResult {
            columns,
            rows: vec![row],
            row_count: 1,
            ..Default::default()
        })
    }

    /// One row per region with its amount times the snapshot, and the grand total.
    async fn execute_as_with_params(
        &self,
        ws: Uuid,
        db: Uuid,
        who: UserId,
        sql: &str,
        _params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        if !is_pivot(sql) {
            return self.execute_as(ws, db, who, sql, limits).await;
        }
        let at = self.check(who, sql)?;
        let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        let _in_flight = InFlight(&self.now);
        self.most.fetch_max(n, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().clone();
        if let Some(g) = gate {
            g.acquire().await.unwrap().forget();
        }
        let delay = *self.delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        if let Some(text) = self.failing.lock().unwrap().clone() {
            return Err(Error::Internal(anyhow::anyhow!(text)));
        }
        let mine = self.rows_of(who);
        let total: i64 = mine.iter().map(|r| r.1 * at).sum();
        if sql.contains("\"city\"") {
            return Ok(two_levels(&mine, at, total));
        }
        let dim = if sql.contains("\"day\"") {
            "day"
        } else {
            "region"
        };
        let mut rows: Vec<Vec<Value>> = mine
            .iter()
            .map(|(k, v)| vec![key(k), json!((v * at).to_string()), json!(0)])
            .collect();
        rows.push(vec![Value::Null, json!(total.to_string()), json!(1)]);
        Ok(TabularResult {
            columns: vec![
                col(dim, "varchar"),
                col("sum:amount", "decimal(38, 2)"),
                col("__grp_0", "bigint"),
            ],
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

pub fn viz(zone: &str) -> Value {
    let (rows, cols) = match zone {
        "cols" => (json!([]), json!(["region"])),
        _ => (json!(["region"]), json!([])),
    };
    json!({ "source": { "tab": "t1" }, "viz_type": "pivot_table", "filters": [],
        "params": { "version": 2,
            "settings": { "pivot.rows": rows, "pivot.cols": cols, "pivot.metrics": ["sum:amount"] },
            "spec": { "metrics": ["sum:amount"], "dimensions": ["region"], "columns": [],
                      "rollup_groups": [["region"]], "temporal_units": {}, "filters": [],
                      "orderby": [], "row_limit": 10000 } } })
}

pub fn pivot(id: &str, r: u32, c: u32) -> Value {
    json!({ "type": "pivot", "id": id, "name": format!("Pivot {id}"),
            "anchor": { "r": r, "c": c }, "viz": viz("rows") })
}

pub fn table(id: &str, name: &str, r: u32, c: u32, source: Value) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": 3, "cols": 2 }, "source": source })
}

pub struct T {
    pub f: Fixture,
    pub e: Arc<Engine>,
    pub wb: Uuid,
    /// Milliseconds the caches' clock runs ahead.
    pub ahead: Arc<AtomicU64>,
}

pub struct Reply(pub StatusCode, pub Value);

impl Reply {
    pub fn ok(self) -> Value {
        assert_eq!(self.0, StatusCode::OK, "{}", self.1);
        self.1
    }
}

impl T {
    /// Sheet `s1` with `objects`, sheet `s2` with `on_s2`, sheet `data` with the table `t1`
    /// (Orders) those pivots read.
    pub async fn new(objects: Vec<Value>, on_s2: Vec<Value>) -> Self {
        Self::with(objects, on_s2, |_| {}).await
    }

    pub async fn with(
        objects: Vec<Value>,
        on_s2: Vec<Value>,
        configure: impl FnOnce(&mut SheetsApiState),
    ) -> Self {
        let e = Arc::new(Engine {
            live: AtomicI64::new(1),
            ..Engine::default()
        });
        let (engine, ahead) = (e.clone(), Arc::new(AtomicU64::new(0)));
        let ms = ahead.clone();
        let f = crate::common::fixture_with(move |st| {
            st.exec = engine;
            st.sheets.doc_schema = 2;
            let clock: egret_sheets::viz::cache::Clock =
                Arc::new(move || Instant::now() + Duration::from_millis(ms.load(Ordering::SeqCst)));
            st.sheets.viz = VizService::default().with_clock(clock.clone());
            st.sheets.cache = Arc::new(ModelCache::default().with_clock(clock));
            st.sheets.exports = egret_sheets::export::job::ExportService::new(
                Arc::new(egret_storage::MemStore::default()),
                "test-bucket",
            );
            configure(st);
        })
        .await;
        let orders = table("t1", "Orders", 0, 0, f.table_source("orders"));
        let sheet = |key: &str, name: &str, objects: Vec<Value>| json!({ "key": key, "name": name, "kind": "sheet", "objects": objects });
        let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
            sheet("s1", "One", objects), sheet("s2", "Two", on_s2),
            sheet("data", "Data", vec![orders])] });
        let body = json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc });
        let (s, v) = f.call("POST", "", &f.owner_tok, Some(body)).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let wb = v["id"].as_str().unwrap().parse().unwrap();
        Self { f, e, wb, ahead }
    }

    /// Waits until `n` pivot statements are at the engine.
    pub async fn asked(&self, n: usize) {
        for _ in 0..1_000 {
            if self.e.now.load(Ordering::SeqCst) >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the engine was not asked for {n} pivots within 5 s");
    }

    pub fn pass(&self, d: Duration) {
        self.ahead.fetch_add(d.as_millis() as u64, Ordering::SeqCst);
    }

    pub fn sees(&self, who: Uuid, rows: &[(&str, i64)]) {
        let rows = rows.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        self.e.rows.lock().unwrap().insert(who, rows);
    }

    pub async fn post(&self, tok: &str, tab: &str, what: &str, body: Value) -> Reply {
        let path = format!("/{}/tabs/{tab}/{what}", self.wb);
        let (s, v) = self.f.call("POST", &path, tok, Some(body)).await;
        Reply(s, v)
    }

    pub async fn open(&self, tok: &str, tab: &str) -> (Value, String) {
        let v = self.post(tok, tab, "open", json!({})).await.ok();
        let session = v["session"].as_str().unwrap().to_string();
        (v, session)
    }

    /// Edits as a member who has never seen the pivots and gets no result in time: how a cell comes
    /// to be where a pivot will be.
    pub async fn ops_unseen(&self, tab: &str, ops: Value) {
        *self.e.delay.lock().unwrap() = Duration::from_secs(4);
        self.ops(&self.f.editor_tok, tab, None, ops).await.ok();
        *self.e.delay.lock().unwrap() = Duration::ZERO;
    }

    pub async fn run(&self, tok: &str, tab: &str, session: &str, ids: &[&str]) -> Reply {
        let body = json!({ "session": session, "pivots": ids });
        self.post(tok, tab, "pivots/run", body).await
    }

    pub async fn read(&self, tok: &str, tab: &str, session: Option<&str>) -> Value {
        let range = json!({ "r0": 0, "c0": 0, "r1": 199, "c1": 29 });
        let body = json!({ "session": session, "range": range });
        self.post(tok, tab, "cells/read", body).await.ok()
    }

    pub async fn rev(&self) -> i64 {
        sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
            .bind(self.wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap()
    }

    pub async fn ops(&self, tok: &str, tab: &str, session: Option<&str>, ops: Value) -> Reply {
        let rev = self.rev().await.to_string();
        let path = format!("/{}/tabs/{tab}/cells", self.wb);
        let body = json!({ "ops": ops, "session": session });
        let headers = [("If-Match", rev.as_str())];
        let (s, _, v) = self
            .f
            .call_with("POST", &path, tok, &headers, Some(body))
            .await;
        Reply(s, v)
    }

    pub async fn set(&self, tok: &str, tab: &str, session: Option<&str>, cells: Value) -> Value {
        let ops: Vec<Value> = cells
            .as_array()
            .unwrap()
            .iter()
            .map(|x| json!({ "op": "set", "r": x[0], "c": x[1], "input": x[2] }))
            .collect();
        self.ops(tok, tab, session, json!(ops)).await.ok()
    }

    pub fn extent(&self, who: Uuid, id: &str, viz: Value) -> Option<PivotExtent> {
        self.f.state.sheets.viz.pivots.extents.get(&ExtentKey {
            viewer: who,
            workbook: self.wb,
            pivot: id.into(),
            viz: viz_hash(&serde_json::from_value(viz).unwrap()),
        })
    }
}

/// The value of cell (`r`, `c`) in a list of cells: its text, or `null` when it is not there.
pub fn at(cells: &Value, r: u32, c: u32) -> Value {
    let list = cells.as_array().expect("a list of cells");
    list.iter()
        .find(|x| x["r"] == r && x["c"] == c && x.get("tab").is_none_or(Value::is_null))
        .map_or(Value::Null, |x| x["v"]["v"].clone())
}

pub fn header<'a>(objects: &'a Value, id: &str) -> &'a Value {
    let list = objects.as_array().expect("headers");
    let o = list.iter().find(|o| o["id"] == id);
    &o.unwrap_or_else(|| panic!("no {id} in {objects}"))["pivot"]
}

pub fn extent_of(p: &Value) -> (u64, u64) {
    let n = |k: &str| p["extent"][k].as_u64().unwrap_or_default();
    (n("rows"), n("cols"))
}

/// A pivot with two row fields; its viewers' rows are keyed `region/city`.
pub fn two_level_pivot(id: &str, r: u32, c: u32) -> Value {
    let mut p = pivot(id, r, c);
    p["viz"]["params"]["settings"]["pivot.rows"] = json!(["region", "city"]);
    p["viz"]["params"]["spec"]["dimensions"] = json!(["region", "city"]);
    p["viz"]["params"]["spec"]["rollup_groups"] = json!([["region"], ["city"]]);
    p
}
