//! G3 B8 — the headers of a sheet's tables on `open`: described a few at a time, in the order of
//! `tab.objects`, at the workbook's refresh point. DB-gated; the engine is a fake whose data is
//! a function of the snapshot it is read at.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use common::*;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, QueryExecPort};
use serde_json::{json, Value};
use uuid::Uuid;

/// Describes any table with `amount` and `name`, after `delay` (the lower the table number the
/// longer, so finishing order is the reverse of asking order). Table names holding `gone` fail.
/// Every read returns `amount = snapshot * 10`, the snapshot taken from `FOR VERSION AS OF n`
/// or, for a live read, from `live`.
struct Gate {
    live: AtomicUsize,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    describes: AtomicUsize,
    finished: Mutex<Vec<String>>,
    /// Every read of the current snapshot finds one more.
    moving: AtomicBool,
    /// The engine no longer keeps this snapshot (0: it keeps all).
    expired: AtomicUsize,
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            live: AtomicUsize::new(1),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            describes: AtomicUsize::new(0),
            finished: Mutex::new(Vec::new()),
            moving: AtomicBool::new(false),
            expired: AtomicUsize::new(0),
        })
    }

    fn amount(&self, sql: &str) -> String {
        let n = sql
            .split("FOR VERSION AS OF ")
            .nth(1)
            .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|d| d.parse::<usize>().ok())
            .unwrap_or_else(|| self.live.load(Ordering::SeqCst));
        format!("{}.00", n * 10)
    }
}

fn table_number(sql: &str) -> usize {
    sql.split("orders_")
        .nth(1)
        .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|d| d.parse().ok())
        .unwrap_or(0)
}

