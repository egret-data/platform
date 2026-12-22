//! Calculated columns run on a real Trino (ignored by default):
//!
//! `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1 cargo nextest run -p egret-sheets --test s2_calc_trino --run-ignored all`
//!
//! The source is a generated relation (`UNNEST(sequence(1, 2000))`), so nothing is created in any
//! catalog. Statements are built exactly as the routes build them (`calc::plan`, `tab::plan_tab`,
//! `seek`, `count`, `summary`); bound parameters are inlined as escaped literals for the CLI.

use std::process::Command;

use egret_core::ColumnMeta;
use egret_query_api::Param;
use egret_sheets::calc::{self, CalcInput, CalcPlan};
use egret_sheets::dto::{Cell, SheetTab, SummaryRows};
use egret_sheets::index::BOUNDARY_STEP;
use egret_sheets::tab::{plan_tab, TabPlan};
use egret_sheets::{count, seek, summary};
use serde_json::{json, Value};

const N: i64 = 2000;

fn source() -> String {
    format!(
        "(SELECT i, CAST(CASE WHEN i % 7 = 0 THEN 0 ELSE i END AS decimal(12, 2)) AS amount, \
         CASE WHEN i % 5 = 0 THEN NULL ELSE 'n' || CAST(i AS varchar) END AS name \
         FROM UNNEST(sequence(1, {N})) AS u(i)) AS \"src\""
    )
}

fn columns() -> Vec<ColumnMeta> {
    [
        ("i", "bigint"),
        ("amount", "decimal(12, 2)"),
        ("name", "varchar"),
    ]
    .iter()
    .map(|(n, t)| ColumnMeta {
        name: (*n).into(),
        ty: (*t).into(),
    })
    .collect()
}

fn inline(sql: &str, params: &[Param]) -> String {
    let mut it = params.iter();
    let mut out = String::new();
    let mut quoted = false;
    for ch in sql.chars() {
        match ch {
            '\'' => {
                quoted = !quoted;
                out.push(ch);
            }
            '?' if !quoted => {
                out.push_str(&match it.next().expect("a parameter per placeholder") {
                    Param::Null => "NULL".into(),
                    Param::Bool(b) => b.to_string(),
                    Param::I64(n) => n.to_string(),
                    Param::F64(f) => format!("DOUBLE '{f}'"),
                    Param::Decimal(d) => format!("DECIMAL '{d}'"),
                    Param::Str(s) => format!("'{}'", s.replace('\'', "''")),
                    Param::Date(d) => format!("DATE '{d}'"),
                    Param::Timestamp(t) => format!("TIMESTAMP '{t}'"),
                })
            }
            _ => out.push(ch),
        }
    }
    assert!(it.next().is_none(), "more parameters than placeholders");
    out
}

/// Rows as JSON objects (`--output-format JSON`), values in `cols` order.
fn run(sql: &str, params: &[Param], cols: &[&str]) -> Vec<Vec<Value>> {
    let c = std::env::var("EGRET_TRINO_CONTAINER").expect("EGRET_TRINO_CONTAINER");
    let sql = inline(sql, params);
    let out = Command::new("docker")
        .args([
            "exec",
            &c,
            "trino",
            "--output-format",
            "JSON",
            "--execute",
            &sql,
        ])
        .output()
        .expect("docker");
    assert!(
        out.status.success(),
        "{}\n{sql}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| {
            let v: Value = serde_json::from_str(l).expect("json row");
            cols.iter().map(|c| v[*c].clone()).collect()
        })
        .collect()
}

fn tab(sort: Value, filters: Value) -> SheetTab {
    serde_json::from_value(json!({
        "key": "t1", "name": "Orders", "kind": "data",
        "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000000", "sql": "SELECT 1" },
        "calculated": [
            { "id": "c_ratio", "name": "Ratio", "formula": "=100/[@amount]" },
            { "id": "c_net", "name": "Net", "formula": "=[@amount]*2" },
            { "id": "c_tag", "name": "Tag", "formula": "=\"'; DROP TABLE x; --\"&[@name]" },
            { "id": "c_bad", "name": "Bad", "formula": "=[@nope]" }
        ],
        "columns": [], "order": [], "frozen": { "columns": 0 },
        "sort": sort, "filters": filters
    }))
    .expect("tab")
}

