//! B7: data-tab references in sheet-tab formulas are lifted into engine values per viewer
//! (S2 spec §6.4), against a fake engine. The live Trino run is `s2_lift_live.rs`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use egret_sheets::sheet::cache::{CacheKey, ModelCache};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::lift::{
    LiftEnv, LiftFail, LiftQuery, LiftTab, LiftValue, Lifter, TabAccess, BARE_REF_SENTENCE,
    LIFT_CAP_SENTENCE, LIFT_OUT_OF_TIME_SENTENCE, MAX_EXPRS_PER_QUERY, TOO_MANY_ROUNDS_SENTENCE,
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
        max_queries: egret_sheets::sheet::lift::MAX_LIFT_QUERIES,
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
    let key = |viewer| CacheKey::new(uuid::Uuid::nil(), 1, viewer, None, &Default::default());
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
    let e = LiftEnv::new(
        vec![LiftTab {
            name: "Sales".into(),
            access: open("db", &[]),
        }],
        Arc::new(Bad),
    );
    let r = SheetModel::build_with(
        vec![("t1".into(), "S".into(), grid(&[(0, 0, "=SUM(Sales[a])")]))],
        Some(e),
    );
    assert!(r.is_err());
}

/// Answers `Sales` with 42 and refuses `Bad` as unreadable, as the engine lifter does for a
/// source whose SQL it cannot pass on safely.
struct HalfBad(Mutex<Vec<String>>);

impl Lifter for HalfBad {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.0.lock().unwrap().push(q.tab.clone());
        if q.tab == "Bad" {
            return Err(LiftFail::Unreadable(
                "Formulas cannot read bad.src (data tab Bad)".into(),
            ));
        }
        Ok(q.exprs.iter().map(|_| LiftValue::Num(42.0)).collect())
    }
}

