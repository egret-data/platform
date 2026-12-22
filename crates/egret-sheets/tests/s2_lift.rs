//! B7: data-tab references in sheet-tab formulas are lifted into engine values per viewer
//! (S2 spec §6.4), against a fake engine. The live Trino run is `s2_lift_live.rs`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use egret_sheets::sheet::cache::{CacheKey, ModelCache};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::lift::{
    LiftEnv, LiftFail, LiftQuery, LiftTab, LiftValue, Lifter, TabAccess, BARE_REF_SENTENCE,
    MAX_EXPRS_PER_QUERY, TOO_MANY_ROUNDS_SENTENCE,
};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};

type Answer = dyn Fn(&LiftQuery, &str) -> LiftValue + Send + Sync;

/// Answers every expression with `answer`, and records every query.
struct Fake {
    log: Mutex<Vec<LiftQuery>>,
    answer: Box<Answer>,
}

impl Fake {
    fn new(answer: impl Fn(&LiftQuery, &str) -> LiftValue + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::new(Vec::new()),
            answer: Box::new(answer),
        })
    }
    fn queries(&self) -> Vec<LiftQuery> {
        self.log.lock().unwrap().clone()
    }
}

impl Lifter for Fake {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.log.lock().unwrap().push(q.clone());
        Ok(q.exprs.iter().map(|e| (self.answer)(q, e)).collect())
    }
}

fn open(db: &str, masked: &[&str]) -> TabAccess {
    TabAccess::Open {
        database: db.into(),
        masked: masked
            .iter()
            .map(|m| m.to_lowercase())
            .collect::<BTreeSet<_>>(),
    }
}

