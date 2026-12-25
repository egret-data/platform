//! G6 join, part 4: shapes of published functions that IronCalc 0.9.1 answers with a number where
//! Excel answers an error, refused before evaluation.
//!
//! - ROWS and COLUMNS take "an array, an array formula, or a reference" (support.microsoft.com);
//!   IronCalc counts a typed value such as "abc" or TRUE as one row and one column, where Excel
//!   and LibreOffice answer #VALUE!. A typed value, text joined with & or a comparison is refused.

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::sheet::whitelist::{check, Verdict};
use egret_sheets::{Cell, CellRange};

fn note(name: &str) -> String {
    format!("{name} takes a range, a cell or an array; a typed value is not supported yet")
}

fn model(formulas: &[&str]) -> SheetModel {
    let mut g = Grid::default();
    for (i, f) in formulas.iter().enumerate() {
        g.cells.insert(
            (10 + i as u32, 0),
            GridCell {
                input: (*f).to_string(),
                style: StyleAttrs::default(),
            },
        );
    }
    SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("the open does not fail")
}

fn value(m: &SheetModel, r: u32) -> Cell {
    m.read(
        "t1",
        CellRange {
            r0: r,
            c0: 0,
            r1: r,
            c1: 0,
        },
    )
    .unwrap()
    .pop()
    .map(|x| x.v)
    .unwrap_or(Cell::Null)
}

#[test]
fn rows_and_columns_of_a_typed_value_are_refused_with_a_sentence() {
    let cases = [
        ("=ROWS(\"abc\")", "ROWS"),
        ("=COLUMNS(\"abc\")", "COLUMNS"),
        ("=ROWS(TRUE)", "ROWS"),
        ("=COLUMNS(5)", "COLUMNS"),
        ("=ROWS(\"a\"&\"b\")", "ROWS"),
        ("=COLUMNS(1+1)", "COLUMNS"),
        ("=ROWS(B1>0)", "ROWS"),
        ("=1+rows(-1)", "ROWS"),
    ];
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| *f).collect();
    let m = model(&formulas);
    for (i, (f, name)) in cases.iter().enumerate() {
        assert!(
            matches!(check(f), Verdict::ArgumentShape { .. }),
            "{f}: {:?}",
            check(f)
        );
        assert_eq!(
            value(&m, 10 + i as u32),
            Cell::E {
                v: "#VALUE!".into(),
                m: Some(note(name)),
            },
            "{f}"
        );
    }
}

#[test]
fn rows_and_columns_of_ranges_cells_and_arrays_keep_their_results() {
    let cases = [
        ("=ROWS(C1:E4)", "4"),
        ("=COLUMNS(C1:E4)", "3"),
        ("=ROWS(A1)", "1"),
        ("=COLUMNS({1,2,3;4,5,6})", "3"),
        ("=ROWS({1,2,3;4,5,6})", "2"),
        ("=COLUMNS(A:C)", "3"),
        ("=ROWS(1:3)", "3"),
        ("=ROWS(INDEX(C1:E4,0,1))", "4"),
    ];
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| *f).collect();
    let m = model(&formulas);
    for (i, (f, v)) in cases.iter().enumerate() {
        assert!(matches!(check(f), Verdict::Allowed), "{f}: {:?}", check(f));
        assert_eq!(value(&m, 10 + i as u32), Cell::N { v: (*v).into() }, "{f}");
    }
}
