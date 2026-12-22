//! Tab SQL run against a real Trino (ignored by default).
//!
//! `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1 cargo test -p egret-sheets-formula --test parity_tab_trino -- --ignored`
//!
//! Sources are `VALUES` relations, so nothing is created in any catalog. Bound parameters are substituted as
//! escaped literals for the CLI. Expected values are hand-written; B3 fills `tests/golden/**` with the rest.

use egret_sheets_formula::{
    compile_tab, CalcColumnDef, Column, ColumnSchema, Dialect, LookupTabInput, NowContext,
    SqlParam, SqlType, TabInput,
};
use std::process::Command;

fn run(sql: &str) -> Vec<Vec<String>> {
    let c = std::env::var("EGRET_TRINO_CONTAINER").expect("EGRET_TRINO_CONTAINER");
    let out = Command::new("docker")
        .args([
            "exec",
            &c,
            "trino",
            "--output-format",
            "CSV_UNQUOTED",
            "--execute",
            sql,
        ])
        .output()
        .expect("docker");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        sql
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.split(',').map(str::to_string).collect())
        .collect()
}

fn inline(sql: &str, params: &[SqlParam]) -> String {
    let mut it = params.iter();
    let mut out = String::new();
    let mut quoted = false;
    for ch in sql.chars() {
        match ch {
            '\'' => {
                quoted = !quoted;
                out.push(ch)
            }
            '?' if !quoted => match it.next().expect("param") {
                SqlParam::Text(s) => out.push_str(&format!("'{}'", s.replace('\'', "''"))),
            },
            _ => out.push(ch),
        }
    }
    out
}

const SALES: &str = "SELECT * FROM (VALUES (10.0, 'East', CAST(1 AS BIGINT)), (20.0, 'east', 2), (30.0, 'West', 3), (5.0, CAST(NULL AS VARCHAR), 4)) x(\"Revenue\", \"Region\", \"__ord\")";
const PRICES: &str = "SELECT * FROM (VALUES ('A', 1.5, CAST(1 AS BIGINT)), ('a', 9.9, 2), ('B', 2.5, 3)) x(\"Key\", \"Price\", \"__ord\")";

fn rows(formula: &str) -> Vec<String> {
    let s = ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Region", SqlType::Varchar),
        Column::new("__ord", SqlType::Bigint),
    ]);
    let p = ColumnSchema::new(vec![
        Column::new("Key", SqlType::Varchar),
        Column::new("Price", SqlType::Double),
    ]);
    let lookups = [LookupTabInput {
        name: "Prices",
        source_sql: PRICES,
        schema: &p,
        database: "main",
    }];
    let defs = [CalcColumnDef {
        id: "c1".into(),
        name: "X".into(),
        formula: formula.into(),
    }];
    let t = compile_tab(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: SALES,
            schema: &s,
            calculated: &defs,
            lookups: &lookups,
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
    );
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    let sql = format!(
        "SELECT \"c1__v\", COALESCE(\"c1__e\", '') FROM ({}) ORDER BY \"__ord\"",
        inline(&t.sql, &t.params)
    );
    run(&sql).into_iter().map(|r| r.join("|")).collect()
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn countif_is_case_insensitive() {
    assert_eq!(rows("=COUNTIF(Sales[Region],\"EAST\")")[0], "2|");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn countif_blank_and_non_blank() {
    assert_eq!(rows("=COUNTIF(Sales[Region],\"=\")")[0], "1|");
    assert_eq!(rows("=COUNTIF(Sales[Region],\"<>\")")[0], "3|");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn sumifs_with_wildcard_and_number() {
    assert_eq!(
        rows("=SUMIFS(Sales[Revenue],Sales[Region],\"e*\",Sales[Revenue],\">10\")")[0],
        "20.0|"
    );
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn window_sum_and_average() {
    assert_eq!(rows("=SUM(Sales[Revenue])")[0], "65.0|");
    assert_eq!(rows("=AVERAGE(Sales[Revenue])")[0], "16.25|");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn xlookup_duplicate_keys_keep_the_first_and_never_multiply_rows() {
    let r = rows("=XLOOKUP(\"a\",Prices[Key],Prices[Price])");
    assert_eq!(r.len(), 4, "row count must not change: {r:?}");
    assert!(r.iter().all(|x| x == "1.5|"), "{r:?}");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn xlookup_miss_and_blank_value() {
    assert_eq!(
        rows("=XLOOKUP(\"zzz\",Prices[Key],Prices[Price])")[0],
        "|#N/A|not_found|"
    );
    assert_eq!(
        rows("=XLOOKUP([@Region],Prices[Key],Prices[Price],0)").len(),
        4
    );
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn today_uses_now_context() {
    assert!(rows("=TODAY()")[0].starts_with("2026-12-22"));
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn row_dependent_criteria_run() {
    assert_eq!(rows("=COUNTIF(Sales[Region],[@Region])").len(), 4);
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn countif_not_equal_counts_blank_cells() {
    // East, east excluded; West and the blank remain.
    assert_eq!(rows("=COUNTIF(Sales[Region],\"<>East\")")[0], "2|");
}
