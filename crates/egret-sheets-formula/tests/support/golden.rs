//! Loader for the formula goldens in `tests/golden/` (format v1, see `tests/golden/README.md`).
//! Shared by the golden runner, the coverage test and later harnesses (B4 Trino parity, B6 IronCalc).
#![allow(dead_code)]

use serde_json::{Map, Value};
use std::fs;
use std::path::PathBuf;

pub const FORMAT_LINE: &str =
    "# egret-sheets formula goldens, format v1; see tests/golden/README.md";

/// Excel error codes a golden may hold.
pub const EXCEL_ERRORS: &[&str] = &[
    "#DIV/0!", "#N/A", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#NULL!",
];

/// LibreOffice-only error texts the generator maps to Excel codes (`"lo"` field).
pub const LO_ERRORS: &[(&str, &str)] = &[
    ("Err:502", "#VALUE!"),
    ("Err:504", "#VALUE!"),
    ("Err:511", "#VALUE!"),
    ("Err:523", "#NUM!"),
];

/// Base table columns of every row case and tab case, in A..H order.
pub const BASE_COLUMNS: &[(&str, &str)] = &[
    ("Region", "varchar"),
    ("Note", "varchar"),
    ("Qty", "bigint"),
    ("Price", "double"),
    ("Revenue", "double"),
    ("Day", "date"),
    ("Crit", "varchar"),
    ("Flag", "boolean"),
];

pub fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

pub fn read(name: &str) -> String {
    let p = golden_dir().join(name);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// Number as `%.15g` text, exactly as stored.
    Num(String),
    Str(String),
    Bool(bool),
    Err {
        code: String,
        lo: Option<String>,
    },
    /// ISO date or datetime plus the 1900-system serial as `%.15g` text.
    Date {
        iso: String,
        serial: String,
    },
    Null,
}

