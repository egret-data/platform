//! G4 T5 over HTTP: pivots run as each viewer, are placed or blocked, and nothing of one viewer
//! reaches another. DB-gated; the engine is a fake whose rows depend on who asks and on the
//! snapshot read.

mod common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::{pinned_ids, sheet_mutation, Fixture};
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::dto::PivotExtent;
use egret_sheets::pivot_engine::{viz_hash, ExtentKey};
use egret_sheets::sheet::cache::{CacheKey, ModelCache};
use egret_sheets::viz::run::VizService;
use egret_sheets::SheetsApiState;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use uuid::Uuid;

type Rows = Vec<(String, i64)>;

#[derive(Default)]
struct Engine {
    live: AtomicI64,
    /// What each viewer's row filter and masks leave of the table: (region, amount).
    rows: Mutex<HashMap<Uuid, Rows>>,
    forbidden: Mutex<HashSet<Uuid>>,
    expired: Mutex<Option<i64>>,
    /// Pivot statements fail with this text, which holds a value.
    failing: Mutex<Option<String>>,
    /// A pivot statement waits here for a permit.
    gate: Mutex<Option<Arc<Semaphore>>>,
    delay: Mutex<Duration>,
    log: Mutex<Vec<(Uuid, String)>>,
    now: AtomicUsize,
    most: AtomicUsize,
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

struct InFlight<'a>(&'a AtomicUsize);
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Engine {
    fn check(&self, who: UserId, sql: &str) -> Result<i64, Error> {
        self.log.lock().unwrap().push((who.0, sql.to_string()));
        if self.forbidden.lock().unwrap().contains(&who.0) {
            return Err(Error::Forbidden);
        }
        let at = pinned_ids(&[sql.to_string()]).first().copied();
        if let Some(id) = at.filter(|_| at == *self.expired.lock().unwrap()) {
            return Err(Error::InvalidInput(format!(
                "Iceberg snapshot ID does not exists: {id}"
            )));
        }
        Ok(at.unwrap_or_else(|| self.live.load(Ordering::SeqCst)))
    }

    fn rows_of(&self, who: UserId) -> Rows {
        let g = self.rows.lock().unwrap();
        g.get(&who.0)
            .cloned()
            .unwrap_or_else(|| vec![("north".into(), 1), ("south".into(), 2)])
    }

    fn pivots_of(&self, who: Uuid) -> usize {
        let log = self.log.lock().unwrap();
        let mine = log.iter().filter(|(w, s)| *w == who && is_pivot(s));
        mine.count()
    }

    fn pivot_pins(&self) -> Vec<i64> {
        let log = self.log.lock().unwrap();
        let mine: Vec<String> = log
            .iter()
            .filter(|(_, s)| is_pivot(s))
            .map(|(_, s)| s.clone())
            .collect();
        pinned_ids(&mine)
    }
}

