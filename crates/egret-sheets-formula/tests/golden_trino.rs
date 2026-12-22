//! Trino parity of the formula goldens (spec S2-14): every `D`/`DS` golden is compiled by `compile_tab` and run on a
//! real Trino, and the result must equal the LibreOffice (or hand) expectation.
//!
//! `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1 cargo test -p egret-sheets-formula --test golden_trino -- --ignored`
//! (or `EGRET_TRINO_URL`, see `tests/support/trino.rs`). Without Trino the ignored test reports SKIPPED and fails,
//! never passes silently.
//!
//! * row case: a one-row base from `inputs` (missing column = NULL), the formula as a calc column;
//! * tab case: base and lookups from `tables` as `VALUES` relations, one result per base row;
//! * compare by cell type: numbers by `%.15g`, dates by ISO text (a date against a plain serial compares the
//!   serial), errors by code (`lo` ignored), text byte for byte, blank as NULL.
//!
//! A case where Trino differs from the oracle must be fixed in the compiler or listed in `KNOWN_DIFFS` with a reason;
//! a listed case that now agrees fails as stale.

mod support;

use egret_sheets_formula::{
    compile_tab, CalcColumnDef, Column, ColumnSchema, Dialect, LookupTabInput, NowContext,
    SqlParam, SqlType, TabInput,
};
use serde_json::Value;
use support::golden::{self, Cell};
use support::trino::{self, Trino};

