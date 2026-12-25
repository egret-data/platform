//! Golden runner (spec S2-14): checks the committed LibreOffice goldens without LibreOffice.
//!
//! * headers pin the LibreOffice package that `tools/sheets-golden/Dockerfile` installs;
//! * every golden row matches its readable source (`*.src.tsv`, `fixtures.json`) in order;
//! * every expected cell is well formed (15-significant-digit numbers, known errors, date serials);
//! * every row case is re-evaluated in IronCalc; a value that differs must be listed, with both values, in
//!   `tests/golden/ironcalc_diffs.tsv`, and a listed difference that went away fails as stale.
//!
//! Trino parity of the D-path cases is B4's harness (`support::trino`); see tests/golden/README.md.

mod support;

use ironcalc_base::types::{Cell as IcCell, FormulaValue};
use ironcalc_base::Model;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use support::golden::{self, Cell, RowCase, BASE_COLUMNS, EXCEL_ERRORS, LO_ERRORS};

fn dockerfile_lo_version() -> String {
    let p = golden::golden_dir().join("../../../../tools/sheets-golden/Dockerfile");
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    text.lines()
        .find_map(|l| l.strip_prefix("ARG LO_VERSION="))
        .unwrap_or_else(|| panic!("{}: no ARG LO_VERSION=", p.display()))
        .trim()
        .to_string()
}

#[test]
fn headers_pin_the_dockerfile_libreoffice() {
    let package = dockerfile_lo_version();
    // 4:26.8.3.1-0+deb13u1 -> 26.8.3.1
    let upstream = package
        .split_once(':')
        .map_or(package.as_str(), |(_, v)| v)
        .split('-')
        .next()
        .unwrap()
        .to_string();
    let want = format!(
        "libreoffice={upstream} package={package} image=egret-sheets-golden (tools/sheets-golden/Dockerfile)"
    );
    let row = golden::row_cases().header;
    let tab = golden::tab_cases().header;
    let hand = golden::hand_cases().header;
    for (file, h) in [
        ("cases.tsv", &row),
        ("tab_cases.tsv", &tab),
        ("hand.tsv", &hand),
    ] {
        assert_eq!(h.format, golden::FORMAT_LINE, "{file}: format line");
    }
    assert_eq!(row.oracle, want, "cases.tsv oracle line");
    for b in golden::batch_names() {
        let h = golden::batch_cases(&b).header;
        assert_eq!(h.format, golden::FORMAT_LINE, "{b}.tsv: format line");
        assert_eq!(h.oracle, want, "{b}.tsv oracle line");
        assert_eq!(h.columns, row.columns, "{b}.tsv columns");
    }
    assert_eq!(tab.oracle, want, "tab_cases.tsv oracle line");
    assert!(
        hand.oracle.starts_with("hand #hand"),
        "hand.tsv oracle line: {}",
        hand.oracle
    );
}

fn src_rows(name: &str, cols: usize) -> Vec<Vec<String>> {
    golden::read(name)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let r: Vec<String> = l.split('\t').map(str::to_string).collect();
            assert_eq!(r.len(), cols, "{name}: {l}");
            r
        })
        .collect()
}

/// A generated row-case file holds exactly its source's cases, in order.
fn rows_match_source(src_name: &str, gold_name: &str, gold: &[golden::RowCase]) {
    let src = src_rows(src_name, 5);
    let src_ids: Vec<&str> = src.iter().map(|r| r[0].as_str()).collect();
    let gold_ids: Vec<&str> = gold.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        gold_ids, src_ids,
        "{gold_name} ids differ from {src_name}; run `just sheets-golden`"
    );
    for (s, g) in src.iter().zip(gold) {
        let inputs: Value = serde_json::from_str(&s[4]).unwrap();
        assert_eq!(
            (s[1].as_str(), s[2].as_str(), s[3].as_str(), &inputs),
            (
                g.fns.join(",").as_str(),
                g.paths_raw.as_str(),
                g.formula.as_str(),
                &Value::Object(g.inputs.clone())
            ),
            "{}: {gold_name} is stale against {src_name}; run `just sheets-golden`",
            g.id
        );
        for k in g.inputs.keys() {
            assert!(
                BASE_COLUMNS.iter().any(|(n, _)| n == k)
                    || (k == CELLS_KEY && gold_name.starts_with("g6_")),
                "{}: unknown input column {k}",
                g.id
            );
        }
    }
}

