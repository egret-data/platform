//! G6 T2: cost and panic guards. A formula whose loops would run too long is refused before
//! IronCalc evaluates anything (the cost is summed over the whole workbook, and an argument that
//! is computed counts as its maximum), and a function that panics breaks only its own cell.
//!
//! FACT, FACTDOUBLE, COMBIN and COMBINA (published by T1) loop once per unit of their argument,
//! so they carry the model-level checks; the T3 functions (WORKDAY, ...) are checked through
//! [`cost`] until their batch publishes them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::cost::{self, Arg, ParsedFormula, MAX_LOOP_STEPS, UNBOUNDED};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};

fn grid(cells: &[(u32, u32, String)]) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        g.cells.insert(
            (*r, *c),
            GridCell {
                input: input.clone(),
                style: StyleAttrs::default(),
            },
        );
    }
    g
}

fn cells(list: &[(u32, u32, &str)]) -> Vec<(u32, u32, String)> {
    list.iter()
        .map(|(r, c, i)| (*r, *c, i.to_string()))
        .collect()
}

fn one_tab(list: &[(u32, u32, &str)]) -> SheetModel {
    SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&cells(list)))])
        .expect("the open does not fail")
}

fn value(m: &SheetModel, key: &str, r: u32, c: u32) -> Cell {
    m.read(
        key,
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

fn too_costly(name: &str) -> Cell {
    Cell::E {
        v: "#NUM!".into(),
        m: Some(format!(
            "{name} would take too long here; use a smaller range or fewer copies"
        )),
    }
}

/// Whether the cost guard refused the cell (any function).
fn refused(m: &SheetModel, key: &str, r: u32, c: u32) -> bool {
    match value(m, key, r, c) {
        Cell::E { m: Some(note), .. } => {
            note.ends_with("would take too long here; use a smaller range or fewer copies")
        }
        _ => false,
    }
}

fn set(m: &mut SheetModel, key: &str, r: u32, c: u32, input: &str) {
    let g = m.grids_mut().remove(key).unwrap();
    if input.is_empty() {
        g.cells.remove(&(r, c));
    } else {
        g.cells.insert(
            (r, c),
            GridCell {
                input: input.into(),
                style: StyleAttrs::default(),
            },
        );
    }
    let touched = BTreeMap::from([(key.to_string(), BTreeSet::from([(r, c)]))]);
    m.sync(&touched).expect("sync does not fail");
}

/// `input` parsed as the formula of cell (0, row, 0) on a one-sheet workbook.
fn parsed(input: &str, row: u32) -> ParsedFormula {
    let mut p = cost::parse(input).expect("a formula");
    p.cell = (0, row, 0);
    p
}

#[test]
fn costly_date_loops_are_refused_before_evaluation() {
    // 50,000 copies of a date loop that walks to the last date (2,958,465 steps each).
    // The check gets the formulas alone, so it cannot evaluate one; the same number of copies goes
    // through a whole model below, with a clock that would show a slow check.
    let copies = (0..50_000).map(|r| parsed("=WORKDAY(1,1E9)", r));
    let err = cost::check_workbook(copies).expect_err("refused");
    assert!(err.refused.len() >= 49_000, "{}", err.refused.len());
    assert!(err.refused.iter().all(|(_, name)| name == "WORKDAY"));
    // A holiday range of 100,000 cells is walked by every copy, 12 steps a cell (116 ns).
    let copies = (0..42).map(|r| parsed("=WORKDAY(1,10,Z1:Z100000)", r));
    assert!(cost::check_workbook(copies).is_err());
    // A computed argument counts as the maximum (every date, 2 steps a day): 9 copies already
    // pass 50 million steps.
    let copies = (0..9).map(|r| parsed("=NETWORKDAYS(1,1+A1)", r));
    assert!(cost::check_workbook(copies).is_err());
    let copies = (0..8).map(|r| parsed("=NETWORKDAYS(1,1+A1)", r));
    assert!(cost::check_workbook(copies).is_ok());

    // In the model: FACT loops once per unit of its argument. 50,000 copies of a billion steps
    // would take hours; every one is refused and nothing else is held up.
    let mut list: Vec<(u32, u32, String)> = (0..50_000)
        .map(|r| (r, 0, "=FACT(1E9)".to_string()))
        .collect();
    list.push((0, 1, "=2+3".into()));
    let start = Instant::now();
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&list))]).unwrap();
    eprintln!("50,000 refused copies opened in {:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(60));
    for r in [0, 1, 25_000, 49_999] {
        assert_eq!(value(&m, "t1", r, 0), too_costly("FACT"), "row {r}");
    }
    assert_eq!(value(&m, "t1", 0, 1), Cell::N { v: "5".into() });

    // The costly argument sits in another cell: a typed number is read, a formula is the max.
    let m = one_tab(&[
        (0, 0, "1E9"),
        (0, 1, "=FACT(A1)"),
        (1, 0, "=5"),
        (1, 1, "=FACT(A2)"),
        (2, 0, "5"),
        (2, 1, "=FACT(A3)"),
        (3, 1, "=ABS(ABS(ABS(FACTDOUBLE(1E12))))"),
        (4, 1, "=COMBINA(2,1E12)"),
    ]);
    assert_eq!(value(&m, "t1", 0, 1), too_costly("FACT"));
    assert_eq!(value(&m, "t1", 1, 1), too_costly("FACT"));
    assert_eq!(value(&m, "t1", 2, 1), Cell::N { v: "120".into() });
    assert_eq!(value(&m, "t1", 3, 1), too_costly("FACTDOUBLE"));
    assert_eq!(value(&m, "t1", 4, 1), too_costly("COMBINA"));
}

