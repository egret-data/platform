//! G6 engine work, part 2.5 and part 3: shapes IronCalc 0.9.1 answers wrongly, refused before
//! evaluation with a sentence.
//!
//! - XLOOKUP over a typed array or value answers #N/A or #VALUE!: IronCalc only reads ranges
//!   (golden `xlookup_01..05`). A fix needs a second lookup path for arrays, well past a local
//!   change, so the shape is refused.
//! - TEXT with a fraction format (`# ?/?`) answers `  /1` for 0.5 where Excel and LibreOffice
//!   answer ` 1/2` (golden `text_15`).
//! - STDEV, VAR and their T3b variants ignore a typed TRUE, typed text and a function's TRUE or
//!   text result where Microsoft counts them ("Logical values and text representations of numbers
//!   that you type directly into the list of arguments are counted"). They stay refused whole
//!   (T3b, RefusedReason::Differs); publishing them behind a guard would add functions, out of
//!   scope here.

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::sheet::whitelist::{check, Verdict};
use egret_sheets::{Cell, CellRange};

const XLOOKUP_NOTE: &str = "XLOOKUP looks up one value in a range such as A1:A5 and returns from a range; a typed array such as {1,2,3} or a typed value in place of a range is not supported yet";
const TEXT_NOTE: &str =
    "TEXT does not support fraction formats such as \"# ?/?\" yet; use a decimal format such as \"0.00\"";

/// Column B holds `inputs` from row 0; column A holds `formulas` from row 10.
fn model(inputs: &[&str], formulas: &[&str]) -> SheetModel {
    let mut g = Grid::default();
    for (i, v) in inputs.iter().enumerate() {
        g.cells.insert(
            (i as u32, 1),
            GridCell {
                input: (*v).to_string(),
                style: StyleAttrs::default(),
            },
        );
    }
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

fn refused(note: &str) -> Cell {
    Cell::E {
        v: "#VALUE!".into(),
        m: Some(note.to_string()),
    }
}

fn s(v: &str) -> Cell {
    Cell::S { v: v.into() }
}

fn n(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

fn assert_refused(inputs: &[&str], formulas: &[&str], note: &str) {
    let m = model(inputs, formulas);
    for (i, f) in formulas.iter().enumerate() {
        assert!(
            matches!(check(f), Verdict::ArgumentShape { .. }),
            "{f}: {:?}",
            check(f)
        );
        assert_eq!(value(&m, 10 + i as u32), refused(note), "{f}");
    }
}

fn assert_kept(inputs: &[&str], cases: &[(&str, Cell)]) {
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| *f).collect();
    let m = model(inputs, &formulas);
    for (i, (f, want)) in cases.iter().enumerate() {
        assert!(matches!(check(f), Verdict::Allowed), "{f}: {:?}", check(f));
        assert_eq!(&value(&m, 10 + i as u32), want, "{f}");
    }
}

#[test]
fn xlookup_over_a_typed_array_or_value_is_refused_with_a_sentence() {
    assert_refused(
        &["1", "2", "3"],
        &[
            "=XLOOKUP(2,{1,2,3},{\"a\",\"b\",\"c\"})",
            "=XLOOKUP(2,B1:B3,{\"a\",\"b\",\"c\"})",
            "=XLOOKUP(2,{1,2,3},B1:B3)",
            "=XLOOKUP(4,{1,3,5},{\"a\",\"b\",\"c\"},\"none\",-1)",
            "=XLOOKUP(1,1,\"a\")",
            "=XLOOKUP(1,B1:B3*2,B1:B3)",
            "=1+xlookup(\"x\",\"x\",B1:B3)",
            "=XLOOKUP({2},B1:B3,B1:B3)",
        ],
        XLOOKUP_NOTE,
    );
}

#[test]
fn xlookup_over_ranges_keeps_its_results() {
    assert_kept(
        &["1", "2", "3", "", "", "a", "b", "c"],
        &[
            ("=XLOOKUP(2,B1:B3,B6:B8)", s("b")),
            ("=XLOOKUP(4,B1:B3,B6:B8,\"none\")", s("none")),
            ("=XLOOKUP(2.5,B1:B3,B6:B8,,1)", s("c")),
            ("=XLOOKUP(2,B1:B3,INDEX(B6:B8,0,1))", s("b")),
            ("=XLOOKUP(B2,B1:B3,B6:B8)", s("b")),
            ("=XLOOKUP(\"c\",B6:B8,B1:B3)", n("3")),
        ],
    );
}

#[test]
fn text_with_a_fraction_format_is_refused_with_a_sentence() {
    assert_refused(
        &["0.5"],
        &[
            "=TEXT(0.5,\"# ?/?\")",
            "=TEXT(B1,\"?/?\")",
            "=TEXT(1.25,\"# ??/??\")",
            "=TEXT(0.5,\"0/4\")",
            "=TEXT(0.5,\"# #/#\")",
            "=TEXT(0.5,\"0 ?/ 8\")",
            "=\"x\"&text(0.5,\"# ?/?\")",
        ],
        TEXT_NOTE,
    );
}

#[test]
fn text_with_dates_and_quoted_slashes_keeps_its_results() {
    assert_kept(
        &["43831", "=\"0.0\""],
        &[
            ("=TEXT(B1,\"dd/mm/yyyy\")", s("01/01/2020")),
            ("=TEXT(B1,\"m/d/yy\")", s("1/1/20")),
            ("=TEXT(5,\"0\"\"/1\"\"\")", s("5/1")),
            ("=TEXT(2.5,\"0.0\")", s("2.5")),
            // A format from a cell cannot be seen before evaluation; it is not refused.
            ("=TEXT(2.5,B2)", s("2.5")),
        ],
    );
}

#[test]
fn an_escaped_slash_is_not_a_fraction_format() {
    // IronCalc answers #VALUE! for this format either way; the guard must not claim it.
    assert!(matches!(check("=TEXT(5,\"0\\/1\")"), Verdict::Allowed));
}

#[test]
fn stdev_and_var_stay_refused_whole() {
    for f in [
        "STDEV", "STDEV.S", "STDEVP", "STDEV.P", "VAR", "VAR.S", "VARP", "VAR.P", "STDEVA",
        "STDEVPA", "VARA", "VARPA",
    ] {
        assert_eq!(
            check(&format!("={f}(1,2,3)")),
            Verdict::Unsupported(f.to_string()),
            "{f}"
        );
    }
}
