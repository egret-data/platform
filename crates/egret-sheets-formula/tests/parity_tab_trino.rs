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
    try_run(sql).unwrap_or_else(|e| panic!("{e}\n{sql}"))
}

/// Runs `sql`; the error is Trino's message.
fn try_run(sql: &str) -> Result<Vec<Vec<String>>, String> {
    use std::io::Write;
    use std::process::Stdio;
    let c = std::env::var("EGRET_TRINO_CONTAINER").expect("EGRET_TRINO_CONTAINER");
    // On stdin, not `--execute`: a tab query can outgrow one command-line argument (128 KiB).
    let mut child = Command::new("docker")
        .args(["exec", "-i", &c, "trino", "--output-format", "CSV_UNQUOTED"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("docker");
    let written = child
        .stdin
        .take()
        .expect("stdin")
        .write_all(format!("{sql};\n").as_bytes());
    let out = child.wait_with_output().expect("docker");
    if let Err(e) = written {
        return Err(format!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    }
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.split(',').map(str::to_string).collect())
        .collect())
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

// ----- row-dependent criteria at scale (QA B4 S2-2) -----

/// `n` rows: Revenue = i, Name = 'k' || (i % 50), Crit = the same text, Num = i % 50, __ord = i.
fn generated(n: usize) -> String {
    format!(
        "SELECT CAST(x AS DOUBLE) AS \"Revenue\", 'k' || CAST(x % 50 AS VARCHAR) AS \"Name\", \
         'K' || CAST(x % 50 AS VARCHAR) AS \"Crit\", CAST(x % 50 AS DOUBLE) AS \"Num\", \
         CAST(x AS BIGINT) AS \"__ord\" FROM UNNEST(sequence(1, {n})) t(x)"
    )
}

fn generated_schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Name", SqlType::Varchar),
        Column::new("Crit", SqlType::Varchar),
        Column::new("Num", SqlType::Double),
        Column::new("__ord", SqlType::Bigint),
    ])
}