/// 200 copies of each full-span date loop (2,958,465 days, 35 to 40 ms each in a release build)
/// would hold the worker for about 30 s. The cost guard lets only what fits in
/// [`MAX_LOOP_STEPS`] run, so the whole sheet opens within the plan's 2 s ceiling (release).
#[test]
fn a_sheet_of_full_span_date_loops_stays_within_the_run_budget() {
    let forms = [
        "=NETWORKDAYS(1,2958465)",
        "=NETWORKDAYS.INTL(1,2958465,1)",
        "=WORKDAY(1,1E9)",
        "=WORKDAY.INTL(1,1E9,1)",
    ];
    let mut list = Vec::new();
    for (c, f) in forms.iter().enumerate() {
        list.extend((0..200).map(|r| (r, c as u32, f.to_string())));
    }
    let start = Instant::now();
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&list))]).unwrap();
    let took = start.elapsed();
    let ran = (0..200u32)
        .flat_map(|r| (0..4u32).map(move |c| (r, c)))
        .filter(|&(r, c)| !refused(&m, "t1", r, c))
        .count();
    eprintln!("800 full-span date loops: {ran} ran, opened in {took:?}");
    assert!(ran >= 1, "at least one fits");
    assert!(ran < 800, "the guard refused some");
    if !cfg!(debug_assertions) {
        assert!(took < Duration::from_secs(2), "{took:?}");
    }
}

#[test]
fn the_cost_is_summed_over_the_whole_workbook() {
    // 20 copies of a million steps per tab fit on one tab; 60 across three tabs do not. The
    // most costly copies go first, ties from the end, until the rest fits: 10 are refused.
    // (IronCalc 0.9.1 answers COMBIN(n,n) for a large n with #NUM!, an overflow; what matters
    // here is which cells ran.)
    let copies: Vec<(u32, u32, String)> = (0..20)
        .map(|r| (r, 0, "=COMBIN(1000000,1000000)".to_string()))
        .collect();
    let m = SheetModel::build(vec![
        ("a".into(), "A".into(), grid(&copies)),
        ("b".into(), "B".into(), grid(&copies)),
        ("c".into(), "C".into(), grid(&copies)),
    ])
    .unwrap();
    let refused_cell = |m: &SheetModel, key: &str, r: u32| refused(m, key, r, 0);
    let mut refused = Vec::new();
    for key in ["a", "b", "c"] {
        for r in 0..20 {
            if refused_cell(&m, key, r) {
                assert_eq!(value(&m, key, r, 0), too_costly("COMBIN"));
                refused.push((key, r));
            }
        }
    }
    let want: Vec<(&str, u32)> = (10..20).map(|r| ("c", r)).collect();
    assert_eq!(refused, want);
    const { assert!(60 * 1_000_000 > MAX_LOOP_STEPS && 20 * 1_000_000 < MAX_LOOP_STEPS) };
}

#[test]
fn one_workday_is_fine() {
    assert!(cost::check_workbook([parsed("=WORKDAY(1,1E9)", 0)].into_iter()).is_ok());
    let copies = (0..1_000).map(|r| parsed("=WORKDAY(TODAY(),10)", r));
    assert!(cost::check_workbook(copies).is_ok());
    let m = one_tab(&[
        (0, 0, "=FACT(170)"),
        (1, 0, "=COMBIN(1000000,3)"),
        (2, 0, "=FACTDOUBLE(6)"),
    ]);
    assert!(matches!(value(&m, "t1", 0, 0), Cell::N { .. }));
    assert_eq!(
        value(&m, "t1", 1, 0),
        Cell::N {
            v: "166666166667000000".into()
        }
    );
    assert_eq!(value(&m, "t1", 2, 0), Cell::N { v: "48".into() });
}

#[test]
fn a_cost_just_under_the_limit_runs_and_one_step_over_is_refused() {
    // FACT costs one step a unit, so FACT(50,000,000) is exactly the budget.
    let steps = |n: f64| cost::worst_case_steps("FACT", &[Arg::Number(n)]);
    assert_eq!(steps(50_000_000.0), MAX_LOOP_STEPS);
    assert_eq!(steps(50_000_000.9), MAX_LOOP_STEPS, "fractions floor");
    assert_eq!(steps(-50_000_000.0), MAX_LOOP_STEPS, "the sign is ignored");
    assert!(cost::check_workbook([parsed("=FACT(50000000)", 0)].into_iter()).is_ok());
    let err = cost::check_workbook([parsed("=FACT(50000001)", 0)].into_iter()).unwrap_err();
    assert_eq!(err.refused, vec![((0, 0, 0), "FACT".to_string())]);
    assert_eq!(err.total, MAX_LOOP_STEPS + 1);
    // Two halves fit; one more step refuses the later of the two most costly copies only.
    let halves = || vec![parsed("=FACT(25000000)", 0), parsed("=FACT(25000000)", 1)];
    assert!(cost::check_workbook(halves().into_iter()).is_ok());
    let mut list = halves();
    list.push(parsed("=FACT(1)", 2));
    let err = cost::check_workbook(list.into_iter()).unwrap_err();
    assert_eq!(err.refused, vec![((0, 1, 0), "FACT".to_string())]);
    assert_eq!(err.total, MAX_LOOP_STEPS + 1);
}