#[test]
fn goldens_match_their_sources() {
    rows_match_source("cases.src.tsv", "cases.tsv", &golden::row_cases().cases);
    for b in golden::batch_names() {
        let gold = golden::batch_cases(&b).cases;
        rows_match_source(&format!("{b}.src.tsv"), &format!("{b}.tsv"), &gold);
        for c in &gold {
            assert_eq!(
                c.paths_raw, "S",
                "{b}.tsv: {} must be a sheet-path case",
                c.id
            );
        }
    }

    let fixtures: Value = serde_json::from_str(&golden::read("fixtures.json")).unwrap();
    let src = src_rows("tab_cases.src.tsv", 5);
    let gold = golden::tab_cases().cases;
    let src_ids: Vec<&str> = src.iter().map(|r| r[0].as_str()).collect();
    let gold_ids: Vec<&str> = gold.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        gold_ids, src_ids,
        "tab_cases.tsv ids differ from tab_cases.src.tsv; run `just sheets-golden`"
    );
    let cols: Vec<Value> = BASE_COLUMNS
        .iter()
        .map(|(n, t)| serde_json::json!([n, t]))
        .collect();
    for (s, g) in src.iter().zip(&gold) {
        assert_eq!(
            (s[1].as_str(), s[2].as_str(), s[4].as_str()),
            (
                g.fns.join(",").as_str(),
                g.paths_raw.as_str(),
                g.formula.as_str()
            ),
            "{}: tab_cases.tsv is stale against tab_cases.src.tsv",
            g.id
        );
        let rows = &fixtures["bases"][s[3].as_str()];
        assert!(rows.is_array(), "{}: unknown fixture {}", g.id, s[3]);
        assert_eq!(
            &g.tables["base"]["rows"], rows,
            "{}: base rows differ from fixtures.json",
            g.id
        );
        assert_eq!(
            g.tables["base"]["cols"],
            Value::Array(cols.clone()),
            "{}: base cols",
            g.id
        );
        assert_eq!(
            g.tables["lookups"], fixtures["lookups"],
            "{}: lookups differ from fixtures.json",
            g.id
        );
        assert_eq!(
            g.expected.len(),
            rows.as_array().unwrap().len(),
            "{}: one expected cell per base row",
            g.id
        );
    }
}

fn check_cell(id: &str, c: &Cell) -> Result<(), String> {
    match c {
        Cell::Num(v) => {
            let x: f64 = v
                .parse()
                .map_err(|_| format!("{id}: number {v:?} does not parse"))?;
            if golden::fmt15g(x) != *v {
                return Err(format!(
                    "{id}: number {v:?} is not %.15g text ({})",
                    golden::fmt15g(x)
                ));
            }
        }
        Cell::Err { code, lo } => {
            if !EXCEL_ERRORS.contains(&code.as_str()) {
                return Err(format!("{id}: unknown error {code}"));
            }
            if let Some(lo) = lo {
                if !LO_ERRORS.contains(&(lo.as_str(), code.as_str())) {
                    return Err(format!(
                        "{id}: LibreOffice error {lo} does not map to {code}"
                    ));
                }
            }
        }
        Cell::Date { iso, serial } => {
            let x: f64 = serial
                .parse()
                .map_err(|_| format!("{id}: serial {serial:?}"))?;
            if golden::fmt15g(x) != *serial {
                return Err(format!("{id}: serial {serial:?} is not %.15g text"));
            }
            let day = iso.split('T').next().unwrap();
            if golden::iso_to_serial(day) != Some(x.floor() as i64) {
                return Err(format!("{id}: date {iso} does not match serial {serial}"));
            }
        }
        Cell::Str(_) | Cell::Bool(_) | Cell::Null => {}
    }
    Ok(())
}

