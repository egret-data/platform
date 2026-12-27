//! G6 T1: the 74 cells-only functions on sheet tabs. They evaluate in cells, never reach SQL, and
//! a data-tab column as their direct argument names the way out (plan G6 "Functions").

use std::sync::{Arc, Mutex};

use egret_sheets::dto::{FormulaPath, FunctionCategory};
use egret_sheets::routes_formula::function_list;
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::lift::{
    cells_only_sentence, LiftEnv, LiftFail, LiftQuery, LiftTab, LiftValue, Lifter, TabAccess,
    MAX_LIFT_QUERIES,
};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};

/// Answers every expression with 10 and records every query.
#[derive(Default)]
struct Fake {
    log: Mutex<Vec<LiftQuery>>,
}

impl Lifter for Fake {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.log.lock().unwrap().push(q.clone());
        Ok(q.exprs.iter().map(|_| LiftValue::Num(10.0)).collect())
    }
}

fn env(lifter: Arc<Fake>, tabs: &[&str]) -> LiftEnv {
    LiftEnv {
        tabs: tabs
            .iter()
            .map(|n| LiftTab {
                name: (*n).into(),
                access: TabAccess::Open {
                    database: "db".into(),
                    masked: Default::default(),
                },
            })
            .collect(),
        lifter,
        max_queries: MAX_LIFT_QUERIES,
        deadline: None,
        unsettled: false,
        masked_calcs: Default::default(),
    }
}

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

fn build(cells: &[(u32, u32, &str)], env: Option<LiftEnv>) -> SheetModel {
    SheetModel::build_with(vec![("t1".into(), "S".into(), grid(cells))], env).unwrap()
}