#[test]
fn nested_calls_count_every_level_and_a_call_argument_is_the_maximum() {
    // The inner call is counted, and the outer one reads it as computed: every date.
    let p = parsed("=WORKDAY(1,WORKDAY(1,10))", 0);
    assert_eq!(p.calls.len(), 2);
    let one = 2_958_465 + (10 * 7 + 7);
    assert!(16 * one < MAX_LOOP_STEPS && 17 * one > MAX_LOOP_STEPS);
    let copies = |n: u32| (0..n).map(|r| parsed("=WORKDAY(1,WORKDAY(1,10))", r));
    assert!(cost::check_workbook(copies(16)).is_ok());
    assert!(cost::check_workbook(copies(17)).is_err());
    // A call buried under arithmetic and other functions is still found.
    let p = parsed("=1+ABS(-(2*SUM(3,MAX(4,FACT(1E9)))))", 0);
    assert_eq!(p.calls.len(), 1);
    assert_eq!(p.calls[0].name, "FACT");

    // In the model: FACT(FACT(3)) reads its argument as computed, so it is refused even
    // though 720 would be cheap (the plan: a non-literal argument counts as the maximum).
    let deep = format!("={}FACT(1E9){}", "ABS(".repeat(40), ")".repeat(40));
    let m = one_tab(&[
        (0, 0, "=FACT(FACT(3))"),
        (1, 0, &deep),
        (2, 0, "=FACT(A1:A3)"),
        (3, 0, "=FACT(3)*FACT(4)"),
    ]);
    assert_eq!(value(&m, "t1", 0, 0), too_costly("FACT"));
    assert_eq!(value(&m, "t1", 1, 0), too_costly("FACT"));
    assert_eq!(value(&m, "t1", 2, 0), too_costly("FACT"));
    assert_eq!(value(&m, "t1", 3, 0), Cell::N { v: "144".into() });
}

#[test]
fn whole_column_and_whole_row_ranges_count_every_cell() {
    let p = parsed("=WORKDAY(1,1,Z:Z)", 0);
    assert_eq!(p.calls[0].args[2], Arg::Range(1_048_576, 1));
    let p = parsed("=WORKDAY(1,1,1:1)", 0);
    assert_eq!(p.calls[0].args[2], Arg::Range(1, 16_384));
    // A whole-column holiday list: 1,048,590 days plus 12 steps a cell, about 13.6 million.
    let one = 1_048_590 + 1_048_576 * 12;
    assert!(3 * one < MAX_LOOP_STEPS && 4 * one > MAX_LOOP_STEPS);
    let copies = |n: u32| (0..n).map(|r| parsed("=WORKDAY(1,1,Z:Z)", r));
    assert!(cost::check_workbook(copies(3)).is_ok());
    assert!(cost::check_workbook(copies(4)).is_err());
    // The whole sheet in one range is refused on its own.
    let err = cost::check_workbook([parsed("=SUMPRODUCT(A:XFD)", 0)].into_iter()).unwrap_err();
    assert_eq!(err.refused, vec![((0, 0, 0), "SUMPRODUCT".to_string())]);
    // In the model: a whole column where FACT wants a number is computed, so refused.
    let m = one_tab(&[(0, 1, "=FACT(A:A)")]);
    assert_eq!(value(&m, "t1", 0, 1), too_costly("FACT"));
}

#[test]
fn cost_arithmetic_saturates_instead_of_overflowing() {
    let w = cost::worst_case_steps;
    assert_eq!(w("FACT", &[Arg::Number(1E308)]), UNBOUNDED);
    assert_eq!(w("FACT", &[Arg::Number(-1E308)]), UNBOUNDED);
    assert_eq!(w("FACT", &[Arg::Number(f64::INFINITY)]), UNBOUNDED);
    assert_eq!(w("FACT", &[Arg::Number(f64::NAN)]), UNBOUNDED);
    assert_eq!(w("FACT", &[Arg::Number(1.8E19)]), UNBOUNDED);
    assert_eq!(w("FACTDOUBLE", &[Arg::Number(1E308)]), UNBOUNDED / 2);
    assert_eq!(
        w("SUMPRODUCT", &[Arg::Range(u64::MAX, u64::MAX)]),
        UNBOUNDED
    );
    assert_eq!(
        w(
            "DSUM",
            &[
                Arg::Range(u64::MAX, 2),
                Arg::Number(1.0),
                Arg::Range(u64::MAX, u64::MAX)
            ]
        ),
        UNBOUNDED
    );
    assert_eq!(w("MULTINOMIAL", &vec![Arg::Number(1E18); 30]), UNBOUNDED);
    assert_eq!(
        w(
            "VDB",
            &[
                Arg::Missing,
                Arg::Missing,
                Arg::Missing,
                Arg::Number(1E308),
                Arg::Number(1E308)
            ]
        ),
        UNBOUNDED
    );
    // Date loops stop at the last date whatever the arguments say.
    assert_eq!(
        w("NETWORKDAYS", &[Arg::Number(-1E308), Arg::Number(1E308)]),
        2_958_465 * 2
    );
    assert_eq!(
        w(
            "WORKDAY",
            &[
                Arg::Number(1.0),
                Arg::Number(1E308),
                Arg::Range(u64::MAX, u64::MAX)
            ]
        ),
        UNBOUNDED
    );
    // A workbook of unbounded formulas: the total saturates and every one is refused.
    let copies = (0..1_000).map(|r| parsed("=FACT(1E308)", r));
    let err = cost::check_workbook(copies).unwrap_err();
    assert_eq!(err.total, u64::MAX);
    assert_eq!(err.refused.len(), 1_000);
    let m = one_tab(&[(0, 0, "=FACT(1E308)"), (1, 0, "=FACT(-1E308)")]);
    assert_eq!(value(&m, "t1", 0, 0), too_costly("FACT"));
    assert_eq!(value(&m, "t1", 1, 0), too_costly("FACT"));
}

