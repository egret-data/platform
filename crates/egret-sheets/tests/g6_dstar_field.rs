//! G6 join, part 2: a huge D* field index never gives a number.
//!
//! IronCalc 0.9.1 (`database.rs`, `resolve_db_field_column`) floors the field to an `i32` and
//! adds the database's first column: `db_left.column + index - 1`. A field near `i32::MAX` on a
//! database that does not start in column A overflows. A debug build panics (the quarantine
//! turns the cell into `#NUM!`); a release build without overflow checks wrapped to a negative
//! column, passed the range check and returned a number (DSUM 0, DCOUNT 0). The workspace now
//! builds `ironcalc_base` with overflow checks in every profile, so the release build panics
//! like the debug one and the quarantine answers `#NUM!` with a sentence, whatever the field
//! comes from: a literal, a cell (typed, imported or computed) or a nested formula.
//!
//! Run this file with `--release` too: the debug run passed before the fix.

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};

fn grid(cells: &[(u32, u32, &str)]) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        g.cells.insert(
            (*r, *c),
            GridCell {
                input: input.to_string(),
                style: StyleAttrs::default(),
            },
        );
    }
    g
}

fn value(m: &SheetModel, r: u32, c: u32) -> Cell {
    m.read(
        "t1",
        CellRange {
            r0: r,
            c0: c,
            r1: r,
            c1: c,
        },
    )
    .unwrap()
    .pop()
    .map(|x| x.v)
    .unwrap_or(Cell::Null)
}

fn set(m: &mut SheetModel, r: u32, c: u32, input: &str) {
    let g = m.grids_mut().remove("t1").unwrap();
    g.cells.insert(
        (r, c),
        GridCell {
            input: input.into(),
            style: StyleAttrs::default(),
        },
    );
    let touched = BTreeMap::from([("t1".to_string(), BTreeSet::from([(r, c)]))]);
    m.sync(&touched).expect("sync does not fail");
}

/// Database in B1:C4 (not column A, so the overflow can happen), criteria in E1:E2 (two rows
/// match) and H1:H2 (one row matches), field cells in J1 (typed) and J2 (computed).
const DB: &[(u32, u32, &str)] = &[
    (0, 1, "Region"),
    (0, 2, "Amount"),
    (1, 1, "N"),
    (1, 2, "10"),
    (2, 1, "S"),
    (2, 2, "20"),
    (3, 1, "N"),
    (3, 2, "5"),
    (0, 4, "Region"),
    (1, 4, "N"),
    (0, 7, "Region"),
    (1, 7, "S"),
    (0, 9, "1E10"),
    (1, 9, "=2^40"),
];

fn model(formulas: &[&str]) -> SheetModel {
    let mut list: Vec<(u32, u32, &str)> = DB.to_vec();
    for (i, f) in formulas.iter().enumerate() {
        list.push((20 + i as u32, 0, f));
    }
    SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&list))])
        .expect("the open does not fail")
}

fn is_error(c: &Cell) -> bool {
    matches!(c, Cell::E { .. })
}

