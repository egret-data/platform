//! Slow data-tab lifts (release-19): tables run side by side, the slow-chunk memory heals a
//! slow formula across opens, resource refusals are not timeouts. A manual test clock and a
//! gated fake lifter, so no real sleeps.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::lift::{
    LiftClock, LiftEnv, LiftFail, LiftQuery, LiftTab, LiftValue, Lifter, SlowMemory, TabAccess,
    LIFT_OUT_OF_TIME_SENTENCE, LIFT_SLOW_MEMORY_TTL, LIFT_TOO_LARGE_SENTENCE,
    MAX_LIFT_TABLES_AT_ONCE,
};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};

#[derive(Clone)]
struct TestClock(Arc<Mutex<Instant>>);

impl TestClock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }
    fn advance(&self, d: Duration) {
        let mut g = self.0.lock().unwrap();
        *g += d;
    }
    fn clock(&self) -> LiftClock {
        let a = self.0.clone();
        Arc::new(move || *a.lock().unwrap())
    }
}

fn open(db: &str) -> TabAccess {
    TabAccess::Open {
        database: db.into(),
        masked: BTreeSet::new(),
    }
}

fn tabs(n: usize) -> Vec<LiftTab> {
    (1..=n)
        .map(|i| LiftTab {
            name: format!("T{i}"),
            access: open("db"),
        })
        .collect()
}

fn grid(cells: Vec<(u32, u32, String)>) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        g.cells.insert(
            (r, c),
            GridCell {
                input,
                style: StyleAttrs::default(),
            },
        );
    }
    g
}

fn build(cells: Vec<(u32, u32, String)>, env: LiftEnv) -> SheetModel {
    SheetModel::build_with(vec![("t1".into(), "S".into(), grid(cells))], Some(env)).unwrap()
}

fn at(m: &SheetModel, r: u32) -> Cell {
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

fn num(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

fn out_of_time() -> Cell {
    Cell::E {
        v: "#VALUE!".into(),
        m: Some(LIFT_OUT_OF_TIME_SENTENCE.into()),
    }
}

fn too_large() -> Cell {
    Cell::E {
        v: "#VALUE!".into(),
        m: Some(LIFT_TOO_LARGE_SENTENCE.into()),
    }
}

// ---------------------------------------------------------------- QA's table

struct Timed {
    takes: Duration,
    log: Mutex<Vec<(String, usize, Option<Duration>)>>,
}

impl Timed {
    fn new(takes: Duration) -> Arc<Self> {
        Arc::new(Self {
            takes,
            log: Mutex::new(Vec::new()),
        })
    }
}

impl Lifter for Timed {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.run_within(q, None)
    }
    fn run_within(
        &self,
        q: &LiftQuery,
        remaining: Option<Duration>,
    ) -> Result<Vec<LiftValue>, LiftFail> {
        self.log
            .lock()
            .unwrap()
            .push((q.tab.clone(), q.exprs.len(), remaining));
        match remaining {
            Some(r) if r >= self.takes => Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect()),
            _ => Err(LiftFail::OutOfTime),
        }
    }
}