#[test]
fn inverse_gamma_and_chisq_inverses_are_guarded() {
    // Measured 2026-12-30, release build, one evaluation at the shape cap: GAMMA.INV(0.5,1E6,1)
    // 0.5 ms and CHISQ.INV(0.5,2E6) 0.5 ms. The search brackets within a factor of two, calls
    // the incomplete gamma once there and bisects at most 200 times, each call costing about
    // sqrt(shape) turns; the bracket walk is the fixed 5,000.
    let w = cost::worst_case_steps;
    let gamma = w(
        "GAMMA.INV",
        &[Arg::Number(0.5), Arg::Number(1e6), Arg::Number(1.0)],
    );
    let chi = w("CHISQ.INV", &[Arg::Number(0.5), Arg::Number(2e6)]);
    assert_eq!(gamma, 65_000);
    assert_eq!(chi, 65_000);
    for (name, f) in [
        ("GAMMAINV", "=GAMMAINV(0.5,1E6,1)"),
        ("CHISQ.INV.RT", "=CHISQ.INV.RT(0.5,2E6)"),
        ("CHIINV", "=CHIINV(0.5,2E6)"),
    ] {
        let p = parsed(f, 0);
        assert_eq!(p.calls.len(), 1, "{name}");
        assert_eq!(p.calls[0].name, name);
        assert_eq!(w(name, &p.calls[0].args), 65_000, "{name}");
    }
    // 769 copies fit the 50 million step budget instead of about 80.
    let copies = |n: u32| (0..n).map(|r| parsed("=GAMMA.INV(0.5,1E6,1)", r));
    let fits = (MAX_LOOP_STEPS / gamma) as u32;
    assert_eq!(fits, 769, "{fits}");
    assert!(cost::check_workbook(copies(fits)).is_ok());
    assert!(cost::check_workbook(copies(fits + 1)).is_err());
    // The two ends, an invalid shape and a shape over the cap do no loop.
    assert_eq!(w("CHISQ.INV", &[Arg::Number(0.0), Arg::Number(1e10)]), 0);
    assert_eq!(w("CHISQ.INV", &[Arg::Number(1.0), Arg::Number(1e10)]), 0);
    assert_eq!(
        w(
            "GAMMA.INV",
            &[Arg::Number(0.5), Arg::Number(1e6 + 1.0), Arg::Number(1.0)]
        ),
        0
    );
    // A computed shape counts as the cap and never as nothing.
    assert_eq!(
        w(
            "GAMMA.INV",
            &[Arg::Number(0.5), Arg::Computed(1), Arg::Number(1.0)]
        ),
        65_000
    );
}

/// S2-1: a shape or df that is computed counts as the solver's cap in the cost guard, so 500
/// inverse cells fit one workbook each; a shape over the cap is #NUM! with a sentence.
#[test]
fn computed_shapes_and_dfs_fit_the_inverse_gamma_cost_guard() {
    const SHAPE_NOTE: &str = "GAMMA.INV and CHISQ.INV here solve a shape up to 1,000,000 (degrees of freedom up to 2,000,000); use a smaller value";
    // 500 cells of =CHISQ.INV(0.95,$B$2-1) with B2 = 11: df = 10.
    let mut cells: Vec<(u32, u32, String)> = (0..500)
        .map(|r| (r, 0, "=CHISQ.INV(0.95,$B$2-1)".to_string()))
        .collect();
    cells.push((1, 1, "11".into()));
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&cells))]).unwrap();
    for r in 0..500u32 {
        assert_eq!(
            value(&m, "t1", r, 0),
            Cell::N {
                v: "18.307038053275132".into()
            },
            "row {r}"
        );
    }
    // 500 cells of =GAMMA.INV(0.5,$B$1,1) with B1 = =1+1.
    let mut cells: Vec<(u32, u32, String)> = (0..500)
        .map(|r| (r, 0, "=GAMMA.INV(0.5,$B$1,1)".to_string()))
        .collect();
    cells.push((0, 1, "=1+1".into()));
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&cells))]).unwrap();
    for r in 0..500u32 {
        assert!(
            matches!(value(&m, "t1", r, 0), Cell::N { .. }),
            "row {r}: {:?}",
            value(&m, "t1", r, 0)
        );
    }
    // Over the cap: #NUM! with a sentence. At the cap: a number.
    let m = one_tab(&[
        (0, 0, "=GAMMA.INV(0.5,1000001,1)"),
        (1, 0, "=GAMMA.INV(0.5,1000000,1)"),
        (2, 0, "=CHISQ.INV(0.95,2000002)"),
        (3, 0, "=CHISQ.INV(0.95,2000000)"),
    ]);
    let over = Cell::E {
        v: "#NUM!".into(),
        m: Some(SHAPE_NOTE.into()),
    };
    assert_eq!(value(&m, "t1", 0, 0), over);
    assert!(matches!(value(&m, "t1", 1, 0), Cell::N { .. }));
    assert_eq!(value(&m, "t1", 2, 0), over);
    assert!(matches!(value(&m, "t1", 3, 0), Cell::N { .. }));
    // The worst workbook the guard still admits: 769 cells at the cap (50M steps); it opened in
    // 392 ms in a release build, and the test allows 10 s.
    let mut cells: Vec<(u32, u32, String)> = (0..769)
        .map(|r| (r, 0, "=GAMMA.INV(0.5,$B$1,1)".to_string()))
        .collect();
    cells.push((0, 1, "1000000".into()));
    let started = Instant::now();
    let m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&cells))]).unwrap();
    let took = started.elapsed();
    eprintln!("769 cells at the cap: opened in {took:?}");
    for r in 0..769u32 {
        let v = value(&m, "t1", r, 0);
        assert!(!refused(&m, "t1", r, 0), "row {r}");
        assert!(matches!(v, Cell::N { .. }), "row {r}: {v:?}");
    }
    if !cfg!(debug_assertions) {
        assert!(took < Duration::from_secs(10), "{took:?}");
    }
}

