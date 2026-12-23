//! Every published row function over hostile source values, run on a real Trino (ignored by default).
//!
//! `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1 cargo test -p egret-sheets-formula --test trino_edge_values -- --ignored`
//!
//! The compiler promises "never raises a Trino runtime error": a bad value becomes an error cell, never a failed
//! query (one failed row fails the whole window). The sources are `VALUES` cross joins of edge values: NaN, ±Inf,
//! ±1e30, 0, NULL, empty and huge text, text that looks like a special float, dates around the 1900 leap-day bug.
//! Functions the row compiler does not compile yet are skipped; this test picks them up as they land.

use egret_sheets_formula::registry;
use egret_sheets_formula::{
    compile_row, parse, Column, ColumnSchema, NowContext, ParseContext, SqlParam, SqlType,
};
use std::process::Command;

fn trino(sql: &str) -> Result<Vec<Vec<String>>, String> {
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
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err: Vec<&str> = err
            .lines()
            .filter(|l| !l.contains("JAVA_TOOL_OPTIONS"))
            .collect();
        return Err(err.join(" "));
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
    assert!(it.next().is_none(), "unused params");
    out
}

fn now() -> NowContext {
    NowContext {
        local_now: "2026-12-22 10:00:00".to_string(),
    }
}

const NUMS: &[&str] = &[
    "nan()",
    "infinity()",
    "-infinity()",
    "DOUBLE '1e30'",
    "DOUBLE '-1e30'",
    "DOUBLE '0'",
    "CAST(NULL AS DOUBLE)",
    "DOUBLE '2.5'",
    "DOUBLE '-3.5'",
    "DOUBLE '1e10'",
    "DOUBLE '1e300'",
];

const TEXTS: &[&str] = &[
    "CAST(NULL AS VARCHAR)",
    "''",
    "'abc'",
    "'NaN'",
    "'Infinity'",
    "'-Infinity'",
    "'1e30'",
    "'12345678901234567890'",
    "' 5 '",
    "'TRUE'",
    "LPAD('', 100000, 'ab')",
];

fn values1(col: &str, vals: &[&str]) -> String {
    let rows: Vec<String> = vals.iter().map(|v| format!("({v})")).collect();
    format!("(SELECT * FROM (VALUES {}) x(\"{col}\"))", rows.join(", "))
}

/// Source A: three numeric columns, the first with an error column. Source B: three text columns.
/// Source C: text + number + boolean + date/timestamp/bigint.
fn source(kind: char) -> (String, ColumnSchema) {
    match kind {
        'A' => {
            let sql = format!(
                "SELECT * FROM {} a CROSS JOIN {} b CROSS JOIN {} c CROSS JOIN (VALUES (CAST(NULL AS VARCHAR)), ('#DIV/0!|div_zero|x')) e(\"n1__e\")",
                values1("n1", NUMS),
                values1("n2", NUMS),
                values1("n3", NUMS)
            );
            let mut n1 = Column::new("n1", SqlType::Double);
            n1.error_column = Some("n1__e".to_string());
            (
                sql,
                ColumnSchema::new(vec![
                    n1,
                    Column::new("n2", SqlType::Double),
                    Column::new("n3", SqlType::Double),
                ]),
            )
        }
        'B' => {
            let sql = format!(
                "SELECT * FROM {} a CROSS JOIN {} b CROSS JOIN {} c",
                values1("s1", TEXTS),
                values1("s2", &TEXTS[..9]),
                values1("s3", &TEXTS[..9])
            );
            (
                sql,
                ColumnSchema::new(vec![
                    Column::new("s1", SqlType::Varchar),
                    Column::new("s2", SqlType::Varchar),
                    Column::new("s3", SqlType::Varchar),
                ]),
            )
        }
        _ => {
            let sql = format!(
                "SELECT * FROM {} a CROSS JOIN {} b CROSS JOIN (VALUES (CAST(NULL AS BOOLEAN)), (TRUE), (FALSE)) c(\"bo\") CROSS JOIN (VALUES \
                 (DATE '1899-12-30', TIMESTAMP '1899-12-30 00:00:00', CAST(0 AS BIGINT)), \
                 (DATE '1900-01-01', TIMESTAMP '1900-01-01 12:00:00', CAST(9223372036854775807 AS BIGINT)), \
                 (DATE '1900-02-28', TIMESTAMP '1900-02-28 23:59:59', CAST(-9223372036854775807 AS BIGINT)), \
                 (DATE '1900-03-01', TIMESTAMP '1900-03-01 00:00:00', CAST(1 AS BIGINT)), \
                 (DATE '9999-12-31', TIMESTAMP '9999-12-31 23:59:59', CAST(100000 AS BIGINT)), \
                 (CAST(NULL AS DATE), CAST(NULL AS TIMESTAMP), CAST(NULL AS BIGINT))) d(\"d\", \"ts\", \"bi\")",
                values1("s1", TEXTS),
                values1("n1", NUMS),
            );
            (
                sql,
                ColumnSchema::new(vec![
                    Column::new("s1", SqlType::Varchar),
                    Column::new("n1", SqlType::Double),
                    Column::new("bo", SqlType::Boolean),
                    Column::new("d", SqlType::Date),
                    Column::new("ts", SqlType::Timestamp),
                    Column::new("bi", SqlType::Bigint),
                ]),
            )
        }
    }
}

