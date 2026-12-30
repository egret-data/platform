//! G6 engine patches (third_party/ironcalc_base, EGRET_PATCHES.md), checked through the sheet
//! model the way a workbook runs, not only in the formula crate.
//!
//! - num-text: a number turned into text (&, CONCAT, LEN, LEFT, TEXTJOIN ...) has at most 15
//!   significant digits, Excel's text form (Apache POI's NumberToTextConverter table; Microsoft KB
//!   269370 for the 15 digits). IronCalc 0.9.1 wrote Rust's shortest form: 0.30000000000000004.

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};

/// One sheet: `inputs` in column B (row 0 down), `formulas` in column A from row 10.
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

fn s(v: &str) -> Cell {
    Cell::S { v: v.into() }
}

fn n(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

/// Runs each `(formula, expected)` in one workbook and compares every result.
fn expect(inputs: &[&str], cases: &[(&str, Cell)]) {
    let formulas: Vec<&str> = cases.iter().map(|(f, _)| *f).collect();
    let m = model(inputs, &formulas);
    for (i, (f, want)) in cases.iter().enumerate() {
        assert_eq!(&value(&m, 10 + i as u32), want, "{f}");
    }
}

#[test]
fn numbers_become_text_with_fifteen_significant_digits() {
    // B1 = 0.1+0.2, B2 = 1/3, B3 = 10.5, B4 = 2^53, B5 = 1E20, B6 = 2/3*1E-7
    let inputs = ["=0.1+0.2", "=1/3", "10.5", "=2^53", "=1E20", "=2/3*1E-7"];
    expect(
        &inputs,
        &[
            ("=\"\"&B1", s("0.3")),
            ("=CONCAT(B1)", s("0.3")),
            ("=CONCATENATE(B1,\"|\",B2)", s("0.3|0.333333333333333")),
            ("=LEN(B1)", n("3")),
            ("=LEN(B2)", n("17")),
            ("=LEFT(B2,5)", s("0.333")),
            ("=RIGHT(B1,1)", s("3")),
            ("=MID(B2,3,3)", s("333")),
            ("=SUBSTITUTE(B1,\".\",\",\")", s("0,3")),
            ("=TEXTJOIN(\"-\",TRUE,B1,B2)", s("0.3-0.333333333333333")),
            ("=TEXTJOIN(\"-\",TRUE,B1:B2)", s("0.3-0.333333333333333")),
            ("=\"Total \"&B3*1.1", s("Total 11.55")),
            ("=\"Avg \"&B2*5", s("Avg 1.66666666666667")),
            ("=\"\"&B4", s("9007199254740990")),
            ("=\"\"&(0-B4)", s("-9007199254740990")),
            ("=\"\"&B5", s("1E+20")),
            ("=LEN(B5)", n("5")),
            ("=\"\"&B6", s("6.66666666666667E-08")),
            ("=\"\"&1E15", s("1000000000000000")),
            ("=\"\"&1E-10", s("0.0000000001")),
            ("=\"\"&(0*-1)", s("0")),
            ("=\"\"&123456789012345", s("123456789012345")),
            ("=UNICODE(0.1+0.2)", n("48")),
        ],
    );
}

#[test]
fn text_that_is_not_a_number_and_exact_numbers_keep_their_form() {
    expect(
        &["abc", "42", "-7.25"],
        &[
            ("=\"x\"&B1", s("xabc")),
            ("=\"\"&B2", s("42")),
            ("=\"\"&B3", s("-7.25")),
            ("=LEN(B3)", n("5")),
            ("=CONCAT(TRUE,1)", s("TRUE1")),
        ],
    );
}

#[test]
fn text_rounds_halves_away_from_zero() {
    // B1 = -2.5, B2 = 1.005 (binary 1.00499...), B3 = -1234.5
    expect(
        &["-2.5", "1.005", "-1234.5"],
        &[
            ("=TEXT(2.5,\"0\")", s("3")),
            ("=TEXT(B1,\"0\")", s("-3")),
            ("=TEXT(-0.5,\"0\")", s("-1")),
            ("=TEXT(-1,\"0\")", s("-1")),
            ("=TEXT(-1.5,\"0\")", s("-2")),
            ("=TEXT(-0.4,\"0\")", s("0")),
            ("=TEXT(-2.25,\"0.0\")", s("-2.3")),
            ("=TEXT(2.25,\"0.0\")", s("2.3")),
            ("=TEXT(-0.125,\"0.00\")", s("-0.13")),
            ("=TEXT(B2,\"0.00\")", s("1.01")),
            ("=TEXT(-B2,\"0.00\")", s("-1.01")),
            ("=TEXT(B3,\"#,##0\")", s("-1,235")),
            ("=TEXT(-1234567.5,\"#,##0\")", s("-1,234,568")),
            ("=TEXT(-1234.25,\"#,##0.0\")", s("-1,234.3")),
            ("=\"Due \"&TEXT(B1,\"0\")", s("Due -3")),
            // Unaffected: exact values, scientific and two-section formats.
            ("=TEXT(1234.567,\"#,##0.00\")", s("1,234.57")),
            ("=TEXT(12345,\"0.00E+00\")", s("1.23E+04")),
            ("=TEXT(-2.5,\"0;(0)\")", s("(3)")),
        ],
    );
}

/// What a cell shows for each input with its own number format (`f` is absent when it equals the value).
fn shown(cells: &[(&str, &str)]) -> Vec<String> {
    let mut g = Grid::default();
    for (r, (input, fmt)) in cells.iter().enumerate() {
        g.cells.insert(
            (r as u32, 0),
            GridCell {
                input: (*input).to_string(),
                style: StyleAttrs {
                    num_fmt: Some((*fmt).to_string()),
                    ..StyleAttrs::default()
                },
            },
        );
    }
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("open");
    let all = CellRange {
        r0: 0,
        c0: 0,
        r1: cells.len() as u32 - 1,
        c1: 0,
    };
    m.read("t1", all)
        .unwrap()
        .into_iter()
        .map(|c| match (c.f, c.v) {
            (Some(f), _) => f,
            (None, Cell::N { v }) => v,
            (None, v) => panic!("not a number: {v:?}"),
        })
        .collect()
}

#[test]
fn a_fraction_that_rounds_up_to_one_carries_into_the_whole_number() {
    // Formats that keep 15 digits or more, so the 15-digit rounding leaves the value alone.
    let cases = [
        ("969896594.9999999", "0.000000", "969896595.000000"),
        ("-969896594.9999999", "0.000000", "-969896595.000000"),
        ("1999999.9999999998", "#,##0.00000000", "2,000,000.00000000"),
        ("1.9999999999999998", "0.00000000000000", "2.00000000000000"),
        (
            "0.9999999999999999",
            "0.000000000000000",
            "1.000000000000000",
        ),
        // One digit short of a carry: nothing moves.
        ("969896594.9999994", "0.000000", "969896594.999999"),
        ("961.257", "0.000000000000", "961.257000000000"),
    ];
    let inputs: Vec<_> = cases.iter().map(|(v, f, _)| (*v, *f)).collect();
    let want: Vec<_> = cases.iter().map(|(_, _, w)| (*w).to_string()).collect();
    assert_eq!(shown(&inputs), want);
    expect(
        &["969896594.9999999"],
        &[("=TEXT(B1,\"0.000000\")", s("969896595.000000"))],
    );
}

#[test]
fn a_number_in_text_format_is_shown_as_typed() {
    assert_eq!(
        shown(&[
            ("1234.56", "@"),
            ("-0.5", "@"),
            ("42", "@"),
            ("0", "@"),
            ("=1/3", "@"),
        ]),
        ["1234.56", "-0.5", "42", "0", "0.333333333333333"]
    );
    expect(
        &["1234.56"],
        &[
            ("=TEXT(B1,\"@\")", s("1234.56")),
            ("=TEXT(1/3,\"@\")", s("0.333333333333333")),
            ("=TEXT(\"abc\",\"@\")", s("abc")),
        ],
    );
}

/// A negative number in a section whose format is the text placeholder `@` keeps its minus when
/// that section is the negative section: LibreOffice 26.8.3.1 (the golden image) shows -1235 for
/// `0;@` and -1234.56 for `0.00;@`, because with fewer than four sections the last `@` section is
/// the text section (see the table test below), so those two use `0` and `0.00`. With four
/// sections `0;@;0;@` the second section is the negative one and `@` keeps the minus.
#[test]
fn a_text_placeholder_in_the_negative_section_keeps_the_minus() {
    assert_eq!(
        shown(&[
            ("-1234.56", "0;@"),
            ("-1234.56", "0.00;@"),
            ("-1234.56", "@"),
            ("1234.56", "0;@"),
            ("-1234.56", "0;@;0;@"),
        ]),
        ["-1235", "-1234.56", "-1234.56", "1235", "-1234.56"]
    );
    expect(
        &["-1234.56"],
        &[
            ("=TEXT(B1,\"0;@\")", s("-1235")),
            ("=TEXT(B1,\"0.00;@\")", s("-1234.56")),
            ("=TEXT(B1,\"0;@;0;@\")", s("-1234.56")),
        ],
    );
}

#[test]
fn a_cell_number_format_rounds_halves_the_same_way() {
    let mut g = Grid::default();
    for (r, (input, fmt)) in [
        ("-2.5", "0"),
        ("2.5", "0"),
        ("-0.125", "0.00"),
        ("-1234.5", "#,##0"),
    ]
    .iter()
    .enumerate()
    {
        g.cells.insert(
            (r as u32, 0),
            GridCell {
                input: (*input).to_string(),
                style: StyleAttrs {
                    num_fmt: Some((*fmt).to_string()),
                    ..StyleAttrs::default()
                },
            },
        );
    }
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("open");
    let shown: Vec<Option<String>> = m
        .read(
            "t1",
            CellRange {
                r0: 0,
                c0: 0,
                r1: 3,
                c1: 0,
            },
        )
        .unwrap()
        .into_iter()
        .map(|c| c.f)
        .collect();
    assert_eq!(
        shown,
        vec![
            Some("-3".to_string()),
            Some("3".to_string()),
            Some("-0.13".to_string()),
            Some("-1,235".to_string()),
        ]
    );
}

/// S2-2: with fewer than four sections, a last section holding `@` is the text section, so
/// numbers use the sections before it (Excel and LibreOffice; LibreOffice 26.8.3.1 shows -1235
/// for `0;@`). Every format, with a positive, negative and zero number and text: text shows
/// through the text section, and four sections keep their negative section (`0;-@;0;@` still
/// doubles its minus).
#[test]
fn a_text_placeholder_in_a_last_section_before_four_sections_is_the_text_section() {
    let cases: [(&str, [&str; 4]); 16] = [
        ("0;@", ["1235", "-1235", "0", "abc"]),
        ("0;-@", ["1235", "-1235", "0", "abc"]),
        ("0;(@)", ["1235", "-1235", "0", "abc"]),
        ("0;\"neg \"@", ["1235", "-1235", "0", "abc"]),
        ("#,##0;@", ["1,235", "-1,235", "0", "abc"]),
        ("0.00;@", ["1234.56", "-1234.56", "0.00", "abc"]),
        ("@", ["1234.56", "-1234.56", "0", "abc"]),
        ("General;@", ["1234.56", "-1234.56", "0", "abc"]),
        ("0;0;@", ["1235", "1235", "0", "abc"]),
        ("0;;@", ["1235", "", "0", "abc"]),
        ("0;0;0;@", ["1235", "1235", "0", "abc"]),
        ("@;0", ["1234.56", "1235", "0", "abc"]),
        ("[<0]@;0", ["1234.56", "1235", "0", "abc"]),
        ("0;@;0;@", ["1235", "-1234.56", "0", "abc"]),
        ("0;-@;0;@", ["1235", "--1234.56", "0", "abc"]),
        ("0;@;0", ["1235", "-1234.56", "0", "abc"]),
    ];
    let values = ["1234.56", "-1234.56", "0", "abc"];
    for (fmt, want) in cases {
        let mut g = Grid::default();
        for (c, v) in values.iter().enumerate() {
            g.cells.insert(
                (0, c as u32),
                GridCell {
                    input: (*v).to_string(),
                    style: StyleAttrs {
                        num_fmt: Some(fmt.to_string()),
                        ..StyleAttrs::default()
                    },
                },
            );
        }
        let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("open");
        let shown: Vec<String> = m
            .read(
                "t1",
                CellRange {
                    r0: 0,
                    c0: 0,
                    r1: 0,
                    c1: 3,
                },
            )
            .unwrap()
            .iter()
            .map(|c| match (&c.f, &c.v) {
                (Some(f), _) => f.clone(),
                (None, Cell::N { v }) => v.clone(),
                (None, Cell::S { v }) => v.clone(),
                (None, v) => panic!("unexpected cell {v:?}"),
            })
            .collect();
        assert_eq!(shown, want, "{fmt}");
        // TEXT with a text value still answers the text for every format.
        let lit = fmt.replace('"', "\"\"");
        let f = format!("=TEXT(\"abc\",\"{lit}\")");
        expect(&[], &[(&f, s("abc"))]);
    }
}

#[test]
fn textjoin_ignore_empty_skips_empty_text_and_blank_cells() {
    // B1 = "a", B2 = ="" (empty text), B3 blank (row 2 has no cell), B4 = "b"
    let mut inputs = vec!["a", "=\"\""];
    inputs.push("=B99"); // B3 = a reference to a blank cell: the number 0, kept
    inputs.push("b");
    expect(
        &inputs,
        &[
            ("=TEXTJOIN(\"-\",TRUE,\"\",\"\")", s("")),
            ("=TEXTJOIN(\"-\",TRUE,\"\",\"a\",\"\")", s("a")),
            ("=TEXTJOIN(\"-\",TRUE,B1,B2,B4)", s("a-b")),
            ("=TEXTJOIN(\"-\",TRUE,B1:B2,B4)", s("a-b")),
            ("=TEXTJOIN(\"-\",TRUE,B2,C1)", s("")),
            ("=TEXTJOIN(\"-\",TRUE,B1,C1,\"\",B4)", s("a-b")),
            ("=TEXTJOIN(\"-\",TRUE,B1:B4)", s("a-0-b")),
            // FALSE keeps every empty value.
            ("=TEXTJOIN(\"-\",FALSE,\"\",\"\")", s("-")),
            ("=TEXTJOIN(\"-\",FALSE,B1,B2,B4)", s("a--b")),
            ("=TEXTJOIN(\"-\",FALSE,B1,C1,B4)", s("a--b")),
        ],
    );
}

/// Patch `hour-round`: HOUR takes the time of day apart as MINUTE and SECOND do. It cut the
/// double itself, and a third of the whole hours on a date answered one too low
/// (HOUR(DATE(2024,2,28)+TIME(7,0,0)) was 6, with MINUTE 0).
#[test]
fn hour_minute_and_second_agree_on_every_hour_of_a_day() {
    let days = [
        "0",
        "1",
        "DATE(1999,12,31)",
        "DATE(2024,2,28)",
        "DATE(2024,2,29)",
        "DATE(2026,12,26)",
        "DATE(9999,12,31)",
    ];
    let parts = |v: &str| format!("=HOUR({v})*10000+MINUTE({v})*100+SECOND({v})");
    let mut cases = Vec::new();
    for day in days {
        for h in 0..24 {
            for (m, sec) in [(0, 0), (13, 0), (59, 59)] {
                let want = (h * 10_000 + m * 100 + sec).to_string();
                cases.push((parts(&format!("{day}+TIME({h},{m},{sec})")), n(&want)));
                // The same moment as an import or a typed date and time stores it.
                let secs = h * 3600 + m * 60 + sec;
                cases.push((parts(&format!("({day}+{secs}/86400)")), n(&want)));
            }
        }
        // Less than half a millisecond before midnight is midnight for all three.
        cases.push((parts(&format!("({day}+86399.9996/86400)")), n("0")));
        cases.push((parts(&format!("({day}+86399.999/86400)")), n("235959")));
    }
    let cases: Vec<(&str, Cell)> = cases.iter().map(|(f, c)| (f.as_str(), c.clone())).collect();
    expect(&[], &cases);
}

#[test]
fn factdouble_of_any_negative_number_is_num() {
    let num_error = Cell::E {
        v: "#NUM!".into(),
        m: None,
    };
    expect(
        &["-1"],
        &[
            ("=FACTDOUBLE(-1)", num_error.clone()),
            ("=FACTDOUBLE(-0.5)", num_error.clone()),
            ("=FACTDOUBLE(-3)", num_error.clone()),
            ("=FACTDOUBLE(B1)", num_error),
            // Zero and positive numbers are unchanged.
            ("=FACTDOUBLE(0)", n("1")),
            ("=FACTDOUBLE(0.9)", n("1")),
            ("=FACTDOUBLE(6)", n("48")),
            ("=FACTDOUBLE(7)", n("105")),
        ],
    );
}

/// IronCalc has no fraction formats: `# ?/?` showed 0.5 as `  /1` where Excel shows ` 1/2`
/// (fraction-format patch). A cell's own fraction format falls back to the plain number; dates
/// with slashes keep their format.
#[test]
fn a_cell_fraction_format_shows_the_plain_number() {
    let mut g = Grid::default();
    for (r, (input, fmt)) in [
        ("0.5", "# ?/?"),
        ("1.25", "# ??/??"),
        ("0.75", "?/4"),
        ("-2.5", "0 0/8;-0 0/8"),
        ("45000", "dd/mm/yyyy"),
        ("0.5", "0.00"),
        ("2", "0 (/)"),
    ]
    .iter()
    .enumerate()
    {
        g.cells.insert(
            (r as u32, 0),
            GridCell {
                input: (*input).to_string(),
                style: StyleAttrs {
                    num_fmt: Some((*fmt).to_string()),
                    ..StyleAttrs::default()
                },
            },
        );
    }
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("open");
    let shown: Vec<(Cell, Option<String>)> = m
        .read(
            "t1",
            CellRange {
                r0: 0,
                c0: 0,
                r1: 6,
                c1: 0,
            },
        )
        .unwrap()
        .into_iter()
        .map(|c| (c.v, c.f))
        .collect();
    assert_eq!(
        shown,
        vec![
            (n("0.5"), None),
            (n("1.25"), None),
            (n("0.75"), None),
            (n("-2.5"), None),
            (n("45000"), Some("15/03/2023".to_string())),
            (n("0.5"), Some("0.50".to_string())),
            (n("2"), Some("2 (/)".to_string())),
        ]
    );
}

/// TEXT with a fraction format read from a cell is #VALUE! with the same sentence a typed one
/// gets (g6_engine_guards.rs); other formats from cells still work. The sentence is attached
/// only when TEXT is the formula's root or a `&` chain (S3): inside IF or UPPER another #VALUE!
/// gets no TEXT sentence.
#[test]
fn text_with_a_fraction_format_from_a_cell_is_value_with_a_sentence() {
    const NOTE: &str = "TEXT does not support fraction formats such as \"# ?/?\" yet; use a decimal format such as \"0.00\"";
    let inputs = ["0.5", "# ?/?", "dd/mm/yyyy", "0.0 \"kg\"", "?/4"];
    let formulas = [
        "=TEXT(B1,B2)",
        "=TEXT(B1,B5)",
        "=TEXT(45000,B3)",
        "=TEXT(B1,B4)",
        "=\"x\"&TEXT(B1,B2)",
        "=TEXT(B1,B2)&\"x\"",
        "=IF(TRUE,VALUE(\"x\"),TEXT(1,B2))",
        "=UPPER(TEXT(B1,B2))",
    ];
    let m = model(&inputs, &formulas);
    for r in [10, 11, 14, 15] {
        assert_eq!(
            value(&m, r),
            Cell::E {
                v: "#VALUE!".into(),
                m: Some(NOTE.into())
            },
            "row {r}"
        );
    }
    assert_eq!(value(&m, 12), s("15/03/2023"));
    assert_eq!(value(&m, 13), s("0.5 kg"));
    for r in [16, 17] {
        assert_eq!(
            value(&m, r),
            Cell::E {
                v: "#VALUE!".into(),
                m: None
            },
            "row {r}"
        );
    }
}

/// gamma-inv-relative: a shape over the cap (1E6; CHISQ.INV df over 2E6) is #NUM! at once, with
/// a sentence for a typed one. The search costs about sqrt(shape) steps per incomplete-gamma
/// call, so GAMMA.INV(0.5,1E308,0.5) never finished (fuzz seeds 1 and 2).
#[test]
fn an_inverse_with_a_huge_shape_is_num_without_hanging() {
    const NOTE: &str = "GAMMA.INV and CHISQ.INV here solve a shape up to 1,000,000 (degrees of freedom up to 2,000,000); use a smaller value";
    let started = std::time::Instant::now();
    let m = model(
        &[],
        &[
            "=GAMMA.INV(0.5,1E308,0.5)",
            "=GAMMAINV(0.5,1E9,1)",
            "=CHISQ.INV(0.5,1E12)",
            "=CHISQ.INV.RT(0.5,1E12)",
            "=CHIINV(0.5,1E12)",
            "=ISNUMBER(GAMMA.INV(0.5,1E6,1))",
            "=ISNUMBER(CHISQ.INV(0.5,2E6))",
            // The ends need no search: Excel's CHISQ.INV(0,df) is 0 for any allowed df.
            "=CHISQ.INV(0,1E10)",
            "=CHISQ.INV.RT(1,1E10)",
            "=GAMMA.INV(0,1E9,1)",
            // Just past the cap.
            "=GAMMA.INV(0.5,1000001,1)",
            "=CHISQ.INV(0.95,2000001)",
            // Probability 1 needs no search either and the engine refuses it as before.
            "=GAMMA.INV(1,1E9,1)",
            // A computed shape over the cap: the engine's own #NUM!, no sentence.
            "=GAMMA.INV(0.5,1000001+0,1)",
            "=CHISQ.INV(0.95,2000001+0)",
        ],
    );
    let over = Cell::E {
        v: "#NUM!".into(),
        m: Some(NOTE.into()),
    };
    for r in 10..15 {
        assert_eq!(value(&m, r), over, "row {r}");
    }
    assert_eq!(value(&m, 15), Cell::B { v: true });
    assert_eq!(value(&m, 16), Cell::B { v: true });
    for r in 17..20 {
        assert_eq!(value(&m, r), Cell::N { v: "0".into() }, "row {r}");
    }
    assert_eq!(value(&m, 20), over);
    assert_eq!(value(&m, 21), over);
    assert!(
        matches!(value(&m, 22), Cell::E { ref v, .. } if v == "#NUM!"),
        "row 22: {:?}",
        value(&m, 22)
    );
    for r in 23..25 {
        assert!(
            matches!(value(&m, r), Cell::E { ref v, ref m } if v == "#NUM!" && m.is_none()),
            "row {r}: {:?}",
            value(&m, r)
        );
    }
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
}

/// S3 P-1: a typed inverse shape over the cap is the function's #NUM!, so the formula around it
/// (IFERROR, IF, IFNA, SUM) goes on instead of the whole cell being replaced. The sentence stays
/// only where the call is the formula's root or a `&` chain (the rule of TEXT's fraction
/// sentence); inside another function the engine's #NUM! flows through without it.
#[test]
fn an_inverse_over_the_cap_inside_another_function_flows_its_num() {
    const NOTE: &str = "GAMMA.INV and CHISQ.INV here solve a shape up to 1,000,000 (degrees of freedom up to 2,000,000); use a smaller value";
    let num = Cell::E {
        v: "#NUM!".into(),
        m: None,
    };
    let over = Cell::E {
        v: "#NUM!".into(),
        m: Some(NOTE.into()),
    };
    let m = model(
        &[],
        &[
            // IFERROR catches the engine's #NUM! for all five functions.
            "=IFERROR(GAMMA.INV(0.5,2000000,1),0)",
            "=IFERROR(CHISQ.INV(0.5,3000000),\"fallback\")",
            "=IFERROR(GAMMAINV(0.5,2000000,1),0)",
            "=IFERROR(CHISQ.INV.RT(0.5,3000000),0)",
            "=IFERROR(CHIINV(0.5,3000000),0)",
            // IF: the branch not taken is not evaluated; the branch taken is the plain #NUM!.
            "=IF(FALSE,GAMMA.INV(0.5,2000000,1),5)",
            "=IF(TRUE,7,GAMMA.INV(0.5,2000000,1))",
            "=IF(TRUE,GAMMA.INV(0.5,2000000,1),5)",
            // IFNA only catches #N/A: #NUM! flows out, without a sentence.
            "=IFNA(GAMMA.INV(0.5,2000000,1),\"fallback\")",
            "=IFNA(CHISQ.INV(0.5,3000000),0)",
            // At the formula's root the sentence stays, for all five functions and in a `&` chain.
            "=GAMMA.INV(0.5,2000000,1)",
            "=GAMMAINV(0.5,2000000,1)",
            "=CHISQ.INV(0.5,3000000)",
            "=CHISQ.INV.RT(0.5,3000000)",
            "=CHIINV(0.5,3000000)",
            "=\"x\"&GAMMA.INV(0.5,2000000,1)",
            // At the cap a number; a computed shape over the cap is the engine's plain #NUM!.
            "=GAMMA.INV(0.5,1000000,1)",
            "=GAMMA.INV(0.5,1000001+0,1)",
        ],
    );
    for r in [10, 12, 13, 14] {
        assert_eq!(value(&m, r), n("0"), "row {r}");
    }
    assert_eq!(value(&m, 11), s("fallback"));
    assert_eq!(value(&m, 15), n("5"));
    assert_eq!(value(&m, 16), n("7"));
    assert_eq!(value(&m, 17), num, "row 17");
    for r in [18, 19] {
        assert_eq!(value(&m, r), num, "row {r}");
    }
    for r in 20..26 {
        assert_eq!(value(&m, r), over, "row {r}");
    }
    assert!(
        matches!(value(&m, 26), Cell::N { .. }),
        "at the cap: {:?}",
        value(&m, 26)
    );
    assert_eq!(value(&m, 27), num);

    // A SUM over the cells holding the over-cap formulas propagates #NUM! without a sentence.
    let mut g = Grid::default();
    for (r, f) in [
        "=GAMMA.INV(0.5,2000000,1)",
        "=CHISQ.INV(0.5,3000000)",
        "=SUM(A1:A2)",
        "=SUM(A1,1)",
    ]
    .iter()
    .enumerate()
    {
        g.cells.insert(
            (r as u32, 0),
            GridCell {
                input: (*f).to_string(),
                style: StyleAttrs::default(),
            },
        );
    }
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), g)]).expect("open");
    assert_eq!(value(&m, 0), over);
    assert_eq!(value(&m, 1), over);
    assert_eq!(value(&m, 2), num);
    assert_eq!(value(&m, 3), num);
}

