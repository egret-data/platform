//! G6 QA round, item 8: IronCalc stores a formula as R1C1 text and shares one copy between cells
//! with the same text. It wrote number literals with 15 significant digits, so
//! `=B1+0.1000000000000001` was kept as `=RC[1]+0.1`: the cell answered 0.1, and a later
//! `=B1+0.1` in the same column was matched to the same text (or the other way round). The
//! stored text now keeps enough digits to read back the same double (EGRET_PATCHES.md
//! rc-numbers); the formula shown to people keeps 15 digits.

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};
use ironcalc_base::cell::CellValue;
use ironcalc_base::Model;

/// Literals whose 15-digit text reads back as another double, plus edges that must not change.
const LITERALS: &[&str] = &[
    "0.1000000000000001",
    "0.30000000000000004",
    "123456789012345.67",
    "9007199254740993",
    "1E-300",
    "1E300",
    "1.0000000000000002E300",
    "1.0000000000000002E-300",
    "2.2250738585072014E-308",
    "4.9E-324",
    "1.7976931348623157E308",
    "0.1",
    "2",
];

fn number(m: &Model, row: i32, column: i32) -> f64 {
    match m.get_cell_value_by_index(0, row, column).unwrap() {
        CellValue::Number(v) => v,
        other => panic!("row {row} column {column} is {other:?}"),
    }
}

fn reload(m: &Model) -> Model<'static> {
    let mut m = Model::from_bytes(&m.to_bytes(), "en").expect("the saved workbook loads");
    m.evaluate();
    m
}

#[test]
fn a_number_literal_keeps_its_double_through_the_stored_formula_and_a_reload() {
    let mut m = Model::new_empty("lit", "en", "UTC", "en").unwrap();
    for (i, lit) in LITERALS.iter().enumerate() {
        m.set_user_input(0, i as i32 + 1, 1, format!("={lit}"))
            .unwrap();
        m.set_user_input(0, i as i32 + 1, 2, format!("=-{lit}"))
            .unwrap();
    }
    // A typed array is written by its own code path.
    let array_row = LITERALS.len() as i32 + 1;
    m.set_user_input(0, array_row, 1, "=SUM({0.1000000000000001,0})".to_string())
        .unwrap();
    m.set_user_input(0, array_row + 1, 1, "=SUM({0.1,0})".to_string())
        .unwrap();
    m.evaluate();
    let reloaded = reload(&m);
    for model in [&m, &reloaded] {
        assert_eq!(
            number(model, array_row, 1),
            0.1000000000000001,
            "array literal"
        );
        assert_eq!(number(model, array_row + 1, 1), 0.1, "array literal");
        for (i, lit) in LITERALS.iter().enumerate() {
            let want: f64 = lit.parse().unwrap();
            let row = i as i32 + 1;
            assert_eq!(number(model, row, 1).to_bits(), want.to_bits(), "={lit}");
            assert_eq!(
                number(model, row, 2).to_bits(),
                (-want).to_bits(),
                "=-{lit}"
            );
        }
    }
}

#[test]
fn two_formulas_that_differ_past_fifteen_digits_are_not_shared_in_either_order() {
    let near = "=B1+0.1000000000000001";
    let plain = "=B1+0.1";
    for (first, second) in [(near, plain), (plain, near)] {
        let mut m = Model::new_empty("lit", "en", "UTC", "en").unwrap();
        m.set_user_input(0, 1, 1, first.to_string()).unwrap();
        m.set_user_input(0, 2, 1, second.to_string()).unwrap();
        m.evaluate();
        let reloaded = reload(&m);
        for model in [&m, &reloaded] {
            for (row, f) in [(1, first), (2, second)] {
                let want: f64 = f.trim_start_matches("=B1+").parse().unwrap();
                assert_eq!(
                    number(model, row, 1).to_bits(),
                    want.to_bits(),
                    "{f} in row {row}"
                );
            }
        }
    }
}

#[test]
fn the_formula_shown_to_people_keeps_fifteen_digits() {
    let mut m = Model::new_empty("lit", "en", "UTC", "en").unwrap();
    m.set_user_input(0, 1, 1, "=B1+0.1000000000000001".to_string())
        .unwrap();
    m.set_user_input(0, 2, 1, "=1.0000000000000002E300".to_string())
        .unwrap();
    m.set_user_input(0, 3, 1, "=-0".to_string()).unwrap();
    m.evaluate();
    let shown = |row| m.get_cell_formula(0, row, 1).unwrap().unwrap();
    assert_eq!(shown(1), "=B1+0.1");
    assert_eq!(shown(2), "=1e300");
    assert_eq!(shown(3), "=-0");
    assert_eq!(number(&m, 3, 1), 0.0);
}

#[test]
fn negative_zero_is_written_so_it_reads_back_as_negative_zero() {
    use ironcalc_base::expressions::parser::stringify::to_rc_format;
    use ironcalc_base::expressions::parser::Node;
    let text = to_rc_format(&Node::NumberKind(-0.0));
    assert_eq!(
        text.parse::<f64>().unwrap().to_bits(),
        (-0.0f64).to_bits(),
        "{text}"
    );
}

/// Egret reopens a workbook from the typed text, so both orders keep their values after a rebuild.
#[test]
fn the_sheet_model_keeps_both_values_after_a_rebuild() {
    let build = |a: &str, b: &str| {
        let mut g = Grid::default();
        for (r, f) in [(0u32, a), (1, b)] {
            g.cells.insert(
                (r, 0),
                GridCell {
                    input: f.to_string(),
                    style: StyleAttrs::default(),
                },
            );
        }
        SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("open")
    };
    let read = |m: &SheetModel, r| {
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
    };
    let near = "=(B1+0.1000000000000001-0.1)*1E16";
    let plain = "=(B1+0.1-0.1)*1E16";
    for (first, second) in [(near, plain), (plain, near)] {
        let m = build(first, second);
        let got = [read(&m, 0), read(&m, 1)];
        let want = |f: &str| {
            if f == near {
                // 0.1000000000000001 is 0.100000000000000097... as a double.
                Cell::N {
                    v: "0.971445146547012".into(),
                }
            } else {
                Cell::N { v: "0".into() }
            }
        };
        assert_eq!(got, [want(first), want(second)], "{first} then {second}");
    }
}