#[async_trait::async_trait]
impl QueryExecPort for Gate {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        _principal: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.describes.fetch_add(1, Ordering::SeqCst);
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(
            10 + 40 * (9 - table_number(sql).min(9)) as u64,
        ))
        .await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.finished.lock().unwrap().push(sql.to_string());
        let expired = self.expired.load(Ordering::SeqCst);
        if expired > 0 && pinned_ids(&[sql.to_string()]) == vec![expired as i64] {
            return Err(Error::InvalidInput(format!(
                "Iceberg snapshot ID does not exists: {expired}"
            )));
        }
        if sql.contains("gone") {
            return Err(Error::NotFound("gone".into()));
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
        let step = usize::from(self.moving.load(Ordering::SeqCst));
        Ok(Some(self.live.fetch_add(step, Ordering::SeqCst) as i64))
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        _principal: UserId,
        sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        let one = |row: Vec<Value>, cols: Vec<ColumnMeta>| {
            Ok(TabularResult {
                columns: cols,
                rows: vec![row],
                row_count: 1,
                ..Default::default()
            })
        };
        if sql.contains("\"__one\"") {
            // A lift of one expression: the sum of the table at the snapshot, and no error.
            return one(
                vec![json!(self.amount(sql)), Value::Null],
                vec![col("v", "varchar"), col("e", "varchar")],
            );
        }
        if sql.starts_with("SELECT count(\"") {
            let v = json!(self.amount(sql));
            return one(
                vec![json!(2), v.clone(), v.clone(), v.clone(), v],
                vec![col("c", "bigint")],
            );
        }
        if sql.contains("count(*)") {
            return one(vec![json!(2)], vec![col("_col0", "bigint")]);
        }
        one(
            vec![json!(self.amount(sql)), json!("a")],
            vec![col("amount", "decimal(12, 2)"), col("name", "varchar")],
        )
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

async fn fixture_gate() -> (Fixture, Arc<Gate>) {
    let gate = Gate::new();
    let g = gate.clone();
    let f = fixture_with(move |st| {
        st.exec = g;
        st.sheets = egret_sheets::sheet::SheetService {
            doc_schema: 2,
            ..Default::default()
        };
    })
    .await;
    (f, gate)
}

fn table(f: &Fixture, id: &str, n: &str, r: u32, table: &str) -> Value {
    json!({ "type": "table", "id": id, "name": n, "anchor": { "r": r, "c": 0 },
            "size": { "rows": 15, "cols": 2 }, "source": f.table_source(table) })
}

/// One sheet `s1` holding a table per name in `tables`, 20 rows apart.
async fn workbook(f: &Fixture, tables: &[&str]) -> Uuid {
    let objects: Vec<Value> = tables
        .iter()
        .enumerate()
        .map(|(i, t)| table(f, &format!("t{i}"), &format!("Orders{i}"), 20 * i as u32, t))
        .collect();
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": objects } ] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    Uuid::parse_str(v["id"].as_str().unwrap()).unwrap()
}

async fn rev_of(f: &Fixture, wb: Uuid) -> i64 {
    sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

async fn open_objects(f: &Fixture, wb: Uuid) -> Vec<Value> {
    let (s, v) = f.open(wb, "s1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["objects"].as_array().cloned().unwrap_or_default()
}

#[tokio::test]
async fn headers_describe_at_most_four_at_a_time_and_keep_order() {
    let (f, gate) = fixture_gate().await;
    let names: Vec<String> = (0..9).map(|i| format!("orders_{i}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let wb = workbook(&f, &refs).await;
    gate.max_in_flight.store(0, Ordering::SeqCst);
    gate.finished.lock().unwrap().clear();
    let objects = open_objects(&f, wb).await;
    let ids: Vec<&str> = objects.iter().map(|o| o["id"].as_str().unwrap()).collect();
    let want: Vec<String> = (0..9).map(|i| format!("t{i}")).collect();
    assert_eq!(ids, want, "the order of `tab.objects`");
    assert!(
        objects
            .iter()
            .all(|o| o["columns"].as_array().unwrap().len() == 2),
        "{objects:?}"
    );
    assert_eq!(
        gate.max_in_flight.load(Ordering::SeqCst),
        4,
        "four at once: not one at a time, not more"
    );
    // The fake finishes later tables first, so an answer in completion order would differ. The
    // open also reads every source once before the headers: only the headers' own pinned
    // describes (the last nine) show the order they finished in.
    let done: Vec<String> = gate
        .finished
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.contains("FOR VERSION AS OF"))
        .skip(9)
        .cloned()
        .collect();
    assert!(
        done.iter().position(|s| s.contains("orders_3"))
            < done.iter().position(|s| s.contains("orders_0")),
        "the fake did finish out of order: {done:?}"
    );
}

#[tokio::test]
async fn headers_report_the_refresh_point() {
    let (f, gate) = fixture_gate().await;
    let wb = workbook(&f, &["orders_0", "orders_1"]).await;
    // Live (no policy): `data_as_of` is about now and the tables are pinned to the latest.
    let live = open_objects(&f, wb).await;
    assert_eq!(live[0]["pinned"], json!(true), "{live:?}");
    f.set_manual(wb).await; // the point is taken at snapshot 1
    let at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT point_at FROM sheets.refresh_policies WHERE workbook_id = $1")
            .bind(wb)
            .fetch_one(&f.db.pool)
            .await
            .expect("the point's time");
    gate.live.store(2, Ordering::SeqCst); // newer data lands
    tokio::time::sleep(Duration::from_millis(20)).await;
    gate.finished.lock().unwrap().clear();
    let objects = open_objects(&f, wb).await;
    for o in &objects {
        let got: chrono::DateTime<chrono::Utc> =
            serde_json::from_value(o["data_as_of"].clone()).expect("a time");
        assert_eq!(got, at, "the point's time, not now: {o}");
        assert_eq!(o["pinned"], json!(true), "{o}");
        assert!(o.get("error").is_none(), "{o}");
    }
}

#[tokio::test]
async fn one_failed_describe_does_not_hide_the_others() {
    let (f, _gate) = fixture_gate().await;
    let wb = workbook(&f, &["orders_0", "orders_1_gone", "orders_2"]).await;
    let objects = open_objects(&f, wb).await;
    assert_eq!(objects.len(), 3, "{objects:?}");
    assert_eq!(objects[0]["columns"].as_array().unwrap().len(), 2);
    assert_eq!(objects[1]["columns"], json!([]));
    assert_eq!(objects[1]["error"], json!("source_error"), "{objects:?}");
    assert_eq!(objects[2]["columns"].as_array().unwrap().len(), 2);
    assert!(objects[2].get("error").is_none());
}

#[tokio::test]
async fn a_sheet_without_objects_asks_the_engine_nothing() {
    let (f, gate) = fixture_gate().await;
    let wb = workbook(&f, &[]).await;
    gate.describes.store(0, Ordering::SeqCst);
    let objects = open_objects(&f, wb).await;
    assert!(objects.is_empty());
    assert_eq!(gate.describes.load(Ordering::SeqCst), 0);
}

/// The host formula and the table it reads show the same data: both at the refresh point.
#[tokio::test]
async fn sheet_formula_and_table_read_the_same_point() {
    let (f, gate) = fixture_gate().await;
    let wb = workbook(&f, &["orders_0"]).await;
    f.set_manual(wb).await; // the point: snapshot 1, so amount = 10
    gate.live.store(2, Ordering::SeqCst); // live data is now 20
                                          // The table at the point: open the table as a tab, then summarise it.
    let (s, open) = f.open(wb, "t0", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    let (s, sum) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/t0/summary"),
            &f.owner_tok,
            Some(json!({ "session": open["session"], "column": "amount", "rows": "all" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{open} {sum}");
    // The host formula over the same table.
    let (s, h, wbv) = f
        .call_with("GET", &format!("/{wb}"), &f.owner_tok, &[], None)
        .await;
    assert_eq!(s, StatusCode::OK, "{wbv}");
    let rev: i64 = h["etag"]
        .to_str()
        .unwrap()
        .trim_matches('"')
        .parse()
        .unwrap();
    let (s, _, cell) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/s1/cells"),
            &f.owner_tok,
            &[("If-Match", rev.to_string().as_str())],
            Some(json!({ "ops": [{ "op": "set", "r": 0, "c": 5, "input": "=SUM(Orders0[amount])" }] })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{cell}");
    let formula = cell["changed"][0]["v"]["v"].clone();
    assert_eq!(
        json!(sum["sum"].as_str().unwrap().trim_end_matches(".00")),
        formula,
        "summary {sum} vs formula {cell}"
    );
}

/// A personal Refresh of the sheet reads the latest data in its formulas (O7), so the headers of
/// its tables must not claim the point's time.
#[tokio::test]
async fn a_personal_refresh_moves_the_headers_with_the_formulas() {
    let (f, gate) = fixture_gate().await;
    let wb = workbook(&f, &["orders_0"]).await;
    f.set_manual(wb).await;
    let (_, at_point) = f.open(wb, "s1", &f.owner_tok).await;
    gate.live.store(2, Ordering::SeqCst);
    let (s, mine) = f.personal_refresh(wb, "s1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{mine}");
    assert_ne!(
        mine["objects"][0]["data_as_of"], at_point["objects"][0]["data_as_of"],
        "{mine}"
    );
    let last = gate.finished.lock().unwrap().last().cloned().unwrap();
    assert!(last.contains("FOR VERSION AS OF 2"), "{last}");
}

/// A table inserted while a session is open: a formula of that session reads it, and reads what
/// the table shows. `orders_0` is new to the point (latest); `orders_1` left the document and
/// comes back, so the point still knows it.
#[tokio::test]
async fn a_table_inserted_in_a_session_reads_like_the_table() {
    let (f, gate) = fixture_gate().await;
    let wb = workbook(&f, &["orders_1"]).await;
    f.set_manual(wb).await; // the point knows orders_1 at snapshot 1
    let post = |rev: i64, session: Option<String>, ops: Value| {
        let f = &f;
        async move {
            let (s, _, v) = f
                .call_with(
                    "POST",
                    &format!("/{wb}/tabs/s1/cells"),
                    &f.owner_tok,
                    &[("If-Match", rev.to_string().as_str())],
                    Some(json!({ "ops": ops, "session": session })),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{v}");
            v
        }
    };
    let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let v = post(rev, None, json!([{ "op": "object_delete", "id": "t0" }])).await;
    let (_, open) = f.open(wb, "s1", &f.owner_tok).await;
    let session = open["session"].as_str().map(str::to_string);
    gate.live.store(2, Ordering::SeqCst);
    let v = post(
        v["rev"].as_i64().unwrap(),
        session.clone(),
        json!([
            { "op": "object_insert", "object": table(&f, "new", "Fresh", 0, "orders_0") },
            { "op": "object_insert", "object": table(&f, "back", "Back", 20, "orders_1") }
        ]),
    )
    .await;
    let v = post(
        v["rev"].as_i64().unwrap(),
        session,
        json!([
            { "op": "set", "r": 0, "c": 8, "input": "=SUM(Fresh[amount])" },
            { "op": "set", "r": 1, "c": 8, "input": "=SUM(Back[amount])" }
        ]),
    )
    .await;
    let cell = |r: u32| {
        let list = v["changed"].as_array().unwrap();
        list.iter()
            .find(|c| c["r"] == r && c["c"] == 8)
            .map(|c| c["v"]["v"].clone())
            .unwrap_or_default()
    };
    assert_eq!(cell(0), json!("20"), "new to the point: the latest, {v}");
    assert_eq!(cell(1), json!("10"), "known to the point, {v}");
}

/// The same in a workbook without a point, where nothing but the document changes.
#[tokio::test]
async fn a_live_workbook_reads_a_table_inserted_in_the_session() {
    let (f, _gate) = fixture_gate().await;
    let wb = workbook(&f, &[]).await;
    let (_, open) = f.open(wb, "s1", &f.owner_tok).await;
    let mut rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let mut last = Value::Null;
    for op in [
        json!({ "op": "object_insert", "object": table(&f, "new", "Fresh", 0, "orders_0") }),
        json!({ "op": "set", "r": 0, "c": 8, "input": "=SUM(Fresh[amount])" }),
    ] {
        let (s, _, v) = f
            .call_with(
                "POST",
                &format!("/{wb}/tabs/s1/cells"),
                &f.owner_tok,
                &[("If-Match", rev.to_string().as_str())],
                Some(json!({ "ops": [op], "session": open["session"] })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        rev = v["rev"].as_i64().unwrap();
        last = v;
    }
    assert_eq!(last["changed"][0]["v"]["v"], json!("10"), "{last}");
}

/// One open chooses a source's snapshot once: its formulas and the headers of its tables read the
/// same one, the fallback of an expired point included, however fast the data changes.
#[tokio::test]
async fn one_open_reads_one_snapshot_while_the_data_changes() {
    let (f, gate) = fixture_gate().await;
    let wb = workbook(&f, &["orders_0", "orders_0"]).await;
    f.set_manual(wb).await;
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/s1/cells"),
            &f.owner_tok,
            &[("If-Match", rev_of(&f, wb).await.to_string().as_str())],
            Some(json!({ "ops": [
                { "op": "set", "r": 0, "c": 5, "input": "=SUM(Orders0[amount])" },
                { "op": "set", "r": 1, "c": 5, "input": "=SUM(Orders1[amount])" }] })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    gate.live.store(5, Ordering::SeqCst);
    gate.moving.store(true, Ordering::SeqCst);
    for expired in [true, false] {
        gate.expired.store(usize::from(expired), Ordering::SeqCst);
        gate.finished.lock().unwrap().clear();
        let (s, open) = if expired {
            f.open(wb, "s1", &f.owner_tok).await
        } else {
            // No point at all: the caller's own Refresh.
            f.personal_refresh(wb, "s1", &f.owner_tok).await
        };
        assert_eq!(s, StatusCode::OK, "{open}");
        let mut read = pinned_ids(&gate.finished.lock().unwrap());
        read.retain(|id| *id != 1);
        read.dedup();
        assert_eq!(read.len(), 1, "one snapshot, expired {expired}: {read:?}");
        for r in [0, 1] {
            let cells = open["sheet"]["cells"].as_array().unwrap();
            let cell = cells.iter().find(|c| c["r"] == r && c["c"] == 5).unwrap();
            assert_eq!(cell["v"]["v"], json!((read[0] * 10).to_string()));
        }
        assert_eq!(open["objects"][0]["pinned"], json!(true));
        assert_eq!(
            open["warnings"].as_array().unwrap().len(),
            usize::from(expired),
            "{open}"
        );
        // An expired point is not the time of the data the headers describe.
        assert_eq!(open["objects"][0]["data_as_of"], open["data_as_of"]);
    }
}

/// One request that inserts a table and writes a formula over it answers with the value; a
/// request that deletes the table answers without the old one.
#[tokio::test]
async fn a_table_and_its_formula_in_one_request_answer_with_the_value() {
    let (f, gate) = fixture_gate().await;
    let wb = workbook(&f, &["orders_1"]).await;
    f.set_manual(wb).await;
    gate.live.store(2, Ordering::SeqCst);
    let mut rev = rev_of(&f, wb).await;
    for cached in [false, true] {
        let session = if cached {
            // The open leaves a model that knows nothing of the new table.
            let (_, open) = f.open(wb, "s1", &f.owner_tok).await;
            open["session"].clone()
        } else {
            Value::Null
        };
        let id = if cached { "b" } else { "a" };
        let name = if cached { "Later" } else { "Fresh" };
        let r = if cached { 40 } else { 20 };
        let post = |rev: i64, ops: Value| {
            let (f, session) = (&f, session.clone());
            async move {
                let (s, _, v) = f
                    .call_with(
                        "POST",
                        &format!("/{wb}/tabs/s1/cells"),
                        &f.owner_tok,
                        &[("If-Match", rev.to_string().as_str())],
                        Some(json!({ "ops": ops, "session": session })),
                    )
                    .await;
                assert_eq!(s, StatusCode::OK, "{v}");
                v
            }
        };
        let cell = |v: &Value, r: u32| {
            let list = v["changed"].as_array().unwrap();
            list.iter()
                .find(|c| c["r"] == r && c["c"] == 8)
                .map(|c| c["v"].clone())
                .unwrap_or_default()
        };
        let v = post(
            rev,
            json!([
                { "op": "set", "r": r, "c": 8, "input": format!("=SUM({name}[amount])") },
                { "op": "set", "r": r + 1, "c": 8, "input": "=SUM(Orders0[amount])" },
                { "op": "object_insert", "object": table(&f, id, name, r, "orders_0") }
            ]),
        )
        .await;
        assert_eq!(cell(&v, r)["v"], json!("20"), "new to the point: {v}");
        assert_eq!(cell(&v, r + 1)["v"], json!("10"), "at the point: {v}");
        let v = post(
            v["rev"].as_i64().unwrap(),
            json!([{ "op": "object_delete", "id": id }]),
        )
        .await;
        assert_eq!(cell(&v, r)["t"], json!("e"), "the table is gone: {v}");
        rev = v["rev"].as_i64().unwrap();
    }
}