/// Patch `time-round`: `minute / 1440` is rarely an exact double, and cutting it down showed
/// 646 of the day's 1,440 minutes one minute early (00:13 as 0:12).
#[test]
fn every_minute_of_a_day_shows_as_itself() {
    let texts = |formats: [&str; 2], day: f64| {
        let cells: Vec<(String, &str)> = (0..1440u32)
            .flat_map(|m| {
                let v = (day + f64::from(m) / 1440.0).to_string();
                formats.map(|f| (v.clone(), f))
            })
            .collect();
        let cells: Vec<(&str, &str)> = cells.iter().map(|(v, f)| (v.as_str(), *f)).collect();
        shown(&cells)
    };
    for (day, elapsed) in [(0.0, 0), (2.0, 48), (45350.0, 45350 * 24)] {
        let got = texts(["hh:mm:ss", "[h]:mm"], day);
        for (m, pair) in got.chunks(2).enumerate() {
            let (h, min) = (m / 60, m % 60);
            assert_eq!(
                pair[0],
                format!("{h:02}:{min:02}:00"),
                "{day} + {m} minutes"
            );
            assert_eq!(
                pair[1],
                format!("{}:{min:02}", h + elapsed),
                "{day} + {m} minutes"
            );
        }
    }
}

/// As in Excel: seconds round and carry, a format without seconds cuts them off, and a second
/// that rounds up to midnight is the next day.
#[test]
fn seconds_round_and_carry() {
    let second = 1.0 / 86_400.0;
    let v = |day: f64, s: f64| (day + s * second).to_string();
    let nine = 9.0 * 3600.0;
    assert_eq!(
        shown(&[
            (&v(0.0, nine + 59.7), "h:mm:ss"),
            (&v(0.0, nine + 59.7), "h:mm"),
            (&v(0.0, nine + 59.2), "h:mm:ss"),
            (&v(1.0, 86_399.8), "[h]:mm:ss"),
            (&v(45350.0, 86_399.8), "yyyy-mm-dd hh:mm:ss"),
            (&v(45350.0, 86_399.8), "yyyy-mm-dd hh:mm"),
        ]),
        [
            "9:01:00",
            "9:00",
            "9:00:59",
            "48:00:00",
            "2024-02-29 00:00:00",
            "2024-02-28 23:59",
        ]
    );
}

