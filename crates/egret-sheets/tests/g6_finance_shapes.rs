//! G6 join, part 3: NPV, XNPV, PRICE and YIELD open in cells with exactly the argument shapes
//! where IronCalc 0.9.1 departs from Microsoft's documented result refused before evaluation.
//!
//! - NPV ignores a TRUE, text or array value typed as an argument (or returned by a function);
//!   Excel counts typed logical values and number text. A value argument must be a number, a
//!   cell, a range or arithmetic. In a referenced cell IronCalc ignores logical values and text
//!   like Excel ("Empty cells, logical values, text, or error values in the array or reference
//!   are ignored", support.microsoft.com NPV page).
//! - XNPV returns the one value for a single cash flow, where the page says "The series of values
//!   must contain at least one positive value and one negative value"; it needs a range of at
//!   least two cells or an array of at least two values.
//! - PRICE and YIELD count basis 2 and 3 with DSC = E - A, not the page's "number of days from
//!   settlement to next coupon date"; the basis must be omitted or typed as 0, 1 or 4. A basis
//!   from a cell cannot be checked before evaluation, so it is refused too.
//!
//! Import stores values only, so the formula paths are typed cells and edits.

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::sheet::whitelist::{check, Verdict};
use egret_sheets::{Cell, CellRange};

const NPV_NOTE: &str =
    "NPV here takes numbers, cells and ranges; TRUE, text and functions inside NPV are not supported yet";
const XNPV_NOTE: &str = "XNPV needs at least two cash flows in a range such as A1:A5";

fn basis_note(name: &str) -> String {
    format!(
        "{name} supports basis 0, 1 or 4 typed into the formula; basis 2, 3 and a basis from a cell are not supported yet"
    )
}

/// K1:K4 cash flows with TRUE in K2, M1:M5 / N1:N5 Microsoft's XNPV example, J1 a typed basis 2.
const DATA: &[(u32, u32, &str)] = &[
    (0, 10, "-10000"),
    (1, 10, "TRUE"),
    (2, 10, "4200"),
    (3, 10, "6800"),
    (0, 12, "-10000"),
    (1, 12, "2750"),
    (2, 12, "4250"),
    (3, 12, "3250"),
    (4, 12, "2750"),
    (0, 13, "39448"),
    (1, 13, "39508"),
    (2, 13, "39751"),
    (3, 13, "39859"),
    (4, 13, "39904"),
    (0, 9, "2"),
];