/// QA's repro table: new results at least as good as main in every row.
#[test]
fn qa_table_of_four_cases_answers_every_fast_table() {
    let cases = [
        (1usize, 1usize, 3000u64, 1usize, 1usize),
        (1, 2, 3000, 2, 1),
        (2, 1, 3000, 2, 2),
        (3, 2, 1000, 6, 3),
    ];
    for (n_tabs, exprs, takes_ms, want_values, want_queries) in cases {
        let clock = TestClock::new();
        let lifter = Timed::new(Duration::from_millis(takes_ms));
        let env = LiftEnv::new(tabs(n_tabs), lifter.clone())
            .with_clock(clock.clock())
            .with_deadline(clock.now() + Duration::from_secs(5));
        let mut cells = Vec::new();
        let cols = ["a", "b", "c"];
        for t in 0..n_tabs {
            for (j, col) in cols.iter().take(exprs).enumerate() {
                cells.push((
                    t as u32 * 3 + j as u32,
                    0,
                    format!("=SUM(T{}[{col}])", t + 1),
                ));
            }
        }
        let m = build(cells, env);
        let mut values = 0;
        let mut other = Vec::new();
        for r in 0..(n_tabs * 3) as u32 {
            let c = at(&m, r);
            if c == num("7") {
                values += 1;
            } else if c != Cell::Null {
                other.push(format!("{r}:{c:?}"));
            }
        }
        assert_eq!(
            values, want_values,
            "tabs={n_tabs} exprs={exprs}: {other:?}"
        );
        assert!(other.is_empty(), "tabs={n_tabs} exprs={exprs}: {other:?}");
        let log = lifter.log.lock().unwrap().clone();
        assert_eq!(
            log.len(),
            want_queries,
            "tabs={n_tabs} exprs={exprs}: {log:?}"
        );
        for (_, _, left) in &log {
            let left = left.expect("a deadline was set");
            assert!(
                left > Duration::from_millis(4000),
                "each table gets all the time left minus the reserve: {left:?}"
            );
        }
    }
}

// ---------------------------------------------------------------- gated lifter

#[derive(Default)]
struct GateState {
    started: usize,
    finished: usize,
    in_flight: usize,
    max_in_flight: usize,
    release: Vec<bool>,
    starts: Vec<(String, usize, Option<Duration>)>,
}

struct Gate {
    s: Mutex<GateState>,
    cv: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            s: Mutex::new(GateState::default()),
            cv: Condvar::new(),
        })
    }

    fn path(&self, tab: &str, exprs: usize, remaining: Option<Duration>) -> usize {
        let mut g = self.s.lock().unwrap();
        let id = g.started;
        g.started += 1;
        g.in_flight += 1;
        g.max_in_flight = g.max_in_flight.max(g.in_flight);
        g.release.push(false);
        g.starts.push((tab.to_string(), exprs, remaining));
        self.cv.notify_all();
        id
    }

    fn wait_release(&self, id: usize) {
        let mut g = self.s.lock().unwrap();
        while !g.release[id] {
            g = self.cv.wait(g).unwrap();
        }
    }

    fn finish(&self) {
        let mut g = self.s.lock().unwrap();
        g.in_flight -= 1;
        g.finished += 1;
        self.cv.notify_all();
    }

    fn release(&self, id: usize) {
        let mut g = self.s.lock().unwrap();
        while g.release.len() <= id {
            g = self.cv.wait(g).unwrap();
        }
        g.release[id] = true;
        self.cv.notify_all();
    }

    fn wait_started_for(&self, n: usize, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let mut g = self.s.lock().unwrap();
        while g.started < n {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let (ng, _) = self.cv.wait_timeout(g, left).unwrap();
            g = ng;
        }
        true
    }

    fn wait_finished_for(&self, n: usize, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let mut g = self.s.lock().unwrap();
        while g.finished < n {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let (ng, _) = self.cv.wait_timeout(g, left).unwrap();
            g = ng;
        }
        true
    }

    fn started(&self) -> usize {
        self.s.lock().unwrap().started
    }
    fn max_in_flight(&self) -> usize {
        self.s.lock().unwrap().max_in_flight
    }
    fn starts(&self) -> Vec<(String, usize, Option<Duration>)> {
        self.s.lock().unwrap().starts.clone()
    }
}

/// Every query takes `takes`; a result is a value when its whole budget covers it.
struct Gated {
    gate: Arc<Gate>,
    takes: Duration,
    block: bool,
}

impl Lifter for Gated {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.run_within(q, None)
    }
    fn run_within(
        &self,
        q: &LiftQuery,
        remaining: Option<Duration>,
    ) -> Result<Vec<LiftValue>, LiftFail> {
        let id = self.gate.path(&q.tab, q.exprs.len(), remaining);
        if self.block {
            self.gate.wait_release(id);
        }
        self.gate.finish();
        match remaining {
            Some(r) if r >= self.takes => Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect()),
            _ => Err(LiftFail::OutOfTime),
        }
    }
}