#[test]
fn depreciation_loops_are_guarded_by_their_period() {
    // G6 T3c: DB walks every period before the one asked, AMORDEGRC and AMORLINC every period up
    // to it; a period of 1E308 would loop until the worker is abandoned.
    let w = cost::worst_case_steps;
    let big = |i: usize, n: usize| {
        let mut a = vec![Arg::Number(1.0); n];
        a[i] = Arg::Number(1E308);
        a
    };
    assert_eq!(w("DB", &big(3, 4)), UNBOUNDED);
    assert_eq!(w("AMORDEGRC", &big(4, 7)), UNBOUNDED);
    assert_eq!(w("AMORLINC", &big(4, 7)), UNBOUNDED);
    let m = one_tab(&[
        (0, 0, "=DB(2147483648,0,1E308,1E308)"),
        (1, 0, "=AMORDEGRC(2400,39679,39813,300,1E308,0.15,1)"),
        (2, 0, "=AMORLINC(2400,39679,39813,300,1E308,0.15,1)"),
        (3, 0, "=DB(1000000,100000,6,1,7)"),
        (4, 0, "=AMORLINC(2400,39679,39813,300,1,0.15,1)"),
    ]);
    assert_eq!(value(&m, "t1", 0, 0), too_costly("DB"));
    assert_eq!(value(&m, "t1", 1, 0), too_costly("AMORDEGRC"));
    assert_eq!(value(&m, "t1", 2, 0), too_costly("AMORLINC"));
    assert_eq!(
        value(&m, "t1", 3, 0),
        Cell::N {
            v: "186083.33333333334".into()
        }
    );
    assert_eq!(value(&m, "t1", 4, 0), Cell::N { v: "360".into() });
}

#[test]
fn mixed_case_and_prefixed_names_do_not_slip_past_the_guard() {
    for f in [
        "=fact(1E9)",
        "=FaCt(1E9)",
        "=_xlfn.FACT(1E9)",
        "=_xlfn.fAcT(1E9)",
    ] {
        let p = parsed(f, 0);
        assert_eq!(p.calls.len(), 1, "{f}");
        assert_eq!(p.calls[0].name, "FACT", "{f}");
    }
    let cases = [
        ("=fact(1E9)", too_costly("FACT")),
        ("=FaCt(1E9)", too_costly("FACT")),
        ("=_xlfn.FACT(1E9)", too_costly("FACT")),
        ("=-FACT(1E9)", too_costly("FACT")),
        ("=+fact(1E9)", too_costly("FACT")),
        ("=@FACT(1E9)", too_costly("FACT")),
        ("=factdouble(1E12)", too_costly("FACTDOUBLE")),
        ("=_xlfn.CombinA(2,1E12)", too_costly("COMBINA")),
        // The closing bracket is added the way the model reads it.
        ("=fact(1E9", too_costly("FACT")),
        // IronCalc does not know an upper-case prefix: no call, so refused by name and never
        // evaluated.
        (
            "=_XLFN.fact(1E9)",
            Cell::E {
                v: "#NAME?".into(),
                m: Some("Egret does not support FACT yet".into()),
            },
        ),
    ];
    let list: Vec<(u32, u32, &str)> = cases
        .iter()
        .enumerate()
        .map(|(r, (f, _))| (r as u32, 0, *f))
        .collect();
    let m = one_tab(&list);
    for (r, (f, want)) in cases.iter().enumerate() {
        assert_eq!(&value(&m, "t1", r as u32, 0), want, "{f}");
    }
    // The name inside text is not a call.
    assert!(parsed("=\"FACT(1E9)\"", 0).calls.is_empty());
    let m = one_tab(&[(0, 0, "FACT(1E9)"), (1, 0, "=\"FACT(1E9)\"")]);
    assert_eq!(
        value(&m, "t1", 0, 0),
        Cell::S {
            v: "FACT(1E9)".into()
        }
    );
    assert_eq!(
        value(&m, "t1", 1, 0),
        Cell::S {
            v: "FACT(1E9)".into()
        }
    );
}

#[test]
fn a_panicking_function_only_breaks_its_own_cell() {
    // IronCalc 0.9.1 panics (debug builds) on a date argument of -1E308. The fuzz finds no
    // other panicking function among the published ones, so a date one stands in.
    let mut list = cells(&[
        (0, 0, "=EDATE(1,-1E308)"),
        (0, 1, "=2+3"),
        (0, 2, "=B1*2"),
        (0, 3, "=A1"),
    ]);
    list.extend((1..2_000).map(|r| (r, 0, format!("=DATE(2020,{},1)", r % 12 + 1))));
    let mut m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&list))])
        .expect("the open does not fail");
    let broken = |m: &SheetModel, r, c| match value(m, "t1", r, c) {
        Cell::E { v, m } => v == "#NUM!" && m.is_some(),
        _ => false,
    };
    assert!(broken(&m, 0, 0), "{:?}", value(&m, "t1", 0, 0));
    assert_eq!(value(&m, "t1", 0, 1), Cell::N { v: "5".into() });
    assert_eq!(value(&m, "t1", 0, 2), Cell::N { v: "10".into() });
    assert!(matches!(value(&m, "t1", 0, 3), Cell::E { .. }));
    for r in 1..2_000 {
        assert!(matches!(value(&m, "t1", r, 0), Cell::N { .. }), "row {r}");
    }
    // A later edit that panics is looked for among the changed cells first (it and the cell
    // set aside before), not by bisecting all 2,000 date formulas.
    let before = m.evaluations();
    set(&mut m, "t1", 5, 5, "=DATE(B1,-1E308,B1)");
    assert!(broken(&m, 5, 5), "{:?}", value(&m, "t1", 5, 5));
    assert!(broken(&m, 0, 0));
    assert!(
        m.evaluations() - before <= 6,
        "{}",
        m.evaluations() - before
    );
    assert_eq!(value(&m, "t1", 0, 2), Cell::N { v: "10".into() });
    assert!(matches!(value(&m, "t1", 1_999, 0), Cell::N { .. }));
    // Fixed: it computes again.
    set(&mut m, "t1", 0, 0, "=EDATE(1,1)");
    assert_eq!(value(&m, "t1", 0, 0), Cell::N { v: "32".into() });
}