fn at(m: &SheetModel, r: u32, c: u32) -> Cell {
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

fn one(formula: &str) -> Cell {
    at(&build(&[(0, 0, formula)], None), 0, 0)
}

fn num(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

fn code(c: &Cell) -> Option<&str> {
    match c {
        Cell::E { v, .. } => Some(v.as_str()),
        _ => None,
    }
}

#[test]
fn median_over_a_table_column_names_the_way_out() {
    let f = Arc::new(Fake::default());
    let m = build(
        &[
            (0, 0, "=MEDIAN(Sales[Amount])"),
            (1, 0, "=median(1,Sales[Amount])+1"),
            // Nested in a lifted call, the column is lifted as usual.
            (2, 0, "=MEDIAN(SUM(Sales[Amount]),2)"),
            // A data tab named like a function is still a table.
            (3, 0, "=MEDIAN(Median[x])"),
            (4, 0, "=SUM(Median[x])"),
        ],
        Some(env(f.clone(), &["Sales", "Median"])),
    );
    let way_out = cells_only_sentence("MEDIAN");
    assert_eq!(
        way_out,
        "MEDIAN cannot read a table column. Extract the table to cells first, or use SUM, AVERAGE, MIN, MAX or COUNT"
    );
    for r in [0, 1, 3] {
        assert_eq!(
            at(&m, r, 0),
            Cell::E {
                v: "#VALUE!".into(),
                m: Some(way_out.clone())
            },
            "row {r}"
        );
    }
    assert_eq!(at(&m, 2, 0), num("6"));
    assert_eq!(at(&m, 4, 0), num("10"));
    let exprs: Vec<String> = f
        .log
        .lock()
        .unwrap()
        .iter()
        .flat_map(|q| q.exprs.clone())
        .collect();
    assert!(
        exprs.iter().all(|e| !e.to_uppercase().contains("MEDIAN(")),
        "a cells-only function never reaches the engine: {exprs:?}"
    );
}

#[test]
fn cells_only_functions_evaluate_over_cells() {
    let m = build(
        &[
            (0, 0, "1"),
            (1, 0, "5"),
            (2, 0, "3"),
            (0, 1, "=MEDIAN(A1:A3)"),
            (1, 1, "=LARGE(A1:A3,1)"),
            (2, 1, "=_xlfn.XOR(A1>0,A2>9)"),
            (3, 1, "=SQRT(A2-1)"),
            (4, 1, "=COUNTBLANK(A1:A5)"),
        ],
        None,
    );
    assert_eq!(at(&m, 0, 1), num("3"));
    assert_eq!(at(&m, 1, 1), num("5"));
    assert_eq!(at(&m, 2, 1), Cell::B { v: true });
    assert_eq!(at(&m, 3, 1), num("2"));
    assert_eq!(at(&m, 4, 1), num("2"));
}

#[test]
fn functions_endpoint_marks_sheet_only() {
    let items = function_list().items;
    assert_eq!(items.len(), 330);
    let get = |n: &str| items.iter().find(|f| f.name == n).unwrap();
    assert_eq!(get("MEDIAN").paths, vec![FormulaPath::Sheet]);
    assert_eq!(get("MEDIAN").category, FunctionCategory::Aggregate);
    assert_eq!(get("BITAND").category, FunctionCategory::Engineering);
    assert_eq!(
        get("SUM").paths,
        vec![FormulaPath::Data, FormulaPath::Sheet]
    );
    let sheet_only = items
        .iter()
        .filter(|f| f.paths == vec![FormulaPath::Sheet])
        .count();
    // 74 from G6 T1, 37 from T3a, 37 from T3d, 33 from T3c and 85 from T3b, less the six finance
    // functions the G6 QA round refused (PRICE, YIELD, COUPDAYBS, COUPDAYS, COUPNCD, COUPPCD).
    assert_eq!(sheet_only, 266);
    assert_eq!(get("NORM.DIST").paths, vec![FormulaPath::Sheet]);
    assert_eq!(get("XMATCH").paths, vec![FormulaPath::Sheet]);
    assert_eq!(get("XMATCH").category, FunctionCategory::Lookup);
    assert!(items.iter().all(|f| f.name != "STDEV.S"
        && f.name != "WEBSERVICE"
        && f.name != "HLOOKUP"
        && f.name != "PERCENTOF"));
}

#[test]
fn array_result_never_writes_neighbours() {
    // A scalar function given a range shows one value or an error in its own cell; the cells
    // below and beside it keep what they hold. Checked for G6 functions and today's.
    for f in [
        "=ABS(A1:A3)",
        "=SQRT(A1:A3)",
        "=SIGN(A1:A3)",
        "=ROUND(A1:A3,0)",
        "=LEN(A1:A3)",
        "=UNICHAR(A1:A3)",
    ] {
        let m = build(
            &[
                (0, 0, "-1"),
                (1, 0, "4"),
                (2, 0, "9"),
                (0, 2, f),
                (1, 2, "keep"),
                (0, 3, "x"),
            ],
            None,
        );
        let own = at(&m, 0, 2);
        assert!(
            matches!(own, Cell::N { .. } | Cell::E { .. } | Cell::S { .. }),
            "{f}: {own:?}"
        );
        assert_eq!(at(&m, 1, 2), Cell::S { v: "keep".into() }, "{f}");
        assert_eq!(at(&m, 2, 2), Cell::Null, "{f}");
        assert_eq!(at(&m, 0, 3), Cell::S { v: "x".into() }, "{f}");
    }
}

#[test]
fn safe_functions_reject_a_wrong_argument_count() {
    for f in [
        "=SQRT()",
        "=SQRT(1,2)",
        "=PI(1)",
        "=POWER(2)",
        "=ATAN2(1)",
        "=TIME(1,2)",
        "=MEDIAN()",
        "=BITAND(1)",
        "=DELTA()",
        "=TRUE(1)",
    ] {
        let c = one(f);
        assert!(code(&c).is_some(), "{f} should be an error, got {c:?}");
    }
}

#[test]
fn plan_edge_cases() {
    assert_eq!(one("=TRUE()"), Cell::B { v: true });
    assert_eq!(one("=TRUE"), Cell::B { v: true });
    assert_eq!(one("=FALSE()"), Cell::B { v: false });
    assert_eq!(
        one("=\"MEDIAN(1)\""),
        Cell::S {
            v: "MEDIAN(1)".into()
        }
    );
    // Excel's documented results (hand.tsv): LOG10(0) is not a number; COMBIN overflows to #NUM!;
    // BITLSHIFT past 53 bits is #NUM! (support.microsoft.com BITLSHIFT).
    assert!(code(&one("=LOG10(0)")).is_some());
    assert_eq!(code(&one("=COMBIN(1030,500)")), Some("#NUM!"));
    assert_eq!(code(&one("=BITLSHIFT(1,60)")), Some("#NUM!"));
    // A lone surrogate is not a character: Excel says #N/A, IronCalc #VALUE! (ironcalc_diffs.tsv).
    assert!(code(&one("=UNICHAR(55296)")).is_some());
}