fn half_bad_cells() -> [(u32, u32, &'static str); 5] {
    [
        (0, 0, "=SUM(Sales[a])"),
        (1, 0, "=SUM(Bad[x])"),
        (2, 0, "=A2+1"),
        (3, 0, "=A1*2"),
        (4, 0, "=1+1"),
    ]
}

#[test]
fn an_unreadable_source_errors_only_the_cells_that_read_it() {
    let lifter = Arc::new(HalfBad(Mutex::new(Vec::new())));
    let e = LiftEnv::new(
        vec![
            LiftTab {
                name: "Sales".into(),
                access: open("db", &[]),
            },
            LiftTab {
                name: "Bad".into(),
                access: open("db", &[]),
            },
        ],
        lifter.clone(),
    );
    let m = SheetModel::build_with(
        vec![("t1".into(), "S".into(), grid(&half_bad_cells()))],
        Some(e),
    )
    .expect("one unreadable source does not fail the sheet");
    let sentence = Some("Formulas cannot read bad.src (data tab Bad)");
    assert_eq!(at(&m, 0, 0), num("42"));
    assert_eq!(at(&m, 1, 0), err("#VALUE!", sentence));
    assert!(matches!(at(&m, 2, 0), Cell::E { .. }), "{:?}", at(&m, 2, 0));
    assert_eq!(at(&m, 3, 0), num("84"));
    assert_eq!(at(&m, 4, 0), num("2"));
}

#[test]
fn an_unavailable_tab_errors_only_its_cells_and_is_never_queried() {
    let lifter = Arc::new(HalfBad(Mutex::new(Vec::new())));
    let e = LiftEnv::new(
        vec![
            LiftTab {
                name: "Sales".into(),
                access: open("db", &[]),
            },
            LiftTab {
                name: "Bad".into(),
                access: TabAccess::Unavailable {
                    sentence: "Formulas cannot read data tab Bad on StarRocks".into(),
                },
            },
        ],
        lifter.clone(),
    );
    let m = SheetModel::build_with(
        vec![("t1".into(), "S".into(), grid(&half_bad_cells()))],
        Some(e),
    )
    .unwrap();
    let sentence = Some("Formulas cannot read data tab Bad on StarRocks");
    assert_eq!(at(&m, 0, 0), num("42"));
    assert_eq!(at(&m, 1, 0), err("#VALUE!", sentence));
    assert!(matches!(at(&m, 2, 0), Cell::E { .. }), "{:?}", at(&m, 2, 0));
    assert_eq!(at(&m, 3, 0), num("84"));
    assert_eq!(at(&m, 4, 0), num("2"));
    assert_eq!(*lifter.0.lock().unwrap(), vec!["Sales".to_string()]);
}

// ---------------------------------------------------------------- per-build budget

fn many_tabs(f: Arc<Fake>, n: usize) -> LiftEnv {
    env(
        f,
        (1..=n)
            .map(|i| {
                (
                    Box::leak(format!("T{i}").into_boxed_str()) as &str,
                    open("db", &[]),
                )
            })
            .collect(),
    )
}

fn many_cells(n: usize) -> Vec<(u32, u32, String)> {
    (0..n)
        .map(|i| (i as u32, 0, format!("=SUM(T{}[x])", i + 1)))
        .collect()
}

fn build_owned(cells: &[(u32, u32, String)], env: LiftEnv) -> SheetModel {
    let refs: Vec<(u32, u32, &str)> = cells.iter().map(|(r, c, s)| (*r, *c, s.as_str())).collect();
    build(&refs, env)
}

#[test]
fn lift_queries_stop_at_the_cap_and_the_rest_say_why() {
    let f = Fake::new(|_, _| LiftValue::Num(7.0));
    let m = build_owned(&many_cells(5), many_tabs(f.clone(), 5).with_max_queries(2));
    assert_eq!(f.queries().len(), 2, "no query past the cap");
    assert_eq!(at(&m, 0, 0), num("7"));
    assert_eq!(at(&m, 1, 0), num("7"));
    for r in 2..5 {
        assert_eq!(
            at(&m, r, 0),
            err("#VALUE!", Some(LIFT_CAP_SENTENCE)),
            "row {r}"
        );
    }
}

#[test]
fn cells_refused_by_the_cap_are_read_again_on_the_next_evaluation() {
    let f = Fake::new(|_, _| LiftValue::Num(7.0));
    let mut m = build_owned(&many_cells(5), many_tabs(f.clone(), 5).with_max_queries(2));
    let cap = err("#VALUE!", Some(LIFT_CAP_SENTENCE));
    assert_eq!(at(&m, 2, 0), cap);
    // Drop two of the references: the third now fits under the cap and must be read, not
    // answered from the earlier refusal.
    for r in [3u32, 4] {
        m.grids_mut().get_mut("t1").unwrap().cells.insert(
            (r, 0),
            GridCell {
                input: "1".into(),
                style: StyleAttrs::default(),
            },
        );
    }
    let touched = [("t1".to_string(), BTreeSet::from([(3u32, 0u32), (4, 0)]))]
        .into_iter()
        .collect();
    m.sync(&touched).unwrap();
    assert_eq!(at(&m, 2, 0), num("7"), "stale refusal kept");
}

#[test]
fn an_exhausted_deadline_runs_no_query() {
    let f = Fake::new(|_, _| LiftValue::Num(7.0));
    let past = std::time::Instant::now();
    let m = build_owned(&many_cells(3), many_tabs(f.clone(), 3).with_deadline(past));
    assert!(f.queries().is_empty(), "a query ran after the deadline");
    for r in 0..3 {
        assert_eq!(
            at(&m, r, 0),
            err("#VALUE!", Some(LIFT_OUT_OF_TIME_SENTENCE)),
            "row {r}"
        );
    }
}

/// A slow engine must not make the sheet fail to open: the cells that waited say so, the others
/// have their values, and the next calculation asks again.
#[test]
fn a_query_that_takes_too_long_costs_its_own_cells_only() {
    struct Once(Mutex<bool>);
    impl Lifter for Once {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            if !std::mem::replace(&mut *self.0.lock().unwrap(), true) {
                return Err(LiftFail::OutOfTime);
            }
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    let e = LiftEnv {
        lifter: Arc::new(Once(Mutex::new(false))),
        ..env(
            Fake::new(|_, _| LiftValue::Empty),
            vec![("Sales", open("d", &[]))],
        )
    };
    let cells = [(0, 0, "=SUM(Sales[a])"), (1, 0, "=1+1")];
    let mut m = build_owned(&cells.map(|(r, c, f)| (r, c, f.to_string())), e);
    assert_eq!(
        at(&m, 0, 0),
        err("#VALUE!", Some(LIFT_OUT_OF_TIME_SENTENCE))
    );
    assert_eq!(at(&m, 1, 0), num("2"));
    let cell = GridCell {
        input: "=1+2".into(),
        style: StyleAttrs::default(),
    };
    m.grids_mut()
        .get_mut("t1")
        .unwrap()
        .cells
        .insert((2, 0), cell);
    let touched = [("t1".to_string(), BTreeSet::from([(2u32, 0u32)]))];
    m.sync(&touched.into_iter().collect()).unwrap();
    assert_eq!(at(&m, 0, 0), num("7"), "the refusal was kept");
}

#[test]
fn a_query_is_told_how_much_time_is_left() {
    struct Spy(Mutex<Vec<Option<std::time::Duration>>>);
    impl Lifter for Spy {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            Ok(q.exprs.iter().map(|_| LiftValue::Num(1.0)).collect())
        }
        fn run_within(
            &self,
            q: &LiftQuery,
            remaining: Option<std::time::Duration>,
        ) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.lock().unwrap().push(remaining);
            self.run(q)
        }
    }
    let spy = Arc::new(Spy(Mutex::new(vec![])));
    let e = LiftEnv::new(
        vec![LiftTab {
            name: "Sales".into(),
            access: open("db", &[]),
        }],
        spy.clone(),
    )
    .with_deadline(std::time::Instant::now() + std::time::Duration::from_secs(10));
    let m = build(&[(0, 0, "=SUM(Sales[Revenue])")], e);
    assert_eq!(at(&m, 0, 0), num("1"));
    let seen = spy.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let left = seen[0].expect("a deadline was set");
    assert!(left <= std::time::Duration::from_secs(10) && left > std::time::Duration::from_secs(5));
}