#[test]
fn an_edit_that_lowers_the_cost_clears_the_refusal() {
    let mut m = one_tab(&[(0, 0, "1E9"), (0, 1, "=FACT(A1)"), (1, 1, "=FACT(1E9)")]);
    assert_eq!(value(&m, "t1", 0, 1), too_costly("FACT"));
    assert_eq!(value(&m, "t1", 1, 1), too_costly("FACT"));
    // Only the argument cell changes: the formula computes and the sentence is gone.
    set(&mut m, "t1", 0, 0, "5");
    assert_eq!(value(&m, "t1", 0, 1), Cell::N { v: "120".into() });
    set(&mut m, "t1", 1, 1, "=FACT(4)");
    assert_eq!(value(&m, "t1", 1, 1), Cell::N { v: "24".into() });
    // Too many copies, then fewer: the refused ones come back.
    let copies: Vec<(u32, u32, String)> = (0..60)
        .map(|r| (r, 0, "=COMBIN(1000000,1000000)".to_string()))
        .collect();
    let mut m = SheetModel::build(vec![("t1".into(), "Sheet1".into(), grid(&copies))]).unwrap();
    assert_eq!(value(&m, "t1", 59, 0), too_costly("COMBIN"));
    let g = m.grids_mut().remove("t1").unwrap();
    for r in 0..10 {
        g.cells.remove(&(r, 0));
    }
    let touched = BTreeMap::from([("t1".to_string(), (0..10).map(|r| (r, 0)).collect())]);
    m.sync(&touched).unwrap();
    for r in 10..60 {
        assert!(!refused(&m, "t1", r, 0), "row {r}");
    }
}

/// The arguments the fuzz draws from (plan G6 T2 step 5). `B1` is blank, `C1` holds an error.
const FUZZ_ARGS: [&str; 12] = [
    "-1E308",
    "-1",
    "0",
    "0.5",
    "1",
    "2147483648",
    "1E308",
    "\"\"",
    "\"x\"",
    "TRUE",
    "B1",
    "C1",
];

/// Functions known to panic IronCalc 0.9.1 in debug builds (an overflow on a date argument
/// such as -1E308). Both are spec §8 functions; the model's quarantine sets their cell aside
/// (`a_panicking_function_only_breaks_its_own_cell`). Any other panicking function fails the
/// fuzz and moves to the refused list.
///
/// The twelve D* functions panic on a field past i32 (database.rs adds 1 to it): the G6 join
/// builds ironcalc_base with overflow checks in every profile, so the wrap that returned a wrong
/// 0 in release now panics and the quarantine answers #NUM! (`tests/g6_dstar_field.rs`).
const QUARANTINED_PANICS: [&str; 14] = [
    "DATE", "EDATE", "DAVERAGE", "DCOUNT", "DCOUNTA", "DGET", "DMAX", "DMIN", "DPRODUCT", "DSTDEV",
    "DSTDEVP", "DSUM", "DVAR", "DVARP",
];