#[test]
fn six_tables_of_one_second_in_a_five_second_limit_all_answer_with_four_at_once() {
    let clock = TestClock::new();
    let gate = Gate::new();
    let lifter = Arc::new(Gated {
        gate: gate.clone(),
        takes: Duration::from_secs(1),
        block: true,
    });
    let env = LiftEnv::new(tabs(6), lifter)
        .with_clock(clock.clock())
        .with_deadline(clock.now() + Duration::from_secs(5))
        .with_reader("ws", "p");
    let cells: Vec<(u32, u32, String)> = (0..6)
        .map(|i| (i, 0, format!("=SUM(T{}[x])", i + 1)))
        .collect();
    let handle = std::thread::spawn(move || {
        let m = build(cells, env);
        (0..6).map(|r| at(&m, r)).collect::<Vec<_>>()
    });
    assert!(
        gate.wait_started_for(MAX_LIFT_TABLES_AT_ONCE, Duration::from_secs(2)),
        "four tables should start: {}",
        gate.started()
    );
    assert_eq!(
        gate.started(),
        4,
        "a fifth table started with four in flight"
    );
    assert!(
        !gate.wait_started_for(5, Duration::from_millis(100)),
        "a fifth table started while four were in flight"
    );
    clock.advance(Duration::from_secs(1)); // the first four take 1 s together
    for id in 0..4 {
        gate.release(id);
    }
    assert!(
        gate.wait_started_for(6, Duration::from_secs(2)),
        "sixth table never started"
    );
    assert!(gate.wait_finished_for(4, Duration::from_secs(2)));
    clock.advance(Duration::from_secs(1)); // the last two take another second
    for id in 4..6 {
        gate.release(id);
    }
    let vals = handle.join().unwrap();
    assert_eq!(vals, vec![num("7"); 6], "{vals:?}");
    assert!(
        gate.max_in_flight() <= MAX_LIFT_TABLES_AT_ONCE,
        "max in flight {}",
        gate.max_in_flight()
    );
    let starts = gate.starts();
    assert_eq!(starts.len(), 6);
    for (tab, _, remaining) in &starts {
        let left = remaining.expect("deadline");
        assert!(left >= Duration::from_secs(1), "{tab} got {left:?}");
    }
}

#[test]
fn one_table_that_never_answers_does_not_delay_three_quick_tables() {
    struct Mixed {
        gate: Arc<Gate>,
        slow: &'static str,
    }
    impl Lifter for Mixed {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.run_within(q, None)
        }
        fn run_within(
            &self,
            q: &LiftQuery,
            remaining: Option<Duration>,
        ) -> Result<Vec<LiftValue>, LiftFail> {
            let id = self.gate.path(&q.tab, q.exprs.len(), remaining);
            if q.tab == self.slow {
                self.gate.wait_release(id);
                self.gate.finish();
                Err(LiftFail::OutOfTime)
            } else {
                self.gate.finish();
                Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
            }
        }
    }
    let clock = TestClock::new();
    let gate = Gate::new();
    let lifter = Arc::new(Mixed {
        gate: gate.clone(),
        slow: "T1",
    });
    let env = LiftEnv::new(tabs(4), lifter)
        .with_clock(clock.clock())
        .with_deadline(clock.now() + Duration::from_secs(5))
        .with_reader("ws", "p");
    let cells: Vec<(u32, u32, String)> = (0..4)
        .map(|i| (i, 0, format!("=SUM(T{}[x])", i + 1)))
        .collect();
    let handle = std::thread::spawn(move || {
        let m = build(cells, env);
        (0..4).map(|r| at(&m, r)).collect::<Vec<_>>()
    });
    assert!(
        gate.wait_started_for(4, Duration::from_secs(2)),
        "all four should start"
    );
    assert!(
        gate.wait_finished_for(3, Duration::from_secs(2)),
        "the quick tables wait for the slow one: {:?}",
        gate.starts().len()
    );
    let slow = gate
        .starts()
        .into_iter()
        .position(|(tab, _, _)| tab == "T1")
        .expect("T1 ran");
    gate.release(slow);
    let vals = handle.join().unwrap();
    assert_eq!(vals[0], out_of_time(), "the slow table");
    for v in &vals[1..] {
        assert_eq!(*v, num("7"));
    }
    let starts = gate.starts();
    assert_eq!(starts.len(), 4, "one query per table: {starts:?}");
    for (tab, _, left) in starts {
        let left = left.expect("deadline");
        assert!(
            left == Duration::from_millis(4500),
            "{tab} got {left:?}; expected the full time left minus the 500 ms reserve"
        );
    }
}