fn model(formulas: &[&str]) -> SheetModel {
    let mut g = Grid::default();
    let rows = formulas
        .iter()
        .enumerate()
        .map(|(i, f)| (20 + i as u32, 0, *f));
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

fn refused(note: &str) -> Cell {
    Cell::E {
        v: "#VALUE!".into(),
        m: Some(note.to_string()),
    }
}

fn num(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

const PRICE_ARGS: &str = "DATE(2008,2,15),DATE(2017,11,15),0.0575,0.065,100,2";
const YIELD_ARGS: &str = "DATE(2008,2,15),DATE(2016,11,15),0.0575,95.04287,100,2";

#[test]
fn the_shapes_ironcalc_gets_wrong_are_refused_with_a_sentence() {
    let price = basis_note("PRICE");
    let yield_ = basis_note("YIELD");
    let cases: Vec<(String, String)> = vec![
        ("=NPV(0.1,-100,TRUE,60)".into(), NPV_NOTE.into()),
        ("=NPV(0.1,-100,\"60\",60)".into(), NPV_NOTE.into()),
        ("=NPV(0.1,{-100,50,60})".into(), NPV_NOTE.into()),
        ("=NPV(0.1,-100,IF(1,TRUE,0))".into(), NPV_NOTE.into()),
        ("=NPV(0.1,-100,SUM(K3:K4))".into(), NPV_NOTE.into()),
        ("=NPV(0.1,-100,,60)".into(), NPV_NOTE.into()),
        ("=NPV(0.1,K1>0,60)".into(), NPV_NOTE.into()),
        ("=1+NPV(0.1,TRUE,60)".into(), NPV_NOTE.into()),
        ("=XNPV(0.09,M1,N1)".into(), XNPV_NOTE.into()),
        ("=XNPV(0.09,M1:M1,N1:N1)".into(), XNPV_NOTE.into()),
        ("=XNPV(0.09,-10000,39448)".into(), XNPV_NOTE.into()),
        ("=XNPV(0.09,{-10000},{39448})".into(), XNPV_NOTE.into()),
        ("=XNPV(0.09,IF(1,M1:M5),N1:N5)".into(), XNPV_NOTE.into()),
        ("=XNPV(0.09,$M$1:M1,$N$1:N1)".into(), XNPV_NOTE.into()),
        (format!("=PRICE({PRICE_ARGS},2)"), price.clone()),
        (format!("=PRICE({PRICE_ARGS},3)"), price.clone()),
        (format!("=PRICE({PRICE_ARGS},J1)"), price.clone()),
        (format!("=PRICE({PRICE_ARGS},1+1)"), price.clone()),
        (format!("=PRICE({PRICE_ARGS},TRUE)"), price.clone()),
        (format!("=ROUND(PRICE({PRICE_ARGS},2),2)"), price),
        (format!("=YIELD({YIELD_ARGS},2)"), yield_.clone()),
        (format!("=YIELD({YIELD_ARGS},3)"), yield_.clone()),
        (format!("=YIELD({YIELD_ARGS},J1)"), yield_),
    ];
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| f.as_str()).collect();
    let m = model(&formulas);
    for (i, (f, note)) in cases.iter().enumerate() {
        assert!(
            matches!(check(f), Verdict::ArgumentShape { .. }),
            "{f}: {:?}",
            check(f)
        );
        assert_eq!(value(&m, 20 + i as u32, 0), refused(note), "{f}");
    }
}

#[test]
fn the_shapes_that_follow_microsoft_keep_their_results() {
    let cases = [
        // TRUE in a referenced cell is ignored, as Microsoft documents (LibreOffice counts it).
        ("=ROUND(NPV(0.1,K1:K4),9)", "-510.894064613"),
        ("=ROUND(NPV(0.1,K1,K2,K3,K4),9)", "-510.894064613"),
        ("=ROUND(NPV(0.1,-10000,3000,4200,6800),2)", "1188.44"),
        ("=ROUND(NPV(0.1,K1,-1*-3000,K3+0,K4),2)", "1188.44"),
        ("=ROUND(NPV(10%,K1,3000,4200,6800),2)", "1188.44"),
        ("=ROUND(XNPV(0.09,M1:M5,N1:N5),2)", "2086.65"),
        (
            "=ROUND(XNPV(0.09,{-10000,2750,4250,3250,2750},{39448,39508,39751,39859,39904}),2)",
            "2086.65",
        ),
        (
            "=ROUND(PRICE(DATE(2008,2,15),DATE(2017,11,15),0.0575,0.065,100,2,0),2)",
            "94.63",
        ),
        (
            "=ROUND(PRICE(DATE(2008,2,15),DATE(2017,11,15),0.0575,0.065,100,2),2)",
            "94.63",
        ),
        (
            "=ROUND(PRICE(DATE(2017,6,1),DATE(2017,11,15),0.0575,0.065,100,2,0),9)",
            "99.660809847",
        ),
        (
            "=ROUND(PRICE(DATE(2017,6,1),DATE(2017,11,15),0.0575,0.065,100,2,1),9)",
            "99.661787862",
        ),
        // Typed serials: a computed date (DATE(...)) makes YIELD's worst case pass the cost budget.
        (
            "=ROUND(YIELD(39493,42689,0.0575,95.04287,100,2,4),4)",
            "0.065",
        ),
        (
            "=ROUND(YIELD(42887,43054,0.0575,95.04287,100,2,0),9)",
            "0.174520248",
        ),
        ("=ROUND(IRR(K1:K4),6)", "0.060941"),
        ("=ROUND(RATE(48,-200,8000)*12,4)", "0.0924"),
        ("=ROUND(RATE(48,-200,8000,0,0,0.01)*12,4)", "0.0924"),
        ("=ROUND(XIRR(M1:M5,N1:N5,0.1),4)", "0.3734"),
    ];
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| *f).collect();
    let m = model(&formulas);
    for (i, (f, want)) in cases.iter().enumerate() {
        assert_eq!(check(f), Verdict::Allowed, "{f}");
        assert_eq!(value(&m, 20 + i as u32, 0), num(want), "{f}");
    }
}

#[test]
fn an_edit_into_a_refused_shape_turns_the_cell_into_the_sentence_and_back() {
    let mut m = model(&["=ROUND(NPV(0.1,K1:K4),9)"]);
    assert_eq!(value(&m, 20, 0), num("-510.894064613"));
    set(&mut m, 20, 0, "=NPV(0.1,K1,TRUE,K3,K4)");
    assert_eq!(value(&m, 20, 0), refused(NPV_NOTE));
    set(&mut m, 20, 0, "=ROUND(NPV(0.1,K1:K4),9)");
    assert_eq!(value(&m, 20, 0), num("-510.894064613"));
    // A basis cell edited to 1 is still refused: the guard cannot see a cell's value.
    set(&mut m, 0, 9, "1");
    set(&mut m, 21, 0, &format!("=PRICE({PRICE_ARGS},J1)"));
    assert_eq!(value(&m, 21, 0), refused(&basis_note("PRICE")));
}
