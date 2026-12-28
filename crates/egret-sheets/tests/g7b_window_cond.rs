//! G7b B4 — the colours of a table's windows: per row from the row, a scale from every row the
//! viewer has, read by one statement as the viewer. DB-gated; the engine is a fake.

mod common;
mod mask_common;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::*;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, Param, QueryExecPort};
use egret_sheets::cond_view::ScaleMemo;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// Row `i` of a table: id `i`, amount 10, 20, … 1000 and again, score the same but NaN at 7.
/// A viewer sees the first `rows` of them.
#[derive(Default)]
struct People {
    rows: Mutex<HashMap<Uuid, i64>>,
    forbidden: Mutex<HashSet<Uuid>>,
    log: Mutex<Vec<(Uuid, String)>>,
    /// Statements for the ends of a scale wait here for a permit.
    gate: Mutex<Option<Arc<Semaphore>>>,
    ends_fail: AtomicBool,
}

fn col(name: &str, ty: &str) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        ty: ty.into(),
    }
}

fn amount(id: i64) -> i64 {
    (id % 100 + 1) * 10
}

fn after(sql: &str, pat: &str) -> Option<i64> {
    let rest = &sql[sql.find(pat)? + pat.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn table_of(columns: Vec<ColumnMeta>, rows: Vec<Vec<Value>>) -> Result<TabularResult, Error> {
    Ok(TabularResult {
        columns,
        row_count: rows.len() as u64,
        rows,
        ..Default::default()
    })
}

impl People {
    fn columns() -> Vec<ColumnMeta> {
        vec![
            col("id", "bigint"),
            col("name", "varchar"),
            col("amount", "decimal(38, 2)"),
            col("score", "double"),
            col("day", "date"),
        ]
    }

    fn ends_asked(&self) -> Vec<(Uuid, String)> {
        let log = self.log.lock().unwrap();
        log.iter()
            .filter(|(_, s)| s.starts_with("SELECT min("))
            .cloned()
            .collect()
    }

    async fn run(&self, who: Uuid, sql: &str, params: &[Param]) -> Result<TabularResult, Error> {
        self.log.lock().unwrap().push((who, sql.to_string()));
        if self.forbidden.lock().unwrap().contains(&who) {
            return Err(Error::Forbidden);
        }
        let mut n = self
            .rows
            .lock()
            .unwrap()
            .get(&who)
            .copied()
            .unwrap_or(60_000);
        // The one filter the tests use: `id < n`.
        if sql.contains("\"id\" < ?") || sql.contains("\"id\" < CAST(?") {
            let text = format!("{:?}", params.last().unwrap());
            let digits: String = text.chars().filter(char::is_ascii_digit).collect();
            n = n.min(digits.parse().unwrap());
        }
        let twice = sql.contains("c_twice__v");
        if sql.starts_with("SELECT min(") {
            let gate = self.gate.lock().unwrap().clone();
            if let Some(g) = gate {
                g.acquire().await.unwrap().forget();
            }
            if self.ends_fail.load(Ordering::SeqCst) {
                return Err(Error::InvalidInput("Cannot cast 'alphaville'".into()));
            }
            let list = sql.split(" FROM ").next().unwrap();
            let mut row = Vec::new();
            for part in list.split("min(\"").skip(1) {
                let name = part.split('"').next().unwrap();
                let (lo, hi) = (amount(0), (0..n.min(100)).map(amount).max().unwrap_or(0));
                if n == 0 {
                    row.extend([Value::Null, Value::Null]);
                    continue;
                }
                row.extend(match name {
                    "amount" => [json!(format!("{lo}.00")), json!(format!("{hi}.00"))],
                    "score" => {
                        assert!(
                            part.contains("is_finite"),
                            "NaN would be the highest: {sql}"
                        );
                        [json!(lo as f64), json!(hi as f64)]
                    }
                    "day" => [json!("2026-01-01"), json!("2026-01-11")],
                    "c_twice__v" => [json!((2 * lo).to_string()), json!((2 * hi).to_string())],
                    other => panic!("no ends for {other}: {sql}"),
                });
            }
            return table_of(vec![], vec![row]);
        }
        if sql.contains("count(DISTINCT") {
            return table_of(vec![], vec![vec![json!(n), json!(n), json!(n)]]);
        }
        if sql.contains("row_number()") && sql.contains(" AS dup ") {
            let step = after(sql, "rn % ").unwrap();
            let rows = (0..(n + step - 1) / step)
                .map(|i| vec![json!(i * step), json!(i * step + 1), json!(n), json!(0)]);
            return table_of(vec![], rows.collect());
        }
        let from = after(sql, "\"id\" >= ").unwrap_or(0) + after(sql, "OFFSET ").unwrap_or(0);
        let limit = after(sql, "LIMIT ").unwrap_or(0);
        let rows = (from..n.min(from + limit)).map(|id| {
            let score = if id == 7 {
                json!("NaN")
            } else {
                json!(amount(id) as f64)
            };
            let day = format!("2026-01-{:02}", id % 11 + 1);
            let mut row = vec![
                json!(id),
                json!(format!("p{id}")),
                json!(format!("{}.00", amount(id))),
                score,
                json!(day),
            ];
            if twice {
                row.extend([json!((2 * amount(id)).to_string()), Value::Null, json!(1)]);
            }
            row
        });
        table_of(vec![], rows.collect())
    }
}

#[async_trait::async_trait]
impl QueryExecPort for People {
    async fn describe_as(
        &self,
        _: Uuid,
        _: Uuid,
        who: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.log
            .lock()
            .unwrap()
            .push((who.0, format!("DESCRIBE {sql}")));
        if self.forbidden.lock().unwrap().contains(&who.0) {
            return Err(Error::Forbidden);
        }
        Ok(Self::columns())
    }
    async fn current_snapshot_as_service(
        &self,
        _: Uuid,
        _: Uuid,
        _: &str,
        _: &str,
        _: &str,
        _: Duration,
    ) -> Result<Option<i64>, Error> {
        Ok(Some(1))
    }
    async fn execute_as(
        &self,
        _: Uuid,
        _: Uuid,
        who: UserId,
        sql: &str,
        _: Limits,
    ) -> Result<TabularResult, Error> {
        self.run(who.0, sql, &[]).await
    }
    async fn execute_as_with_params(
        &self,
        _: Uuid,
        _: Uuid,
        who: UserId,
        sql: &str,
        p: &[Param],
        _: Limits,
    ) -> Result<TabularResult, Error> {
        self.run(who.0, sql, p).await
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

struct W {
    f: Fixture,
    e: Arc<People>,
    wb: Uuid,
    ahead: Arc<AtomicU64>,
}

fn on(id: &str, columns: &[&str], when: Value, fill: &str) -> Value {
    json!({ "id": id, "target": { "kind": "columns", "columns": columns }, "when": when, "style": { "fill": fill } })
}

fn gt(a: &str) -> Value {
    json!({ "kind": "number", "op": "gt", "a": a })
}

fn scale(id: &str, columns: &[&str]) -> Value {
    json!({ "id": id, "target": { "kind": "columns", "columns": columns },
            "when": { "kind": "scale", "min": { "kind": "min", "color": "#f8696b" }, "max": { "kind": "max", "color": "#63be7b" } } })
}

impl W {
    /// A sheet with table `t` over `sales.orders` of `catalog` (made after the masks), with
    /// `rules`; `change` edits the table.
    async fn with(
        rules: Vec<Value>,
        wait: Duration,
        mask: Option<&str>,
        change: impl FnOnce(&mut Value),
    ) -> Self {
        let e = Arc::new(People::default());
        let ahead = Arc::new(AtomicU64::new(0));
        let (exec, ms) = (e.clone(), ahead.clone());
        let f = fixture_with(move |st| {
            st.exec = exec;
            st.sheets.doc_schema = 2;
            let clock =
                Arc::new(move || Instant::now() + Duration::from_millis(ms.load(Ordering::SeqCst)));
            st.sheets.scales = Arc::new(ScaleMemo::new(wait, clock));
        })
        .await;
        let mut source = f.table_source("orders");
        if let Some(column) = mask {
            let catalog =
                mask_common::mask_column(&f.db, &f.slug, f.database, column, f.viewer, f.owner)
                    .await;
            source["catalog"] = json!(catalog);
        }
        let mut table = json!({ "type": "table", "id": "t", "name": "Orders", "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 5, "cols": 5 }, "source": source, "cond_formats": rules });
        change(&mut table);
        let doc = json!({ "schema": 2, "active_tab": "s", "tabs": [{ "key": "s", "name": "S", "kind": "sheet", "objects": [table] }] });
        let (s, v) = f
            .call(
                "POST",
                "",
                &f.owner_tok,
                Some(json!({ "name": "wb", "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let wb = v["id"].as_str().unwrap().parse().unwrap();
        Self { f, e, wb, ahead }
    }

    async fn new(rules: Vec<Value>) -> Self {
        Self::with(rules, Duration::from_secs(20), None, |_| {}).await
    }

    async fn open(&self, tok: &str) -> String {
        let (s, v) = self.f.open(self.wb, "t", tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["session"].as_str().unwrap().to_string()
    }

    async fn ask(
        &self,
        tok: &str,
        session: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> (StatusCode, Value) {
        let body = json!({ "session": session, "offset": offset, "limit": limit });
        self.f
            .call(
                "POST",
                &format!("/{}/tabs/t/window", self.wb),
                tok,
                Some(body),
            )
            .await
    }

    async fn window(&self, tok: &str, session: Option<&str>, offset: i64) -> Value {
        let (s, v) = self.ask(tok, session, offset, 100).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }
}

/// The fill of row `r`, column `c` of the window.
fn fill(v: &Value, r: u32, c: u32) -> Value {
    let cells = v["cond"]["cells"]
        .as_array()
        .unwrap_or_else(|| panic!("no colours: {v}"));
    let hit = cells.iter().find(|x| x[0] == r && x[1] == c);
    hit.map_or(Value::Null, |x| {
        v["cond"]["styles"][x[2].as_u64().unwrap() as usize]["fill"].clone()
    })
}

fn skip(rule: &str, reason: &str) -> Value {
    json!([{ "rule": rule, "reason": reason }])
}

#[tokio::test]
async fn masked_column_gets_no_colour() {
    let rules = vec![
        on("cf_amount", &["amount"], gt("50"), "#000001"),
        scale("cf_scale", &["name", "amount"]),
        on("cf_twice", &["c_twice"], gt("50"), "#000002"),
        on("cf_id", &["id"], gt("97"), "#000003"),
    ];
    let w = W::with(rules, Duration::from_secs(20), Some("amount"), |t| {
        t["calculated"] = json!([{ "id": "c_twice", "name": "Twice", "formula": "=[amount]*2" }]);
        t["sort"] = json!([{ "column": "id", "dir": "asc" }]);
    })
    .await;
    let v = w.window(&w.f.owner_tok, None, 0).await;
    assert_eq!(v["cond"]["skipped"], json!([]), "{v}");
    assert_eq!(
        (fill(&v, 9, 2), fill(&v, 9, 5)),
        (json!("#000001"), json!("#000002"))
    );
    let asked = w.e.ends_asked().len();
    for session in [None, Some(w.open(&w.f.viewer_tok).await)] {
        let v = w.window(&w.f.viewer_tok, session.as_deref(), 0).await;
        let reasons: Vec<&str> = v["cond"]["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                assert_eq!(s["reason"], "masked");
                s["rule"].as_str().unwrap()
            })
            .collect();
        assert_eq!(reasons, ["cf_amount", "cf_scale", "cf_twice"]);
        assert_eq!(
            v["cond"]["cells"],
            json!([[98, 0, 0], [99, 0, 0]]),
            "{}",
            v["cond"]
        );
    }
    assert_eq!(
        w.e.ends_asked().len(),
        asked,
        "the ends of a masked column are not even read"
    );
}

#[tokio::test]
async fn scale_uses_only_the_viewers_rows_and_nothing_is_shared() {
    let w = W::new(vec![scale("s", &["amount"])]).await;
    w.e.rows.lock().unwrap().insert(w.f.viewer, 10);
    let (a, b) = (w.open(&w.f.owner_tok).await, w.open(&w.f.viewer_tok).await);
    for _ in 0..2 {
        let v = w.window(&w.f.owner_tok, Some(&a), 0).await;
        // Row 9 is 100, row 99 is 1000.
        assert_ne!(fill(&v, 9, 2), "#63be7b");
        assert_eq!(
            (fill(&v, 0, 2), fill(&v, 99, 2)),
            (json!("#f8696b"), json!("#63be7b"))
        );
        let v = w.window(&w.f.viewer_tok, Some(&b), 0).await;
        assert_eq!(fill(&v, 9, 2), "#63be7b", "the viewer's highest");
    }
    let asked = w.e.ends_asked();
    assert_eq!(
        asked.len(),
        2,
        "one statement for each viewer's session: {asked:?}"
    );
    assert_eq!(
        (asked[0].0, asked[1].0),
        (w.f.owner, w.f.viewer),
        "each as themselves"
    );
    assert!(
        asked.iter().all(|(_, s)| s.contains("FOR VERSION AS OF 1")),
        "{asked:?}"
    );
    // Without a session the two ask with the same words.
    w.window(&w.f.owner_tok, None, 0).await;
    let v = w.window(&w.f.viewer_tok, None, 0).await;
    assert_eq!(fill(&v, 9, 2), "#63be7b", "not the owner's ends");
    let (s, v) = w.ask(&w.f.viewer_tok, Some(&a), 0, 10).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::FORBIDDEN, &json!("session_forbidden"))
    );
}

#[tokio::test]
async fn a_value_has_one_colour_wherever_it_is_and_after_scrolling_back() {
    let w = W::new(vec![
        scale("s", &["amount"]),
        on("r", &["id"], json!({ "kind": "not_empty" }), "#000001"),
    ])
    .await;
    let s = w.open(&w.f.owner_tok).await;
    let first = w.window(&w.f.owner_tok, Some(&s), 0).await;
    let deep = w.window(&w.f.owner_tok, Some(&s), 50_000).await;
    assert_eq!(
        (&deep["rows"][3][0]["v"], &deep["rows"][3][2]),
        (&json!("50003"), &first["rows"][3][2])
    );
    assert_eq!(first["cond"], deep["cond"]);
    // A window that has neither the lowest nor the highest value.
    let (_, part) = w.ask(&w.f.owner_tok, Some(&s), 40, 10).await;
    assert_eq!(part["rows"].as_array().unwrap().len(), 10);
    for r in [0, 9] {
        assert_eq!(fill(&part, r, 2), fill(&first, 40 + r, 2));
    }
    assert_eq!(
        w.window(&w.f.owner_tok, Some(&s), 0).await["cond"],
        first["cond"]
    );
    assert_eq!(w.e.ends_asked().len(), 1);
}

#[tokio::test]
async fn a_filter_changes_the_ends() {
    let rules = vec![scale("s", &["amount"])];
    let w = W::with(rules, Duration::from_secs(20), None, |t| {
        t["filters"] = json!([{ "column": "id", "op": "lt", "values": ["10"] }]);
    })
    .await;
    let v = w.window(&w.f.owner_tok, None, 0).await;
    assert_eq!(v["rows"].as_array().unwrap().len(), 10, "{v}");
    assert_eq!(
        fill(&v, 9, 2),
        "#63be7b",
        "100 is the highest left: {}",
        v["cond"]
    );
    // All rows filtered out: nothing to colour, nothing to complain of.
    w.e.rows.lock().unwrap().insert(w.f.viewer, 0);
    let v = w.window(&w.f.viewer_tok, None, 0).await;
    assert_eq!(
        v["cond"],
        json!({ "styles": [], "cells": [], "skipped": [] })
    );
}

#[tokio::test]
async fn a_scale_still_loading_or_failing_leaves_the_rows() {
    let rules = vec![
        scale("s", &["amount"]),
        on("r", &["amount"], gt("990"), "#000001"),
    ];
    let w = W::with(rules, Duration::from_millis(50), None, |_| {}).await;
    let gate = Arc::new(Semaphore::new(0));
    *w.e.gate.lock().unwrap() = Some(gate.clone());
    let v = w.window(&w.f.owner_tok, None, 0).await;
    assert_eq!(v["rows"].as_array().unwrap().len(), 100);
    assert_eq!(v["cond"]["skipped"], skip("s", "too_slow"));
    assert_eq!(
        v["cond"]["cells"],
        json!([[99, 2, 0]]),
        "the other rule runs"
    );
    gate.add_permits(10);
    let mut v = Value::Null;
    for _ in 0..100 {
        v = w.window(&w.f.owner_tok, None, 0).await;
        if v["cond"]["skipped"] == json!([]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fill(&v, 0, 2), "#f8696b", "{}", v["cond"]);
    assert_eq!(
        w.e.ends_asked().len(),
        1,
        "asked once, for whoever comes next"
    );

    w.e.ends_fail.store(true, Ordering::SeqCst);
    let v = w.window(&w.f.viewer_tok, None, 0).await;
    assert_eq!(v["rows"].as_array().unwrap().len(), 100);
    assert_eq!(v["cond"]["skipped"], skip("s", "source_unavailable"));
    assert!(!v.to_string().contains("alphaville"));
    // A failure is not kept.
    w.e.ends_fail.store(false, Ordering::SeqCst);
    let v = w.window(&w.f.viewer_tok, None, 0).await;
    assert_eq!(
        (fill(&v, 0, 2), &v["cond"]["skipped"]),
        (json!("#f8696b"), &json!([]))
    );
}

/// One viewer has at most two statements for ends on their way; another viewer has their own two.
#[tokio::test]
async fn one_viewer_does_not_fill_the_engine_with_statements_for_ends() {
    let rules = vec![scale("s", &["amount"])];
    let w = W::with(rules, Duration::from_millis(50), None, |_| {}).await;
    *w.e.gate.lock().unwrap() = Some(Arc::new(Semaphore::new(0)));
    let a = w.open(&w.f.owner_tok).await;
    // A session opened in another second is another one.
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let b = w.open(&w.f.owner_tok).await;
    assert_ne!(a, b);
    for session in [None, Some(&a), Some(&b)] {
        let v = w
            .window(&w.f.owner_tok, session.map(String::as_str), 0)
            .await;
        assert_eq!(v["cond"]["skipped"], skip("s", "too_slow"));
    }
    assert_eq!(w.e.ends_asked().len(), 2);
    w.window(&w.f.viewer_tok, None, 0).await;
    assert_eq!(w.e.ends_asked().len(), 3, "another viewer's is asked");
}

#[tokio::test]
async fn a_column_the_table_does_not_list_or_hides() {
    let rules = vec![
        on("gone", &["amount", "bonus"], gt("1"), "#000001"),
        scale("gone_scale", &["bonus"]),
        on(
            "hidden",
            &["name", "id"],
            json!({ "kind": "not_empty" }),
            "#000002",
        ),
    ];
    let w = W::with(rules, Duration::from_secs(20), None, |t| {
        t["columns"] = json!([{ "id": "name", "label": "Name", "hidden": true, "width": 100, "format": { "kind": "general" } }]);
    })
    .await;
    let v = w.window(&w.f.owner_tok, None, 0).await;
    let want = json!([{ "rule": "gone", "reason": "source_unavailable" }, { "rule": "gone_scale", "reason": "source_unavailable" }]);
    assert_eq!(v["cond"]["skipped"], want);
    let cells = v["cond"]["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 100);
    assert!(
        cells.iter().all(|c| c[1] == 0),
        "no colour in the hidden column"
    );
    assert!(w.e.ends_asked().is_empty());
}

#[tokio::test]
async fn no_rules_cost_nothing_and_a_new_rule_needs_no_new_session() {
    let w = W::new(vec![]).await;
    let s = w.open(&w.f.owner_tok).await;
    w.e.log.lock().unwrap().clear();
    let v = w.window(&w.f.owner_tok, Some(&s), 0).await;
    assert!(v.get("cond").is_none(), "{v}");
    let kinds: Vec<bool> =
        w.e.log
            .lock()
            .unwrap()
            .iter()
            .map(|(_, s)| s.starts_with("DESCRIBE"))
            .collect();
    assert_eq!(
        kinds,
        [true, false, false],
        "the describe and the window alone: its key column, then its rows"
    );
    assert!(w.e.ends_asked().is_empty());
    let add = |rule: Value| json!({ "ops": [{ "op": "cond_insert", "object": "t", "rule": rule, "at": 0 }] });
    let path = format!("/{}/tabs/s/cells", w.wb);
    let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(w.wb)
        .fetch_one(&w.f.db.pool)
        .await
        .unwrap();
    let rev = rev.to_string();
    let headers = [("If-Match", rev.as_str())];
    let (st, _, b) =
        w.f.call_with(
            "POST",
            &path,
            &w.f.owner_tok,
            &headers,
            Some(add(on("r", &["amount"], gt("990"), "#000001"))),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let v = w.window(&w.f.owner_tok, Some(&s), 0).await;
    assert_eq!(
        v["cond"]["cells"],
        json!([[99, 2, 0]]),
        "the session is still good"
    );
}

#[tokio::test]
async fn numbers_dates_and_not_a_number() {
    let w = W::new(vec![
        on(
            "day",
            &["day"],
            json!({ "kind": "number", "op": "gte", "a": "46033" }),
            "#000001",
        ),
        scale("scales", &["score", "day"]),
    ])
    .await;
    let v = w.window(&w.f.owner_tok, None, 0).await;
    // 2026-01-11 is 46033; 2026-01-01 the first day.
    assert_eq!(
        (fill(&v, 10, 4), fill(&v, 9, 4) == json!("#000001")),
        (json!("#000001"), false)
    );
    assert_eq!(fill(&v, 0, 4), "#f8696b");
    assert_eq!(fill(&v, 7, 3), Value::Null, "NaN has no place on a scale");
    assert_eq!(
        (fill(&v, 0, 3), fill(&v, 99, 3)),
        (json!("#f8696b"), json!("#63be7b"))
    );
    assert_eq!(w.e.ends_asked().len(), 1, "one statement for both columns");
}

#[tokio::test]
async fn the_ends_go_with_the_access() {
    let w = W::new(vec![scale("s", &["amount"])]).await;
    let s = w.open(&w.f.viewer_tok).await;
    w.window(&w.f.viewer_tok, Some(&s), 0).await;
    w.e.forbidden.lock().unwrap().insert(w.f.viewer);
    let (st, v) = w.ask(&w.f.viewer_tok, Some(&s), 0, 10).await;
    assert_eq!(
        (st, &v["code"]),
        (StatusCode::FORBIDDEN, &json!("source_forbidden")),
        "{v}"
    );
    assert!(v.get("cond").is_none());
    // Fewer rows from now on: within 60 s the scale is made of those.
    w.e.forbidden.lock().unwrap().clear();
    w.e.rows.lock().unwrap().insert(w.f.viewer, 10);
    w.ahead.fetch_add(61_000, Ordering::SeqCst);
    let v = w.window(&w.f.viewer_tok, Some(&s), 0).await;
    assert_eq!(fill(&v, 9, 2), "#63be7b", "{}", v["cond"]);
}
