//! G6 QA round, item 4: MINA and MAXA skip TRUE and text in a single-cell argument such as `A1`
//! (IronCalc 0.9.1 treats a lone cell like a range in MAX and drops non-numbers). Microsoft's MAXA
//! page says "Arguments that contain TRUE evaluate as 1; arguments that contain text or FALSE
//! evaluate as 0 (zero)", so `=MAXA(A1,A2)` with A1 TRUE and A2 0.5 is 1 in Excel and was 0.5 here.
//! A wrong number may not ship: a single-cell argument is refused before evaluation. Ranges
//! (`A1:A2`, which IronCalc reads like Excel), typed values and functions keep their results.
//! AVERAGEA counts a lone cell like Excel and is left alone.

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::sheet::whitelist::{check, Verdict};
use egret_sheets::{Cell, CellRange};

const NOTE: &str = "MINA and MAXA here take ranges such as A1:A5, numbers and typed values; a single cell such as A1 is not supported yet";

/// A1 TRUE, A2 0.5, A3 text, A4 2, A5 empty.
const DATA: &[(u32, u32, &str)] = &[(0, 0, "TRUE"), (1, 0, "0.5"), (2, 0, "x"), (3, 0, "2")];

fn model(formulas: &[&str]) -> SheetModel {
    let mut g = Grid::default();
    let rows = formulas
        .iter()
        .enumerate()
        .map(|(i, f)| (10 + i as u32, 2, *f));
    for (r, c, input) in DATA.iter().copied().chain(rows) {
        g.cells.insert(
            (r, c),
            GridCell {
                input: input.to_string(),
                style: StyleAttrs::default(),
            },
        );
    }
    SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("the open does not fail")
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

fn refused() -> Cell {
    Cell::E {
        v: "#VALUE!".into(),
        m: Some(NOTE.to_string()),
    }
}

fn num(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

const REFUSED: &[&str] = &[
    "=MAXA(A1,A2)",
    "=MINA(A3,A4)",
    "=MAXA(A1)",
    "=MINA(A4)",
    "=MAXA(A1:A2,A3)",
    "=ROUND(MINA(1,A1),2)",
];

#[test]
fn a_single_cell_argument_to_mina_or_maxa_is_refused_with_a_sentence() {
    for f in REFUSED {
        assert!(
            matches!(check(f), Verdict::ArgumentShape { note } if note == NOTE),
            "{f} is refused before evaluation: {:?}",
            check(f)
        );
    }
    let m = model(REFUSED);
    for (i, f) in REFUSED.iter().enumerate() {
        assert_eq!(value(&m, 10 + i as u32, 2), refused(), "{f}");
    }
}

#[test]
fn ranges_typed_values_and_functions_keep_microsofts_results() {
    // Microsoft's MAXA/MINA pages: TRUE is 1, text and FALSE are 0 inside a reference.
    let cases = [
        ("=MAXA(A1:A2)", "1"),
        ("=MINA(A2:A4)", "0"),
        ("=MAXA(A2:A5)", "2"),
        ("=MAXA(0.5,TRUE)", "1"),
        ("=MINA(2,FALSE)", "0"),
        ("=MINA(A1:A1)", "1"),
        ("=MAXA(INDEX(A1:A4,1))", "1"),
        ("=AVERAGEA(A1,A2,A3)", "0.5"),
    ];
    for (f, _) in cases {
        assert!(
            !matches!(check(f), Verdict::ArgumentShape { .. }),
            "{f} is not refused"
        );
    }
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| *f).collect();
    let m = model(&formulas);
    for (i, (f, want)) in cases.iter().enumerate() {
        assert_eq!(value(&m, 10 + i as u32, 2), num(want), "{f}");
    }
}

#[test]
fn an_empty_range_gives_zero_as_microsoft_documents() {
    // Microsoft's MAXA and MINA pages: "If the arguments contain no values, MAXA/MINA returns 0".
    let cases = [
        ("=MINA(Z1:Z5)", "0"),
        ("=MAXA(Z1:Z5)", "0"),
        ("=MINA(ZZ1:ZZ100)", "0"),
        ("=MAXA(ZZ1:ZZ100)", "0"),
    ];
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| *f).collect();
    let m = model(&formulas);
    for (i, (f, want)) in cases.iter().enumerate() {
        assert!(
            !matches!(check(f), Verdict::ArgumentShape { .. }),
            "{f} is not refused"
        );
        assert_eq!(value(&m, 10 + i as u32, 2), num(want), "{f}");
    }
}

#[test]
fn an_edit_into_a_single_cell_form_turns_the_cell_into_the_sentence_and_back() {
    let mut m = model(&["=MAXA(A1:A2)"]);
    assert_eq!(value(&m, 10, 2), num("1"));
    set(&mut m, 10, 2, "=MAXA(A1,A2)");
    assert_eq!(value(&m, 10, 2), refused());
    set(&mut m, 10, 2, "=MAXA(A1:A2)");
    assert_eq!(value(&m, 10, 2), num("1"));
}