/// Patch `locale-only`: how Excel itself writes its default time and its date formats.
#[test]
fn a_format_with_only_a_locale_is_read() {
    assert_eq!(
        shown(&[
            ("0.375", "[$-F400]h:mm:ss\\ AM/PM"),
            ("0.375", "[$-409]hh:mm:ss"),
            ("45350", "[$-409]d\\-mmm\\-yy;@"),
            ("1234.5", "[$-409]#,##0.00"),
            ("1234.5", "[$€-407]#,##0.00"),
            // Not closed: still no format at all.
            ("1234.5", "[$-409"),
        ]),
        [
            "9:00:00 AM",
            "09:00:00",
            "28-Feb-24",
            "1,234.50",
            "€1,234.50",
            "1234.5"
        ]
    );
}

/// Patch `second-fraction`: Excel's `mm:ss.0` (its built-in format 47) and `mm:ss` (45).
#[test]
fn minutes_and_parts_of_a_second_are_shown() {
    let day = |s: f64| (s / 86_400.0).to_string();
    let v = day(9.0 * 3600.0 + 5.0 * 60.0 + 7.26);
    assert_eq!(
        shown(&[
            (&v, "mm:ss"),
            (&v, "m:s"),
            (&v, "mm:ss.0"),
            (&v, "h:mm:ss.00"),
            (&v, "hh:mm:ss.000"),
            (&v, "[ss].0"),
            (&v, "mm:ss.0 AM/PM"),
            // The last digit shown rounds and carries, up to the hour.
            (&day(3599.96), "h:mm:ss.0"),
            (&day(3599.94), "h:mm:ss.0"),
            ("45350.5", "yyyy-mm-dd hh:mm:ss.000"),
            // A month stays a month.
            ("45350.5", "mm/yyyy"),
            // Four digits are more than Excel has.
            ("0.5", "mm:ss.0000"),
        ]),
        [
            "05:07",
            "5:7",
            "05:07.3",
            "9:05:07.26",
            "09:05:07.260",
            "32707.3",
            "05:07.3 AM",
            "1:00:00.0",
            "0:59:59.9",
            "2024-02-28 12:00:00.000",
            "02/2024",
            "0.5",
        ]
    );
}