/// Cases where Trino and the golden differ on purpose: (case id, reason, what Trino gives). The pinned value is
/// part of the entry: a changed wrong answer fails as stale instead of hiding behind the id.
const KNOWN_DIFFS: &[(&str, &str, &str)] = &[
    ("iferror_05", "IFERROR/IFNA/SWITCH with a number result on one side and text on the other is refused: a data-tab column has one type", "could not compile"),
    ("switch_05", "IFERROR/IFNA/SWITCH with a number result on one side and text on the other is refused: a data-tab column has one type", "could not compile"),
    ("iserror_08", "IFERROR/IFNA/SWITCH with a number result on one side and text on the other is refused: a data-tab column has one type", "could not compile"),
    ("isna_08", "IFERROR/IFNA/SWITCH with a number result on one side and text on the other is refused: a data-tab column has one type", "could not compile"),
    ("ifna_01", "inline array literals ({..}) are not supported on data tabs; the same lookups are covered by the t_xlookup/t_index tab cases", "could not compile"),
    ("ifna_07", "inline array literals ({..}) are not supported on data tabs; the same lookups are covered by the t_xlookup/t_index tab cases", "could not compile"),
    ("ifna_08", "inline array literals ({..}) are not supported on data tabs; the same lookups are covered by the t_xlookup/t_index tab cases", "could not compile"),
    ("ifna_09", "inline array literals ({..}) are not supported on data tabs; the same lookups are covered by the t_xlookup/t_index tab cases", "could not compile"),
    ("iserror_02", "inline array literals ({..}) are not supported on data tabs; the same lookups are covered by the t_xlookup/t_index tab cases", "could not compile"),
    ("isna_02", "inline array literals ({..}) are not supported on data tabs; the same lookups are covered by the t_xlookup/t_index tab cases", "could not compile"),
    ("sum_04", "Excel aggregates ignore text that comes from a cell reference, the data-tab compiler returns #VALUE!; follow-up", "Err(\"#VALUE!\")"),
    ("average_04", "Excel aggregates ignore text that comes from a cell reference, the data-tab compiler returns #VALUE!; follow-up", "Err(\"#VALUE!\")"),
    ("min_04", "Excel aggregates ignore text that comes from a cell reference, the data-tab compiler returns #VALUE!; follow-up", "Err(\"#VALUE!\")"),
    ("max_04", "Excel aggregates ignore text that comes from a cell reference, the data-tab compiler returns #VALUE!; follow-up", "Err(\"#VALUE!\")"),
    ("count_04", "COUNT: Excel counts a text literal that parses as a number and skips error arguments; the data-tab compiler does the opposite; follow-up", "Num(1.0)"),
    ("count_06", "COUNT: Excel counts a text literal that parses as a number and skips error arguments; the data-tab compiler does the opposite; follow-up", "Num(2.0)"),
    ("if_10", "IF without the else branch: Excel returns FALSE, a data-tab column has one type so the compiler returns blank (known difference)", "Null"),
    ("iferror_09", "IFERROR/IFNA pass a blank value through; Excel turns a blank cell into 0 or empty text; follow-up", "Null"),
    ("ifna_04", "IFERROR/IFNA pass a blank value through; Excel turns a blank cell into 0 or empty text; follow-up", "Null"),
    ("text_11", "TEXT of a text value returns the text in Excel; the data-tab compiler returns #VALUE!; follow-up", "Err(\"#VALUE!\")"),
    ("year_04", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("year_05", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("year_10", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("year_11", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("month_04", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("month_05", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("month_10", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("month_11", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("day_04", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("day_05", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("day_10", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
    ("day_11", "YEAR/MONTH/DAY of date+number, a date text or a serial number: the data-tab compiler accepts DATE columns only; follow-up", "Err(\"#VALUE!\")"),
];

/// Functions the data-tab compiler does not compile yet (it says "Egret does not support X yet"). Their goldens are
/// kept so the day a function lands this harness starts checking it; until then the cases are accepted. An entry
/// with no failing case is stale and fails.
const NOT_COMPILED_YET: &[&str] = &[
    "DATE",
    "WEEKDAY",
    "VALUE",
    "FIND",
    "SEARCH",
    "EOMONTH",
    "DATEDIF",
    "SUBSTITUTE",
    "DAYS",
    "EDATE",
    "PROPER",
    "TEXTJOIN",
];

// ----------------------------------------------------------------------------------------------------------------
// Result cell and comparison
// ----------------------------------------------------------------------------------------------------------------

/// What Trino returned for one cell, typed by the compiled column.
#[derive(Debug, Clone, PartialEq)]
enum Got {
    Null,
    Err(String),
    Num(f64),
    Str(String),
    Bool(bool),
    /// SQL DATE (`YYYY-MM-DD`) or TIMESTAMP (`YYYY-MM-DD HH:MM:SS[.fff]`) text.
    Date(String),
}

fn serial_of_iso(iso: &str) -> Option<i64> {
    golden::iso_to_serial(iso.get(..10)?)
}

/// `None` when they agree, otherwise why not.
fn compare(expected: &Cell, got: &Got) -> Option<String> {
    let bad = || Some(format!("expected {expected:?}, Trino gave {got:?}"));
    match (expected, got) {
        (Cell::Null, Got::Null) => None,
        (Cell::Err { code, .. }, Got::Err(c)) => {
            (code == c).then_some(()).map_or_else(bad, |_| None)
        }
        (Cell::Num(s), Got::Num(x)) => (golden::fmt15g(*x) == *s)
            .then_some(())
            .map_or_else(bad, |_| None),
        (Cell::Str(s), Got::Str(x)) => (s == x).then_some(()).map_or_else(bad, |_| None),
        (Cell::Bool(a), Got::Bool(b)) => (a == b).then_some(()).map_or_else(bad, |_| None),
        (Cell::Date { iso, .. }, Got::Date(d)) => {
            let want = iso.replace('T', " ");
            // A SQL DATE has no time part; the golden shows `YYYY-MM-DD` for it too.
            let ok = if want.len() == 10 {
                d.get(..10) == Some(want.as_str())
            } else {
                d.starts_with(&want)
            };
            ok.then_some(()).map_or_else(bad, |_| None)
        }
        // EDATE/EOMONTH-style: the golden is a plain serial, SQL gives a DATE (and the other way round).
        (Cell::Num(s), Got::Date(d)) => (serial_of_iso(d).map(|n| n.to_string())
            == Some(s.clone()))
        .then_some(())
        .map_or_else(bad, |_| None),
        (Cell::Date { serial, .. }, Got::Num(x)) => (golden::fmt15g(*x) == *serial)
            .then_some(())
            .map_or_else(bad, |_| None),
        _ => bad(),
    }
}

#[test]
fn compare_accepts_equal_cells_and_rejects_every_kind_of_difference() {
    let n = |s: &str| Cell::Num(s.into());
    assert_eq!(compare(&n("1.5"), &Got::Num(1.5)), None);
    assert!(compare(&n("1.5"), &Got::Num(1.6)).is_some());
    assert_eq!(compare(&n("0.3"), &Got::Num(0.1 + 0.2)), None);
    assert!(compare(&Cell::Str("a".into()), &Got::Str("b".into())).is_some());
    assert!(compare(&Cell::Bool(true), &Got::Bool(false)).is_some());
    let e = |c: &str| Cell::Err {
        code: c.into(),
        lo: None,
    };
    assert_eq!(compare(&e("#N/A"), &Got::Err("#N/A".into())), None);
    assert!(compare(&e("#N/A"), &Got::Err("#VALUE!".into())).is_some());
    assert!(compare(&e("#N/A"), &Got::Num(1.0)).is_some());
    assert!(compare(&Cell::Null, &Got::Str(String::new())).is_some());
    let d = Cell::Date {
        iso: "2024-02-29".into(),
        serial: "45351".into(),
    };
    assert_eq!(compare(&d, &Got::Date("2024-02-29".into())), None);
    assert!(compare(&d, &Got::Date("2024-03-01".into())).is_some());
    assert_eq!(compare(&n("45351"), &Got::Date("2024-02-29".into())), None);
}

// ----------------------------------------------------------------------------------------------------------------
// Sources
// ----------------------------------------------------------------------------------------------------------------

fn sql_type(name: &str) -> SqlType {
    match name {
        "varchar" => SqlType::Varchar,
        "bigint" => SqlType::Bigint,
        "double" => SqlType::Double,
        "date" => SqlType::Date,
        "boolean" => SqlType::Boolean,
        other => panic!("golden column type {other:?} is not handled by the harness"),
    }
}

fn literal(ty: SqlType, v: &Value) -> String {
    if v.is_null() {
        return format!("CAST(NULL AS {})", ty.sql_name());
    }
    match (ty, v) {
        (SqlType::Varchar, Value::String(s)) => format!("'{}'", s.replace('\'', "''")),
        (SqlType::Bigint, Value::Number(n)) => format!("CAST({n} AS BIGINT)"),
        (SqlType::Double, Value::Number(n)) => format!("DOUBLE '{n}'"),
        (SqlType::Date, Value::String(s)) => format!("DATE '{s}'"),
        (SqlType::Boolean, Value::Bool(b)) => b.to_string(),
        _ => panic!("value {v} does not fit {ty:?}"),
    }
}

struct Table {
    name: String,
    schema: ColumnSchema,
    source_sql: String,
}

fn table(name: &str, cols: &[(String, String)], rows: &[Vec<Value>]) -> Table {
    let types: Vec<SqlType> = cols.iter().map(|(_, t)| sql_type(t)).collect();
    let mut names: Vec<String> = cols
        .iter()
        .map(|(n, _)| format!("\"{}\"", n.replace('"', "\"\"")))
        .collect();
    names.push("\"__ord\"".into());
    let values: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mut cells: Vec<String> =
                r.iter().zip(&types).map(|(v, t)| literal(*t, v)).collect();
            cells.push(format!("CAST({} AS BIGINT)", i + 1));
            format!("({})", cells.join(", "))
        })
        .collect();
    assert!(!values.is_empty(), "{name}: a golden table has no rows");
    Table {
        name: name.to_string(),
        schema: ColumnSchema::new(
            cols.iter()
                .zip(&types)
                .map(|((n, _), t)| Column::new(n.clone(), *t))
                .collect(),
        ),
        source_sql: format!(
            "SELECT * FROM (VALUES {}) x({})",
            values.join(", "),
            names.join(", ")
        ),
    }
}

fn cols_of(v: &Value) -> Vec<(String, String)> {
    v.as_array()
        .expect("cols")
        .iter()
        .map(|c| {
            (
                c[0].as_str().expect("col name").to_string(),
                c[1].as_str().expect("col type").to_string(),
            )
        })
        .collect()
}

fn table_of(v: &Value) -> Table {
    let rows: Vec<Vec<Value>> = v["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r.as_array().expect("row").clone())
        .collect();
    table(
        v["name"].as_str().expect("name"),
        &cols_of(&v["cols"]),
        &rows,
    )
}

fn base_cols() -> Vec<(String, String)> {
    golden::BASE_COLUMNS
        .iter()
        .map(|(n, t)| (n.to_string(), t.to_string()))
        .collect()
}

// ----------------------------------------------------------------------------------------------------------------
// Compile and run
// ----------------------------------------------------------------------------------------------------------------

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

/// One golden compiled to a query returning `(id, __ord, v_is_null, hex(v), hex(e))` per base row.
struct Job {
    id: String,
    formula: String,
    ty: SqlType,
    select: String,
    expected: Vec<Cell>,
}

fn compile_job(
    id: &str,
    formula: &str,
    base: &Table,
    lookups: &[Table],
    expected: Vec<Cell>,
) -> Result<Job, String> {
    let defs = [CalcColumnDef {
        id: "c1".into(),
        name: "X".into(),
        formula: formula.into(),
    }];
    let lk: Vec<LookupTabInput> = lookups
        .iter()
        .map(|l| LookupTabInput {
            name: &l.name,
            source_sql: &l.source_sql,
            schema: &l.schema,
            database: "main",
        })
        .collect();
    let t = compile_tab(
        &TabInput {
            tab_name: &base.name,
            database: "main",
            source_sql: &base.source_sql,
            schema: &base.schema,
            calculated: &defs,
            lookups: &lk,
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
    );
    if let Some(b) = t.broken.first() {
        return Err(format!("compile: {}", b.error));
    }
    let col = &t.columns[0];
    let select = format!(
        "SELECT '{id}' AS id, \"__ord\", \"{v}\" IS NULL AS vn, to_hex(to_utf8(COALESCE(CAST(\"{v}\" AS VARCHAR), ''))) AS vh, \
         to_hex(to_utf8(COALESCE(\"{e}\", ''))) AS eh FROM ({sql})",
        v = col.v_alias,
        e = col.e_alias,
        sql = inline(&t.sql, &t.params)
    );
    Ok(Job {
        id: id.to_string(),
        formula: formula.to_string(),
        ty: col.ty,
        select,
        expected,
    })
}

fn unhex(h: &str) -> String {
    let b: Vec<u8> = (0..h.len() / 2)
        .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).expect("hex"))
        .collect();
    String::from_utf8(b).expect("utf8")
}

fn got(ty: SqlType, vn: &str, vh: &str, eh: &str) -> Got {
    let e = unhex(eh);
    if !e.is_empty() {
        return Got::Err(e.split('|').next().unwrap_or("").to_string());
    }
    if vn == "true" {
        return Got::Null;
    }
    let v = unhex(vh);
    match ty {
        SqlType::Bigint | SqlType::Double | SqlType::Decimal { .. } => {
            Got::Num(v.parse().unwrap_or_else(|_| panic!("number {v:?}")))
        }
        SqlType::Varchar => Got::Str(v),
        SqlType::Boolean => Got::Bool(v == "true"),
        SqlType::Date | SqlType::Timestamp => Got::Date(v),
    }
}

type Results = std::collections::BTreeMap<String, Vec<Got>>;

const MAX_QUERY_BYTES: usize = 100_000;

/// Runs the jobs in unioned chunks; a chunk that fails is retried per job so the failing formula is named.
fn run(trino: &Trino, jobs: &[Job]) -> (Results, Vec<(String, String)>) {
    let mut results = std::collections::BTreeMap::new();
    let mut failed = Vec::new();
    let mut chunk: Vec<&Job> = Vec::new();
    let mut size = 0;
    let flush =
        |chunk: &mut Vec<&Job>, results: &mut Results, failed: &mut Vec<(String, String)>| {
            if chunk.is_empty() {
                return;
            }
            let attempt = |js: &[&Job]| -> Result<Vec<Vec<String>>, String> {
                let sql = js
                    .iter()
                    .map(|j| j.select.as_str())
                    .collect::<Vec<_>>()
                    .join(" UNION ALL ");
                trino.query(&format!("SELECT * FROM ({sql}) ORDER BY 1, 2"))
            };
            let first_line = |e: String| {
                e.lines()
                    .find(|l| !l.contains("JAVA_TOOL_OPTIONS") && !l.trim().is_empty())
                    .unwrap_or("")
                    .to_string()
            };
            let rows: Vec<Vec<String>> = match attempt(chunk) {
                Ok(r) => r,
                Err(_) if chunk.len() > 1 => {
                    let mut all = Vec::new();
                    for j in chunk.iter() {
                        match attempt(std::slice::from_ref(j)) {
                            Ok(mut r) => all.append(&mut r),
                            Err(e) => failed.push((j.id.clone(), first_line(e))),
                        }
                    }
                    all
                }
                Err(e) => {
                    failed.push((chunk[0].id.clone(), first_line(e)));
                    Vec::new()
                }
            };
            for r in rows {
                let job = chunk.iter().find(|j| j.id == r[0]).expect("job of row");
                results
                    .entry(job.id.clone())
                    .or_default()
                    .push(got(job.ty, &r[2], &r[3], &r[4]));
            }
            chunk.clear();
        };
    for j in jobs {
        if size + j.select.len() > MAX_QUERY_BYTES {
            flush(&mut chunk, &mut results, &mut failed);
            size = 0;
        }
        size += j.select.len();
        chunk.push(j);
    }
    flush(&mut chunk, &mut results, &mut failed);
    (results, failed)
}

// ----------------------------------------------------------------------------------------------------------------
// The test
// ----------------------------------------------------------------------------------------------------------------

fn build_jobs() -> (Vec<Job>, Vec<String>) {
    let mut jobs = Vec::new();
    let mut compile_failures = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut push = |r: Result<Job, String>, id: &str, formula: &str| match r {
        Ok(j) => jobs.push(j),
        Err(e) => compile_failures.push(format!("{id}: {formula}: {e}")),
    };

    for c in golden::row_cases()
        .cases
        .iter()
        .chain(&golden::hand_cases().cases)
    {
        if !c.paths.data {
            continue;
        }
        assert!(seen.insert(c.id.clone()), "duplicate id {}", c.id);
        let cols = base_cols();
        let row: Vec<Value> = golden::BASE_COLUMNS
            .iter()
            .map(|(n, _)| c.inputs.get(*n).cloned().unwrap_or(Value::Null))
            .collect();
        let base = table("Sales", &cols, &[row]);
        let r = compile_job(&c.id, &c.formula, &base, &[], vec![c.expected.clone()]);
        push(r, &c.id, &c.formula);
    }
    for c in golden::tab_cases().cases {
        if !c.paths.data {
            continue;
        }
        assert!(seen.insert(c.id.clone()), "duplicate id {}", c.id);
        let base = table_of(&c.tables["base"]);
        let lookups: Vec<Table> = c.tables["lookups"]
            .as_array()
            .map(|a| a.iter().map(table_of).collect())
            .unwrap_or_default();
        let r = compile_job(&c.id, &c.formula, &base, &lookups, c.expected.clone());
        push(r, &c.id, &c.formula);
    }
    (jobs, compile_failures)
}

#[test]
#[ignore = "needs EGRET_TRINO_CONTAINER or EGRET_TRINO_URL"]
fn every_data_golden_agrees_with_trino() {
    let trino = match Trino::from_env() {
        Ok(t) => t,
        Err(why) => {
            trino::skip("every_data_golden_agrees_with_trino", &why);
            panic!("no Trino configured: {why}");
        }
    };
    let (jobs, compile_failures) = build_jobs();
    let (results, run_failures) = run(&trino, &jobs);

    let known = |id: &str| KNOWN_DIFFS.iter().any(|(k, _, _)| *k == id);
    let mut unexpected = Vec::new();
    let mut agreed_but_listed = Vec::new();
    let mut listed_seen = std::collections::BTreeSet::new();

    let mut check = |id: &str, formula: &str, problem: Option<String>| {
        match (problem, known(id)) {
            (Some(p), false) => unexpected.push(format!("{id}: {formula}: {p}")),
            (Some(p), true) => {
                listed_seen.insert(id.to_string());
                let pin = KNOWN_DIFFS
                    .iter()
                    .find(|(k, _, _)| *k == id)
                    .map_or("", |d| d.2);
                if !p.ends_with(pin) {
                    unexpected.push(format!(
                        "{id}: {formula}: the listed wrong answer ({pin}) changed: {p}"
                    ));
                }
            }
            (None, true) => agreed_but_listed.push(id.to_string()),
            (None, false) => {}
        };
    };
    let mut not_yet_seen = std::collections::BTreeSet::new();
    for f in &compile_failures {
        let id = f.split(':').next().unwrap_or("");
        let fnname = f
            .split("Egret does not support ")
            .nth(1)
            .and_then(|r| r.split(" yet").next());
        match fnname {
            Some(n) if NOT_COMPILED_YET.contains(&n) => {
                not_yet_seen.insert(n.to_string());
            }
            _ => check(id, f, Some("could not compile".into())),
        }
    }
    let stale_not_yet: Vec<&&str> = NOT_COMPILED_YET
        .iter()
        .filter(|n| !not_yet_seen.contains(**n))
        .collect();
    for (id, why) in &run_failures {
        let formula = jobs
            .iter()
            .find(|j| j.id == *id)
            .map_or("", |j| j.formula.as_str());
        check(id, formula, Some(format!("Trino raised: {why}")));
    }
    let failed_ids: std::collections::BTreeSet<&String> =
        run_failures.iter().map(|(i, _)| i).collect();
    for j in &jobs {
        if failed_ids.contains(&j.id) {
            continue;
        }
        let g = results.get(&j.id).map(Vec::as_slice).unwrap_or(&[]);
        let problem = if g.len() != j.expected.len() {
            Some(format!("{} rows, want {}", g.len(), j.expected.len()))
        } else {
            j.expected
                .iter()
                .zip(g)
                .enumerate()
                .find_map(|(i, (e, a))| compare(e, a).map(|p| format!("row {}: {p}", i + 1)))
        };
        check(&j.id, &j.formula, problem);
    }

    eprintln!(
        "{} data goldens ran ({} compile failures, {} Trino failures, {} listed differences)",
        jobs.len() + compile_failures.len(),
        compile_failures.len(),
        run_failures.len(),
        listed_seen.len()
    );
    assert!(
        jobs.len() > 100,
        "the harness ran too few cases: {}",
        jobs.len()
    );
    assert!(
        stale_not_yet.is_empty(),
        "listed in NOT_COMPILED_YET but no case fails to compile (remove them): {stale_not_yet:?}"
    );
    assert!(
        agreed_but_listed.is_empty(),
        "listed in KNOWN_DIFFS but now agree (remove them): {agreed_but_listed:?}"
    );
    assert!(
        unexpected.is_empty(),
        "{} goldens differ from Trino:\n{}",
        unexpected.len(),
        unexpected.join("\n")
    );
}