fn env(lifter: Arc<Fake>, tabs: Vec<(&str, TabAccess)>) -> LiftEnv {
    LiftEnv {
        tabs: tabs
            .into_iter()
            .map(|(n, a)| LiftTab {
                name: n.into(),
                access: a,
            })
            .collect(),
        lifter,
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

fn build(cells: &[(u32, u32, &str)], env: LiftEnv) -> SheetModel {
    SheetModel::build_with(vec![("t1".into(), "S".into(), grid(cells))], Some(env)).unwrap()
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

fn num(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

fn err(v: &str, m: Option<&str>) -> Cell {
    Cell::E {
        v: v.into(),
        m: m.map(String::from),
    }
}

fn sales(f: Arc<Fake>) -> LiftEnv {
    env(f, vec![("Sales", open("db", &[]))])
}

#[test]
fn a_sum_over_a_data_tab_column_becomes_the_engine_value() {
    let f = Fake::new(|_, _| LiftValue::Num(42.0));
    let m = build(&[(0, 0, "=SUM(Sales[Revenue])+1")], sales(f.clone()));
    assert_eq!(at(&m, 0, 0), num("43"));
    let q = f.queries();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].tab, "Sales");
    assert_eq!(q[0].exprs, vec!["SUM(Sales[Revenue])".to_string()]);
}

#[test]
fn cell_arguments_are_read_from_the_sheet_and_sent_as_literals() {
    let f = Fake::new(|_, e| {
        if e.contains("\"north\"") {
            LiftValue::Num(7.0)
        } else {
            LiftValue::Num(-1.0)
        }
    });
    let m = build(
        &[
            (0, 0, "north"),
            (0, 1, "=SUMIFS(Sales[amount],Sales[region],A1)"),
        ],
        sales(f.clone()),
    );
    assert_eq!(at(&m, 0, 1), num("7"));
    assert_eq!(
        f.queries()[0].exprs,
        vec!["SUMIFS(Sales[amount],Sales[region],\"north\")".to_string()]
    );
}

#[test]
fn text_answers_xlookup_style() {
    let f = Fake::new(|_, _| LiftValue::Text("Ada".into()));
    let m = build(
        &[(0, 0, "k1"), (0, 1, "=XLOOKUP(A1,Sales[Key],Sales[Name])")],
        sales(f),
    );
    assert_eq!(at(&m, 0, 1), Cell::S { v: "Ada".into() });
}

#[test]
fn one_query_per_tab_per_round_with_at_most_200_expressions() {
    let f = Fake::new(|_, _| LiftValue::Num(1.0));
    let cells: Vec<(u32, u32, String)> = (0..201)
        .map(|i| (i, 0, format!("=SUMIF(Sales[b],\"k{i}\",Sales[a])")))
        .collect();
    let refs: Vec<(u32, u32, &str)> = cells.iter().map(|(r, c, s)| (*r, *c, s.as_str())).collect();
    let _m = build(&refs, sales(f.clone()));
    let q = f.queries();
    assert_eq!(q.len(), 2, "201 expressions need two queries");
    assert_eq!(q[0].exprs.len(), MAX_EXPRS_PER_QUERY);
    assert_eq!(q[1].exprs.len(), 1);
}

#[test]
fn equal_expressions_run_once() {
    let f = Fake::new(|_, _| LiftValue::Num(3.0));
    let m = build(
        &[(0, 0, "=SUM(Sales[a])"), (1, 0, "=SUM(Sales[a])*2")],
        sales(f.clone()),
    );
    assert_eq!(at(&m, 1, 0), num("6"));
    assert_eq!(f.queries().iter().map(|q| q.exprs.len()).sum::<usize>(), 1);
}

#[test]
fn criteria_from_a_cell_that_depends_on_a_lifted_value_run_in_a_second_round() {
    let f = Fake::new(|_, e| {
        if e == "SUM(Sales[a])" {
            LiftValue::Num(10.0)
        } else if e == "SUMIF(Sales[b],10,Sales[a])" {
            LiftValue::Num(99.0)
        } else {
            LiftValue::Err("#N/A".into())
        }
    });
    let m = build(
        &[
            (0, 0, "=SUM(Sales[a])"),
            (0, 1, "=SUMIF(Sales[b],A1,Sales[a])"),
        ],
        sales(f.clone()),
    );
    assert_eq!(at(&m, 0, 1), num("99"));
    let q = f.queries();
    assert_eq!(q.len(), 2, "two rounds, one query each: {q:?}");
}

#[test]
fn five_nested_levels_stop_at_na_with_the_sentence() {
    // Each level's criterion is the level before; every answer is new, so no level is a repeat.
    let n = std::sync::atomic::AtomicUsize::new(0);
    let f = Fake::new(move |_, _| {
        LiftValue::Num(10.0 * n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) as f64 + 1.0)
    });
    let m = build(
        &[
            (0, 0, "=SUM(Sales[a])"),
            (1, 0, "=SUMIF(Sales[b],A1,Sales[a])"),
            (2, 0, "=SUMIF(Sales[b],A2+1,Sales[a])"),
            (3, 0, "=SUMIF(Sales[b],A3+1,Sales[a])"),
            (4, 0, "=SUMIF(Sales[b],A4+1,Sales[a])"),
        ],
        sales(f.clone()),
    );
    assert!(
        matches!(at(&m, 3, 0), Cell::N { .. }),
        "four levels resolve"
    );
    assert_eq!(
        at(&m, 4, 0),
        err("#N/A", Some(TOO_MANY_ROUNDS_SENTENCE)),
        "the fifth level is cut"
    );
    assert_eq!(f.queries().len(), 4);
}

#[test]
fn a_bare_data_tab_column_is_a_value_error_with_the_sentence() {
    let f = Fake::new(|_, _| LiftValue::Num(1.0));
    let m = build(
        &[(0, 0, "=Sales[Revenue]"), (1, 0, "=LEN(Sales[Revenue])")],
        sales(f.clone()),
    );
    assert_eq!(at(&m, 0, 0), err("#VALUE!", Some(BARE_REF_SENTENCE)));
    assert_eq!(at(&m, 1, 0), err("#VALUE!", Some(BARE_REF_SENTENCE)));
    assert!(f.queries().is_empty());
}

#[test]
fn a_refused_function_in_an_argument_is_still_refused() {
    let f = Fake::new(|_, _| LiftValue::Num(1.0));
    let m = build(
        &[(0, 0, "=SUMIF(Sales[b],INDIRECT(\"A2\"),Sales[a])")],
        sales(f.clone()),
    );
    assert!(matches!(at(&m, 0, 0), Cell::E { ref v, .. } if v == "#NAME?"));
    assert!(f.queries().is_empty());
}

#[test]
fn a_masked_column_is_an_error_and_the_engine_is_never_asked() {
    let f = Fake::new(|_, _| LiftValue::Num(1234.0));
    let e = env(f.clone(), vec![("Sales", open("db", &["Salary"]))]);
    let m = build(
        &[(0, 0, "=SUM(Sales[Salary])"), (1, 0, "=SUM(Sales[amount])")],
        e,
    );
    let masked = at(&m, 0, 0);
    assert!(
        matches!(&masked, Cell::E { v, m: Some(s) } if v == "#VALUE!" && s.contains("masked")),
        "{masked:?}"
    );
    assert_eq!(at(&m, 1, 0), num("1234"));
    for q in f.queries() {
        assert!(q.exprs.iter().all(|x| !x.contains("Salary")), "{q:?}");
    }
}

#[test]
fn a_tab_the_viewer_cannot_read_is_ref_and_the_rest_of_the_sheet_evaluates() {
    let f = Fake::new(|_, _| LiftValue::Num(5.0));
    let e = env(
        f.clone(),
        vec![
            (
                "Orders",
                TabAccess::Forbidden {
                    object: "sales.orders".into(),
                },
            ),
            ("Sales", open("db", &[])),
        ],
    );
    let m = build(
        &[
            (0, 0, "=SUM(Orders[x])"),
            (1, 0, "=SUM(Sales[a])"),
            (2, 0, "=1+1"),
        ],
        e,
    );
    assert_eq!(
        at(&m, 0, 0),
        err("#REF!", Some("You do not have access to sales.orders"))
    );
    assert_eq!(at(&m, 1, 0), num("5"));
    assert_eq!(at(&m, 2, 0), num("2"));
}

#[test]
fn data_tabs_of_two_databases_in_one_call_are_a_plain_value_error() {
    let f = Fake::new(|_, _| LiftValue::Num(5.0));
    let e = env(
        f.clone(),
        vec![("A", open("db1", &[])), ("B", open("db2", &[]))],
    );
    let m = build(&[(0, 0, "=XLOOKUP(\"k\",A[Key],B[Name])")], e);
    let c = at(&m, 0, 0);
    assert!(
        matches!(&c, Cell::E { v, m: Some(s) } if v == "#VALUE!" && s.contains("different databases")),
        "{c:?}"
    );
    assert!(f.queries().is_empty());
}

#[test]
fn an_engine_error_arrives_as_the_cell_error_with_its_sentence() {
    let f = Fake::new(|_, _| {
        LiftValue::err(
            egret_sheets_formula::ErrorCode::Ref,
            egret_sheets_formula::Reason::UnknownColumn,
            "Nope",
        )
    });
    let m = build(&[(0, 0, "=SUM(Sales[Nope])")], sales(f));
    assert_eq!(
        at(&m, 0, 0),
        err("#REF!", Some("There is no column named Nope"))
    );
}

#[test]
fn an_edit_re_asks_only_for_what_changed() {
    let f = Fake::new(|_, e| LiftValue::Num(e.len() as f64));
    let mut m = build(
        &[
            (0, 0, "north"),
            (0, 1, "=SUMIF(Sales[r],A1,Sales[a])"),
            (1, 1, "=SUM(Sales[a])"),
        ],
        sales(f.clone()),
    );
    assert_eq!(f.queries().len(), 1);
    // Change the criterion: one new expression, the other is remembered.
    m.grids_mut().get_mut("t1").unwrap().cells.insert(
        (0, 0),
        GridCell {
            input: "south".into(),
            style: StyleAttrs::default(),
        },
    );
    let touched = [("t1".to_string(), BTreeSet::from([(0u32, 0u32)]))]
        .into_iter()
        .collect();
    m.sync(&touched).unwrap();
    let q = f.queries();
    assert_eq!(q.len(), 2);
    assert_eq!(
        q[1].exprs,
        vec!["SUMIF(Sales[r],\"south\",Sales[a])".to_string()]
    );
}

#[test]
fn another_viewer_never_sees_a_lifted_value_of_the_first() {
    let key = |viewer| CacheKey::new(uuid::Uuid::nil(), 1, viewer, None);
    let (a, b) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
    let fa = Fake::new(|_, _| LiftValue::Num(100.0));
    let fb = Fake::new(|_, _| LiftValue::Num(5.0));
    let cells = [(0u32, 0u32, "=SUM(Sales[a])")];
    let cache = Arc::new(ModelCache::new(64 * 1024 * 1024));
    cache.put(key(a), build(&cells, sales(fa.clone())));
    // B misses A's model and builds its own against its own engine answers.
    assert!(cache.take(&key(b)).is_none());
    let mb = build(&cells, sales(fb.clone()));
    assert_eq!(at(&mb, 0, 0), num("5"));
    cache.put(key(b), mb);
    let ma = cache.take(&key(a)).unwrap();
    assert_eq!(at(&ma, 0, 0), num("100"));
    assert_eq!(fa.queries().len(), 1);
    assert_eq!(fb.queries().len(), 1);
}

#[test]
fn the_engine_failure_fails_the_build() {
    struct Bad;
    impl Lifter for Bad {
        fn run(&self, _: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            Err(LiftFail::Failed("boom".into()))
        }
    }
    let e = LiftEnv {
        tabs: vec![LiftTab {
            name: "Sales".into(),
            access: open("db", &[]),
        }],
        lifter: Arc::new(Bad),
    };
    let r = SheetModel::build_with(
        vec![("t1".into(), "S".into(), grid(&[(0, 0, "=SUM(Sales[a])")]))],
        Some(e),
    );
    assert!(r.is_err());
}