/// A cell shows the time that HOUR, MINUTE and SECOND answer for it: every whole hour on several
/// dates, a minute and a second past it, and the last instant of a day.
#[test]
fn the_time_shown_is_the_time_hour_minute_and_second_answer() {
    for day in [0, 36525, 45350, 45351, 46382] {
        let mut seconds: Vec<f64> = (0..24)
            .flat_map(|h| [0, 60, 3599].map(|s| f64::from(h * 3600 + s)))
            .collect();
        seconds.push(86_399.999_6);
        let values: Vec<String> = seconds
            .iter()
            .map(|s| (f64::from(day) + s / 86_400.0).to_string())
            .collect();
        let cells: Vec<(&str, &str)> = values.iter().map(|v| (v.as_str(), "h:m:s")).collect();
        let parts: Vec<(String, Cell)> = values
            .iter()
            .zip(shown(&cells))
            .map(|(v, text)| {
                let f = format!("=HOUR({v})&\":\"&MINUTE({v})&\":\"&SECOND({v})");
                (f, s(&text))
            })
            .collect();
        let parts: Vec<(&str, Cell)> = parts.iter().map(|(f, c)| (f.as_str(), c.clone())).collect();
        expect(&[], &parts);
        let want: Vec<String> = seconds
            .iter()
            .map(|s| s.round() as u32 % 86_400)
            .map(|s| format!("{}:{}:{}", s / 3600, s / 60 % 60, s % 60))
            .collect();
        assert_eq!(shown(&cells), want, "{day}");
    }
}