#[test]
fn expected_cells_are_well_formed() {
    let mut bad = Vec::new();
    let mut ids = HashSet::new();
    let row = golden::all_row_cases();
    let hand = golden::hand_cases().cases;
    for c in row.iter().chain(&hand) {
        assert!(ids.insert(c.id.clone()), "duplicate id {}", c.id);
        bad.extend(check_cell(&c.id, &c.expected).err());
    }
    for c in golden::tab_cases().cases {
        assert!(ids.insert(c.id.clone()), "duplicate id {}", c.id);
        for (i, e) in c.expected.iter().enumerate() {
            bad.extend(check_cell(&format!("{}#{i}", c.id), e).err());
        }
    }
    for h in &hand {
        assert!(h.id.starts_with("h_"), "{}: hand ids start with h_", h.id);
        let src = h.source.as_deref().unwrap_or("");
        assert!(
            src.starts_with("https://support.microsoft.com/")
                || src.starts_with("https://learn.microsoft.com/"),
            "{}: hand case needs a Microsoft source URL, got {src:?}",
            h.id
        );
        assert!(
            !h.note.as_deref().unwrap_or("").is_empty(),
            "{}: hand case needs a note",
            h.id
        );
        assert!(
            !row.iter().any(|r| r.formula == h.formula),
            "{}: {} is also a LibreOffice case; a formula has one oracle",
            h.id,
            h.formula
        );
    }
    assert!(
        bad.is_empty(),
        "malformed expected cells:\n{}",
        bad.join("\n")
    );
}