/// The longest one fuzz call may take (the fastest of 3 runs, so a stalled run is not counted).
/// 100 ms holds in release, where the run budget is measured. Debug keeps the panic check with
/// 1 s: unoptimised, the date loops (NETWORKDAYS, WORKDAY and their .INTL forms at a guarded
/// span) take 115-380 ms, already at 858b4c466, before the G6 join.
const FUZZ_CALL_LIMIT: Duration = if cfg!(debug_assertions) {
    Duration::from_secs(1)
} else {
    Duration::from_millis(100)
};

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Seeded calls over the published sheet functions (or `FUZZ_FUNCTIONS=A,B,…`, e.g. a T3
/// batch before it publishes), each through the cost guard first, then IronCalc. No call may
/// panic or take over [`FUZZ_CALL_LIMIT`]; a call the guard refuses never runs.
///
/// `FUZZ_SEED` (default 1) and `FUZZ_CALLS` (default 200,000) split long runs: run seeds 1..k
/// with `FUZZ_CALLS=200000/k` each, under `systemd-run --user --scope -p MemoryMax=4G --
/// timeout 300`.
#[test]
#[ignore = "fuzz: run on demand (G6 T2, T3 batches)"]
fn fuzz_sheet_functions() {
    use egret_sheets_formula::registry::{self, Path};
    use rand::{Rng, SeedableRng};
    use std::sync::mpsc;

    let seed: u64 = env_or("FUZZ_SEED", 1);
    let calls: usize = env_or("FUZZ_CALLS", 200_000);
    let names: Vec<(String, usize, usize)> = match std::env::var("FUZZ_FUNCTIONS") {
        Ok(list) if !list.is_empty() => list
            .split(',')
            .map(|n| {
                let (min, max) = registry::lookup(n)
                    .map(registry::arity)
                    .unwrap_or((0, Some(4)));
                (n.trim().to_ascii_uppercase(), min, max.unwrap_or(min + 3))
            })
            .collect(),
        _ => registry::all()
            .iter()
            .filter(|d| registry::is_published(d.name, Path::Sheet))
            .map(|d| {
                let (min, max) = registry::arity(d);
                (d.name.to_string(), min, max.unwrap_or(min + 3).min(min + 3))
            })
            .collect(),
    };
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let formulas: Vec<String> = (0..calls)
        .map(|_| {
            let (name, min, max) = &names[rng.gen_range(0..names.len())];
            let n = rng.gen_range(*min..=*max);
            let args: Vec<&str> = (0..n)
                .map(|_| FUZZ_ARGS[rng.gen_range(0..FUZZ_ARGS.len())])
                .collect();
            format!("={name}({})", args.join(","))
        })
        .collect();

    // A worker evaluates; this thread watches it so a hang names its formula.
    let (tx, rx) = mpsc::channel::<(usize, Option<Duration>)>();
    let work = formulas.clone();
    let worker = std::thread::spawn(move || {
        let fresh = || {
            let mut m = ironcalc_base::Model::new_empty("fuzz", "en", "UTC", "en").unwrap();
            m.set_user_input(0, 1, 3, "=1/0".into()).unwrap();
            m
        };
        let mut model = fresh();
        let mut guarded = 0usize;
        for (i, f) in work.iter().enumerate() {
            let p = cost::parse(f).expect("a formula");
            if cost::check_workbook([p].into_iter()).is_err() {
                guarded += 1;
                tx.send((i, None)).unwrap();
                continue;
            }
            let run = |model: &mut ironcalc_base::Model| {
                let start = Instant::now();
                let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    model.set_user_input(0, 1, 1, f.clone()).unwrap();
                    model.evaluate();
                }))
                .is_ok();
                (ok, start.elapsed())
            };
            let (ok, mut took) = run(&mut model);
            if !ok {
                model = fresh();
            } else if took > FUZZ_CALL_LIMIT {
                // A busy machine can stall one call: slow means slow on every one of 3 runs.
                for _ in 0..2 {
                    took = took.min(run(&mut model).1);
                }
            }
            tx.send((i, ok.then_some(took).or(Some(Duration::MAX))))
                .unwrap();
        }
        guarded
    });
    let mut panics: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut slow: Vec<(String, Duration)> = Vec::new();
    let mut slowest = (Duration::ZERO, String::new());
    let mut done = 0usize;
    while done < calls {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok((i, took)) => {
                done += 1;
                let f = &formulas[i];
                match took {
                    Some(Duration::MAX) => {
                        let name = f[1..f.find('(').unwrap()].to_string();
                        panics.entry(name).or_default().push(f.clone());
                    }
                    Some(t) => {
                        if t > slowest.0 {
                            slowest = (t, f.clone());
                        }
                        if t > FUZZ_CALL_LIMIT {
                            slow.push((f.clone(), t));
                        }
                    }
                    None => {}
                }
            }
            Err(_) => panic!(
                "hung for 5 s after call {done}: {}",
                formulas.get(done).map(String::as_str).unwrap_or("?")
            ),
        }
    }
    let guarded = worker.join().unwrap();
    eprintln!(
        "fuzz seed={seed} calls={calls} functions={} guarded={guarded} slowest={:?} {}",
        names.len(),
        slowest.0,
        slowest.1
    );
    for (name, list) in &panics {
        eprintln!("PANIC {name} x{}: {}", list.len(), list[0]);
    }
    for (f, t) in &slow {
        eprintln!("SLOW {t:?}: {f}");
    }
    let unknown: Vec<&String> = panics
        .keys()
        .filter(|n| !QUARANTINED_PANICS.contains(&n.as_str()))
        .collect();
    assert!(
        unknown.is_empty() && slow.is_empty(),
        "see PANIC / SLOW lines; unknown panics {unknown:?}"
    );
}