/// Compiles `formula` over [`generated`]`(n)`, runs it and returns the cells with the seconds Trino took.
fn timed(n: usize, formula: &str, limits: egret_sheets_formula::TabLimits) -> (Vec<String>, f64) {
    let s = generated_schema();
    let src = generated(n);
    let defs = [CalcColumnDef {
        id: "c1".into(),
        name: "X".into(),
        formula: formula.into(),
    }];
    let t = egret_sheets_formula::compile_tab_with_limits(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: &src,
            schema: &s,
            calculated: &defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
        limits,
    );
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    let sql = format!(
        "SELECT \"c1__v\", COALESCE(\"c1__e\", '') FROM ({}) ORDER BY \"__ord\"",
        inline(&t.sql, &t.params)
    );
    let start = std::time::Instant::now();
    let out = run(&sql).into_iter().map(|r| r.join("|")).collect();
    (out, start.elapsed().as_secs_f64())
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn row_dependent_equality_criteria_do_not_grow_quadratically() {
    let n: usize = std::env::var("EGRET_BENCH_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2000);
    let limits = egret_sheets_formula::TabLimits::default();
    let (cells, secs) = timed(n, "=COUNTIF(Sales[Name],[@Crit])", limits);
    eprintln!("COUNTIF(Name,[@Crit]) n={n}: {secs:.2}s");
    assert_eq!(cells.len(), n);
    assert_eq!(cells[0], format!("{}|", n / 50), "{:?}", &cells[..3]);
    let (cells, secs_sum) = timed(n, "=SUMIFS(Sales[Revenue],Sales[Name],[@Crit])", limits);
    eprintln!("SUMIFS(Revenue,Name,[@Crit]) n={n}: {secs_sum:.2}s");
    assert_eq!(cells.len(), n);
    // Linear, not quadratic: a few seconds even in a debug build at n = 5000 on a 1 GB-heap Trino.
    assert!(secs < 10.0 && secs_sum < 10.0, "{secs}s / {secs_sum}s");
}

// ----- the correlated-criteria caps, at their exact boundaries (QA B4 S2 / test gap) -----

const TOO_MANY: &str = "#VALUE!|too_many_rows|";

/// Row 1 of a 20-row [`generated`] tab with `formula` under `rows` / `pairs` caps.
fn first_cell(formula: &str, rows: usize, pairs: u64) -> String {
    let limits = egret_sheets_formula::TabLimits {
        correlated_rows: rows,
        correlated_pairs: pairs,
        ..egret_sheets_formula::TabLimits::default()
    };
    let (cells, _) = timed(20, formula, limits);
    assert_eq!(cells.len(), 20);
    cells[0].clone()
}

/// An operator read from a cell: 20 distinct criteria over 20 source rows, 400 pairs.
const DISTINCT_FORM: &str = "=COUNTIF(Sales[Num],\">\"&[@Num])";
/// A criterion through a join (a conditional aggregate, here 0) is materialised, then compared per distinct
/// value: 20 criteria over 20 source rows. Names are k1..k20, so row 1 matches the 19 others.
const JOINED_FORM: &str =
    "=COUNTIF(Sales[Name],\"<>\"&[@Name]&IF(COUNTIF(Sales[Name],\"zzz\")>0,\"x\",\"\"))";

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn the_source_row_cap_holds_at_its_boundary_on_both_forms() {
    for f in [DISTINCT_FORM, JOINED_FORM] {
        // Num 1..=20, row 1 has Num 1: 19 rows are greater.
        assert_eq!(first_cell(f, 20, u64::MAX), "19|", "{f} at the cap");
        assert_eq!(
            first_cell(f, 19, u64::MAX),
            format!("|{TOO_MANY}"),
            "{f} one over"
        );
    }
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn the_criteria_times_rows_cap_holds_at_its_boundary_on_both_forms() {
    for f in [DISTINCT_FORM, JOINED_FORM] {
        assert_eq!(first_cell(f, 50_000, 400), "19|", "{f} at the cap");
        assert_eq!(
            first_cell(f, 50_000, 399),
            format!("|{TOO_MANY}"),
            "{f} one over"
        );
    }
    // The distinct form counts distinct criteria, not rows: 100 rows hold Num = x % 50, 50 distinct values,
    // so 50 x 100 = 5,000 pairs (not 10,000). Row 1 has Num 1: 48 values above it, each twice = 96.
    let at = |pairs: u64| {
        let limits = egret_sheets_formula::TabLimits {
            correlated_pairs: pairs,
            ..egret_sheets_formula::TabLimits::default()
        };
        timed(100, DISTINCT_FORM, limits).0[0].clone()
    };
    assert_eq!(at(5_000), "96|");
    assert_eq!(at(4_999), format!("|{TOO_MANY}"));
}

// ----- criteria that look like special floats (QA B4 S3-4) -----

/// Runs `formula` as the one calculated column of `Sales` over `src` and returns `v|e` per row by `__ord`.
fn rows_over(
    src: &str,
    schema: &ColumnSchema,
    formula: &str,
    limits: egret_sheets_formula::TabLimits,
) -> Vec<String> {
    let defs = [CalcColumnDef {
        id: "c1".into(),
        name: "X".into(),
        formula: formula.into(),
    }];
    let t = egret_sheets_formula::compile_tab_with_limits(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: src,
            schema,
            calculated: &defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
        limits,
    );
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    let sql = format!(
        "SELECT \"c1__v\", COALESCE(\"c1__e\", '') FROM ({}) ORDER BY \"__ord\"",
        inline(&t.sql, &t.params)
    );
    run(&sql).into_iter().map(|r| r.join("|")).collect()
}

const WORDS: &str = "SELECT * FROM (VALUES ('NaN', 'NaN', CAST(1 AS BIGINT)), ('Infinity', 'Infinity', 2), \
    ('-Infinity', '-infinity', 3), ('inf', 'x', 4), ('5', '5.0', 5), ('x', 'NAN', 6)) x(\"Name\", \"Crit\", \"__ord\")";

fn words_schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Name", SqlType::Varchar),
        Column::new("Crit", SqlType::Varchar),
        Column::new("__ord", SqlType::Bigint),
    ])
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn nan_and_infinity_criteria_are_text_on_the_literal_and_the_runtime_path() {
    let limits = egret_sheets_formula::TabLimits::default();
    let s = words_schema();
    for (lit, crit_row) in [("NaN", 0usize), ("Infinity", 1), ("-Infinity", 2)] {
        let literal = rows_over(
            WORDS,
            &s,
            &format!("=COUNTIF(Sales[Name],\"{lit}\")"),
            limits,
        );
        let runtime = rows_over(WORDS, &s, "=COUNTIF(Sales[Name],[@Crit])", limits);
        // Exactly the cell spelled like the criterion, case-insensitively.
        assert_eq!(literal[0], "1|", "{lit}: {literal:?}");
        assert_eq!(runtime[crit_row], "1|", "{lit}: {runtime:?}");
    }
    // `NAN` against `NaN`: text, case-insensitive, one match on both paths.
    let runtime = rows_over(WORDS, &s, "=COUNTIF(Sales[Name],[@Crit])", limits);
    assert_eq!(runtime[5], "1|", "{runtime:?}");
    // A real number still compares numerically: '5.0' finds the cell '5'.
    assert_eq!(runtime[4], "1|", "{runtime:?}");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn a_blank_text_criterion_counts_empty_strings_and_nulls() {
    let src = "SELECT * FROM (VALUES ('', CAST(1 AS BIGINT)), (CAST(NULL AS VARCHAR), 2), ('a', 3)) x(\"Name\", \"__ord\")";
    let s = ColumnSchema::new(vec![
        Column::new("Name", SqlType::Varchar),
        Column::new("__ord", SqlType::Bigint),
    ]);
    let limits = egret_sheets_formula::TabLimits::default();
    assert_eq!(
        rows_over(src, &s, "=COUNTIF(Sales[Name],\"\")", limits)[0],
        "2|"
    );
    assert_eq!(
        rows_over(src, &s, "=COUNTIF(Sales[Name],\"<>\")", limits)[0],
        "1|"
    );
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn whole_column_aggregates_count_error_cells_report_the_first_error_and_skip_blank_scalars() {
    let src = "SELECT * FROM (VALUES (CAST(6 AS DOUBLE), CAST(2 AS DOUBLE), CAST(1 AS BIGINT)), (5, 0, 2), (NULL, 1, 3), (4, 0, 4)) x(\"Rev\", \"Qty\", \"__ord\")";
    let s = ColumnSchema::new(vec![
        Column::new("Rev", SqlType::Double),
        Column::new("Qty", SqlType::Double),
        Column::new("__ord", SqlType::Bigint),
    ]);
    let d = |id: &str, f: &str| CalcColumnDef {
        id: id.into(),
        name: id.to_uppercase(),
        formula: f.into(),
    };
    let defs = [
        d("c0", "=IF([@Qty]=0,IF([@Rev]=5,[@Rev]*\"x\",1/0),[@Rev])"),
        d("c1", "=COUNTA(Sales[C0])"),
        d("c2", "=SUM(Sales[C0])"),
        d("c3", "=MIN([@Rev],3)"),
        d("c4", "=AVERAGE([@Rev],3)"),
        d("c5", "=MAX([@Rev],-3)"),
        d("c6", "=SWITCH([@Qty],0,\"z\")"),
        d("c7", "=COUNTA(Sales[C6])"),
    ];
    let t = egret_sheets_formula::compile_tab(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: src,
            schema: &s,
            calculated: &defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
    );
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    let sql = format!(
        "SELECT \"c1__v\", COALESCE(\"c2__e\", ''), \"c3__v\", \"c4__v\", \"c5__v\", \"c7__v\" FROM ({}) ORDER BY \"__ord\"",
        inline(&t.sql, &t.params)
    );
    let rows = run(&sql);
    // COUNTA: value 6, two error cells, one blank.
    assert_eq!(rows[0][0], "3", "{rows:?}");
    // The first error by row order is #VALUE! (row 2), not the smaller text #DIV/0! (row 4).
    assert!(rows[0][1].starts_with("#VALUE!"), "{rows:?}");
    // A blank scalar is skipped: MIN(blank,3)=3, AVERAGE(blank,3)=3, MAX(blank,-3)=-3.
    let n = |s: &str| s.parse::<f64>().unwrap();
    assert_eq!(n(&rows[2][2]), 3.0, "{rows:?}");
    assert_eq!(n(&rows[2][3]), 3.0, "{rows:?}");
    assert_eq!(n(&rows[2][4]), -3.0, "{rows:?}");
    // A text column whose #N/A cells have a NULL value: still counted by COUNTA (2 values + 2 errors).
    assert_eq!(rows[0][5], "4", "{rows:?}");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn an_error_cell_in_a_tab_carries_no_value() {
    let src = "SELECT * FROM (VALUES (DOUBLE '1e30', CAST(1 AS BIGINT)), (DOUBLE '2.5', 2)) x(\"n\", \"__ord\")";
    let s = ColumnSchema::new(vec![
        Column::new("n", SqlType::Double),
        Column::new("__ord", SqlType::Bigint),
    ]);
    let limits = egret_sheets_formula::TabLimits::default();
    let over = rows_over(src, &s, "=[@n]*1e300", limits);
    assert!(over[0].starts_with("|#NUM!"), "{over:?}");
    let text = rows_over(src, &s, "=TEXT([@n],\"yyyy\")", limits);
    assert!(text[0].starts_with("|#NUM!"), "{text:?}");
    assert_eq!(text[1], "1900|", "{text:?}");
}

// ----- criteria Trino could not plan (B4 follow-up findings 1 and 2) -----

/// A number made into criterion text through a join: the criterion reads another conditional aggregate (0
/// here), so it is evaluated per row. Row 1 has Num 1: 19 rows are greater.
#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn a_number_made_criterion_text_through_a_join_runs() {
    let f = "=COUNTIF(Sales[Num],\">\"&([@Num]+COUNTIF(Sales[Name],\"zzz\")))";
    let (cells, _) = timed(20, f, egret_sheets_formula::TabLimits::default());
    assert_eq!(cells[0], "19|", "{:?}", &cells[..3]);
    assert_eq!(cells[19], "0|");
}

/// A whole-column aggregate inside a row criterion (a window over the tab) must not reach a join's ON clause.
#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn a_whole_column_aggregate_in_a_criterion_runs() {
    let f = "=COUNTIF(Sales[Num],\">\"&([@Num]+SUM(Sales[Revenue])*0))";
    let (cells, _) = timed(20, f, egret_sheets_formula::TabLimits::default());
    assert_eq!(cells[0], "19|", "{:?}", &cells[..3]);
    assert_eq!(cells[19], "0|");
}

/// Every criterion shape on every form: number made text, an aggregate in the criterion, a nested conditional,
/// a criterion through a join (another conditional, another tab, a lookup) and `&` with dates, as an operator
/// read from the row (the distinct form), as plain equality (the grouped form) and with a second, plain
/// criterion. No shape may raise a Trino error: it runs, or the compiler refuses it as a broken column.
#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn no_criterion_shape_raises_a_trino_error_on_any_form() {
    let src = |n: usize| {
        format!(
            "SELECT CAST(x AS DOUBLE) AS \"Revenue\", 'k' || CAST(x % 7 AS VARCHAR) AS \"Name\", \
             CAST(x % 7 AS DOUBLE) AS \"Num\", date_add('day', x, DATE '2026-01-01') AS \"Day\", \
             CAST(x AS BIGINT) AS \"__ord\" FROM UNNEST(sequence(1, {n})) t(x)"
        )
    };
    let schema = ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Name", SqlType::Varchar),
        Column::new("Num", SqlType::Double),
        Column::new("Day", SqlType::Date),
        Column::new("__ord", SqlType::Bigint),
    ]);
    let (own, other) = (src(30), src(10));
    let lookups = [LookupTabInput {
        name: "Other",
        source_sql: &other,
        schema: &schema,
        database: "main",
    }];
    // (criteria range, criterion).
    let shapes: &[(&str, &str)] = &[
        // number -> text
        ("Num", "\">\"&[@Num]"),
        ("Num", "\">\"&([@Num]+0.5)"),
        ("Name", "\"<>\"&[@Name]&[@Num]"),
        ("Num", "[@Num]*1"),
        // an aggregate in the criterion (a window over the tab, or a join to another tab)
        ("Num", "\">\"&([@Num]+SUM(Sales[Revenue])*0)"),
        ("Num", "[@Num]+SUM(Sales[Revenue])*0"),
        ("Num", "\">\"&AVERAGE(Sales[Num])"),
        ("Num", "AVERAGE(Sales[Num])"),
        ("Num", "\">\"&([@Num]+MAX(Other[Num])*0)"),
        ("Num", "\">\"&COUNT(Other[Num])"),
        // nested conditionals
        ("Num", "\">\"&([@Num]+COUNTIF(Sales[Name],\"zzz\"))"),
        ("Num", "\">\"&COUNTIF(Sales[Num],\"<\"&[@Num])"),
        ("Num", "COUNTIF(Sales[Num],[@Num])"),
        (
            "Num",
            "\"<=\"&COUNTIFS(Sales[Num],\">\"&([@Num]+SUM(Sales[Revenue])*0))",
        ),
        (
            "Name",
            "\"<>\"&[@Name]&IF(COUNTIF(Sales[Name],\"zzz\")>0,\"x\",\"\")",
        ),
        ("Num", "\">\"&SUMIF(Other[Name],[@Name],Other[Num])"),
        // through a lookup
        ("Num", "\">\"&XLOOKUP([@Name],Other[Name],Other[Num],0)"),
        ("Num", "XLOOKUP([@Name],Other[Name],Other[Num],0)"),
        // & with dates
        ("Day", "\">\"&[@Day]"),
        ("Day", "\">=\"&(DATE(2026,1,1)+[@Num])"),
        ("Day", "\"<\"&EDATE([@Day],1)"),
        ("Day", "\"<\"&TODAY()"),
        ("Day", "[@Day]"),
        ("Day", "\">\"&(MIN(Sales[Day])+[@Num])"),
    ];
    let mut failures = Vec::new();
    for (range, crit) in shapes {
        for formula in [
            format!("=COUNTIF(Sales[{range}],{crit})"),
            format!("=AVERAGEIFS(Sales[Revenue],Sales[{range}],{crit},Sales[Name],[@Name])"),
            format!("=COUNTIFS(Sales[Name],\"<>\"&[@Name],Sales[{range}],{crit})"),
        ] {
            let defs = [CalcColumnDef {
                id: "c1".into(),
                name: "X".into(),
                formula: formula.clone(),
            }];
            let t = compile_tab(
                &TabInput {
                    tab_name: "Sales",
                    database: "main",
                    source_sql: &own,
                    schema: &schema,
                    calculated: &defs,
                    lookups: &lookups,
                    now: NowContext {
                        local_now: "2026-12-22 10:00:00".into(),
                    },
                },
                Dialect::Trino,
            );
            if !t.broken.is_empty() {
                eprintln!("refused at compile time: {formula}: {:?}", t.broken);
                continue;
            }
            let sql = format!(
                "SELECT \"c1__v\", COALESCE(\"c1__e\", '') FROM ({}) ORDER BY \"__ord\"",
                inline(&t.sql, &t.params)
            );
            match try_run(&sql) {
                Ok(rows) if rows.len() == 30 => {}
                Ok(rows) => failures.push(format!("{formula}: {} rows", rows.len())),
                Err(e) => {
                    let why = e
                        .lines()
                        .find(|l| !l.starts_with("Picked up"))
                        .unwrap_or("");
                    failures.push(format!("{formula}: {why}"))
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Two layers that each materialise a row criterion: layer 1 reads layer 0 through `t.*`, so a criterion name
/// reused across layers would be a duplicate column.
#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn row_criteria_in_two_layers_run() {
    let s = ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Region", SqlType::Varchar),
        Column::new("__ord", SqlType::Bigint),
    ]);
    let defs = [
        CalcColumnDef {
            id: "c0".into(),
            name: "C0".into(),
            formula: "=COUNTIF(Sales[Region],\"<>\"&[@Region])".into(),
        },
        CalcColumnDef {
            id: "c1".into(),
            name: "C1".into(),
            formula: "=COUNTIF(Sales[C0],\">\"&[@C0])".into(),
        },
    ];
    let t = compile_tab(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: SALES,
            schema: &s,
            calculated: &defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
    );
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    let sql = format!(
        "SELECT \"c0__v\", \"c1__v\", COALESCE(\"c1__e\", '') FROM ({}) ORDER BY \"__ord\"",
        inline(&t.sql, &t.params)
    );
    let got: Vec<String> = run(&sql).into_iter().map(|r| r.join("|")).collect();
    assert_eq!(got, ["2|2|", "2|2|", "3|0|", "3|0|"]);
}