fn plans(t: &SheetTab) -> (CalcPlan, TabPlan) {
    let cols = columns();
    let from = source();
    let calc = calc::plan(&CalcInput {
        tab: t,
        from_clause: &from,
        columns: &cols,
        database: "db",
        lookups: &[],
        engine: egret_query_api::Engine::Trino,
        now: calc::now_context(chrono::Utc::now()),
        max_calc_columns: 50,
    });
    let tp = plan_tab(t, &calc, &cols, &["i".to_string()]).expect("plan");
    (calc, tp)
}

fn count_of(tp: &TabPlan) -> i64 {
    let rows = run(
        &count::count_sql(&tp.resolved),
        &tp.resolved.filters.params,
        &["_col0"],
    );
    rows[0][0].as_i64().expect("count")
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn calc_columns_sort_filter_count_and_summarize_on_trino() {
    // 1. A window sorted by a calculated column: values (largest first), then errors.
    let t = tab(json!([{ "column": "c_ratio", "dir": "desc" }]), json!([]));
    let (calc, tp) = plans(&t);
    let names: Vec<String> = calc.columns.iter().map(|c| c.name.clone()).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let sql = seek::window_sql(
        &tp.resolved.source_sql,
        &tp.resolved.keys,
        None,
        None,
        0,
        N as u32,
        tp.resolved.filter_sql(),
    )
    .unwrap();
    assert!(!sql.contains("DROP"), "formula text reached the SQL: {sql}");
    let rows = run(&sql, &tp.resolved.filters.params, &names);
    assert_eq!(rows.len(), N as usize);
    let cells: Vec<Vec<Cell>> = rows.iter().map(|r| calc.row_cells(r)).collect();
    let ratio = 3; // i, amount, name, then c_ratio
    let first = serde_json::to_value(&cells[0][ratio]).unwrap();
    assert_eq!(first["t"], "n", "{first}");
    assert!(first["v"].as_str().unwrap().starts_with("100"), "{first}");
    let errors = N / 7;
    let split = (N - errors) as usize;
    for (k, row) in cells.iter().enumerate() {
        let c = serde_json::to_value(&row[ratio]).unwrap();
        if k < split {
            assert_eq!(c["t"], "n", "row {k}: {c}");
        } else {
            assert_eq!(c["t"], "e", "row {k}: {c}");
            assert_eq!(c["v"], "#DIV/0!", "row {k}: {c}");
            let m = c["m"].as_str().unwrap_or_default();
            assert!(!m.is_empty() && !m.contains("Trino"), "row {k}: {c}");
        }
        // The broken column is an error on every row, with the fixed sentence.
        let bad = serde_json::to_value(&row[6]).unwrap();
        assert_eq!(bad["v"], "#REF!", "{bad}");
    }
    // The formula's text constant is a bound value, read back intact.
    let i1 = rows.iter().position(|r| r[0] == json!(1)).unwrap();
    let tag = serde_json::to_value(&cells[i1][5]).unwrap();
    assert_eq!(tag["v"], "'; DROP TABLE x; --n1", "{tag}");

    // 2. Filters on a calculated column: its error, its value.
    let (_, tp) = plans(&tab(
        json!([]),
        json!([{ "column": "c_ratio", "op": "is_error" }]),
    ));
    assert_eq!(count_of(&tp), errors);
    let (_, tp) = plans(&tab(
        json!([]),
        json!([{ "column": "c_net", "op": "gt", "values": ["100"] }]),
    ));
    // amount * 2 > 100 ⇔ i > 50 and i not a multiple of 7.
    let expected = (51..=N).filter(|i| i % 7 != 0).count() as i64;
    assert_eq!(count_of(&tp), expected);

    // 3. A summary over a calculated column aggregates its value (`amount` 0 is a value here).
    let (calc, tp) = plans(&tab(json!([]), json!([])));
    let col = calc.summary_column("c_net");
    let rows_all: SummaryRows = serde_json::from_value(json!("all")).unwrap();
    let sp = summary::summary_plan(&tp.resolved, &col, &rows_all, None)
        .unwrap()
        .expect("numeric summary");
    let out = run(&sp.sql, &sp.params, &["_col0", "_col1"]);
    let sum: i64 = 2 * (1..=N).filter(|i| i % 7 != 0).sum::<i64>();
    assert_eq!(out[0][0], json!(N), "{out:?}");
    let got = match &out[0][1] {
        Value::String(s) => s.parse::<f64>().unwrap(),
        v => v.as_f64().unwrap(),
    };
    assert_eq!(got, sum as f64, "{out:?}");

    // Errors are NULL values: a summary of the ratio counts only the values.
    let col = calc.summary_column("c_ratio");
    let sp = summary::summary_plan(&tp.resolved, &col, &rows_all, None)
        .unwrap()
        .expect("numeric summary");
    let out = run(&sp.sql, &sp.params, &["_col0"]);
    assert_eq!(out[0][0], json!(N - errors), "{out:?}");

    // 4. The boundary index over a calculated sort runs and covers every row.
    let (_, tp) = plans(&t);
    let bsql = seek::boundary_index_sql_typed(
        &tp.resolved.source_sql,
        &tp.resolved.keys,
        &tp.key_types,
        BOUNDARY_STEP,
        tp.resolved.filter_sql(),
    )
    .unwrap();
    let b = run(&bsql, &tp.resolved.filters.params, &["rn", "total"]);
    assert_eq!(b.len(), 1, "{b:?}");
    assert_eq!(b[0][1], json!(N), "{b:?}");
}

/// Row criteria in two layers (B4 materialises them as `__crit*` columns): the window runs, the values are
/// right, and no hidden criterion column reaches the plan's columns or the rows the window returns.
#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn row_criteria_in_two_layers_never_leak_a_crit_column() {
    let t: SheetTab = serde_json::from_value(json!({
        "key": "t1", "name": "Orders", "kind": "data",
        "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000000", "sql": "SELECT 1" },
        "calculated": [
            { "id": "c_a", "name": "A", "formula": "=COUNTIF(Orders[name],\"<>\"&[@name])" },
            { "id": "c_b", "name": "B", "formula": "=COUNTIF(Orders[A],\">\"&[@A])" }
        ],
        "columns": [], "order": [], "frozen": { "columns": 0 },
        "sort": [], "filters": []
    }))
    .expect("tab");
    let (calc, tp) = plans(&t);
    assert!(
        calc.columns.iter().all(|c| !c.name.contains("__crit")),
        "{:?}",
        calc.columns.iter().map(|c| &c.name).collect::<Vec<_>>()
    );
    let sql = seek::window_sql(
        &tp.resolved.source_sql,
        &tp.resolved.keys,
        None,
        None,
        0,
        N as u32,
        tp.resolved.filter_sql(),
    )
    .unwrap();
    let c = std::env::var("EGRET_TRINO_CONTAINER").expect("EGRET_TRINO_CONTAINER");
    let out = Command::new("docker")
        .args([
            "exec",
            &c,
            "trino",
            "--output-format",
            "JSON",
            "--execute",
            &inline(&sql, &tp.resolved.filters.params),
        ])
        .output()
        .expect("docker");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: Vec<serde_json::Map<String, Value>> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str(l).expect("json row"))
        .collect();
    assert_eq!(rows.len(), N as usize);
    for r in &rows {
        assert!(r.keys().all(|k| !k.contains("__crit")), "{:?}", r.keys());
        let i = r["i"].as_i64().unwrap();
        // A: a named row is unequal to every other row (blanks too); a blank `name` counts the non-blank rows.
        // B: rows whose A is above this row's A.
        let (a, b) = if i % 5 == 0 { (1600, 1600) } else { (N - 1, 0) };
        let num = |k: &str| match &r[k] {
            Value::String(s) => s.parse::<f64>().unwrap(),
            v => v.as_f64().unwrap_or(f64::NAN),
        };
        assert_eq!(
            (num("c_a__v"), num("c_b__v")),
            (a as f64, b as f64),
            "row {i}: {r:?}"
        );
        assert!(r["c_b__e"].is_null(), "row {i}: {r:?}");
    }
}