#[test]
fn the_reserve_is_kept_back_from_every_query() {
    let clock = TestClock::new();
    let t0 = clock.now();
    let spy = Arc::new(Gated {
        gate: Gate::new(),
        takes: Duration::ZERO,
        block: false,
    });
    let env = LiftEnv::new(tabs(1), spy.clone())
        .with_clock(clock.clock())
        .with_deadline(t0 + Duration::from_secs(10));
    let m = build(vec![(0, 0, "=SUM(T1[x])".into())], env);
    assert_eq!(at(&m, 0), num("7"));
    let starts = spy.gate.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(
        starts[0].2,
        Some(Duration::from_millis(9500)),
        "the 500 ms reply reserve was not kept"
    );
}

// ---------------------------------------------------------------- healing

struct SlowExpr {
    slow: String,
    log: Mutex<Vec<Vec<String>>>,
}

impl SlowExpr {
    fn new(slow: &str) -> Arc<Self> {
        Arc::new(Self {
            slow: slow.into(),
            log: Mutex::new(Vec::new()),
        })
    }
}

impl Lifter for SlowExpr {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.run_within(q, None)
    }
    fn run_within(
        &self,
        q: &LiftQuery,
        _remaining: Option<Duration>,
    ) -> Result<Vec<LiftValue>, LiftFail> {
        self.log.lock().unwrap().push(q.exprs.clone());
        if q.exprs.iter().any(|e| e.contains(&self.slow)) {
            Err(LiftFail::OutOfTime)
        } else {
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
}

fn healing_env(clock: &TestClock, slow: Arc<SlowMemory>, lifter: Arc<SlowExpr>) -> LiftEnv {
    LiftEnv::new(tabs(1), lifter)
        .with_clock(clock.clock())
        .with_slow(slow)
        .with_reader("ws-heal", "reader-heal")
        .with_source("T1", "source-heal")
        .with_deadline(clock.now() + Duration::from_secs(5))
}

fn heal_cells() -> Vec<(u32, u32, String)> {
    (0..8).map(|i| (i, 0, format!("=SUM(T1[c{i}])"))).collect()
}

fn counts(m: &SheetModel) -> (usize, usize) {
    let mut values = 0;
    let mut errors = 0;
    for r in 0..8 {
        match at(m, r) {
            Cell::N { .. } => values += 1,
            _ => errors += 1,
        }
    }
    (values, errors)
}

#[test]
fn a_chunk_of_eight_with_one_slow_formula_is_healed_after_three_more_opens() {
    let clock = TestClock::new();
    let slow = Arc::new(SlowMemory::new(clock.clock()));

    let l0 = SlowExpr::new("[c3]");
    let m0 = build(heal_cells(), healing_env(&clock, slow.clone(), l0.clone()));
    assert_eq!(counts(&m0), (0, 8));
    let q0 = l0.log.lock().unwrap().clone();
    assert_eq!(q0.len(), 1, "first try is one query: {q0:?}");
    assert_eq!(q0[0].len(), 8);
    for r in 0..8 {
        assert_eq!(at(&m0, r), out_of_time());
    }

    let l1 = SlowExpr::new("[c3]");
    let m1 = build(heal_cells(), healing_env(&clock, slow.clone(), l1.clone()));
    assert_eq!(
        counts(&m1),
        (4, 4),
        "first split answers the four quick ones"
    );
    let q1: Vec<usize> = l1.log.lock().unwrap().iter().map(Vec::len).collect();
    assert_eq!(q1.len(), 2, "{q1:?}");

    let l2 = SlowExpr::new("[c3]");
    let m2 = build(heal_cells(), healing_env(&clock, slow.clone(), l2.clone()));
    assert_eq!(counts(&m2), (6, 2), "the slow half splits again");
    let q2: Vec<usize> = l2.log.lock().unwrap().iter().map(Vec::len).collect();
    assert_eq!(q2.len(), 3, "{q2:?}");

    let l3 = SlowExpr::new("[c3]");
    let m3 = build(heal_cells(), healing_env(&clock, slow.clone(), l3.clone()));
    assert_eq!(
        counts(&m3),
        (7, 1),
        "seven quick values show, the slow one alone"
    );
    for r in 0..8 {
        if r == 3 {
            assert_eq!(at(&m3, r), out_of_time(), "the slow formula");
        } else {
            assert_eq!(at(&m3, r), num("7"), "row {r}");
        }
    }
    let q3 = l3.log.lock().unwrap().clone();
    assert!(
        q3.iter().any(|q| q.len() == 1 && q[0].contains("[c3]")),
        "the slow formula is alone: {q3:?}"
    );
}

#[test]
fn a_slow_chunk_is_forgotten_after_ten_minutes() {
    let clock = TestClock::new();
    let slow = Arc::new(SlowMemory::new(clock.clock()));
    let l0 = SlowExpr::new("[c3]");
    let _m0 = build(heal_cells(), healing_env(&clock, slow.clone(), l0.clone()));
    assert_eq!(l0.log.lock().unwrap().len(), 1);
    assert_eq!(slow.len(), 1);

    clock.advance(LIFT_SLOW_MEMORY_TTL + Duration::from_secs(1));
    struct Fast(Mutex<usize>);
    impl Lifter for Fast {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            *self.0.lock().unwrap() += 1;
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    let fast = Arc::new(Fast(Mutex::new(0)));
    let env = LiftEnv::new(tabs(1), fast.clone())
        .with_clock(clock.clock())
        .with_slow(slow.clone())
        .with_reader("ws-heal", "reader-heal")
        .with_source("T1", "source-heal")
        .with_deadline(clock.now() + Duration::from_secs(5));
    let m = build(heal_cells(), env);
    assert_eq!(counts(&m), (8, 0));
    assert_eq!(*fast.0.lock().unwrap(), 1, "an expired chunk is not split");
}

#[test]
fn two_readers_with_different_row_filters_never_share_a_slow_chunk() {
    let clock = TestClock::new();
    let slow = Arc::new(SlowMemory::new(clock.clock()));
    let a = SlowExpr::new("[c3]");
    let env_a = LiftEnv::new(tabs(1), a.clone())
        .with_clock(clock.clock())
        .with_slow(slow.clone())
        .with_reader("ws-share", "user-a|row_filter=region='EU'")
        .with_source("T1", "src-share")
        .with_deadline(clock.now() + Duration::from_secs(5));
    let _ma = build(heal_cells(), env_a);
    assert_eq!(a.log.lock().unwrap().len(), 1);
    assert_eq!(slow.len(), 1);

    struct Fast(Mutex<Vec<usize>>);
    impl Lifter for Fast {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.lock().unwrap().push(q.exprs.len());
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    let b = Arc::new(Fast(Mutex::new(vec![])));
    let env_b = LiftEnv::new(tabs(1), b.clone())
        .with_clock(clock.clock())
        .with_slow(slow.clone())
        .with_reader("ws-share", "user-b|row_filter=region='US'")
        .with_source("T1", "src-share")
        .with_deadline(clock.now() + Duration::from_secs(5));
    let mb = build(heal_cells(), env_b);
    assert_eq!(counts(&mb), (8, 0));
    assert_eq!(
        *b.0.lock().unwrap(),
        vec![8],
        "B inherited A's slow chunk and split it"
    );

    // A's own next open does split (A's memory entry is still there).
    let a2 = Arc::new(Fast(Mutex::new(vec![])));
    let env_a2 = LiftEnv::new(tabs(1), a2.clone())
        .with_clock(clock.clock())
        .with_slow(slow.clone())
        .with_reader("ws-share", "user-a|row_filter=region='EU'")
        .with_source("T1", "src-share")
        .with_deadline(clock.now() + Duration::from_secs(5));
    let _ma2 = build(heal_cells(), env_a2);
    assert_eq!(*a2.0.lock().unwrap(), vec![4, 4]);
}

// ---------------------------------------------------------------- resource limits & fairness

struct Refusing {
    log: Mutex<Vec<(String, usize)>>,
}

impl Lifter for Refusing {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.log
            .lock()
            .unwrap()
            .push((q.tab.clone(), q.exprs.len()));
        if q.tab == "T1" {
            Err(LiftFail::ResourceLimit)
        } else {
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
}

#[test]
fn sixteen_memory_refusals_in_tab_one_leave_tab_two_its_value() {
    let clock = TestClock::new();
    let slow = Arc::new(SlowMemory::new(clock.clock()));
    let refusing = Arc::new(Refusing {
        log: Mutex::new(vec![]),
    });
    let env = LiftEnv::new(tabs(2), refusing.clone())
        .with_clock(clock.clock())
        .with_slow(slow.clone())
        .with_reader("ws-res", "reader-res")
        .with_source("T1", "src-t1")
        .with_source("T2", "src-t2")
        .with_deadline(clock.now() + Duration::from_secs(5));
    let mut cells: Vec<(u32, u32, String)> =
        (0..16).map(|i| (i, 0, format!("=SUM(T1[c{i}])"))).collect();
    cells.push((16, 0, "=SUM(T2[a])".into()));
    let m = build(cells.clone(), env);
    for r in 0..16 {
        assert_eq!(at(&m, r), too_large(), "row {r}");
    }
    assert_eq!(at(&m, 16), num("7"), "tab two answered");
    let log = refusing.log.lock().unwrap().clone();
    assert_eq!(log.len(), 2, "no splitting on a resource refusal: {log:?}");
    assert!(log.contains(&("T1".into(), 16)) && log.contains(&("T2".into(), 1)));
    assert!(slow.is_empty(), "a resource refusal was remembered");

    // The next open is not split: the refusal was not remembered.
    struct Fast(Mutex<Vec<(String, usize)>>);
    impl Lifter for Fast {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.lock().unwrap().push((q.tab.clone(), q.exprs.len()));
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    let fast = Arc::new(Fast(Mutex::new(vec![])));
    let env2 = LiftEnv::new(tabs(2), fast.clone())
        .with_clock(clock.clock())
        .with_slow(slow)
        .with_reader("ws-res", "reader-res")
        .with_source("T1", "src-t1")
        .with_source("T2", "src-t2")
        .with_deadline(clock.now() + Duration::from_secs(5));
    let m2 = build(cells, env2);
    assert_eq!(at(&m2, 0), num("7"));
    assert_eq!(at(&m2, 16), num("7"));
    let log2 = fast.0.lock().unwrap().clone();
    assert_eq!(
        log2.len(),
        2,
        "the refusal was remembered and split: {log2:?}"
    );
    assert!(log2.contains(&("T1".into(), 16)));
}

#[test]
fn a_sheet_without_slow_tables_sends_exactly_one_query_per_table() {
    struct Fast(Mutex<Vec<(String, usize)>>);
    impl Lifter for Fast {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.lock().unwrap().push((q.tab.clone(), q.exprs.len()));
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    let clock = TestClock::new();
    let fast = Arc::new(Fast(Mutex::new(vec![])));
    let env = LiftEnv::new(tabs(3), fast.clone())
        .with_clock(clock.clock())
        .with_slow(Arc::new(SlowMemory::new(clock.clock())))
        .with_reader("ws-fast", "reader-fast")
        .with_deadline(clock.now() + Duration::from_secs(5));
    let mut cells = Vec::new();
    for (i, exprs) in [(0usize, 2usize), (1, 3), (2, 1)] {
        for j in 0..exprs {
            cells.push((
                i as u32 * 3 + j as u32,
                0,
                format!("=SUM(T{}[x{j}])", i + 1),
            ));
        }
    }
    let m = build(cells, env);
    for r in [0, 1, 3, 4, 5, 6] {
        assert_eq!(at(&m, r), num("7"));
    }
    let log = fast.0.lock().unwrap().clone();
    assert_eq!(log.len(), 3, "{log:?}");
    for (i, n) in [("T1", 2usize), ("T2", 3), ("T3", 1)] {
        assert!(log.contains(&(i.into(), n)), "{log:?}");
    }
}

#[test]
fn a_table_never_takes_the_last_query_of_another() {
    struct Fast(Mutex<Vec<(String, usize)>>);
    impl Lifter for Fast {
        fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.lock().unwrap().push((q.tab.clone(), q.exprs.len()));
            Ok(q.exprs.iter().map(|_| LiftValue::Num(7.0)).collect())
        }
    }
    let clock = TestClock::new();
    let fast = Arc::new(Fast(Mutex::new(vec![])));
    let env = LiftEnv::new(tabs(2), fast.clone())
        .with_clock(clock.clock())
        .with_slow(Arc::new(SlowMemory::new(clock.clock())))
        .with_reader("ws-cap", "reader-cap")
        .with_max_queries(2)
        .with_deadline(clock.now() + Duration::from_secs(5));
    let cells: Vec<(u32, u32, String)> = (0..202)
        .map(|i| {
            if i == 201 {
                (201, 0, "=SUM(T2[a])".into())
            } else {
                (i, 0, format!("=SUM(T1[c{i}])"))
            }
        })
        .collect();
    let m = build(cells, env);
    let mut values = 0;
    let mut caps = 0;
    for r in 0..201 {
        match at(&m, r) {
            Cell::N { v } if v == "7" => values += 1,
            c if c == too_large_for_cap() => caps += 1,
            other => panic!("row {r}: {other:?}"),
        }
    }
    assert_eq!(
        (values, caps),
        (200, 1),
        "tab one split spent the last query"
    );
    assert_eq!(at(&m, 201), num("7"), "tab two lost its query");
    let mut log = fast.0.lock().unwrap().clone();
    log.sort();
    assert_eq!(log, vec![("T1".into(), 200), ("T2".into(), 1)]);
}

fn too_large_for_cap() -> Cell {
    Cell::E {
        v: "#VALUE!".into(),
        m: Some(egret_sheets::sheet::lift::LIFT_CAP_SENTENCE.into()),
    }
}

#[test]
fn a_query_the_engine_refuses_for_memory_is_not_counted_as_a_timeout() {
    let refused = Arc::new(AtomicUsize::new(0));
    struct Refuse(Arc<AtomicUsize>);
    impl Lifter for Refuse {
        fn run(&self, _: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(LiftFail::ResourceLimit)
        }
    }
    let env = LiftEnv::new(tabs(1), Arc::new(Refuse(refused.clone())));
    let m = build(
        vec![(0, 0, "=SUM(T1[a])".into()), (1, 0, "=SUM(T1[b])".into())],
        env,
    );
    assert_eq!(at(&m, 0), too_large());
    assert_eq!(at(&m, 1), too_large());
    assert_eq!(
        refused.load(Ordering::SeqCst),
        1,
        "the open succeeded, one query"
    );
}