#[test]
fn spec_edge_cases_are_pinned() {
    let row = golden::row_cases().cases;
    let by_formula = |f: &str| {
        row.iter()
            .find(|c| c.formula == f)
            .unwrap_or_else(|| panic!("no case for {f}"))
            .expected
            .clone()
    };
    assert_eq!(by_formula("=SUM(0.1,0.2)"), Cell::Num("0.3".into()));
    assert_eq!(
        by_formula("=DATE(2024,2,29)"),
        Cell::Date {
            iso: "2024-02-29".into(),
            serial: "45351".into()
        }
    );
    assert_eq!(
        by_formula("=IFERROR(1/0,1/0)"),
        Cell::Err {
            code: "#DIV/0!".into(),
            lo: None
        }
    );
    assert!(golden::read("cases.tsv").contains(r##"{"t":"e","v":"#N/A"}"##));
}

// ---------------------------------------------------------------- IronCalc cross-check

/// The input key of a batch case's extra cells (see tools/sheets-golden/make_cases.py).
const CELLS_KEY: &str = "cells";

fn col_letter(i: usize) -> char {
    (b'A' + i as u8) as char
}

/// Evaluates a row case the way the generator lays it out: inputs in row 2 (A..H), formula in I2.
fn ironcalc_eval(c: &RowCase) -> Result<Cell, String> {
    let mut m = Model::new_empty("golden", "en", "UTC", "en")?;
    for (i, (name, ty)) in BASE_COLUMNS.iter().enumerate() {
        let Some(v) = c.inputs.get(*name) else {
            continue;
        };
        let text = match (*ty, v) {
            (_, Value::Null) => continue,
            ("varchar", Value::String(s)) => format!("'{s}"),
            ("date", Value::String(s)) => golden::iso_to_serial(s)
                .ok_or_else(|| format!("bad date {s}"))?
                .to_string(),
            ("boolean", Value::Bool(b)) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            ("bigint" | "double", Value::Number(n)) => n.to_string(),
            _ => {
                return Err(format!(
                    "input {name}={v} does not fit {ty} ({}{})",
                    col_letter(i),
                    2
                ))
            }
        };
        m.set_user_input(0, 2, i as i32 + 1, text)?;
    }
    // Batch cases may fill cells beside the row (`"cells":{"K1":"Name"}`), e.g. a database and its criteria.
    if let Some(cells) = c.inputs.get(CELLS_KEY).and_then(Value::as_object) {
        for (r, v) in cells {
            let (col, row) = r.split_at(1);
            let col = i32::from(col.as_bytes()[0] - b'A') + 1;
            let row: i32 = row.parse().map_err(|_| format!("bad cell {r}"))?;
            let text = match v {
                Value::Null => continue,
                Value::String(s) => format!("'{s}"),
                Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
                Value::Number(n) => n.to_string(),
                _ => return Err(format!("cell {r}={v} must be a scalar")),
            };
            m.set_user_input(0, row, col, text)?;
        }
    }
    m.set_user_input(0, 2, 9, c.a1.clone())?;
    m.evaluate();
    let ws = m.workbook.worksheet(0)?;
    let cell = ws.cell(2, 9).ok_or("formula cell missing")?;
    Ok(match &*cell {
        IcCell::CellFormula { v, .. } | IcCell::ArrayFormula { v, .. } => match v {
            FormulaValue::Number(n) => Cell::Num(golden::fmt15g(*n)),
            FormulaValue::Text(s) => Cell::Str(s.clone()),
            FormulaValue::Boolean(b) => Cell::Bool(*b),
            FormulaValue::Error { ei, .. } => Cell::Err {
                code: ei.to_string(),
                lo: None,
            },
            FormulaValue::Unevaluated => return Err("unevaluated".into()),
        },
        other => return Err(format!("unexpected cell {other:?}")),
    })
}

/// Comparable text of a cell: dates compare by serial, LibreOffice error texts are dropped.
fn key(c: &Cell) -> String {
    match c {
        Cell::Num(v) => v.clone(),
        Cell::Date { serial, .. } => serial.clone(),
        Cell::Str(s) => format!("{s:?}"),
        Cell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        Cell::Err { code, .. } => code.clone(),
        Cell::Null => "(null)".into(),
    }
}

/// IronCalc agrees with the golden only on the same `%.15g` text: no tolerance, so a difference
/// as small as float noise is listed in `ironcalc_diffs.tsv` and stays visible (plan G6 T3).
fn agrees(ironcalc: &str, golden: &str) -> bool {
    ironcalc == golden
}

#[test]
fn agreement_has_no_tolerance() {
    assert!(agrees("0.5", "0.5"));
    assert!(!agrees("0.555", "0.556"));
    assert!(!agrees("0.0977093920133816", "0.0977093920133815"));
    assert!(!agrees("1", "1.0000000001"));
}

#[test]
fn row_goldens_agree_with_ironcalc_or_are_listed() {
    // id -> (ironcalc, libreoffice)
    let mut listed: BTreeMap<String, (String, String)> = BTreeMap::new();
    for l in golden::read("ironcalc_diffs.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let f: Vec<&str> = l.split('\t').collect();
        assert_eq!(f.len(), 3, "ironcalc_diffs.tsv: {l}");
        assert!(
            listed
                .insert(f[0].into(), (f[1].into(), f[2].into()))
                .is_none(),
            "ironcalc_diffs.tsv: duplicate {}",
            f[0]
        );
    }
    let mut unlisted = Vec::new();
    let mut stale = Vec::new();
    let mut seen = HashSet::new();
    // Sheet-path hand cases (Microsoft's documented value) are held to the same check: IronCalc is the
    // sheet engine, so a hand case it disagrees with is listed like any other difference.
    let hand = golden::hand_cases()
        .cases
        .into_iter()
        .filter(|c| c.paths.sheet);
    for c in golden::all_row_cases().into_iter().chain(hand) {
        let lo = key(&c.expected);
        let ic = match ironcalc_eval(&c) {
            Ok(cell) => key(&cell),
            Err(e) => format!("(ironcalc: {e})"),
        };
        match listed.get(&c.id) {
            None if !agrees(&ic, &lo) => unlisted.push(format!("{}\t{ic}\t{lo}", c.id)),
            None => {}
            Some((li, ll)) => {
                seen.insert(c.id.clone());
                if (li, ll) != (&ic, &lo) {
                    stale.push(format!(
                        "{}: listed ironcalc={li} libreoffice={ll}, now ironcalc={ic} libreoffice={lo}",
                        c.id
                    ));
                }
            }
        }
    }
    let missing: Vec<&String> = listed.keys().filter(|k| !seen.contains(*k)).collect();
    assert!(
        unlisted.is_empty() && stale.is_empty() && missing.is_empty(),
        "IronCalc vs golden:\nunlisted differences (id, ironcalc, libreoffice):\n{}\nstale entries:\n{}\nlisted ids with no case: {missing:?}",
        unlisted.join("\n"),
        stale.join("\n")
    );
}