impl Cell {
    pub fn parse(v: &Value) -> Result<Cell, String> {
        let o = v
            .as_object()
            .ok_or_else(|| format!("cell is not an object: {v}"))?;
        let t = o
            .get("t")
            .and_then(Value::as_str)
            .ok_or("cell has no \"t\"")?;
        let s = |k: &str| -> Result<String, String> {
            o.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| format!("cell {v}: \"{k}\" must be a string"))
        };
        let allowed: &[&str] = match t {
            "n" | "s" | "b" => &["t", "v"],
            "e" => &["t", "v", "lo"],
            "d" => &["t", "v", "serial"],
            "null" => &["t"],
            _ => return Err(format!("unknown cell type {t:?} in {v}")),
        };
        if let Some(k) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
            return Err(format!("cell {v}: unexpected key {k:?}"));
        }
        Ok(match t {
            "n" => Cell::Num(s("v")?),
            "s" => Cell::Str(s("v")?),
            "b" => Cell::Bool(
                o.get("v")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| format!("cell {v}: \"v\" must be a bool"))?,
            ),
            "e" => Cell::Err {
                code: s("v")?,
                lo: o.get("lo").map(|_| s("lo")).transpose()?,
            },
            "d" => Cell::Date {
                iso: s("v")?,
                serial: s("serial")?,
            },
            _ => Cell::Null,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paths {
    pub data: bool,
    pub sheet: bool,
}

impl Paths {
    pub fn parse(s: &str) -> Result<Paths, String> {
        match s {
            "D" => Ok(Paths {
                data: true,
                sheet: false,
            }),
            "S" => Ok(Paths {
                data: false,
                sheet: true,
            }),
            "DS" => Ok(Paths {
                data: true,
                sheet: true,
            }),
            _ => Err(format!("paths must be D, S or DS, got {s:?}")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Header {
    pub format: String,
    pub oracle: String,
    pub columns: Vec<String>,
}

/// One golden row: a formula evaluated once, with the base columns of row 2 set from `inputs`.
#[derive(Debug, Clone)]
pub struct RowCase {
    pub line: usize,
    pub id: String,
    pub fns: Vec<String>,
    pub paths_raw: String,
    pub paths: Paths,
    pub formula: String,
    pub a1: String,
    pub inputs: Map<String, Value>,
    pub expected: Cell,
    /// hand.tsv only.
    pub source: Option<String>,
    pub note: Option<String>,
}

/// One golden tab case: a calc column over a whole base table, one expected cell per base row.
#[derive(Debug, Clone)]
pub struct TabCase {
    pub line: usize,
    pub id: String,
    pub fns: Vec<String>,
    pub paths_raw: String,
    pub paths: Paths,
    pub formula: String,
    pub a1: String,
    /// `{"base":{"name","cols":[[name,type]..],"rows":[[..]..]},"lookups":[{"name","cols","rows"}..]}`
    pub tables: Value,
    pub expected: Vec<Cell>,
}

pub struct Golden<T> {
    pub header: Header,
    pub cases: Vec<T>,
}

/// Data lines as (1-based line number, tab-separated fields).
type DataLines = Vec<(usize, Vec<String>)>;

fn split_header(text: &str, file: &str) -> Result<(Header, DataLines), String> {
    let mut comments = Vec::new();
    let mut rows = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(c) = line.strip_prefix('#') {
            if !rows.is_empty() {
                return Err(format!("{file}:{}: comment after data", i + 1));
            }
            comments.push(format!("#{c}"));
        } else if line.is_empty() {
            return Err(format!("{file}:{}: empty line", i + 1));
        } else {
            rows.push((i + 1, line.split('\t').map(str::to_string).collect()));
        }
    }
    if comments.len() != 3 {
        return Err(format!(
            "{file}: expected 3 header lines, got {}",
            comments.len()
        ));
    }
    let oracle = comments[1]
        .strip_prefix("# oracle: ")
        .ok_or_else(|| format!("{file}: line 2 must start with \"# oracle: \""))?;
    let columns = comments[2]
        .strip_prefix("# columns: ")
        .ok_or_else(|| format!("{file}: line 3 must start with \"# columns: \""))?;
    Ok((
        Header {
            format: comments[0].clone(),
            oracle: oracle.to_string(),
            columns: columns.split('\t').map(str::to_string).collect(),
        },
        rows,
    ))
}

fn fns(s: &str) -> Vec<String> {
    s.split(',').map(str::to_string).collect()
}

fn json(s: &str, file: &str, line: usize) -> Result<Value, String> {
    serde_json::from_str(s).map_err(|e| format!("{file}:{line}: bad JSON {s:?}: {e}"))
}

const ROW_COLUMNS: &[&str] = &["id", "fn", "paths", "formula", "a1", "inputs", "expected"];
const HAND_COLUMNS: &[&str] = &[
    "id", "fn", "paths", "formula", "a1", "inputs", "expected", "source", "note",
];
const TAB_COLUMNS: &[&str] = &["id", "fn", "paths", "formula", "a1", "tables", "expected"];

fn parse_rows(file: &str, cols: &[&str]) -> Result<Golden<RowCase>, String> {
    let (header, rows) = split_header(&read(file), file)?;
    if header.columns != cols {
        return Err(format!(
            "{file}: columns {:?}, want {cols:?}",
            header.columns
        ));
    }
    let mut cases = Vec::new();
    for (line, r) in rows {
        if r.len() != cols.len() {
            return Err(format!(
                "{file}:{line}: {} fields, want {}",
                r.len(),
                cols.len()
            ));
        }
        let at = |e: String| format!("{file}:{line} ({}): {e}", r[0]);
        let inputs = match json(&r[5], file, line)? {
            Value::Object(m) => m,
            v => return Err(at(format!("inputs must be an object, got {v}"))),
        };
        cases.push(RowCase {
            line,
            id: r[0].clone(),
            fns: fns(&r[1]),
            paths_raw: r[2].clone(),
            paths: Paths::parse(&r[2]).map_err(at)?,
            formula: r[3].clone(),
            a1: r[4].clone(),
            inputs,
            expected: Cell::parse(&json(&r[6], file, line)?).map_err(at)?,
            source: r.get(7).cloned(),
            note: r.get(8).cloned(),
        });
    }
    Ok(Golden { header, cases })
}

pub fn row_cases() -> Golden<RowCase> {
    parse_rows("cases.tsv", ROW_COLUMNS).unwrap_or_else(|e| panic!("{e}"))
}

/// Per-batch sheet-path row-case files (`g6_<name>.src.tsv` and its generated `g6_<name>.tsv`,
/// G6 T3), by name, without the extension.
pub fn batch_names() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(golden_dir())
        .expect("read the golden dir")
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            name.strip_prefix("g6_")?.strip_suffix(".src.tsv")?;
            Some(name.trim_end_matches(".src.tsv").to_string())
        })
        .collect();
    names.sort();
    names
}

/// The generated row cases of one batch (`<name>.tsv`).
pub fn batch_cases(name: &str) -> Golden<RowCase> {
    parse_rows(&format!("{name}.tsv"), ROW_COLUMNS).unwrap_or_else(|e| panic!("{e}"))
}

/// Every LibreOffice row case: `cases.tsv`, then each batch file in name order.
pub fn all_row_cases() -> Vec<RowCase> {
    let mut all = row_cases().cases;
    for b in batch_names() {
        all.extend(batch_cases(&b).cases);
    }
    all
}

pub fn hand_cases() -> Golden<RowCase> {
    parse_rows("hand.tsv", HAND_COLUMNS).unwrap_or_else(|e| panic!("{e}"))
}

pub fn tab_cases() -> Golden<TabCase> {
    let file = "tab_cases.tsv";
    let go = || -> Result<Golden<TabCase>, String> {
        let (header, rows) = split_header(&read(file), file)?;
        if header.columns != TAB_COLUMNS {
            return Err(format!("{file}: columns {:?}", header.columns));
        }
        let mut cases = Vec::new();
        for (line, r) in rows {
            if r.len() != TAB_COLUMNS.len() {
                return Err(format!("{file}:{line}: {} fields", r.len()));
            }
            let at = |e: String| format!("{file}:{line} ({}): {e}", r[0]);
            let expected = match json(&r[6], file, line)? {
                Value::Array(a) => a
                    .iter()
                    .map(Cell::parse)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(at)?,
                v => return Err(at(format!("expected must be an array, got {v}"))),
            };
            cases.push(TabCase {
                line,
                id: r[0].clone(),
                fns: fns(&r[1]),
                paths_raw: r[2].clone(),
                paths: Paths::parse(&r[2]).map_err(at)?,
                formula: r[3].clone(),
                a1: r[4].clone(),
                tables: json(&r[5], file, line)?,
                expected,
            });
        }
        Ok(Golden { header, cases })
    };
    go().unwrap_or_else(|e| panic!("{e}"))
}

/// Python's `"%.15g" % x`, the number text the generator writes (`-0` becomes `0`).
pub fn fmt15g(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    if !x.is_finite() {
        return format!("{x}");
    }
    let e = format!("{x:.14e}");
    let (mant, exp) = e.split_once('e').expect("exponent");
    let exp: i32 = exp.parse().expect("exponent digits");
    let trim = |s: String| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    };
    if (-4..15).contains(&exp) {
        let decimals = (14 - exp) as usize;
        trim(format!("{x:.decimals$}"))
    } else {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mant.to_string()), exp.abs())
    }
}

/// Days since 1899-12-30 (the Excel 1900 system from 1900-03-01 on).
pub fn iso_to_serial(s: &str) -> Option<i64> {
    let mut it = s.splitn(3, '-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let serial = days_from_civil(y, m, d) - days_from_civil(1899, 12, 30);
    (serial_to_iso(serial) == s).then_some(serial)
}

pub fn serial_to_iso(serial: i64) -> String {
    let (y, m, d) = civil_from_days(days_from_civil(1899, 12, 30) + serial);
    format!("{y:04}-{m:02}-{d:02}")
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}