/// Formulas for one function over one source kind.
fn variants(name: &str, kind: char) -> Vec<String> {
    let doc = registry::lookup(name).expect("published");
    let (min, max) = registry::arity(doc);
    let top = max.unwrap_or(min + 2).min(min + 2).max(min);
    let pool: &[&str] = match kind {
        'A' => &["[@n1]", "[@n2]", "[@n3]"],
        'B' => &["[@s1]", "[@s2]", "[@s3]"],
        _ => &["[@s1]", "[@n1]", "[@bo]", "[@d]", "[@ts]", "[@bi]"],
    };
    let mut out = Vec::new();
    for k in min..=top {
        let rotations = if kind == 'C' { pool.len() } else { 1 };
        for r in 0..rotations {
            let args: Vec<&str> = (0..k).map(|i| pool[(i + r) % pool.len()]).collect();
            out.push(format!("={name}({})", args.join(",")));
            if kind == 'A' && k >= 1 {
                for lit in ["1e30", "-1e30", "0", "\"\"", "\"1e30\"", "\"NaN\""] {
                    let mut a = args.clone();
                    a[k - 1] = lit;
                    out.push(format!("={name}({})", a.join(",")));
                    let mut a = args.clone();
                    a[0] = lit;
                    out.push(format!("={name}({})", a.join(",")));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn run_chunk(src: &str, parts: &[(String, String, Vec<SqlParam>)]) -> Result<(), String> {
    let mut cols = Vec::new();
    let mut params = Vec::new();
    for (v, e, p) in parts {
        cols.push(format!("COUNT(CAST({v} AS VARCHAR)), COUNT({e})"));
        params.extend(p.iter().cloned());
    }
    let sql = inline(
        &format!("SELECT {} FROM ({src}) t", cols.join(", ")),
        &params,
    );
    trino(&sql).map(|_| ())
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn no_published_function_raises_a_trino_error_on_edge_values() {
    let mut failures: Vec<String> = Vec::new();
    let mut ran = 0usize;
    let mut skipped: Vec<&str> = Vec::new();
    for doc in registry::all() {
        let mut compiled_any = false;
        for kind in ['A', 'B', 'C'] {
            let (src, schema) = source(kind);
            let ctx = ParseContext {
                schema: &schema,
                tables: &[],
            };
            let mut parts = Vec::new();
            let mut formulas = Vec::new();
            for f in variants(doc.name, kind) {
                let Ok(ast) = parse(&f, &ctx) else { continue };
                let Ok(c) = compile_row(&ast, &schema, &now()) else {
                    continue;
                };
                compiled_any = true;
                formulas.push(f);
                parts.push((c.v_sql, c.e_sql, c.params));
            }
            for (fs, ps) in formulas.chunks(12).zip(parts.chunks(12)) {
                ran += fs.len();
                if let Err(err) = run_chunk(&src, ps) {
                    // Bisect so the report names the formula.
                    for (f, p) in fs.iter().zip(ps) {
                        if let Err(e1) = run_chunk(&src, std::slice::from_ref(p)) {
                            failures.push(format!(
                                "[{kind}] {f}: {}",
                                e1.chars().take(160).collect::<String>()
                            ));
                        }
                    }
                    if failures.is_empty() {
                        failures.push(format!("[{kind}] chunk {fs:?}: {err}"));
                    }
                }
            }
        }
        if !compiled_any {
            skipped.push(doc.name);
        }
    }
    eprintln!(
        "ran {ran} formulas; {} functions not compiled by the row compiler yet",
        skipped.len()
    );
    assert!(ran > 100, "the sweep ran too little: {ran}");
    assert!(
        failures.is_empty(),
        "Trino runtime errors:\n{}",
        failures.join("\n")
    );
}

// ----- targeted semantics -----

fn one(formula: &str, kind: char, where_sql: &str) -> (String, String) {
    let (src, schema) = source(kind);
    let ctx = ParseContext {
        schema: &schema,
        tables: &[],
    };
    let ast = parse(formula, &ctx).unwrap_or_else(|e| panic!("{formula}: {e}"));
    let c = compile_row(&ast, &schema, &now()).unwrap_or_else(|e| panic!("{formula}: {e}"));
    let sql = inline(
        &format!(
            "SELECT CAST({} AS VARCHAR), COALESCE({}, '') FROM ({src}) t WHERE {where_sql} LIMIT 1",
            c.v_sql, c.e_sql
        ),
        &c.params,
    );
    let rows = trino(&sql).unwrap_or_else(|e| panic!("{formula}: {e}"));
    let r = rows
        .first()
        .unwrap_or_else(|| panic!("{formula}: no row for {where_sql}"));
    // Trino prints DOUBLE as `1.0E0`; normalise numbers so assertions read naturally.
    let v = r[0]
        .parse::<f64>()
        .map(|n| format!("{n}"))
        .unwrap_or_else(|_| r[0].clone());
    (v, r.get(1).cloned().unwrap_or_default())
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn round_of_nan_and_inf_is_num_error() {
    for w in ["is_nan(t.n1)", "t.n1 = infinity()", "t.n1 = -infinity()"] {
        let (_, e) = one(
            "=ROUND([@n1],2)",
            'A',
            &format!("{w} AND t.n2 = 0 AND t.n3 = 0 AND t.\"n1__e\" IS NULL"),
        );
        assert!(e.starts_with("#NUM!"), "{w}: {e:?}");
    }
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn text_nan_and_infinity_are_value_errors() {
    for t in ["'NaN'", "'Infinity'", "'-Infinity'"] {
        let (_, e) = one(
            "=[@s1]+1",
            'B',
            &format!("t.s1 = {t} AND t.s2 = 'abc' AND t.s3 = 'abc'"),
        );
        assert!(e.starts_with("#VALUE!"), "{t}: {e:?}");
    }
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn min_max_average_ignore_blanks() {
    let w = "t.n1 IS NULL AND t.n2 = 2.5 AND t.n3 = -3.5 AND t.\"n1__e\" IS NULL";
    assert_eq!(one("=MIN([@n1],[@n2])", 'A', w).0, "2.5");
    assert_eq!(one("=MAX([@n1],[@n3])", 'A', w).0, "-3.5");
    assert_eq!(one("=AVERAGE([@n1],[@n2],[@n3])", 'A', w).0, "-0.5");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn dates_before_march_1900_use_the_excel_serial() {
    let w = |d: &str| format!("t.d = DATE '{d}' AND t.s1 = 'abc' AND t.n1 = 0 AND t.bo IS NULL");
    assert_eq!(one("=[@d]+0", 'C', &w("1900-01-01")).0, "1");
    assert_eq!(one("=[@d]+0", 'C', &w("1900-02-28")).0, "59");
    assert_eq!(one("=[@d]+0", 'C', &w("1900-03-01")).0, "61");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn text_date_of_a_number_outside_the_date_range_is_a_num_error_not_a_year() {
    for w in [
        "is_nan(t.n1)",
        "t.n1 = infinity()",
        "t.n1 = -infinity()",
        "t.n1 = DOUBLE '1e30'",
        "t.n1 = DOUBLE '-1e30'",
        "t.n1 = DOUBLE '-3.5'",
    ] {
        let (_, e) = one(
            "=TEXT([@n1],\"yyyy\")",
            'A',
            &format!("{w} AND t.n2 = 0 AND t.n3 = 0 AND t.\"n1__e\" IS NULL"),
        );
        assert!(e.starts_with("#NUM!"), "{w}: {e:?}");
    }
    let (v, e) = one(
        "=TEXT([@n1],\"yyyy\")",
        'A',
        "t.n1 = DOUBLE '2.5' AND t.n2 = 0 AND t.n3 = 0 AND t.\"n1__e\" IS NULL",
    );
    assert_eq!((v.as_str(), e.as_str()), ("1900", ""));
}

const A_ROW: &str = "t.n2 = 0 AND t.n3 = 0 AND t.\"n1__e\" IS NULL";

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn overflow_to_infinity_is_a_num_error_that_iserror_and_iferror_see() {
    let w = format!("t.n1 = DOUBLE '1e300' AND {A_ROW}");
    let (_, e) = one("=[@n1]*[@n1]", 'A', &w);
    assert!(e.starts_with("#NUM!"), "{e:?}");
    let (v, e) = one("=ISERROR([@n1]*[@n1])", 'A', &w);
    assert_eq!((v.as_str(), e.as_str()), ("true", ""));
    let (v, e) = one("=IFERROR([@n1]*[@n1],-1)", 'A', &w);
    assert_eq!((v.as_str(), e.as_str()), ("-1", ""));
    let (_, e) = one(
        "=[@n1]*10",
        'A',
        &format!("t.n1 = DOUBLE '2.5' AND {A_ROW}"),
    );
    assert_eq!(e, "");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn a_non_finite_number_has_no_text_form() {
    let (_, e) = one("=[@n1]&\"x\"", 'A', &format!("is_nan(t.n1) AND {A_ROW}"));
    assert!(e.starts_with("#NUM!"), "{e:?}");
    let (v, e) = one(
        "=[@n1]&\"x\"",
        'A',
        &format!("t.n1 = DOUBLE '2.5' AND {A_ROW}"),
    );
    assert_eq!((v.as_str(), e.as_str()), ("2.5x", ""));
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn isnumber_istext_isblank_are_false_for_an_error() {
    let w = format!("t.n1 = DOUBLE '2.5' AND {A_ROW}");
    for f in [
        "=ISNUMBER([@n1]/0)",
        "=ISBLANK([@n1]/0)",
        "=ISTEXT([@n1]/0&\"\")",
    ] {
        let (v, e) = one(f, 'A', &w);
        assert_eq!((v.as_str(), e.as_str()), ("false", ""), "{f}");
    }
    let (v, _) = one("=ISNUMBER([@n1])", 'A', &w);
    assert_eq!(v, "true");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn and_or_ignore_a_blank_logical_cell() {
    let w = "t.bo IS NULL AND t.s1 = 'abc' AND t.n1 = DOUBLE '0' AND t.\"bi\" = 0";
    let (v, _) = one("=AND([@bo],TRUE)", 'C', w);
    assert_eq!(v, "true");
    let (v, _) = one("=OR([@bo],FALSE)", 'C', w);
    assert_eq!(v, "false");
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn switch_matches_a_blank_text_with_the_empty_string_and_skips_errors_in_other_arms() {
    let blank = "t.s1 IS NULL AND t.s2 = 'abc' AND t.s3 = 'abc'";
    let (v, e) = one("=SWITCH([@s1],\"\",\"blank\",\"other\")", 'B', blank);
    assert_eq!((v.as_str(), e.as_str()), ("blank", ""));
    let (v, _) = one(
        "=SWITCH([@s1],\"x\",\"hit\",\"\",\"empty\",\"other\")",
        'B',
        "t.s1 = '' AND t.s2 = 'abc' AND t.s3 = 'abc'",
    );
    assert_eq!(v, "empty");
    // An error in an arm that is not taken does not propagate.
    let (v, e) = one(
        "=SWITCH([@n1],1,1/0,0,7)",
        'A',
        &format!("t.n1 = DOUBLE '0' AND {A_ROW}"),
    );
    assert_eq!((v.as_str(), e.as_str()), ("7", ""));
    let (_, e) = one(
        "=SWITCH([@n1],1,1/0,0,7)",
        'A',
        &format!("t.n1 = DOUBLE '2.5' AND {A_ROW}"),
    );
    assert!(e.starts_with("#N/A"), "{e:?}");
}

/// The data-tab compiler (aggregates, conditional aggregates, criteria, lookups, TEXT) over the same hostile values:
/// the whole tab query must run, whatever the cells hold.
#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn no_tab_formula_raises_a_trino_error_on_edge_values() {
    use egret_sheets_formula::{compile_tab, CalcColumnDef, Dialect, TabInput};
    let src = format!(
        "SELECT * FROM {} a CROSS JOIN {} b CROSS JOIN (VALUES (CAST(1 AS BIGINT)), (2), (3)) o(\"__ord\")",
        values1("n1", NUMS),
        values1("s1", &TEXTS[..10]),
    );
    let schema = ColumnSchema::new(vec![
        Column::new("n1", SqlType::Double),
        Column::new("s1", SqlType::Varchar),
        Column::new("__ord", SqlType::Bigint),
    ]);
    let formulas = [
        "=SUM(Sales[n1])",
        "=AVERAGE(Sales[n1],[@n1])",
        "=MIN(Sales[n1],[@n1])",
        "=MAX(Sales[s1],[@n1])",
        "=COUNT(Sales[n1],[@s1])",
        "=COUNTA(Sales[s1])",
        "=COUNTIF(Sales[s1],[@s1])",
        "=COUNTIF(Sales[n1],[@n1])",
        "=COUNTIF(Sales[n1],\">\"&[@n1])",
        "=COUNTIF(Sales[s1],\"NaN\")",
        "=COUNTIF(Sales[s1],\"*\"&[@s1]&\"*\")",
        "=SUMIFS(Sales[n1],Sales[s1],[@s1])",
        "=SUMIFS(Sales[n1],Sales[n1],\">=\"&[@n1],Sales[s1],\"<>\")",
        "=AVERAGEIFS(Sales[n1],Sales[s1],[@s1])",
        "=MINIFS(Sales[n1],Sales[s1],[@s1])",
        "=MAXIFS(Sales[n1],Sales[n1],[@n1])",
        "=TEXT([@n1],\"yyyy\")",
        "=TEXT([@n1],\"yyyy-mm-dd\")",
        "=TEXT([@n1],\"#,##0.00\")",
        "=TEXT([@s1],\"yyyy\")",
        "=[@n1]*[@n1]",
        "=[@n1]&[@s1]",
        "=XLOOKUP([@s1],Sales[s1],Sales[n1])",
        "=XLOOKUP([@n1],Sales[n1],Sales[s1],\"none\")",
        "=INDEX(Sales[n1],[@n1])",
        "=SWITCH([@s1],\"\",1,\"NaN\",2,3)",
    ];
    let mut failures = Vec::new();
    let mut ran = 0;
    for f in formulas {
        let defs = [CalcColumnDef {
            id: "c1".into(),
            name: "X".into(),
            formula: f.into(),
        }];
        let t = compile_tab(
            &TabInput {
                tab_name: "Sales",
                database: "main",
                source_sql: &src,
                schema: &schema,
                calculated: &defs,
                lookups: &[],
                now: now(),
            },
            Dialect::Trino,
        );
        if !t.broken.is_empty() {
            eprintln!("refused: {f}: {:?}", t.broken[0].error);
            continue; // refused with a plain message: not a runtime error
        }
        ran += 1;
        let sql = inline(
            &format!(
                "SELECT COUNT(CAST(\"c1__v\" AS VARCHAR)), COUNT(\"c1__e\") FROM ({}) q",
                t.sql
            ),
            &t.params,
        );
        if let Err(e) = trino(&sql) {
            failures.push(format!("{f}: {}", e.chars().take(200).collect::<String>()));
        }
    }
    assert!(ran >= 18, "the tab sweep ran too little: {ran}");
    assert!(
        failures.is_empty(),
        "Trino runtime errors:\n{}",
        failures.join("\n")
    );
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
fn an_error_cell_carries_no_value() {
    // QA B4 S4: the value next to a #NUM! was `Infinity` or a clamped date; it is NULL whenever the error is set.
    let overflow = format!("t.n1 = DOUBLE '1e300' AND {A_ROW}");
    for (f, w) in [
        ("=1e308*10", overflow.as_str()),
        ("=[@n1]*[@n1]", overflow.as_str()),
        (
            "=TEXT([@n1],\"yyyy\")",
            "t.n1 = DOUBLE '1e30' AND t.n2 = 0 AND t.n3 = 0 AND t.\"n1__e\" IS NULL",
        ),
        (
            "=TEXT([@n1],\"yyyy-mm-dd\")",
            "t.n1 = DOUBLE '-3.5' AND t.n2 = 0 AND t.n3 = 0 AND t.\"n1__e\" IS NULL",
        ),
    ] {
        let (v, e) = one(f, 'A', w);
        assert!(e.starts_with("#NUM!"), "{f}: {e:?}");
        assert_eq!(v, "", "{f}: the value beside {e:?}");
    }
    // No error, value kept.
    let (v, e) = one("=[@n1]*2", 'A', &format!("t.n1 = DOUBLE '2.5' AND {A_ROW}"));
    assert_eq!((v.as_str(), e.as_str()), ("5", ""));
}