#[test]
fn a_huge_field_is_an_error_on_every_path() {
    let huge = [
        // Literal fields.
        "=DSUM(B1:C4,2147483647,E1:E2)",
        "=DCOUNT(B1:C4,2147483647,E1:E2)",
        "=DGET(B1:C4,2147483647,H1:H2)",
        "=DSUM(B1:C4,1E10,E1:E2)",
        "=DCOUNT(B1:C4,1E300,E1:E2)",
        "=DAVERAGE(B1:C4,2147483647,E1:E2)",
        "=DMAX(B1:C4,2147483647,E1:E2)",
        "=DMIN(B1:C4,2147483647,E1:E2)",
        "=DPRODUCT(B1:C4,2147483647,E1:E2)",
        "=DCOUNTA(B1:C4,2147483647,E1:E2)",
        "=DSTDEV(B1:C4,2147483647,E1:E2)",
        "=DSTDEVP(B1:C4,2147483647,E1:E2)",
        "=DVAR(B1:C4,2147483647,E1:E2)",
        "=DVARP(B1:C4,2147483647,E1:E2)",
        // A field from a cell holding a typed number (as an import would store it).
        "=DSUM(B1:C4,J1,E1:E2)",
        "=DCOUNT(B1:C4,J1,E1:E2)",
        // A field from a cell holding a formula, and a computed field.
        "=DSUM(B1:C4,J2,E1:E2)",
        "=DSUM(B1:C4,2^31,E1:E2)",
        // Nested inside another formula.
        "=1+DSUM(B1:C4,2147483647,E1:E2)",
        // IFERROR does not see it: the quarantine sets the whole cell aside (Excel: 7).
        "=IFERROR(DCOUNT(B1:C4,J1,E1:E2),7)",
        // Valid i32, past the database: IronCalc's own range check.
        "=DSUM(B1:C4,16385,E1:E2)",
    ];
    let m = model(&huge);
    for (i, f) in huge.iter().enumerate() {
        let v = value(&m, 20 + i as u32, 0);
        assert!(is_error(&v), "{f}: {v:?}");
    }
}

#[test]
fn a_field_cell_edited_to_a_huge_number_turns_the_result_into_an_error_and_back() {
    let mut m = model(&["=DSUM(B1:C4,K1,E1:E2)"]);
    // K1 blank: field "" matches no header.
    set(&mut m, 0, 10, "2");
    assert_eq!(value(&m, 20, 0), Cell::N { v: "15".into() });
    set(&mut m, 0, 10, "2147483647");
    assert!(is_error(&value(&m, 20, 0)), "{:?}", value(&m, 20, 0));
    set(&mut m, 0, 10, "Amount");
    assert_eq!(value(&m, 20, 0), Cell::N { v: "15".into() });
}

#[test]
fn normal_fields_keep_their_results() {
    let normal = [
        ("=DSUM(B1:C4,2,E1:E2)", Cell::N { v: "15".into() }),
        ("=DSUM(B1:C4,\"Amount\",E1:E2)", Cell::N { v: "15".into() }),
        ("=DSUM(B1:C4,TRUE,E1:E2)", Cell::N { v: "0".into() }),
        ("=DCOUNT(B1:C4,2,E1:E2)", Cell::N { v: "2".into() }),
        ("=DCOUNTA(B1:C4,1,E1:E2)", Cell::N { v: "2".into() }),
        ("=DMAX(B1:C4,2.9,E1:E2)", Cell::N { v: "10".into() }),
        (
            "=DAVERAGE(B1:C4,\"amount\",E1:E2)",
            Cell::N { v: "7.5".into() },
        ),
    ];
    let m = model(&normal.iter().map(|(f, _)| *f).collect::<Vec<_>>());
    for (i, (f, want)) in normal.iter().enumerate() {
        assert_eq!(&value(&m, 20 + i as u32, 0), want, "{f}");
    }
    for (i, f) in [
        "=DSUM(B1:C4,0,E1:E2)",
        "=DSUM(B1:C4,3,E1:E2)",
        "=DSUM(B1:C4,-1,E1:E2)",
    ]
    .iter()
    .enumerate()
    {
        let m = model(&[f]);
        assert!(is_error(&value(&m, 20, 0)), "{i} {f}");
    }
}

/// The release profile is what the backend image ships (`cargo build --release`); a profile
/// without overflow checks on IronCalc brings the silent wrap back.
#[test]
fn ironcalc_is_built_with_overflow_checks_in_every_profile() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
            .expect("workspace manifest");
    for name in ["release", "dev"] {
        let header = format!("[profile.{name}.package.ironcalc_base]");
        let on = manifest
            .split("\n[")
            .map(|t| t.trim_start_matches('['))
            .find(|t| t.lines().next().map(str::trim) == Some(&header[1..]))
            .is_some_and(|t| {
                t.lines().skip(1).any(|l| {
                    l.split('#').next().unwrap().replace(' ', "") == "overflow-checks=true"
                })
            });
        assert!(on, "{header} overflow-checks = true");
    }
}