/// Times the loops the cost weights in [`cost`] are taken from: one evaluation of each formula,
/// divided by the turns [`cost`] counts for it. Run it in release for numbers comparable to the
/// weights (`cargo test --release --test g6_function_guards measure_loop_costs -- --ignored
/// --nocapture`, `MEASURE_ONLY=<prefix>` for one case).
#[test]
#[ignore = "measurement: run on demand when a weight changes (G6 T2, T3 batches)"]
fn measure_loop_costs() {
    let filled = |n: usize, v: &str| -> Vec<(i32, i32, String)> {
        (1..=n as i32).map(|r| (r, 1, v.to_string())).collect()
    };
    let mut flows = vec![(1, 1, "-1000".to_string())];
    flows.extend((2..=10_000).map(|r| (r, 1, "1".to_string())));
    let mut xflows = flows.clone();
    xflows.extend((1..=10_000).map(|r| (r, 2, format!("{}", 40000 + r))));
    type Case<'a> = (&'a str, &'a str, f64, Vec<(i32, i32, String)>);
    let cases: Vec<Case> = vec![
        ("FACT", "=FACT(1E7)", 1e7, vec![]),
        ("FACTDOUBLE", "=FACTDOUBLE(2E7)", 1e7, vec![]),
        ("COMBIN", "=COMBIN(1E7,1E7)", 1e7, vec![]),
        ("COMBINA", "=COMBINA(1,1E7)", 1e7, vec![]),
        ("WORKDAY", "=WORKDAY(1,1E9)", 2_958_464.0, vec![]),
        ("WORKDAY hol/cell", "=WORKDAY(1,1,A1:A1000000)", 1e6, vec![]),
        (
            "WORKDAY.INTL",
            "=WORKDAY.INTL(1,1E9,1)",
            2_958_464.0,
            vec![],
        ),
        (
            "NETWORKDAYS",
            "=NETWORKDAYS(1,2958465)",
            2_958_465.0,
            vec![],
        ),
        (
            "NETWORKDAYS.INTL",
            "=NETWORKDAYS.INTL(1,2958465,1)",
            2_958_465.0,
            vec![],
        ),
        (
            "BESSELI",
            "=BESSELI(1,1E6)",
            2.0 * ((40e6f64).sqrt() + 1e6),
            vec![],
        ),
        ("BESSELJ", "=BESSELJ(2E6,1E6)", 1e6, vec![]),
        ("BESSELK", "=BESSELK(1,1E7)", 1e7, vec![]),
        ("BESSELY", "=BESSELY(2E7,1E7)", 1e7, vec![]),
        ("BINOM.DIST", "=BINOM.DIST(5E5,1E6,0.5,TRUE)", 140.0, vec![]),
        (
            "BINOM.INV",
            "=BINOM.INV(1E15,0.5,0.5)",
            64.0 * 140.0,
            vec![],
        ),
        (
            "HYPGEOM.DIST",
            "=HYPGEOM.DIST(1E6,2E6,2E6,4E6,TRUE)",
            1e6,
            vec![],
        ),
        ("IRR /cell", "=IRR(A1:A10000)", 10_000.0, flows.clone()),
        (
            "XIRR /cell",
            "=XIRR(A1:A10000,B1:B10000)",
            20_000.0,
            xflows.clone(),
        ),
        ("RATE", "=RATE(1E6,-1,100)", 50.0, vec![]),
        (
            "GAMMA.INV cap",
            "=GAMMA.INV(0.5,1E6,1)",
            60.0 * (1e6f64).sqrt() + 5000.0,
            vec![],
        ),
        (
            "CHISQ.INV cap",
            "=CHISQ.INV(0.5,2E6)",
            60.0 * (1e6f64).sqrt() + 5000.0,
            vec![],
        ),
        (
            "CHISQ.INV.RT cap",
            "=CHISQ.INV.RT(0.5,2E6)",
            60.0 * (1e6f64).sqrt() + 5000.0,
            vec![],
        ),
        (
            "CHISQ.INV low p",
            "=CHISQ.INV(1E-12,2E6)",
            60.0 * (1e6f64).sqrt() + 5000.0,
            vec![],
        ),
        ("COUPNUM", "=COUPNUM(1,2958000,4)", 8100.0 * 12.0, vec![]),
        (
            "COUPDAYS",
            "=COUPDAYS(36526,2900000,4,1)",
            2.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "COUPDAYBS",
            "=COUPDAYBS(36526,2900000,4,1)",
            2.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "PRICE",
            "=PRICE(36526,2900000,0.05,0.05,100,4)",
            4.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "PRICE b1",
            "=PRICE(36526,2900000,0.05,0.05,100,4,1)",
            4.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "YIELD",
            "=YIELD(36526,2900000,0.05,95,100,4)",
            2800.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "YIELD b1",
            "=YIELD(36526,2900000,0.05,95,100,4,1)",
            2800.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "DURATION",
            "=DURATION(36526,2900000,0.05,0.05,4)",
            2.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "ODDFPRICE",
            "=ODDFPRICE(36526,2900000,36000,36600,0.05,0.05,100,4)",
            4.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "ODDFYIELD",
            "=ODDFYIELD(36526,2900000,36000,36600,0.05,95,100,4)",
            2800.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "ODDLPRICE",
            "=ODDLPRICE(2900000,2900100,36526,0.05,0.05,100,4)",
            2.0 * 7840.0 * 12.0,
            vec![],
        ),
        (
            "XIRR slow",
            "=XIRR(A1:A10000,B1:B10000,-0.99)",
            20_000.0,
            xflows.clone(),
        ),
        ("VDB", "=VDB(1,0,1E7,0,1E7)", 1e7, vec![]),
        ("DB", "=DB(1,0,1E7,1E7)", 1e7, vec![]),
        (
            "AMORDEGRC",
            "=AMORDEGRC(1E9,39679,39813,0,1E7,1E-9,1)",
            1e7,
            vec![],
        ),
        (
            "AMORLINC",
            "=AMORLINC(1E9,39679,39813,0,1E7,1E-9,1)",
            1e7,
            vec![],
        ),
        ("BASE", "=BASE(1,2,1E7)", 1e7, vec![]),
        ("MULTINOMIAL", "=MULTINOMIAL(5E6)", 1e7, vec![]),
        ("SUMPRODUCT /cell", "=SUMPRODUCT(A1:A1000000)", 1e6, vec![]),
        (
            "SUMPRODUCT filled",
            "=SUMPRODUCT(A1:A100000)",
            1e5,
            filled(100_000, "2"),
        ),
        (
            "DSUM",
            "=DSUM(A1:B100000,1,C1:C2)",
            1e5 * 4.0,
            filled(100_000, "2"),
        ),
    ];
    let only: Option<String> = std::env::var("MEASURE_ONLY").ok();
    for (name, f, turns, setup) in cases {
        if only.as_deref().is_some_and(|o| !name.starts_with(o)) {
            continue;
        }
        let mut m = ironcalc_base::Model::new_empty("b", "en", "UTC", "en").unwrap();
        for (r, c, v) in &setup {
            m.set_user_input(0, *r, *c, v.clone()).unwrap();
        }
        m.evaluate();
        m.set_user_input(0, 1, 10, f.to_string()).unwrap();
        let t = Instant::now();
        m.evaluate();
        let el = t.elapsed();
        let v = m.get_cell_value_by_index(0, 1, 10).unwrap();
        println!(
            "{name:<20} {f:<55} {:>10.1} ms  {:>8.2} ns/turn  -> {:.60}",
            el.as_secs_f64() * 1e3,
            el.as_secs_f64() * 1e9 / turns,
            format!("{v:?}")
        );
    }
}