#[test]
fn a_slow_table_leaves_time_for_the_table_after_it_on_every_open() {
    struct SlowFirst(Mutex<Vec<String>>);
    impl Lifter for SlowFirst {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.run_within(q, None)
        }
        fn run_within(
            &self,
            q: &LiftQuery,
            remaining: Option<std::time::Duration>,
        ) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.lock().unwrap().push(q.tab.clone());
            if q.tab == "T1" {
                if let Some(r) = remaining {
                    std::thread::sleep(r);
                }
                return Err(LiftFail::OutOfTime);
            }
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    let cells = [
        (0u32, 0u32, "=SUM(T1[x])".to_string()),
        (1, 0, "=SUM(T2[x])".to_string()),
    ];
    for round in 0..3 {
        let lifter = Arc::new(SlowFirst(Mutex::new(Vec::new())));
        let e = LiftEnv::new(
            vec![
                LiftTab {
                    name: "T1".into(),
                    access: open("db", &[]),
                },
                LiftTab {
                    name: "T2".into(),
                    access: open("db", &[]),
                },
            ],
            lifter.clone(),
        )
        .with_deadline(std::time::Instant::now() + std::time::Duration::from_millis(1200));
        let m = build_owned(&cells, e);
        assert_eq!(
            at(&m, 0, 0),
            err("#VALUE!", Some(LIFT_OUT_OF_TIME_SENTENCE)),
            "round {round}"
        );
        assert_eq!(at(&m, 1, 0), num("7"), "round {round}");
        let asked = lifter.0.lock().unwrap().clone();
        assert_eq!(
            asked.iter().filter(|t| *t == "T2").count(),
            1,
            "round {round}: {asked:?}"
        );
    }
}

#[test]
fn a_slow_formula_leaves_the_fast_formula_of_its_table_alone() {
    struct SlowExpr(Mutex<Vec<Vec<String>>>);
    impl Lifter for SlowExpr {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.run_within(q, None)
        }
        fn run_within(
            &self,
            q: &LiftQuery,
            remaining: Option<std::time::Duration>,
        ) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.lock().unwrap().push(q.exprs.clone());
            if q.exprs.iter().any(|e| e.contains("[slow]")) {
                if let Some(r) = remaining {
                    std::thread::sleep(r);
                }
                return Err(LiftFail::OutOfTime);
            }
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    for deadline in [Some(std::time::Duration::from_millis(1200)), None] {
        let log = Arc::new(SlowExpr(Mutex::new(Vec::new())));
        let mut e = LiftEnv::new(
            vec![LiftTab {
                name: "Sales".into(),
                access: open("db", &[]),
            }],
            log.clone(),
        );
        if let Some(d) = deadline {
            e = e.with_deadline(std::time::Instant::now() + d);
        }
        let cells = [(0, 0, "=SUM(Sales[slow])"), (1, 0, "=SUM(Sales[a])")];
        let mut m = build(&cells, e);
        assert_eq!(
            at(&m, 0, 0),
            err("#VALUE!", Some(LIFT_OUT_OF_TIME_SENTENCE)),
            "{deadline:?}"
        );
        assert_eq!(at(&m, 1, 0), num("7"), "{deadline:?}");
        if let Some(d) = deadline {
            m.set_lift_deadline(std::time::Instant::now() + d);
            m.grids_mut().get_mut("t1").unwrap().cells.insert(
                (2, 0),
                GridCell {
                    input: "1".into(),
                    style: StyleAttrs::default(),
                },
            );
            let touched = [("t1".to_string(), BTreeSet::from([(2u32, 0u32)]))]
                .into_iter()
                .collect();
            m.sync(&touched).unwrap();
            assert_eq!(at(&m, 1, 0), num("7"), "the fast value healed away");
            let asked = log.0.lock().unwrap().clone();
            assert_eq!(
                asked.last().map(Vec::as_slice),
                Some(&["SUM(Sales[slow])".to_string()][..]),
                "{asked:?}"
            );
        }
    }
}