fn is_pivot(sql: &str) -> bool {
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
        Ok(vec![
            col("amount", "decimal(12, 2)"),
            col("region", "varchar"),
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
        let mut rows: Vec<Vec<Value>> = mine
            .iter()
            .map(|(k, v)| vec![json!(k), json!((v * at).to_string()), json!(0)])
            .collect();
        rows.push(vec![Value::Null, json!(total.to_string()), json!(1)]);
        Ok(TabularResult {
            columns: vec![
                col("region", "varchar"),
                col("sum:amount", "decimal(38, 2)"),
                col("__grp_0", "bigint"),
            ],
            row_count: rows.len() as u64,
            rows,
            ..Default::default()
        })
    }
}

fn viz(zone: &str) -> Value {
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

fn pivot(id: &str, r: u32, c: u32) -> Value {
    json!({ "type": "pivot", "id": id, "name": format!("Pivot {id}"),
            "anchor": { "r": r, "c": c }, "viz": viz("rows") })
}

fn table(id: &str, name: &str, r: u32, c: u32, source: Value) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": 3, "cols": 2 }, "source": source })
}

struct T {
    f: Fixture,
    e: Arc<Engine>,
    wb: Uuid,
    /// Milliseconds the caches' clock runs ahead.
    ahead: Arc<AtomicU64>,
}

struct Reply(StatusCode, Value);

impl Reply {
    fn ok(self) -> Value {
        assert_eq!(self.0, StatusCode::OK, "{}", self.1);
        self.1
    }
}

impl T {
    /// Sheet `s1` with `objects`, sheet `s2` with `on_s2`, sheet `data` with the table `t1`
    /// (Orders) those pivots read.
    async fn new(objects: Vec<Value>, on_s2: Vec<Value>) -> Self {
        Self::with(objects, on_s2, |_| {}).await
    }

    async fn with(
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
        let f = common::fixture_with(move |st| {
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
    async fn asked(&self, n: usize) {
        for _ in 0..1_000 {
            if self.e.now.load(Ordering::SeqCst) >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the engine was not asked for {n} pivots within 5 s");
    }

    fn pass(&self, d: Duration) {
        self.ahead.fetch_add(d.as_millis() as u64, Ordering::SeqCst);
    }

    fn sees(&self, who: Uuid, rows: &[(&str, i64)]) {
        let rows = rows.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        self.e.rows.lock().unwrap().insert(who, rows);
    }

    async fn post(&self, tok: &str, tab: &str, what: &str, body: Value) -> Reply {
        let path = format!("/{}/tabs/{tab}/{what}", self.wb);
        let (s, v) = self.f.call("POST", &path, tok, Some(body)).await;
        Reply(s, v)
    }

    async fn open(&self, tok: &str, tab: &str) -> (Value, String) {
        let v = self.post(tok, tab, "open", json!({})).await.ok();
        let session = v["session"].as_str().unwrap().to_string();
        (v, session)
    }

    async fn run(&self, tok: &str, tab: &str, session: &str, ids: &[&str]) -> Reply {
        let body = json!({ "session": session, "pivots": ids });
        self.post(tok, tab, "pivots/run", body).await
    }

    async fn read(&self, tok: &str, tab: &str, session: Option<&str>) -> Value {
        let range = json!({ "r0": 0, "c0": 0, "r1": 199, "c1": 29 });
        let body = json!({ "session": session, "range": range });
        self.post(tok, tab, "cells/read", body).await.ok()
    }

    async fn rev(&self) -> i64 {
        sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
            .bind(self.wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap()
    }

    async fn ops(&self, tok: &str, tab: &str, session: Option<&str>, ops: Value) -> Reply {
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

    async fn set(&self, tok: &str, tab: &str, session: Option<&str>, cells: Value) -> Value {
        let ops: Vec<Value> = cells
            .as_array()
            .unwrap()
            .iter()
            .map(|x| json!({ "op": "set", "r": x[0], "c": x[1], "input": x[2] }))
            .collect();
        self.ops(tok, tab, session, json!(ops)).await.ok()
    }

    fn extent(&self, who: Uuid, id: &str, viz: Value) -> Option<PivotExtent> {
        self.f.state.sheets.viz.pivots.extents.get(&ExtentKey {
            viewer: who,
            workbook: self.wb,
            pivot: id.into(),
            viz: viz_hash(&serde_json::from_value(viz).unwrap()),
        })
    }
}

/// The value of cell (`r`, `c`) in a list of cells: its text, or `null` when it is not there.
fn at(cells: &Value, r: u32, c: u32) -> Value {
    let list = cells.as_array().expect("a list of cells");
    list.iter()
        .find(|x| x["r"] == r && x["c"] == c && x.get("tab").is_none_or(Value::is_null))
        .map_or(Value::Null, |x| x["v"]["v"].clone())
}

fn header<'a>(objects: &'a Value, id: &str) -> &'a Value {
    let list = objects.as_array().expect("headers");
    let o = list.iter().find(|o| o["id"] == id);
    &o.unwrap_or_else(|| panic!("no {id} in {objects}"))["pivot"]
}

fn extent_of(p: &Value) -> (u64, u64) {
    let n = |k: &str| p["extent"][k].as_u64().unwrap_or_default();
    (n("rows"), n("cols"))
}

// ── one viewer's numbers never reach another ────────────────────────────────

/// Collects every log line of the process.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Lines {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_logs() -> Lines {
    let lines = Lines::default();
    let to = lines.clone();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || to.clone())
        .finish();
    let _ = tracing::subscriber::set_global_default(sub);
    lines
}

/// A viewer, their token, rows, and texts only they may see.
struct Who {
    id: Uuid,
    tok: String,
    secrets: Vec<&'static str>,
    size: (u64, u64),
}

fn assert_only_own(who: usize, all: &[Who], what: &str, text: &str) {
    for (i, other) in all.iter().enumerate() {
        for s in other.secrets.iter().filter(|_| i != who) {
            assert!(
                !text.contains(s),
                "{what} of {who} holds {s} of {i}: {text}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_viewers_never_share_a_pivot() {
    let logs = capture_logs();
    let t = T::new(vec![pivot("p1", 1, 0)], vec![]).await;
    // A sees all, B a masked label column, C one row.
    t.sees(
        t.f.owner,
        &[
            ("alphaville", 700_001),
            ("betatown", 700_002),
            ("gammaburg", 700_004),
        ],
    );
    t.sees(t.f.viewer, &[("mask-xx", 1_500_003), ("mask-yy", 9)]);
    t.sees(t.f.editor, &[("betacity", 808_808)]);
    let all = [
        Who {
            id: t.f.owner,
            tok: t.f.owner_tok.clone(),
            secrets: vec![
                "alphaville",
                "betatown",
                "gammaburg",
                "700001",
                "700002",
                "700004",
                "2100007",
            ],
            size: (5, 2),
        },
        Who {
            id: t.f.viewer,
            tok: t.f.viewer_tok.clone(),
            secrets: vec!["mask-xx", "mask-yy", "1500003", "1500012"],
            size: (4, 2),
        },
        Who {
            id: t.f.editor,
            tok: t.f.editor_tok.clone(),
            secrets: vec!["betacity", "808808"],
            size: (3, 2),
        },
    ];
    // A formula over the pivot and one over the table, so derived numbers are watched too: the
    // second is in the viewer's model whether or not the request replaces its pivots.
    let cells = json!([[0, 5, "=SUM(B2:B40)"], [1, 5, "=SUM(Orders[amount])"]]);
    t.set(&t.f.owner_tok, "s1", None, cells).await;

    let mut sessions = Vec::new();
    for (i, w) in all.iter().enumerate() {
        let (v, s) = t.open(&w.tok, "s1").await;
        assert_only_own(i, &all, "open", &v.to_string());
        sessions.push(s);
    }
    for round in 0..4 {
        // All three at once on one rev, half of the time without a session.
        let session = |i: usize| (round % 2 == 0).then(|| sessions[i].as_str());
        let one = |i: usize| {
            let (t, w, s) = (&t, &all[i], &sessions[i]);
            async move {
                let ran = t.run(&w.tok, "s1", s, &[]).await.ok();
                let read = t.read(&w.tok, "s1", session(i)).await;
                let (opened, _) = t.open(&w.tok, "s1").await;
                (ran, read, opened)
            }
        };
        let (a, b, c) = tokio::join!(one(0), one(1), one(2));
        for (i, (ran, read, opened)) in [a, b, c].into_iter().enumerate() {
            for (what, v) in [("run", &ran), ("read", &read), ("open", &opened)] {
                assert_only_own(i, &all, what, &v.to_string());
            }
            let h = header(&ran["objects"], "p1");
            assert_eq!(
                (h["state"].as_str(), extent_of(h)),
                (Some("ok"), all[i].size),
                "{h}"
            );
            assert!(
                ran.to_string().contains(all[i].secrets[0]),
                "{i} sees their own: {ran}"
            );
            assert!(
                read.to_string().contains(all[i].secrets[0]),
                "{i} reads their own: {read}"
            );
        }
        // A and C edit in turn: a new rev, the model carried over; then everybody reads again.
        let by = if round % 2 == 0 { 0 } else { 2 };
        let cell = json!([
            [60 + round, 0, "x"],
            [60 + round, 1, format!("=B3+{round}")]
        ]);
        let edited = t.set(&all[by].tok, "s1", Some(&sessions[by]), cell).await;
        assert_only_own(by, &all, "edit", &edited.to_string());
        assert_eq!(extent_of(header(&edited["headers"], "p1")), all[by].size);
        for i in [1, 2, 0] {
            let read = t.read(&all[i].tok, "s1", Some(&sessions[i])).await;
            assert_only_own(i, &all, "read after an edit", &read.to_string());
        }
    }
    // Everybody was asked for themselves; no answer was somebody else's.
    for w in &all {
        assert!(t.e.pivots_of(w.id) >= 1);
        let e = t.extent(w.id, "p1", viz("rows")).expect("a size for each");
        assert_eq!((u64::from(e.rows), u64::from(e.cols)), w.size);
    }
    // Another viewer's session is not a way in.
    let r = t.run(&all[1].tok, "s1", &sessions[0], &[]).await;
    assert_eq!(r.0, StatusCode::FORBIDDEN);
    assert_only_own(1, &all, "a refusal", &r.1.to_string());

    // Nothing is stored, audited or logged.
    let mut kept: Vec<String> = Vec::new();
    for sql in [
        "SELECT doc::text FROM sheets.workbook_versions WHERE workbook_id = $1",
        "SELECT content::text FROM sheets.tab_contents WHERE workbook_id = $1",
        "SELECT w::text FROM sheets.workbooks w WHERE id = $1",
    ] {
        let rows: Vec<String> = sqlx::query_scalar(sql)
            .bind(t.wb)
            .fetch_all(&t.f.db.pool)
            .await
            .unwrap();
        assert!(!rows.is_empty(), "{sql}");
        kept.extend(rows);
    }
    let events = t.f.drain_audit().await;
    assert!(events.len() > 10);
    kept.extend(events.iter().map(|e| format!("{e:?}")));
    kept.push(String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned());
    for text in &kept {
        assert_only_own(usize::MAX, &all, "what is kept", text);
        assert!(!text.contains("\"extent\""), "a size is kept: {text}");
    }
    // Ids and counts only.
    let known = ["tab", "pinned", "version", "ops", "cells_touched"];
    for action in ["sheet.open", "sheet.update"] {
        let d = sheet_mutation(&events, action, t.wb).unwrap();
        let keys: Vec<&String> = d.as_object().unwrap().keys().collect();
        assert!(
            keys.iter().all(|k| known.contains(&k.as_str())),
            "{action}: {d}"
        );
    }
}

#[tokio::test]
async fn an_engine_error_that_quotes_a_value_is_not_repeated() {
    let logs = capture_logs();
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    *t.e.failing.lock().unwrap() = Some("Cannot cast 'alphaville' to bigint".into());
    let (_, s) = t.open(&t.f.viewer_tok, "s1").await;
    let v = t.run(&t.f.viewer_tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    assert_eq!(
        (&p["state"], &p["code"]),
        (&json!("error"), &json!("engine_error"))
    );
    assert_eq!(
        p["message"],
        "This pivot could not be calculated. Try again later."
    );
    assert_eq!(at(&v["sheet"]["cells"], 0, 0), "#N/A");
    assert!(!v.to_string().contains("alphaville"), "{v}");
    let text = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(!text.contains("alphaville"), "logged");
}

// ── access that ends ────────────────────────────────────────────────────────

#[tokio::test]
async fn revoked_access_ends_in_60_seconds() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let (tok, who) = (t.f.viewer_tok.clone(), t.f.viewer);
    t.sees(who, &[("north", 40), ("south", 2)]);
    let cells = json!([[0, 5, "=B2*10"], [1, 5, "=A2&\"!\""], [2, 5, "=A1"]]);
    t.set(&t.f.owner_tok, "s1", None, cells).await;
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(at(&v["sheet"]["cells"], 0, 5), "400");
    t.e.forbidden.lock().unwrap().insert(who);

    // 50 s on: still the old answer. That read must not start the 60 s again.
    t.pass(Duration::from_secs(50));
    assert_eq!(at(&t.read(&tok, "s1", Some(&s)).await["cells"], 1, 1), "40");
    let pins = t.f.state.signer.decode(&s).unwrap().snaps;
    let key = CacheKey::new(t.wb, t.rev().await, who, Some(&s), &pins);
    let models = &t.f.state.sheets.cache;
    assert!(models.contains(&key), "the viewer's model is kept");
    t.pass(Duration::from_secs(11));
    assert!(
        models.take(&key).is_none(),
        "and ends 60 s after the engine's answer"
    );
    let read = t.read(&tok, "s1", Some(&s)).await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    assert_eq!(
        (&p["state"], &p["code"]),
        (&json!("error"), &json!("source_forbidden")),
        "{p}"
    );
    assert_eq!(p["extent"], Value::Null, "no size either");
    assert_eq!(p["data_as_of"], Value::Null);
    let (opened, _) = t.open(&tok, "s1").await;
    for (what, cells) in [
        ("read", &read["cells"]),
        ("run", &v["sheet"]["cells"]),
        ("open", &opened["sheet"]["cells"]),
    ] {
        let text = cells.to_string();
        for old in ["north", "south", "\"40\"", "\"42\"", "400"] {
            assert!(!text.contains(old), "{what} still holds {old}: {text}");
        }
        for (c, now) in [
            ((0, 0), "#N/A"),
            ((2, 5), "#N/A"),
            ((0, 5), "#N/A"),
            ((1, 5), "#N/A"),
        ] {
            assert_eq!(at(cells, c.0, c.1), now, "{what} {c:?}: {text}");
        }
    }
    assert_eq!(
        t.extent(who, "p1", viz("rows")),
        None,
        "the size is forgotten"
    );
    // The others keep theirs.
    let (_, s) = t.open(&t.f.owner_tok, "s1").await;
    let v = t.run(&t.f.owner_tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "ok");
}

// ── where it fits ───────────────────────────────────────────────────────────

#[tokio::test]
async fn growing_onto_a_filled_cell_blocks_and_recovers() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.owner_tok.clone();
    t.sees(t.f.owner, &[("a", 1)]);
    t.set(&tok, "s1", None, json!([[3, 1, "mine"], [0, 5, "=B2"]]))
        .await;
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "ok");
    // One more region: a header, two labels and the total need A1:B4.
    t.sees(t.f.owner, &[("a", 1), ("b", 2)]);
    t.pass(Duration::from_secs(61));
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    assert_eq!(p["state"], "blocked", "{p}");
    assert_eq!(
        p["message"],
        "This pivot needs A1:B4, but B4 is not empty. Clear those cells or move the pivot."
    );
    assert_eq!(extent_of(p), (4, 2), "the size wanted");
    let cells = &v["sheet"]["cells"];
    assert_eq!(at(cells, 0, 0), "#SPILL!");
    assert_eq!(at(cells, 3, 1), "mine");
    assert_eq!(at(cells, 1, 0), Value::Null, "not even its first cells");
    assert_eq!(
        v["objects"][0]["footprint"],
        json!({"r0": 0, "c0": 0, "r1": 0, "c1": 0})
    );
    // Clearing the cell makes room, in the reply to that very edit.
    let v = t.set(&tok, "s1", Some(&s), json!([[3, 1, ""]])).await;
    assert_eq!(header(&v["headers"], "p1")["state"], "ok", "{v}");
    assert_eq!(at(&v["changed"], 3, 1), "3", "{v}");
    assert_eq!(at(&v["changed"], 0, 5), "1", "the formula follows: {v}");
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "ok");
    assert_eq!(
        v["objects"][0]["footprint"],
        json!({"r0": 0, "c0": 0, "r1": 3, "c1": 1})
    );
}

#[tokio::test]
async fn tables_merges_and_earlier_pivots_win() {
    let source = json!({ "type": "table", "database_id": Uuid::nil(), "catalog": "iceberg",
                         "schema": "sales", "table": "orders" });
    // Default rows: header, north, south, total = 4 × 2.
    let t = T::new(
        vec![
            pivot("p1", 0, 0),
            table("t2", "Near", 2, 1, source),
            pivot("p2", 0, 10),
            pivot("p3", 2, 11),
            pivot("p4", 0, 20),
        ],
        vec![],
    )
    .await;
    let tok = t.f.owner_tok.clone();
    let merge = json!([{ "op": "merge", "range": { "r0": 3, "c0": 20, "r1": 4, "c1": 22 }, "mode": "all" }]);
    t.ops(&tok, "s1", None, merge).await.ok();
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    let said = |id: &str| header(&v["objects"], id)["message"].clone();
    assert_eq!(
        said("p1"),
        "This pivot needs A1:B4, which overlaps the table \"Near\" (B3:C7). Move one of them."
    );
    assert_eq!(header(&v["objects"], "p2")["state"], "ok");
    assert_eq!(
        said("p3"),
        "This pivot needs L3:M6, which overlaps the pivot \"Pivot p2\" (K1:L4). Move one of them."
    );
    assert_eq!(
        said("p4"),
        "This pivot needs U1:V4, which overlaps merged cells (U4:W5). Move one of them."
    );
    let cells = &v["sheet"]["cells"];
    assert_eq!(at(cells, 2, 11), "2", "the earlier pivot keeps its cell");
    assert_eq!(at(cells, 0, 20), "#SPILL!");
}

#[tokio::test]
async fn a_pivot_wider_or_longer_than_the_sheet_is_blocked() {
    let mut wide = pivot("p1", 0, 0);
    wide["viz"] = viz("cols");
    let t = T::new(vec![wide, pivot("p2", 99_998, 5)], vec![]).await;
    let labels: Vec<String> = (0..810).map(|i| format!("r{i:04}")).collect();
    let rows: Vec<(&str, i64)> = labels.iter().map(|l| (l.as_str(), 1)).collect();
    t.sees(t.f.owner, &rows);
    let (_, s) = t.open(&t.f.owner_tok, "s1").await;
    let v = t.run(&t.f.owner_tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    // A label column, 810 regions, the Total.
    assert_eq!(
        p["message"],
        "This pivot needs 812 columns; a sheet has 702. Add a filter or move a field to Rows."
    );
    let p = header(&v["objects"], "p2");
    assert_eq!(
        p["message"],
        "This pivot needs 100810 rows; a sheet has 100000. Add a filter or move a field to Columns."
    );
    assert_eq!(p["state"], "blocked");
}

#[tokio::test]
async fn a_cut_or_too_large_result_is_not_laid_out() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let labels: Vec<String> = (0..10_050).map(|i| format!("r{i:05}")).collect();
    let rows: Vec<(&str, i64)> = labels.iter().map(|l| (l.as_str(), 1)).collect();
    t.sees(t.f.owner, &rows);
    let (_, s) = t.open(&t.f.owner_tok, "s1").await;
    let v = t.run(&t.f.owner_tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    assert_eq!(p["state"], "too_many_cells", "{p}");
    assert_eq!(p["message"], "Too many cells; add a filter");
    assert_eq!(p["warnings"], json!([]), "the state says it: {p}");
    let text = v["sheet"]["cells"].to_string();
    assert!(
        !text.contains("r00000"),
        "a cut pivot shows nothing: {text}"
    );
    assert_eq!(at(&v["sheet"]["cells"], 0, 0), "#N/A");
}

// ── waiting ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn open_never_waits_edits_wait_two_seconds_and_a_run_waits_for_sql() {
    // Evaluation may take 1.5 s, and the engine takes 3: SQL is no part of the evaluation.
    let t = T::with(vec![pivot("p1", 0, 0)], vec![], |st| {
        st.sheets.limits.eval_timeout = Duration::from_millis(1500);
    })
    .await;
    let tok = t.f.owner_tok.clone();
    *t.e.delay.lock().unwrap() = Duration::from_secs(3);
    let (v, s) = t.open(&tok, "s1").await;
    assert_eq!(header(&v["objects"], "p1")["state"], "pending");
    assert_eq!(at(&v["sheet"]["cells"], 0, 0), "#N/A");
    assert_eq!(
        t.e.pivots_of(t.f.owner),
        0,
        "open asks the engine for no pivot"
    );

    let start = Instant::now();
    let v = t
        .set(&tok, "s1", Some(&s), json!([[0, 5, "=B2"], [1, 5, "=A1"]]))
        .await;
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(1900) && took < Duration::from_millis(2900),
        "{took:?}"
    );
    assert_eq!(header(&v["headers"], "p1")["state"], "pending", "{v}");
    assert_eq!(at(&v["changed"], 1, 5), "#N/A");

    let start = Instant::now();
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert!(start.elapsed() >= Duration::from_secs(3));
    assert_eq!(header(&v["objects"], "p1")["state"], "ok");
    assert_eq!(at(&v["sheet"]["cells"], 0, 5), "1");
    // The next open of the same data finds it in the viewer's cache.
    let before = t.e.pivots_of(t.f.owner);
    let (v, _) = t.open(&tok, "s1").await;
    assert_eq!(header(&v["objects"], "p1")["state"], "ok");
    assert_eq!(t.e.pivots_of(t.f.owner), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn five_pivots_wait_for_their_slots_and_leave_room_for_the_viewers_other_runs() {
    let list: Vec<Value> = (0..5)
        .map(|i| {
            let mut p = pivot(&format!("p{i}"), 0, i * 4);
            // Five different statements, or the first answer would serve all.
            p["viz"]["filters"] =
                json!([{ "column": "region", "op": "ne", "values": [format!("x{i}")] }]);
            p
        })
        .collect();
    let t = Arc::new(T::new(list, vec![]).await);
    let gate = Arc::new(Semaphore::new(0));
    *t.e.gate.lock().unwrap() = Some(gate.clone());
    let (_, s) = t.open(&t.f.owner_tok, "s1").await;
    let (t2, s2) = (t.clone(), s.clone());
    let run = tokio::spawn(async move { t2.run(&t2.f.owner_tok, "s1", &s2, &[]).await.ok() });
    t.asked(2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        t.e.now.load(Ordering::SeqCst),
        2,
        "two of a request at once"
    );
    // Meanwhile a dashboard tile and the pivot editor of the same viewer each get a slot.
    let vs = &t.f.state.sheets.viz;
    let tile = vs.try_tile_slot(t.f.owner).expect("a tile's slot");
    let editor = vs.try_slot(t.f.owner).expect("the editor's slot");
    // Another viewer is not held up at all.
    gate.add_permits(5);
    let v = run.await.unwrap();
    drop((tile, editor));
    for i in 0..5 {
        let p = header(&v["objects"], &format!("p{i}"));
        assert_eq!(p["state"], "ok", "p{i}: {p}");
    }
    assert_eq!(t.e.most.load(Ordering::SeqCst), 2);
    assert_eq!(t.e.pivots_of(t.f.owner), 5);
}

#[tokio::test]
async fn a_slow_pivot_fails_and_one_that_began_late_stays_pending() {
    let list: Vec<Value> = (0..5)
        .map(|i| {
            let mut p = pivot(&format!("p{i}"), 0, i * 4);
            p["viz"]["filters"] =
                json!([{ "column": "region", "op": "ne", "values": [format!("x{i}")] }]);
            p
        })
        .collect();
    let t = T::with(list, vec![], |st| {
        st.sheets.viz.pivot_budget = Duration::from_secs(3);
    })
    .await;
    let tok = t.f.owner_tok.clone();
    *t.e.delay.lock().unwrap() = Duration::from_millis(1700);
    let (_, s) = t.open(&tok, "s1").await;
    let states = |v: &Value| -> Vec<String> {
        let of = |i: usize| header(&v["objects"], &format!("p{i}"))["state"].clone();
        (0..5).map(|i| of(i).as_str().unwrap().into()).collect()
    };
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(states(&v), ["ok", "ok", "pending", "pending", "pending"]);
    // Asked again, those that are done cost nothing and the next ones get their time.
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(states(&v), ["ok", "ok", "ok", "ok", "pending"]);
    *t.e.delay.lock().unwrap() = Duration::from_secs(10);
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p4");
    assert_eq!(
        (&p["state"], &p["code"]),
        (&json!("error"), &json!("viz_timeout")),
        "{p}"
    );
}

#[tokio::test]
async fn the_first_pivot_of_a_workbook_is_pending_in_the_reply_and_gone_when_deleted() {
    let t = T::new(vec![], vec![]).await;
    let tok = t.f.owner_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.set(&tok, "s1", Some(&s), json!([[9, 9, "x"]])).await;
    assert!(v.get("headers").is_none(), "no pivot, no headers: {v}");
    let ops = json!([{ "op": "object_insert", "object": pivot("p1", 0, 0) }]);
    let v = t.ops(&tok, "s1", Some(&s), ops).await.ok();
    assert_eq!(header(&v["headers"], "p1")["state"], "pending", "{v}");
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(at(&v["sheet"]["cells"], 1, 1), "1");
    let ops = json!([{ "op": "object_delete", "id": "p1" }]);
    t.ops(&tok, "s1", Some(&s), ops).await.ok();
    let read = t.read(&tok, "s1", Some(&s)).await;
    assert_eq!(read["cells"].as_array().unwrap().len(), 1, "{read}");
}

#[tokio::test]
async fn only_the_named_pivots_run() {
    let mut other = pivot("p2", 0, 5);
    other["viz"]["filters"] = json!([{ "column": "region", "op": "ne", "values": ["x"] }]);
    let t = T::new(vec![pivot("p1", 0, 0), other], vec![]).await;
    let (_, s) = t.open(&t.f.owner_tok, "s1").await;
    let v = t.run(&t.f.owner_tok, "s1", &s, &["p2"]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "pending");
    assert_eq!(header(&v["objects"], "p2")["state"], "ok");
    let v = t.run(&t.f.owner_tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "ok");
    assert_eq!(t.e.pivots_of(t.f.owner), 2, "p2 was not asked again");
}

// ── one snapshot ────────────────────────────────────────────────────────────

/// `[p1's north, p2's total, the formula's sum]`, the total being 3 × the snapshot.
fn three(cells: &Value) -> [Value; 3] {
    [at(cells, 1, 1), at(cells, 3, 6), at(cells, 0, 12)]
}

#[tokio::test]
async fn pivots_and_formulas_read_one_snapshot() {
    let mut other = pivot("p2", 0, 5);
    other["viz"]["filters"] = json!([{ "column": "region", "op": "ne", "values": ["x"] }]);
    let t = T::new(vec![pivot("p1", 0, 0), other], vec![]).await;
    let tok = t.f.owner_tok.clone();
    t.set(&tok, "s1", None, json!([[0, 12, "=SUM(Orders[amount])"]]))
        .await;
    t.e.live.store(5, Ordering::SeqCst);
    let (_, s) = t.open(&tok, "s1").await;
    t.run(&tok, "s1", &s, &["p1"]).await.ok();
    // The table changes between one pivot and the next.
    t.e.live.store(9, Ordering::SeqCst);
    let v = t.run(&tok, "s1", &s, &["p2"]).await.ok();
    assert_eq!(
        three(&v["sheet"]["cells"]),
        [json!("5"), json!("15"), json!("15")]
    );
    // And after everything cached is gone.
    t.pass(Duration::from_secs(61));
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(
        three(&v["sheet"]["cells"]),
        [json!("5"), json!("15"), json!("15")]
    );
    assert!(
        t.e.pivot_pins().iter().all(|p| *p == 5),
        "{:?}",
        t.e.pivot_pins()
    );
    // A new open reads the new data, all of it.
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(
        three(&v["sheet"]["cells"]),
        [json!("9"), json!("27"), json!("27")]
    );
}

#[tokio::test]
async fn a_pivot_reads_the_refresh_point_and_falls_back_with_the_warning() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![pivot("p9", 0, 0)]).await;
    let tok = t.f.owner_tok.clone();
    t.f.set_manual(t.wb).await;
    t.e.live.store(4, Ordering::SeqCst);
    let (opened, s) = t.open(&tok, "s1").await;
    assert_eq!(opened["warnings"], json!([]), "{opened}");
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(at(&v["sheet"]["cells"], 1, 1), "1", "the point's snapshot");
    let status = t.f.get_refresh(t.wb, &tok).await.1;
    let as_of = header(&v["objects"], "p1")["data_as_of"].clone();
    let time = |v: &Value| v.as_str().unwrap()[..19].to_string();
    assert_eq!(time(&as_of), time(&status["point_at"]), "{status}");
    // A read without a session reads the point too.
    assert_eq!(
        at(&t.read(&t.f.viewer_tok, "s1", None).await["cells"], 1, 1),
        "1"
    );

    *t.e.expired.lock().unwrap() = Some(1);
    t.pass(Duration::from_secs(61));
    let (opened, s) = t.open(&tok, "s1").await;
    let w = opened["warnings"].as_array().unwrap();
    assert_eq!(w.len(), 1, "{opened}");
    assert_eq!(w[0]["code"], "point_expired");
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(at(&v["sheet"]["cells"], 1, 1), "4", "the latest");
    // The sheet with no pivot and no formula says nothing about it.
    let (data, _) = t.open(&tok, "data").await;
    let about: Vec<&Value> = data["warnings"].as_array().unwrap().iter().collect();
    assert!(about.is_empty(), "{about:?}");
}

// ── refusals ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_run_checks_rights_session_and_ids() {
    let near = json!({ "type": "table", "database_id": Uuid::nil(), "catalog": "iceberg",
                       "schema": "sales", "table": "orders" });
    let t = T::new(
        vec![pivot("p1", 0, 0), table("t2", "Near", 20, 0, near)],
        vec![pivot("p9", 0, 0)],
    )
    .await;
    let tok = t.f.owner_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    let (_, theirs) = t.open(&t.f.viewer_tok, "s1").await;
    let code = |r: Reply| (r.0.as_u16(), r.1["code"].as_str().unwrap_or("").to_string());
    let is = |n: u16, c: &str| (n, c.to_string());
    assert_eq!(
        code(t.run(&tok, "s1", &theirs, &[]).await),
        is(403, "session_forbidden")
    );
    assert_eq!(
        code(t.run(&tok, "s2", &s, &[]).await),
        is(400, "invalid_session")
    );
    assert_eq!(
        code(t.run(&tok, "s1", "nonsense", &[]).await),
        is(400, "invalid_session")
    );
    for id in ["t2", "t1", "p9", "nope"] {
        let r = t.run(&tok, "s1", &s, &["p1", id]).await;
        assert_eq!(r.1["details"]["field"], "pivots[1]", "{id}: {}", r.1);
        assert_eq!(r.0, StatusCode::BAD_REQUEST);
    }
    // An expired session: the same claims, nine hours old.
    let signer = &t.f.state.signer;
    let mut claims = signer.decode(&s).unwrap();
    claims.iat -= 9 * 3600;
    claims.exp -= 9 * 3600;
    let old = signer.encode(&claims);
    assert_eq!(
        code(t.run(&tok, "s1", &old, &[]).await),
        is(410, "session_expired")
    );
    assert_eq!(t.e.pivots_of(t.f.owner), 0, "nothing ran");
    // Another workspace's workbook, and no `sheet:read`.
    let other = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let path = format!("/{}/tabs/s1/pivots/run", other.wb);
    let body = json!({ "session": s, "pivots": [] });
    let (st, _) = t.f.call("POST", &path, &tok, Some(body.clone())).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let path = format!("/{}/tabs/s1/pivots/run", t.wb);
    let (st, _) = other.f.call("POST", &path, &tok, Some(body)).await;
    assert_ne!(st, StatusCode::OK);
    let stranger = &other.f.owner_tok;
    let r = t.run(stranger, "s1", &s, &[]).await;
    assert_eq!(r.0, StatusCode::FORBIDDEN);
    assert_eq!(t.e.pivots_of(other.f.owner), 0);
}

// ── other sheets, charts, exports ───────────────────────────────────────────

#[tokio::test]
async fn formulas_charts_and_exports_read_a_pivot_of_another_sheet() {
    let chart = json!({ "type": "chart", "id": "c1", "name": "Chart", "anchor": { "r": 30, "c": 0 },
        "px": { "w": 400, "h": 300 },
        "viz": { "viz_type": "bar", "filters": [],
            "source": { "range": { "tab": "s2", "headers": true,
                                   "range": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 } } },
            "params": { "version": 2, "settings": {},
                        "spec": { "dimensions": ["region"], "metrics": ["sum:sum:amount"], "columns": [],
                                  "filters": [], "orderby": [], "row_limit": 100,
                                  "rollup_groups": [], "temporal_units": {} } } } });
    let t = T::new(vec![chart], vec![pivot("p9", 0, 0)]).await;
    let tok = t.f.viewer_tok.clone();
    t.sees(t.f.viewer, &[("mine", 77), ("yours", 5)]);
    t.set(
        &t.f.owner_tok,
        "s1",
        None,
        json!([[0, 0, "=Two!B2+1"], [1, 0, "=Two!A1"]]),
    )
    .await;
    let (v, s) = t.open(&tok, "s1").await;
    assert_eq!(at(&v["sheet"]["cells"], 1, 0), "#N/A", "not calculated yet");
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(at(&v["sheet"]["cells"], 0, 0), "78");
    // An edit elsewhere that brings the first reference to a sheet waits for its pivot.
    t.pass(Duration::from_secs(61));
    let v = t
        .set(&t.f.owner_tok, "data", None, json!([[20, 0, "=Two!B2"]]))
        .await;
    assert_eq!(at(&v["changed"], 20, 0), "1", "{v}");

    let chart = t
        .post(&tok, "c1", "viz/run", json!({ "session": "" }))
        .await
        .ok();
    assert_eq!(
        chart["rows"],
        json!([["mine", 77], ["yours", 5]]),
        "{chart}"
    );

    // Exports need the right to; the editor has it, and sees their own rows.
    t.sees(t.f.editor, &[("theirs", 33)]);
    let body = json!({ "format": "csv", "scope": "tab", "session": null });
    let job = t.post(&t.f.editor_tok, "s2", "export", body).await;
    assert_eq!(job.0, StatusCode::ACCEPTED, "{}", job.1);
    let id = job.1["id"].as_str().unwrap().to_string();
    let path = format!("/{}/exports/{id}", t.wb);
    for _ in 0..500 {
        let state = t.f.call("GET", &path, &t.f.editor_tok, None).await.1["state"].clone();
        if state == "done" {
            break;
        }
        assert_ne!(state, "failed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let req = axum::http::Request::get(format!("/v1/ws/{}/sheets{path}/file", t.f.slug))
        .header("Cookie", format!("egret_session={}", t.f.editor_tok))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = tower::ServiceExt::oneshot(t.f.app.clone(), req)
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let csv = String::from_utf8_lossy(&bytes);
    assert!(csv.contains("theirs,33") && !csv.contains("mine"), "{csv}");
}

// ── changes under way ───────────────────────────────────────────────────────

#[tokio::test]
async fn an_edit_moves_a_pivot_and_a_changed_one_waits_for_a_run() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.owner_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    t.run(&tok, "s1", &s, &[]).await.ok();
    let ops = json!([{ "op": "object_move", "id": "p1", "anchor": { "r": 10, "c": 3 } }]);
    let v = t.ops(&tok, "s1", Some(&s), ops).await.ok();
    assert_eq!(header(&v["headers"], "p1")["state"], "ok");
    assert_eq!(at(&v["changed"], 11, 4), "1");
    assert_eq!(
        at(&v["changed"], 1, 1),
        Value::Null,
        "the old place is reported empty"
    );
    assert!(v["changed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["r"] == 1 && c["c"] == 1));

    let mut changed = pivot("p1", 10, 3);
    changed["viz"]["filters"] = json!([{ "column": "region", "op": "ne", "values": ["x"] }]);
    let ops = json!([{ "op": "object_update", "object": changed }]);
    let v = t.ops(&tok, "s1", Some(&s), ops).await.ok();
    assert_eq!(header(&v["headers"], "p1")["state"], "pending", "{v}");
    assert_eq!(at(&v["changed"], 10, 3), "#N/A");
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_by_someone_else_during_the_run_does_not_fail_it() {
    let t = Arc::new(T::new(vec![pivot("p1", 0, 0)], vec![]).await);
    t.set(&t.f.owner_tok, "s1", None, json!([[9, 0, "one"]]))
        .await;
    let gate = Arc::new(Semaphore::new(0));
    *t.e.gate.lock().unwrap() = Some(gate.clone());
    let (_, s) = t.open(&t.f.viewer_tok, "s1").await;
    let t2 = t.clone();
    let run = tokio::spawn(async move { t2.run(&t2.f.viewer_tok, "s1", &s, &[]).await.ok() });
    t.asked(1).await;
    // Two saves, and the minute a replaced content is kept is over: the one the run began on is
    // pruned.
    for x in ["two", "three"] {
        t.set(&t.f.owner_tok, "s1", None, json!([[9, 0, x]])).await;
        sqlx::query("UPDATE sheets.tab_contents SET pinned_until = now() WHERE workbook_id = $1")
            .bind(t.wb)
            .execute(&t.f.db.pool)
            .await
            .unwrap();
    }
    // Nor is there a model of the rev the run began on.
    t.pass(Duration::from_secs(61));
    gate.add_permits(20);
    let v = run.await.unwrap();
    assert_eq!(header(&v["objects"], "p1")["state"], "ok", "{v}");
    assert_eq!(at(&v["sheet"]["cells"], 9, 0), "three", "the fresh row");
}

#[tokio::test]
async fn broken_and_empty_pivots_say_so() {
    let mut empty = pivot("p2", 0, 5);
    empty["viz"]["params"]["spec"]["metrics"] = json!([]);
    empty["viz"]["params"]["settings"]["pivot.metrics"] = json!([]);
    let mut gone = pivot("p3", 0, 10);
    let text = gone["viz"].to_string().replace("region", "vanished");
    gone["viz"] = serde_json::from_str(&text).unwrap();
    let mut rocks = pivot("p4", 0, 15);
    rocks["viz"]["source"] = json!({ "tab": "t5" });
    let t = T::new(vec![empty, gone], vec![]).await;
    let db: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         SELECT workspace_id, 'rocks', 'starrocks', 'localhost', 8080 FROM query.databases WHERE id = $1 RETURNING id",
    )
    .bind(t.f.database)
    .fetch_one(&t.f.db.pool)
    .await
    .unwrap();
    let source =
        json!({ "type": "table", "database_id": db, "catalog": "c", "schema": "s", "table": "t" });
    let tok = t.f.owner_tok.clone();
    let ops = json!([{ "op": "object_insert", "object": table("t5", "Rocks", 40, 0, source) },
                     { "op": "object_insert", "object": rocks }]);
    t.ops(&tok, "s1", None, ops).await.ok();
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p2")["state"], "empty");
    assert_eq!(
        at(&v["sheet"]["cells"], 0, 5),
        Value::Null,
        "an empty pivot shows nothing"
    );
    let p = header(&v["objects"], "p3");
    assert_eq!(
        (&p["state"], &p["code"]),
        (&json!("error"), &json!("viz_field_missing")),
        "{p}"
    );
    let p = header(&v["objects"], "p4");
    assert_eq!(p["code"], "unsupported_engine");
    assert_eq!(p["message"], "Pivots and charts need a Trino connection.");
}

/// Sizes and times of a whole open and run; `--nocapture` prints them.
#[tokio::test]
async fn timing_of_one_large_pivot_and_ten_small_ones() {
    let labels: Vec<String> = (0..9_990).map(|i| format!("r{i:05}")).collect();
    let big: Vec<(&str, i64)> = labels.iter().map(|l| (l.as_str(), 1)).collect();
    let many: Vec<Value> = (0..10)
        .map(|i| {
            let mut p = pivot(&format!("p{i}"), 0, i * 3);
            p["viz"]["filters"] =
                json!([{ "column": "region", "op": "ne", "values": [format!("x{i}")] }]);
            p
        })
        .collect();
    let mut out = BTreeMap::new();
    for (name, objects, rows) in [
        ("one large", vec![pivot("p1", 0, 0)], &big[..]),
        ("ten small", many, &big[..20]),
    ] {
        let t = T::new(objects, vec![]).await;
        let tok = t.f.owner_tok.clone();
        t.sees(t.f.owner, rows);
        t.set(&tok, "s1", None, json!([[0, 40, "=SUM(B2:B9000)"]]))
            .await;
        let clock = Instant::now();
        let (_, s) = t.open(&tok, "s1").await;
        let first = clock.elapsed();
        let clock = Instant::now();
        let v = t.run(&tok, "s1", &s, &[]).await.ok();
        let run = clock.elapsed();
        assert!(v["objects"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["pivot"]["state"] == "ok"));
        let clock = Instant::now();
        let (v, s) = t.open(&tok, "s1").await;
        let cached = clock.elapsed();
        assert!(v["objects"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["pivot"]["state"] == "ok"));
        let clock = Instant::now();
        t.set(&tok, "s1", Some(&s), json!([[0, 41, "1"]])).await;
        out.insert(name, (first, run, cached, clock.elapsed()));
    }
    for (name, (first, run, cached, edit)) in out {
        println!("TIMING {name}: open pending {first:?}, run {run:?}, open cached {cached:?}, edit {edit:?}");
    }
}

// ── cells that are not known ────────────────────────────────────────────────

/// The formulas read below, on sheet `s1` from K1 on: over the pivot at B2, and beside it.
const READS: [&str; 9] = [
    "=C3*10",
    "=SUM(C:C)",
    "=COUNT(B2:C9)",
    "=IFERROR(C3,0)",
    "=C300",
    "=SUM(Z:Z)",
    "=A1*2",
    "=C50",
    "=C5",
];

async fn with_reads(objects: Vec<Value>, on_s2: Vec<Value>) -> T {
    let t = T::new(objects, on_s2).await;
    let mut cells: Vec<Value> = (0..9).map(|i| json!([i, 10, READS[i]])).collect();
    cells.push(json!([0, 0, "21"]));
    t.set(&t.f.owner_tok, "s1", None, json!(cells)).await;
    t
}

fn shown(cells: &Value) -> Vec<String> {
    let text = |v: Value| v.as_str().unwrap_or_default().to_string();
    (0..9).map(|r| text(at(cells, r, 10))).collect()
}

const NA: &str = "#N/A";

#[tokio::test]
async fn no_formula_shows_a_number_for_a_pivot_without_a_result() {
    let t = with_reads(vec![pivot("p1", 1, 1)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    t.sees(t.f.viewer, &[("a", 4), ("b", 5)]);
    // The first time nobody knows how far it reaches: every empty cell from B2 on.
    let (v, s) = t.open(&tok, "s1").await;
    assert_eq!(v["pivots_pending"], true, "{v}");
    let cells = &v["sheet"]["cells"];
    assert_eq!(shown(cells), [NA, NA, NA, NA, NA, NA, "42", NA, NA]);
    assert_eq!(
        cells.as_array().unwrap().len(),
        11,
        "the cells stay blank: {cells}"
    );
    // B2:C5 once it is there.
    let ran = t.run(&tok, "s1", &s, &[]).await.ok();
    assert!(ran.get("pivots_pending").is_none(), "{ran}");
    let known = ["40", "18", "3", "4", "0", "0", "42", "0", "9"];
    assert_eq!(shown(&ran["sheet"]["cells"]), known);
    // The result expired but this viewer's size is remembered: only those cells.
    t.pass(Duration::from_secs(61));
    let (v, s) = t.open(&tok, "s1").await;
    assert_eq!(v["pivots_pending"], true);
    let sized = [NA, NA, NA, NA, "0", "0", "42", "0", NA];
    assert_eq!(shown(&v["sheet"]["cells"]), sized);
    // A failure that may pass keeps the size.
    *t.e.failing.lock().unwrap() = Some("down".into());
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "error");
    assert_eq!(shown(&v["sheet"]["cells"]), sized);
    assert!(v.get("pivots_pending").is_none(), "an error is an answer");
    let (v, _) = t.open(&tok, "s1").await;
    assert_eq!(shown(&v["sheet"]["cells"]), sized, "and the next time too");
    // One who never saw it: its two columns, down to the end of the sheet.
    let (_, s) = t.open(&t.f.editor_tok, "s1").await;
    let v = t.run(&t.f.editor_tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "error");
    let failed = [NA, NA, NA, NA, NA, "0", "42", NA, NA];
    assert_eq!(shown(&v["sheet"]["cells"]), failed);
}

#[tokio::test]
async fn a_blocked_pivot_and_a_lost_source_give_no_number_either() {
    let t = with_reads(vec![pivot("p1", 1, 1)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    // B2:C5 is wanted and C4 is filled, with C5 behind it.
    t.set(&t.f.owner_tok, "s1", None, json!([[3, 2, "6"]]))
        .await;
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["state"], "blocked");
    let cells = &v["sheet"]["cells"];
    assert_eq!(shown(cells), [NA, NA, NA, NA, "0", "0", "42", "0", NA]);
    assert_eq!(at(cells, 3, 2), "6");
    // Room again: numbers again, in the reply to that edit.
    let v = t.set(&t.f.owner_tok, "s1", None, json!([[3, 2, ""]])).await;
    assert_eq!(v["pivots_pending"], Value::Null, "{v}");
    assert_eq!(at(&v["changed"], 0, 10), "10");
    let (v, _) = t.open(&tok, "s1").await;
    assert_eq!(at(&v["sheet"]["cells"], 0, 10), "10");
    // The right to the source goes: the remembered size is not used, and a filled cell ends
    // what the pivot could have reached.
    t.e.forbidden.lock().unwrap().insert(t.f.viewer);
    t.set(&t.f.owner_tok, "s1", None, json!([[99, 1, "end"]]))
        .await;
    t.pass(Duration::from_secs(61));
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert_eq!(header(&v["objects"], "p1")["code"], "source_forbidden");
    let cells = &v["sheet"]["cells"];
    assert_eq!(shown(cells), [NA, NA, NA, NA, "0", "0", "42", NA, NA]);
}

#[tokio::test]
async fn open_says_when_a_pivot_of_another_sheet_is_pending() {
    let t = T::new(vec![], vec![pivot("p9", 0, 0)]).await;
    let tok = t.f.owner_tok.clone();
    let (v, _) = t.open(&tok, "s1").await;
    assert!(v.get("pivots_pending").is_none(), "nothing reads it: {v}");
    // Through a formula of the sheet between them.
    t.set(
        &tok,
        "data",
        None,
        json!([[20, 0, "=Two!B2"], [21, 0, "=COUNT(Two!A:B)"]]),
    )
    .await;
    let v = t
        .set(
            &tok,
            "s1",
            None,
            json!([[0, 0, "=Data!A21"], [1, 0, "=+Data!A22"]]),
        )
        .await;
    assert!(v.get("pivots_pending").is_none(), "the edit waited: {v}");
    t.pass(Duration::from_secs(61));
    let (v, s) = t.open(&tok, "s1").await;
    assert_eq!(v["pivots_pending"], true, "{v}");
    assert!(v.get("objects").is_none(), "no header here says so");
    let cells = &v["sheet"]["cells"];
    assert_eq!((at(cells, 0, 0), at(cells, 1, 0)), (json!(NA), json!(NA)));
    // Someone else, who has no size: the same.
    let (v, _) = t.open(&t.f.viewer_tok, "s1").await;
    let cells = &v["sheet"]["cells"];
    assert_eq!((at(cells, 0, 0), at(cells, 1, 0)), (json!(NA), json!(NA)));
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    assert!(v.get("pivots_pending").is_none(), "{v}");
    let cells = &v["sheet"]["cells"];
    assert_eq!((at(cells, 0, 0), at(cells, 1, 0)), (json!("1"), json!("3")));
    // An edit that cannot wait long enough says so too.
    t.pass(Duration::from_secs(61));
    *t.e.delay.lock().unwrap() = Duration::from_secs(4);
    let v = t.set(&tok, "s1", None, json!([[5, 0, "1"]])).await;
    assert_eq!(v["pivots_pending"], true, "{v}");
}