#[test]
fn a_normal_sheet_sends_one_query_per_table() {
    let f = Fake::new(|_, _| LiftValue::Num(1.0));
    let e = many_tabs(f.clone(), 2)
        .with_deadline(std::time::Instant::now() + std::time::Duration::from_secs(2));
    let cells = [
        (0u32, 0u32, "=SUM(T1[a])".to_string()),
        (1, 0, "=SUM(T1[b])".to_string()),
        (2, 0, "=SUM(T2[a])".to_string()),
    ];
    let m = build_owned(&cells, e);
    assert_eq!(at(&m, 0, 0), num("1"));
    assert_eq!(at(&m, 1, 0), num("1"));
    assert_eq!(at(&m, 2, 0), num("1"));
    let q = f.queries();
    assert_eq!(q.len(), 2, "{q:?}");
    assert_eq!((q[0].tab.as_str(), q[0].exprs.len()), ("T1", 2));
    assert_eq!((q[1].tab.as_str(), q[1].exprs.len()), ("T2", 1));
}

#[test]
fn split_retries_count_toward_the_query_cap() {
    struct AllSlow;
    impl Lifter for AllSlow {
        fn run(&self, _: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            Err(LiftFail::OutOfTime)
        }
    }
    let n = Arc::new(AllSlow);
    let e = LiftEnv::new(
        vec![LiftTab {
            name: "Sales".into(),
            access: open("db", &[]),
        }],
        n.clone(),
    )
    .with_max_queries(2);
    let cells = [(0, 0, "=SUM(Sales[a])"), (1, 0, "=SUM(Sales[b])")];
    let m = build(&cells, e);
    assert_eq!(
        at(&m, 0, 0),
        err("#VALUE!", Some(LIFT_OUT_OF_TIME_SENTENCE))
    );
    assert_eq!(at(&m, 1, 0), err("#VALUE!", Some(LIFT_CAP_SENTENCE)));
}

// ---------------------------------------------------------------- cache TTL

/// A cache whose clock runs ahead by the seconds in the counter, so a busy machine ages nothing.
fn by_hand() -> (ModelCache, std::sync::Arc<std::sync::atomic::AtomicU64>) {
    let ahead = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let by = ahead.clone();
    let clock = std::sync::Arc::new(move || {
        let s = by.load(std::sync::atomic::Ordering::SeqCst);
        std::time::Instant::now() + std::time::Duration::from_secs(s)
    });
    (ModelCache::default().with_clock(clock), ahead)
}

#[test]
fn a_model_with_lifted_values_is_not_served_past_the_ttl() {
    let f = Fake::new(|_, _| LiftValue::Num(7.0));
    let m = build(&[(0, 0, "=SUM(Sales[Revenue])")], sales(f));
    let (cache, pass) = by_hand();
    let key = CacheKey::new(
        uuid::Uuid::from_u128(1),
        1,
        uuid::Uuid::from_u128(2),
        None,
        &Default::default(),
    );
    cache.put(key.clone(), m);
    let m = cache.take(&key).expect("fresh lifted model is served");
    cache.put(key.clone(), m);
    pass.store(60, std::sync::atomic::Ordering::SeqCst);
    assert!(
        cache.take(&key).is_none(),
        "a stale lifted model was served"
    );
    assert!(cache.is_empty());
}

#[test]
fn a_model_with_an_env_is_not_served_past_the_ttl() {
    let m = build(
        &[(0, 0, "=1+1")],
        env(Fake::new(|_, _| LiftValue::Empty), vec![]),
    );
    let (cache, pass) = by_hand();
    let key = CacheKey::new(
        uuid::Uuid::from_u128(1),
        1,
        uuid::Uuid::from_u128(2),
        None,
        &Default::default(),
    );
    cache.put(key.clone(), m);
    pass.store(60, std::sync::atomic::Ordering::SeqCst);
    assert!(
        cache.take(&key).is_none(),
        "the access decisions of an env are as old as the env"
    );
    assert!(cache.is_empty());
}
