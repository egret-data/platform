//! Co-editing T11 — cheaper reads and fair turns (plan 2026-12-28-r5-sheets-coedit-plan.md,
//! "T11"): an advanced model equals a new one, a newer revision keeps other viewers' models,
//! readers queue before writers, `refresh_min_ms` follows C6, and `cells/read` answers its `rev`
//! and `layout`.
//!
//! DB-gated on `egret_test` for the route tests; the model, cache and gate tests run without a
//! database.

mod common;
mod g4_common;
mod mask_common;
mod s5_common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::{fixture_with, Fixture};
use egret_sheets::dto::VizColumn;
use egret_sheets::dto::{Anchor, CellRange};
use egret_sheets::sheet::cache::{CacheKey, ModelCache};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs, MAX_ROWS};
use egret_sheets::sheet::gate::{coedit_refresh_min_ms, EvalGate};
use egret_sheets::sheet::lift::{
    LiftEnv, LiftFail, LiftQuery, LiftTab, LiftValue, Lifter, TabAccess, MAX_LIFT_QUERIES,
};
use egret_sheets::sheet::model::{SheetModel, SNAPSHOT_MAX_CELLS};
use egret_sheets::sheet::ops::{self, Env};
use egret_sheets::sheet::overlay::{Overlay, OverlayOutcome};
use egret_sheets::sheet::pivot_ops::Pivots;
use egret_sheets::viz::layout::{layout, LayoutInput, PivotLayout, MAX_PIVOT_CELLS};
use egret_sheets::viz::{SheetViz, VizParams, VizSource, VizSpec};
use egret_sheets::ReadCellsResponse;
use g4_common::at;
use s5_common::{sheet_workbook, WRITE};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

// ── model helpers ───────────────────────────────────────────────────────────

fn cell(input: &str) -> GridCell {
    GridCell {
        input: input.to_string(),
        style: StyleAttrs::default(),
    }
}

fn grid_with(cells: &[(u32, u32, &str)]) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        g.cells.insert((*r, *c), cell(input));
    }
    g
}

fn num(v: &str) -> egret_sheets::dto::Cell {
    egret_sheets::dto::Cell::N { v: v.into() }
}

fn at_cell(m: &SheetModel, tab: &str, r: u32, c: u32) -> egret_sheets::dto::Cell {
    m.read(
        tab,
        CellRange {
            r0: r,
            c0: c,
            r1: r,
            c1: c,
        },
    )
    .unwrap()
    .pop()
    .map_or(egret_sheets::dto::Cell::Null, |x| x.v)
}

fn snapshot(m: &SheetModel, tab: &str) -> Value {
    serde_json::to_value(m.snapshot(tab, SNAPSHOT_MAX_CELLS).unwrap()).unwrap()
}

/// A lifter that answers every expression with the same number.
struct Fake {
    answer: f64,
}

impl Fake {
    fn new(answer: f64) -> Arc<Self> {
        Arc::new(Self { answer })
    }
}

impl Lifter for Fake {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        Ok(q.exprs
            .iter()
            .map(|_| LiftValue::Num(self.answer))
            .collect())
    }
}

fn open(db: &str, masked: &[&str]) -> TabAccess {
    TabAccess::Open {
        database: db.into(),
        masked: masked.iter().map(|m| m.to_lowercase()).collect(),
    }
}

fn env_of(lifter: Arc<Fake>, tab: &str, masked: &[&str]) -> LiftEnv {
    LiftEnv {
        tabs: vec![LiftTab {
            name: tab.into(),
            access: open("db", masked),
        }],
        lifter,
        max_queries: MAX_LIFT_QUERIES,
        deadline: None,
        unsettled: false,
        masked_calcs: Default::default(),
    }
}

fn pivot_layout() -> PivotLayout {
    let rows = [("g1", "5"), ("g2", "7")];
    let mut settings = serde_json::Map::new();
    settings.insert("pivot.rows".into(), json!(["g"]));
    settings.insert("pivot.metrics".into(), json!(["sum:v"]));
    settings.insert("pivot.showColTotals".into(), json!(false));
    let viz = SheetViz {
        viz_type: "pivot_table".into(),
        params: VizParams {
            version: 2,
            settings: Value::Object(settings),
            spec: VizSpec {
                dimensions: vec!["g".into()],
                metrics: vec!["sum:v".into()],
                ..VizSpec::default()
            },
        },
        filters: Vec::new(),
        source: VizSource::default(),
    };
    let col = |name: &str| VizColumn {
        name: name.into(),
        ty: "varchar".into(),
    };
    let result = egret_sheets::dto::VizRunResponse {
        columns: vec![col("g"), col("sum:v"), col("__grp_0")],
        rows: rows
            .iter()
            .map(|(g, v)| vec![json!(g), json!(v), json!(0)])
            .collect(),
        truncated: false,
        warnings: Vec::new(),
        masked_fields: Vec::new(),
        data_as_of: chrono::Utc::now(),
    };
    let input = LayoutInput {
        viz: &viz,
        result: &result,
        collapsed: &|_| false,
    };
    layout(&input, MAX_PIVOT_CELLS).expect("the pivot is laid out")
}

fn overlay() -> Overlay {
    Overlay {
        object: "p1".into(),
        anchor: Anchor { r: 12, c: 0 },
        outcome: OverlayOutcome::Placed(pivot_layout()),
        computed_at: Instant::now(),
        styles: Vec::new(),
    }
}

fn initial_grids() -> BTreeMap<String, Grid> {
    let mut s1 = grid_with(&[
        (0, 0, "1"),
        (1, 0, "2"),
        (2, 0, "3"),
        (0, 1, "=A1+4"),
        (1, 1, "=NOPE(1)"),
        (2, 1, "=SUM(Orders[amount])"),
        (3, 0, "text"),
        (4, 0, "=SUM(B14:B15)"),
    ]);
    let mut bold = cell("7");
    bold.style.b = true;
    s1.cells.insert((3, 1), bold);
    s1.merges.push(CellRange {
        r0: 6,
        c0: 0,
        r1: 6,
        c1: 1,
    });
    let s2 = grid_with(&[(0, 0, "=One!A1*10"), (1, 0, "=One!B1")]);
    let mut out = BTreeMap::new();
    out.insert("s1".to_string(), s1);
    out.insert("s2".to_string(), s2);
    out
}

fn model_from(grids: &BTreeMap<String, Grid>, env: Option<LiftEnv>) -> SheetModel {
    let tabs: Vec<(String, String, Grid)> = grids
        .iter()
        .map(|(key, grid)| {
            let name = match key.as_str() {
                "s1" => "One",
                "s2" => "Two",
                other => other,
            };
            (key.clone(), name.to_string(), grid.clone())
        })
        .collect();
    SheetModel::build_with(tabs, env).expect("the model builds")
}

fn tabs_of(grids: &BTreeMap<String, Grid>) -> Vec<(String, String, Arc<Grid>)> {
    grids
        .iter()
        .map(|(key, grid)| {
            let name = match key.as_str() {
                "s1" => "One",
                "s2" => "Two",
                other => other,
            };
            (key.clone(), name.to_string(), Arc::new(grid.clone()))
        })
        .collect()
}

fn tabs_owned(grids: &BTreeMap<String, Grid>) -> Vec<(String, String, Grid)> {
    grids
        .iter()
        .map(|(key, grid)| {
            let name = match key.as_str() {
                "s1" => "One",
                "s2" => "Two",
                other => other,
            };
            (key.clone(), name.to_string(), grid.clone())
        })
        .collect()
}

fn apply_ops(grids: &mut BTreeMap<String, Grid>, list: &Value) -> Result<(), ops::OpFailure> {
    let list: Vec<egret_sheets::dto::CellOp> =
        serde_json::from_value(list.clone()).expect("valid ops");
    let mut attempt = grids.clone();
    let names: BTreeMap<String, String> = [("s1", "One"), ("s2", "Two")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let data_tabs = BTreeSet::new();
    let values = BTreeMap::new();
    let footprints = BTreeMap::new();
    let env = Env {
        data_tabs: &data_tabs,
        names: &names,
        values: &values,
        max_rows: MAX_ROWS,
        footprints: &footprints,
        pivots: Pivots::none(),
    };
    let mut refs: BTreeMap<String, &mut Grid> = BTreeMap::new();
    for (key, grid) in attempt.iter_mut() {
        refs.insert(key.clone(), grid);
    }
    let mut objects: ops::ObjectMap = Default::default();
    ops::apply_in(&mut refs, &env, "s1", &list, &mut objects)?;
    *grids = attempt;
    Ok(())
}

/// Deterministic pseudo-random numbers for the 300 sequences.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }
}

fn address(r: u32, c: u32) -> String {
    let col = (b'A' + c as u8) as char;
    format!("{col}{}", r + 1)
}

fn random_op(rng: &mut Rng) -> Value {
    let tab = if rng.below(3) == 0 { "s2" } else { "s1" };
    let row = |rng: &mut Rng| rng.below(8);
    let col = |rng: &mut Rng| rng.below(5);
    let small = |rng: &mut Rng, max: u32| rng.below(max).max(1);
    match rng.below(14) {
        0 => {
            let (r, c) = (row(rng), col(rng));
            let input = match rng.below(8) {
                0 => format!("{}", rng.below(100)),
                1 => "".into(),
                2 => format!("'text{}'", rng.below(9)),
                3 => format!("=A{}+{}", row(rng) + 1, rng.below(9)),
                4 => "=NOPE(1)".into(),
                5 => "=SUM(Orders[amount])".into(),
                6 => format!("=SUM(A1:B{})", row(rng) + 1),
                _ => "\"label\"".into(),
            };
            json!({ "op": "set", "tab": tab, "r": r, "c": c, "input": input })
        }
        1 => {
            let (r, c) = (row(rng), col(rng));
            let inputs: Vec<Vec<String>> = (0..2)
                .map(|i| {
                    (0..2)
                        .map(|j| {
                            if rng.below(3) == 0 {
                                format!("=A{}+{}", r + i as u32 + 1, j)
                            } else {
                                format!("{}", rng.below(50))
                            }
                        })
                        .collect()
                })
                .collect();
            json!({ "op": "set_range", "tab": tab, "r": r, "c": c, "inputs": inputs })
        }
        2 => {
            let (r0, c0) = (row(rng), col(rng));
            let range = json!({ "r0": r0, "c0": c0, "r1": r0 + 1, "c1": c0 + 1 });
            let what = ["contents", "formats", "all"][rng.below(3) as usize];
            json!({ "op": "clear", "tab": tab, "range": range, "what": what })
        }
        3 => {
            let (r0, c0) = (row(rng), col(rng));
            let range = json!({ "r0": r0, "c0": c0, "r1": r0 + 1, "c1": c0 + 1 });
            let fill = if rng.below(2) == 0 {
                json!("#ffeeaa")
            } else {
                Value::Null
            };
            let num_fmt = if rng.below(2) == 0 {
                json!("0.00")
            } else {
                Value::Null
            };
            let style = json!({ "b": rng.below(2) == 0, "i": rng.below(2) == 0,
                                "fill": fill, "num_fmt": num_fmt });
            json!({ "op": "format", "tab": tab, "range": range, "style": style })
        }
        4 => {
            let r0 = row(rng).min(6);
            let c0 = col(rng).min(3);
            let range = json!({ "r0": r0, "c0": c0, "r1": r0 + 1, "c1": c0 + 1 });
            json!({ "op": "merge", "tab": tab, "range": range, "mode": "all" })
        }
        5 => {
            let r0 = row(rng).min(6);
            let c0 = col(rng).min(3);
            let range = json!({ "r0": r0, "c0": c0, "r1": r0 + 1, "c1": c0 + 1 });
            json!({ "op": "unmerge", "tab": tab, "range": range })
        }
        6 => {
            let (r, c) = (row(rng).min(5), col(rng).min(3));
            let range = json!({ "r0": r, "c0": c, "r1": r + 1, "c1": c + 1 });
            let (r2, c2) = (row(rng).min(5), col(rng).min(3));
            let dst = json!({ "r0": r2, "c0": c2, "r1": r2 + 1, "c1": c2 + 1 });
            let mode = ["all", "formats", "formulas"][rng.below(3) as usize];
            json!({ "op": "copy", "tab": tab, "src": { "tab": "s1", "range": range },
                    "dst": dst, "mode": mode })
        }
        7 => {
            let r0 = row(rng).min(5);
            let c0 = col(rng).min(3);
            let src = json!({ "r0": r0, "c0": c0, "r1": r0, "c1": c0 });
            let dst = json!({ "r0": r0, "c0": c0, "r1": r0 + 1, "c1": c0 });
            json!({ "op": "fill", "tab": tab, "src": src, "dst": dst, "series": false })
        }
        8 => {
            let (r, c) = (row(rng).min(5), col(rng).min(3));
            let src =
                json!({ "tab": tab, "range": { "r0": r, "c0": c, "r1": r + 1, "c1": c + 1 } });
            let dst = json!({ "r": r + 2, "c": c });
            json!({ "op": "move", "tab": tab, "src": src, "dst": dst })
        }
        9 => {
            let at = rng.below(5);
            let count = small(rng, 2);
            let line =
                ["insert_rows", "delete_rows", "insert_cols", "delete_cols"][rng.below(4) as usize];
            json!({ "op": line, "tab": tab, "at": at, "count": count })
        }
        10 => {
            let cols = rng.below(2) == 0;
            let key = rng.below(4).to_string();
            let size = 30 + rng.below(90);
            let mut patch = serde_json::Map::new();
            patch.insert(key, json!(size));
            let mut v = json!({ "op": "resize", "tab": tab });
            if cols {
                v["cols"] = Value::Object(patch);
            } else {
                v["rows"] = Value::Object(patch);
            }
            v
        }
        11 => json!({ "op": "freeze", "tab": tab, "rows": rng.below(2),
                      "columns": rng.below(2) }),
        12 => {
            let r0 = row(rng).min(6);
            let c0 = col(rng).min(3);
            let preset = ["all", "outer", "none"][rng.below(3) as usize];
            json!({ "op": "borders", "tab": tab,
                    "range": { "r0": r0, "c0": c0, "r1": r0 + 1, "c1": c0 + 1 },
                    "preset": preset,
                    "side": { "style": "thin", "color": "#000000" } })
        }
        _ => {
            let (r, c) = (row(rng), col(rng));
            json!({ "op": "set", "tab": tab, "r": r, "c": c, "input": address(r, c) })
        }
    }
}

// ── the model of one person ────────────────────────────────────────────────

#[test]
fn an_advanced_model_equals_a_new_one() {
    let lifter = Fake::new(3.0);
    let env = env_of(lifter, "Orders", &[]);
    let mut grids = initial_grids();
    let mut advanced = model_from(&grids, Some(env.clone()));
    advanced.set_overlays("s1", vec![overlay()]).unwrap();
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut done = 0usize;
    let mut cleared = 0usize;
    while done < 300 {
        let count = 1 + rng.below(3) as usize;
        let list: Vec<Value> = (0..count).map(|_| random_op(&mut rng)).collect();
        let before = grids.clone();
        if apply_ops(&mut grids, &json!(list)).is_err() {
            grids = before;
            continue;
        }
        if list
            .iter()
            .any(|op| op["op"] == "clear" || op["input"] == "")
        {
            cleared += 1;
        }
        advanced
            .put_grids(tabs_of(&grids))
            .expect("same sheets advance");
        advanced.set_overlays("s1", vec![overlay()]).unwrap();
        let mut fresh = SheetModel::assemble(tabs_owned(&grids), Some(env.clone())).unwrap();
        fresh.set_overlays("s1", vec![overlay()]).unwrap();
        for tab in ["s1", "s2"] {
            assert_eq!(
                snapshot(&advanced, tab),
                snapshot(&fresh, tab),
                "step {done} tab {tab}: {:?}",
                list
            );
            assert_eq!(
                advanced.read(
                    tab,
                    CellRange {
                        r0: 0,
                        c0: 0,
                        r1: 999,
                        c1: 25
                    }
                ),
                fresh.read(
                    tab,
                    CellRange {
                        r0: 0,
                        c0: 0,
                        r1: 999,
                        c1: 25
                    }
                ),
                "read step {done} tab {tab}"
            );
        }
        done += 1;
    }
    assert!(cleared > 10, "{cleared} sequences cleared cells");
}

#[test]
fn a_sheet_shape_change_is_never_advanced() {
    let lifter = Fake::new(3.0);
    let env = env_of(lifter, "Orders", &[]);
    let grids = initial_grids();
    let mut model = model_from(&grids, Some(env.clone()));
    let before = snapshot(&model, "s1");
    let one = || {
        (
            "s1".to_string(),
            "One".to_string(),
            Arc::new(grid_with(&[(0, 0, "9")])),
        )
    };
    let two = |name: &str| {
        (
            "s2".to_string(),
            name.to_string(),
            Arc::new(grid_with(&[(0, 0, "=One!A1")])),
        )
    };
    assert!(
        model.advance(vec![one()]).is_err(),
        "a sheet removed is never advanced"
    );
    assert!(
        model.advance(vec![one(), two("Two"), one()]).is_err(),
        "a sheet added is never advanced"
    );
    assert!(
        model.advance(vec![one(), two("Renamed")]).is_err(),
        "a renamed sheet is never advanced"
    );
    assert!(
        model
            .advance(vec![
                two("Two"),
                (
                    "s1".to_string(),
                    "One".to_string(),
                    Arc::new(grid_with(&[(0, 0, "9")]))
                )
            ])
            .is_err(),
        "reordered sheets are never advanced"
    );
    assert_eq!(
        before,
        snapshot(&model, "s1"),
        "a refused advance changes nothing"
    );
}

#[test]
fn a_model_of_one_viewer_never_serves_another() {
    // Viewer A: row-filtered (5) and a masked salary column. Viewer B: all rows (500).
    let env_a = env_of(Fake::new(5.0), "Orders", &["salary"]);
    let mut env_b = env_of(Fake::new(500.0), "Orders", &[]);
    env_b.tabs[0].access = open("db", &[]);
    let grids = BTreeMap::from([(
        "s1".to_string(),
        grid_with(&[
            (0, 0, "=SUM(Orders[revenue])"),
            (1, 0, "=SUM(Orders[salary])"),
            (2, 0, "1"),
        ]),
    )]);
    let cache = ModelCache::default();
    let key_a = |rev| {
        CacheKey::new(
            Uuid::from_u128(1),
            rev,
            Uuid::from_u128(7),
            None,
            &Default::default(),
        )
    };
    let key_b = |rev| {
        CacheKey::new(
            Uuid::from_u128(1),
            rev,
            Uuid::from_u128(8),
            None,
            &Default::default(),
        )
    };
    let a = model_from(&grids, Some(env_a));
    assert_eq!(at_cell(&a, "s1", 0, 0), num("5"));
    assert!(matches!(
        at_cell(&a, "s1", 1, 0),
        egret_sheets::dto::Cell::E { ref v, ref m } if v == "#VALUE!" && m.as_ref().is_some_and(|s| s.contains("masked"))
    ));
    cache.put(key_a(1), a);
    // B at rev 2 never takes A's older rev 1: only the same viewer matches.
    assert!(
        cache.take_older(&key_b(2)).is_none(),
        "B never gets A's older model"
    );
    // A advances to rev 2: edit its plain cell.
    let mut grids2 = grids.clone();
    grids2
        .get_mut("s1")
        .unwrap()
        .cells
        .insert((2, 0), cell("2"));
    let mut a = cache.take_older(&key_a(2)).expect("A's own model").1;
    a.advance(tabs_of(&grids2)).unwrap();
    cache.put(key_a(2), a);
    let b = model_from(&grids2, Some(env_b));
    assert_eq!(at_cell(&b, "s1", 0, 0), num("500"), "B sees all rows");
    assert_eq!(
        at_cell(&b, "s1", 1, 0),
        num("500"),
        "B's salary is not masked"
    );
    assert_eq!(at_cell(&b, "s1", 2, 0), num("2"));
    cache.put(key_b(2), b);
    // Each viewer's own model advances from its own rev.
    let mut grids3 = grids2.clone();
    grids3
        .get_mut("s1")
        .unwrap()
        .cells
        .insert((2, 0), cell("3"));
    let mut b = cache.take_older(&key_b(3)).expect("B's own model").1;
    b.advance(tabs_of(&grids3)).unwrap();
    assert_eq!(at_cell(&b, "s1", 0, 0), num("500"));
    assert_eq!(at_cell(&b, "s1", 2, 0), num("3"));
}

#[test]
fn an_advanced_model_still_expires() {
    let lifter = Fake::new(7.0);
    let env = env_of(lifter, "Sales", &[]);
    let grids = BTreeMap::from([(
        "s1".to_string(),
        grid_with(&[(0, 0, "=SUM(Sales[revenue])"), (1, 0, "1")]),
    )]);
    let m = model_from(&grids, Some(env));
    let since = m
        .lifted_since()
        .expect("the lift ran and recorded its time");
    let ttl = Duration::from_secs(60);
    let offset = Arc::new(AtomicU64::new(0));
    let tick = offset.clone();
    let cache = ModelCache::with_lift_ttl(usize::MAX, ttl).with_clock(Arc::new(move || {
        Instant::now() + Duration::from_secs(tick.load(Ordering::SeqCst))
    }));
    let key = |rev| {
        CacheKey::new(
            Uuid::from_u128(1),
            rev,
            Uuid::from_u128(2),
            None,
            &Default::default(),
        )
    };
    cache.put(key(1), m);
    // Advance the same model several times within the TTL: lifted_since must not be refreshed.
    let mut m = cache.take(&key(1)).expect("fresh model");
    for rev in 2..=5u32 {
        let mut next = grids.clone();
        next.get_mut("s1")
            .unwrap()
            .cells
            .insert((1, 0), cell(&rev.to_string()));
        m.advance(tabs_of(&next)).unwrap();
        assert_eq!(
            m.lifted_since(),
            Some(since),
            "advance keeps the time the values were read (rev {rev})"
        );
        offset.store(u64::from(rev) * 10, Ordering::SeqCst);
        cache.put(key(i64::from(rev)), m);
        if rev == 5 {
            break;
        }
        m = cache.take(&key(i64::from(rev))).unwrap();
    }
    // Past 60 s from the first read, the model is gone however often it advanced.
    offset.store(61, Ordering::SeqCst);
    assert!(
        cache.take_older(&key(6)).is_none(),
        "a lifted model past its TTL is not advanced"
    );
    assert!(cache.is_empty(), "the expired model was dropped");
}

#[test]
fn a_model_with_an_env_expires_at_its_env_build_time() {
    let env = env_of(Fake::new(7.0), "Sales", &[]);
    let grids = BTreeMap::from([("s1".to_string(), grid_with(&[(0, 0, "1")]))]);
    let m = model_from(&grids, Some(env));
    let since = m
        .lifted_since()
        .expect("a model with an env is timed from when it took the env");
    let offset = Arc::new(AtomicU64::new(0));
    let tick = offset.clone();
    let cache = ModelCache::with_lift_ttl(usize::MAX, Duration::from_secs(60)).with_clock(
        Arc::new(move || Instant::now() + Duration::from_secs(tick.load(Ordering::SeqCst))),
    );
    let key = CacheKey::new(
        Uuid::from_u128(1),
        1,
        Uuid::from_u128(2),
        None,
        &Default::default(),
    );
    cache.put(key.clone(), m);
    assert!(cache.contains(&key));
    offset.store(61, Ordering::SeqCst);
    assert!(
        cache.take(&key).is_none(),
        "no lift ran, yet the env is as old as its build ({since:?})"
    );
    assert!(cache.is_empty());
}

#[test]
fn an_advanced_model_has_the_same_inherited_number_format_as_a_new_one() {
    let mut g = grid_with(&[(0, 0, "1"), (1, 0, "5")]);
    g.cells.get_mut(&(1, 0)).unwrap().style.num_fmt = Some("0.00".into());
    let mut grids = BTreeMap::from([("s1".to_string(), g)]);
    let mut advanced = model_from(&grids, None);
    grids
        .get_mut("s1")
        .unwrap()
        .cells
        .insert((0, 0), cell("=A2+0"));
    advanced.advance(tabs_of(&grids)).unwrap();
    let fresh = model_from(&grids, None);
    assert_eq!(
        snapshot(&advanced, "s1"),
        snapshot(&fresh, "s1"),
        "the inherited number format f is the same"
    );
    assert_eq!(
        r_cell(&snapshot(&advanced, "s1"), 0, 0)["f"],
        json!("5.00"),
        "the formula inherits the format of the cell it reads"
    );

    // A cell whose format changes later re-formats the formulas that read it.
    let before = BTreeMap::from([("s1".to_string(), grid_with(&[(0, 0, "=A2+0"), (1, 0, "5")]))]);
    let mut advanced = model_from(&before, None);
    assert_eq!(r_cell(&snapshot(&advanced, "s1"), 0, 0)["f"], Value::Null);
    let mut after = before.clone();
    after
        .get_mut("s1")
        .unwrap()
        .cells
        .get_mut(&(1, 0))
        .unwrap()
        .style
        .num_fmt = Some("0.00".into());
    advanced.advance(tabs_of(&after)).unwrap();
    let fresh = model_from(&after, None);
    assert_eq!(
        snapshot(&advanced, "s1"),
        snapshot(&fresh, "s1"),
        "a changed reference format reaches the formulas that read it"
    );
    assert_eq!(
        r_cell(&snapshot(&advanced, "s1"), 0, 0)["f"],
        json!("5.00"),
        "the formula reads the new format of A2"
    );
}

#[test]
fn an_advanced_model_over_the_cap_is_not_kept() {
    let grids = initial_grids();
    let mut m = model_from(&grids, None);
    m.advance(tabs_of(&grids)).unwrap();
    let cache = ModelCache::new(100);
    let key = CacheKey::new(
        Uuid::from_u128(1),
        2,
        Uuid::from_u128(2),
        None,
        &Default::default(),
    );
    cache.put(key.clone(), m);
    assert!(
        cache.is_empty(),
        "a model over the byte cap is never cached"
    );
    assert!(!cache.contains(&key));
}

#[test]
fn two_revisions_at_once_keep_both_models() {
    let grids = initial_grids();
    let cache = ModelCache::default();
    let key = |rev| {
        CacheKey::new(
            Uuid::from_u128(1),
            rev,
            Uuid::from_u128(2),
            None,
            &Default::default(),
        )
    };
    let mut newer = model_from(&grids, None);
    newer.set_overlays("s1", vec![overlay()]).unwrap();
    cache.put(key(3), newer);
    // A read of rev 2 does not take rev 3 and does not drop it.
    assert!(cache.take_keeping_older(&key(2)).is_none());
    assert!(cache.take_older(&key(2)).is_none());
    let older = model_from(&grids, None);
    cache.put(key(2), older);
    assert!(cache.contains(&key(2)));
    assert!(cache.contains(&key(3)), "the newer rev stays cached");
    // The newest model older than the read is the one advanced.
    let (rev, _) = cache.take_older(&key(4)).expect("rev 3 is newest older");
    assert_eq!(rev, 3);
    assert!(cache.contains(&key(2)), "the older rev stays");
    assert!(cache.take_keeping_older(&key(2)).is_some());
}

// ── the evaluation gate ─────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_writer_waits_for_one_reader() {
    let gate = Arc::new(EvalGate::new(4));
    let ws = Uuid::from_u128(1);
    let wb = Uuid::from_u128(2);
    let order = Arc::new(StdMutex::new(Vec::<&'static str>::new()));
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new((StdMutex::new(false), std::sync::Condvar::new()));
    // First reader holds the workbook's calculation permit.
    let (g, o, s, r) = (
        gate.clone(),
        order.clone(),
        started.clone(),
        release.clone(),
    );
    let first = tokio::spawn(async move {
        let _ = g
            .run_reader(ws, wb, Duration::from_secs(60), move || {
                o.lock().unwrap().push("first_reader");
                s.notify_one();
                let (lock, cond) = &*r;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cond
                        .wait_timeout(released, Duration::from_secs(60))
                        .unwrap()
                        .0;
                }
            })
            .await;
    });
    started.notified().await;
    // Twenty readers queue behind the first: only one may hold the reader lane.
    let mut readers = Vec::new();
    for _ in 0..20 {
        let (g, o) = (gate.clone(), order.clone());
        readers.push(tokio::spawn(async move {
            let _ = g
                .run_reader(ws, wb, Duration::from_secs(60), move || {
                    o.lock().unwrap().push("reader");
                })
                .await;
        }));
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (g, o) = (gate.clone(), order.clone());
    let writer = tokio::spawn(async move {
        let _ = g
            .run(ws, wb, Duration::from_secs(60), move || {
                o.lock().unwrap().push("writer");
            })
            .await;
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
    }
    first.await.unwrap();
    writer.await.unwrap();
    for r in readers {
        r.await.unwrap();
    }
    let seen = order.lock().unwrap().clone();
    assert_eq!(seen.len(), 22, "{seen:?}");
    assert_eq!(seen[0], "first_reader");
    assert_eq!(
        seen[1], "writer",
        "the writer runs second, after at most one reader: {seen:?}"
    );
    assert_eq!(seen.iter().filter(|x| **x == "writer").count(), 1);
    assert_eq!(gate.available(), 4, "every permit came back");
    assert_eq!(gate.tracked(), 0, "no semaphore is left behind");
}

#[test]
fn refresh_min_ms_follows_c6() {
    assert_eq!(
        coedit_refresh_min_ms(Duration::ZERO, 10),
        250,
        "at least 250 ms"
    );
    assert_eq!(
        coedit_refresh_min_ms(Duration::from_millis(1), 0),
        250,
        "at least 250 ms without streams"
    );
    assert_eq!(
        coedit_refresh_min_ms(Duration::from_millis(30), 5),
        300,
        "2 x last calculation x streams"
    );
    assert_eq!(coedit_refresh_min_ms(Duration::from_millis(41), 20), 1_640);
    assert_eq!(
        coedit_refresh_min_ms(Duration::from_secs(60), 20),
        5_000,
        "at most 5 s"
    );
}

#[tokio::test]
async fn gate_refresh_min_ms_uses_the_last_measured_calculation() {
    let gate = Arc::new(EvalGate::new(2));
    let (ws, wb) = (Uuid::from_u128(1), Uuid::from_u128(2));
    assert_eq!(gate.refresh_min_ms(wb, 5), 250, "no calculation yet");
    gate.run(ws, wb, Duration::from_secs(5), || {
        std::thread::sleep(Duration::from_millis(80));
    })
    .await
    .unwrap();
    let last = gate.last_calc(wb).expect("the calculation was measured");
    assert!(last >= Duration::from_millis(60), "{last:?}");
    assert_eq!(gate.refresh_min_ms(wb, 3), coedit_refresh_min_ms(last, 3));
    // And it does follow the last measured time, not a fixed step.
    assert_eq!(
        gate.refresh_min_ms(wb, 50),
        (last.as_millis() as u64 * 2 * 50).clamp(250, 5_000)
    );
}

// ── timing: a read after one edit costs less than half a build ──────────────

fn large_grid(filled: usize) -> Grid {
    let rows = (filled / 10) as u32;
    let mut g = Grid::default();
    for r in 0..rows {
        for c in 0..8u32 {
            g.cells
                .insert((r, c), cell(&format!("{}", (r * 8 + c) % 97)));
        }
        g.cells.insert(
            (r, 8),
            cell(&format!("=A{r1}*B{r1}+SUM(C{r1}:F{r1})", r1 = r + 1)),
        );
        g.cells
            .insert((r, 9), cell(&format!("=SUM(A{r1}:F{r1})", r1 = r + 1)));
    }
    g
}

#[test]
fn a_read_after_one_edit_costs_less_than_half_a_build_at_10000_cells() {
    let env = env_of(Fake::new(3.0), "Orders", &[]);
    let mut base = large_grid(10_000);
    base.cells.insert((0, 9), cell("=SUM(Orders[amount])"));
    // Build: three runs, the fastest (a noisy machine only makes it slower).
    let mut builds = Vec::new();
    for _ in 0..3 {
        let tabs = vec![("s1".to_string(), "One".to_string(), base.clone())];
        let t = Instant::now();
        let m = SheetModel::build_with(tabs, Some(env.clone())).unwrap();
        builds.push(t.elapsed());
        std::hint::black_box(&m);
    }
    let build = builds.into_iter().min().unwrap();
    // Read after one edit, with the access decided again: five times on one growing model.
    let mut model = SheetModel::build_with(
        vec![("s1".into(), "One".into(), base.clone())],
        Some(env.clone()),
    )
    .unwrap();
    let mut working = base.clone();
    let mut advances = Vec::new();
    for i in 0..5 {
        working.cells.insert((0, 0), cell(&format!("{}", 100 + i)));
        let wire = vec![(
            "s1".to_string(),
            "One".to_string(),
            Arc::new(working.clone()),
        )];
        let t = Instant::now();
        model.replace_env(Some(env.clone())).unwrap();
        model.put_grids(wire).unwrap();
        model.settle().unwrap();
        advances.push(t.elapsed());
    }
    let median = {
        advances.sort();
        advances[2]
    };
    println!(
        "10,000 cells with access decided again: build {build:?}, read after one edit {median:?}"
    );
    assert!(
        median * 2 < build,
        "read after one edit {median:?} is not under half a build {build:?}"
    );
}

/// The table of "Measured" again, with `advance`, with one table and with one pivot. Run with
/// `cargo test --test ce_advance measure_for_plan -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_for_plan() {
    fn median(mut v: Vec<Duration>) -> Duration {
        v.sort();
        v[v.len() / 2]
    }
    let sizes = [1_000usize, 10_000, 50_000, 100_000];
    println!("| Filled cells | Build a model | Advance after one edit | Parse the stored content | Compare two contents | Model size |");
    for filled in sizes {
        let base = large_grid(filled);
        let tabs = |g: &Grid| vec![("s1".to_string(), "One".to_string(), g.clone())];
        let mut builds = Vec::new();
        let mut model = SheetModel::build(tabs(&base)).unwrap();
        for _ in 0..3 {
            let t = Instant::now();
            model = SheetModel::build(tabs(&base)).unwrap();
            builds.push(t.elapsed());
        }
        let build = median(builds);
        let size = model.approx_bytes();
        let mut working = base.clone();
        let mut times = Vec::new();
        for i in 0..5 {
            working.cells.insert((0, 0), cell(&format!("{}", 100 + i)));
            let wire = vec![(
                "s1".to_string(),
                "One".to_string(),
                Arc::new(working.clone()),
            )];
            let t = Instant::now();
            model.advance(wire).unwrap();
            times.push(t.elapsed());
        }
        let content = base.to_content();
        let mut parses = Vec::new();
        for _ in 0..5 {
            let t = Instant::now();
            let g = Grid::from_content(&content).unwrap();
            parses.push(t.elapsed());
            std::hint::black_box(&g);
        }
        let other = base.clone();
        let mut compares = Vec::new();
        for _ in 0..5 {
            let t = Instant::now();
            std::hint::black_box(base == other);
            compares.push(t.elapsed());
        }
        println!(
            "| {filled} | {:?} | {:?} | {:?} | {:?} | {:.1} MB |",
            build,
            median(times),
            median(parses),
            median(compares),
            size as f64 / 1_048_576.0
        );
    }
    // One table: a formula reads a data table; the rest is the same grid.
    for filled in [10_000usize, 50_000] {
        let lifter = Fake::new(3.0);
        let env = env_of(lifter, "Orders", &[]);
        let mut base = large_grid(filled);
        base.cells.insert((0, 9), cell("=SUM(Orders[amount])"));
        let build = |base: &Grid| {
            let t = Instant::now();
            let m = SheetModel::build_with(
                vec![("s1".into(), "One".into(), base.clone())],
                Some(env.clone()),
            )
            .unwrap();
            (t.elapsed(), m)
        };
        let mut builds = Vec::new();
        let mut model = build(&base).1;
        for _ in 0..3 {
            let (d, m) = build(&base);
            builds.push(d);
            model = m;
        }
        let mut working = base.clone();
        working.cells.insert((0, 0), cell("99"));
        let t = Instant::now();
        model
            .advance(vec![("s1".into(), "One".into(), Arc::new(working))])
            .unwrap();
        println!(
            "One table, {filled} cells: build {:?}, advance {:?}",
            median(builds),
            t.elapsed()
        );
    }
    // One pivot: an overlay on 5 rows, with a formula reading it.
    for filled in [10_000usize, 50_000] {
        let mut base = large_grid(filled);
        base.cells.insert((0, 9), cell("=SUM(B14:B15)"));
        let tabs = vec![("s1".to_string(), "One".to_string(), base.clone())];
        let mut builds = Vec::new();
        let mut model = SheetModel::build(tabs.clone()).unwrap();
        for _ in 0..3 {
            let t = Instant::now();
            let mut m = SheetModel::build(tabs.clone()).unwrap();
            m.set_overlays("s1", vec![overlay()]).unwrap();
            builds.push(t.elapsed());
            model = m;
        }
        let mut working = base.clone();
        working.cells.insert((0, 0), cell("99"));
        let t = Instant::now();
        model
            .advance(vec![("s1".into(), "One".into(), Arc::new(working))])
            .unwrap();
        println!(
            "One pivot, {filled} cells: build {:?}, advance {:?}",
            median(builds),
            t.elapsed()
        );
    }
}

// ── routes: cells/read with layout and rev ─────────────────────────────────

/// A co-edited read of tab `s1` made by a `g4_common::T` workbook, as the viewer so a write by
/// the owner leaves the viewer's model in the cache to advance.
async fn read_s1(t: &g4_common::T) -> Value {
    let body = json!({
        "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 9 },
        "layout": true
    });
    t.post(&t.f.viewer_tok, "s1", "cells/read", body).await.ok()
}

/// A co-edited write of a workbook made by `g4_common::T`.
async fn coedit_cells(f: &Fixture, wb: Uuid, tab: &str, base: i64, ops: Value) -> (u16, Value) {
    let id = Uuid::new_v4().to_string();
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/{tab}/cells"),
            &f.owner_tok,
            &[(WRITE, &id)],
            Some(json!({ "ops": ops, "base_rev": base, "client": Uuid::new_v4() })),
        )
        .await;
    (s.as_u16(), v)
}

struct Bench {
    f: Fixture,
    wb: Uuid,
    together: bool,
}

impl Bench {
    async fn new(together: bool) -> Self {
        let f = fixture_with(|st| {
            st.sheets.coedit_ready = true;
            st.sheets.doc_schema = 2;
        })
        .await;
        if together {
            let (s, v) = f
                .call(
                    "PUT",
                    "/settings",
                    &f.admin_tok,
                    Some(json!({ "coedit": "on" })),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{v}");
        }
        let wb = sheet_workbook(&f).await;
        Self { f, wb, together }
    }

    async fn rev(&self) -> i64 {
        sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
            .bind(self.wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap()
    }

    async fn write(&self, tab: &str, base: i64, ops: Value) -> (u16, Value) {
        let path = format!("/{}/tabs/{tab}/cells", self.wb);
        let (s, _, v) = if self.together {
            let id = Uuid::new_v4().to_string();
            let body = json!({ "ops": ops, "base_rev": base, "client": Uuid::new_v4() });
            self.f
                .call_with(
                    "POST",
                    &path,
                    &self.f.owner_tok,
                    &[(WRITE, &id)],
                    Some(body),
                )
                .await
        } else {
            let rev = base.to_string();
            let body = json!({ "ops": ops });
            self.f
                .call_with(
                    "POST",
                    &path,
                    &self.f.owner_tok,
                    &[("if-match", &rev)],
                    Some(body),
                )
                .await
        };
        (s.as_u16(), v)
    }

    async fn seed(&self) -> i64 {
        let rev = self.rev().await;
        let (s, v) = self
            .write(
                "s1",
                rev,
                json!([
                    { "op": "set", "r": 0, "c": 0, "input": "2" },
                    { "op": "set", "r": 0, "c": 1, "input": "=A1*3" },
                    { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 },
                      "style": { "b": true, "fill": "#ffeeaa" } },
                    { "op": "merge", "range": { "r0": 1, "c0": 3, "r1": 2, "c1": 4 }, "mode": "all" },
                    { "op": "resize", "cols": { "0": 120 }, "rows": { "0": 30 } },
                    { "op": "freeze", "rows": 1, "columns": 0 }
                ]),
            )
            .await;
        assert_eq!(s, 200, "{v}");
        v["rev"].as_i64().unwrap()
    }

    async fn read(&self, body: Value) -> (u16, Value) {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/s1/cells/read", self.wb),
                &self.f.owner_tok,
                Some(body),
            )
            .await;
        (s.as_u16(), v)
    }

    async fn open(&self) -> Value {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/s1/open", self.wb),
                &self.f.owner_tok,
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }
}

#[tokio::test]
async fn cells_read_with_layout_gives_opens_layout_and_its_rev() {
    for together in [false, true] {
        let b = Bench::new(together).await;
        let rev = b.seed().await;
        let range = json!({ "r0": 0, "c0": 0, "r1": 9, "c1": 9 });
        let (s, plain) = b.read(json!({ "range": range })).await;
        assert_eq!(s, 200, "{plain}");
        assert!(plain.get("rev").is_none() && plain.get("layout").is_none());
        let (s, with_layout) = b.read(json!({ "range": range, "layout": true })).await;
        assert_eq!(s, 200, "{with_layout}");
        let response: ReadCellsResponse = serde_json::from_value(with_layout.clone()).unwrap();
        assert_eq!(response.rev, Some(rev), "the read says the rev it is at");
        assert_eq!(
            serde_json::to_value(&response.cells).unwrap(),
            plain["cells"]
        );
        let layout = with_layout["layout"].clone();
        assert!(layout["cells"].as_array().unwrap().is_empty());
        assert_eq!(layout["truncated"], json!(false));
        // The same layout `open` gives, without its cells.
        let open = b.open().await;
        let mut sheet = open["sheet"].clone();
        sheet["cells"] = json!([]);
        sheet["truncated"] = json!(false);
        assert_eq!(
            layout, sheet,
            "layout equals open's sheet, together={together}"
        );
    }
}

#[tokio::test]
async fn a_read_says_the_rev_its_cells_are_from_not_the_newest() {
    let gate = Arc::new(EvalGate::new(2));
    let gate_for_state = gate.clone();
    let f = fixture_with(move |st| {
        st.sheets.coedit_ready = true;
        st.sheets.doc_schema = 2;
        st.sheets.gate = gate_for_state;
    })
    .await;
    let (s, v) = f
        .call(
            "PUT",
            "/settings",
            &f.admin_tok,
            Some(json!({ "coedit": "on" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let wb = sheet_workbook(&f).await;
    let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let id = Uuid::new_v4().to_string();
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/s1/cells"),
            &f.owner_tok,
            &[(WRITE, &id)],
            Some(json!({
                "ops": [{ "op": "set", "r": 0, "c": 0, "input": "5" },
                        { "op": "set", "r": 0, "c": 1, "input": "=A1*2" }],
                "base_rev": rev,
                "client": Uuid::new_v4()
            })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let rev = rev + 1;
    // Exhaust the gate's two global permits on other workbooks, so the read loads the
    // workbook, takes its reader and workbook permits, and waits for a global permit.
    let ws = Uuid::from_u128(0xA);
    let held = [
        gate.acquire(
            ws,
            Uuid::from_u128(0x1),
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
        .await
        .unwrap(),
        gate.acquire(
            Uuid::from_u128(0xB),
            Uuid::from_u128(0x2),
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
        .await
        .unwrap(),
    ];
    let lanes_before = gate.tracked();
    let app = f.app.clone();
    let tok = f.owner_tok.clone();
    let slug = f.slug.clone();
    let read = tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(format!("/v1/ws/{slug}/sheets/{wb}/tabs/s1/cells/read"))
            .header("Cookie", format!("egret_session={tok}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                json!({ "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 9 }, "layout": true })
                    .to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    });
    // Once the read has made its reader, workbook and workspace lanes it has loaded its row:
    // bump the head behind it while it waits for a global permit.
    let mut loaded = false;
    for _ in 0..400 {
        if gate.tracked() >= lanes_before + 3 {
            loaded = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        loaded,
        "the read reached the gate after loading its workbook row"
    );
    sqlx::query("UPDATE sheets.workbooks SET rev = rev + 1 WHERE id = $1")
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    drop(held);
    let (s, v) = read.await.unwrap();
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v["rev"],
        json!(rev),
        "the rev the cells are from, not the head: {v}"
    );
    assert_eq!(at(&v["cells"], 0, 0), json!("5"));
    assert_eq!(at(&v["cells"], 0, 1), json!("10"));
    let head: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(head, rev + 1, "the head moved on while the read answered");
}

#[tokio::test]
async fn a_changed_table_makes_a_new_model_not_an_advance() {
    let t = g4_common::T::with(vec![], vec![], |st| {
        st.sheets.coedit_ready = true;
    })
    .await;
    let (s, v) =
        t.f.call(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "coedit": "on" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The formula reads the table `Orders`; the model built at rev 2 lifts it.
    let (s, v) = coedit_cells(
        &t.f,
        t.wb,
        "s1",
        1,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])" }]),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let first = read_s1(&t).await;
    assert_eq!(at(&first["cells"], 0, 0), json!("3"), "{first}");
    assert_eq!(first["rev"], json!(2));
    // Rename the table: the stored formula is rewritten to `Sales` and the data sources change.
    let (s, book) =
        t.f.call("GET", &format!("/{}", t.wb), &t.f.owner_tok, None)
            .await;
    assert_eq!(s, StatusCode::OK, "{book}");
    let mut table = book["doc"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["key"] == "data")
        .unwrap()["objects"][0]
        .clone();
    table["name"] = json!("Sales");
    let (s, v) = coedit_cells(
        &t.f,
        t.wb,
        "s1",
        2,
        json!([{ "op": "object_update", "tab": "data", "object": table }]),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let second = read_s1(&t).await;
    assert_eq!(second["rev"], json!(3));
    assert!(
        at(&second["cells"], 0, 0) == json!("3"),
        "a changed table builds a new model instead of advancing the old one: {second}"
    );
    assert!(
        second["cells"][0]["i"]
            .as_str()
            .unwrap_or("")
            .contains("Sales"),
        "the stored formula follows the rename: {second}"
    );
}

#[tokio::test]
async fn sheets_added_removed_or_renamed_through_routes_never_break_a_read() {
    let b = Bench::new(true).await;
    let rev = b.seed().await;
    let range = json!({ "r0": 0, "c0": 0, "r1": 9, "c1": 9 });
    let (s, v) = b.read(json!({ "range": range, "layout": true })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(at(&v["cells"], 0, 1), json!("6"));
    // A sheet added.
    let (s, v) = b
        .write(
            "s1",
            rev,
            json!([{ "op": "tab_insert", "key": "s2", "name": "Second", "index": 1 }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let rev1 = v["rev"].as_i64().unwrap();
    let (s, v) = b.read(json!({ "range": range, "layout": true })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["rev"], json!(rev1));
    assert_eq!(at(&v["cells"], 0, 1), json!("6"));
    // A sheet renamed: the old model's tab name no longer matches, so a new model is built.
    let (s, v) = b
        .write(
            "s1",
            rev1,
            json!([{ "op": "tab_rename", "key": "s1", "name": "Renamed" }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let rev2 = v["rev"].as_i64().unwrap();
    let (s, v) = b.read(json!({ "range": range, "layout": true })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["rev"], json!(rev2));
    assert_eq!(at(&v["cells"], 0, 1), json!("6"));
    // A sheet removed.
    let (s, v) = b
        .write("s1", rev2, json!([{ "op": "tab_delete", "key": "s2" }]))
        .await;
    assert_eq!(s, 200, "{v}");
    let rev3 = v["rev"].as_i64().unwrap();
    let (s, v) = b.read(json!({ "range": range, "layout": true })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["rev"], json!(rev3));
    assert_eq!(at(&v["cells"], 0, 1), json!("6"));
}

// ── co-editing reads decide access again on every advance ──────────────────

struct Deny {
    inner: Arc<dyn egret_core::authz::Pdp>,
    on: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl egret_core::authz::Pdp for Deny {
    async fn authorize(
        &self,
        s: &egret_core::authz::Subject,
        action: &str,
        r: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        if self.on.load(Ordering::SeqCst) && action == "query:run" {
            return Ok(egret_core::authz::Decision {
                allow: false,
                reasons: vec![],
            });
        }
        self.inner.authorize(s, action, r).await
    }
}

async fn coedit_setting_on(t: &g4_common::T) {
    let (s, v) =
        t.f.call(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "coedit": "on" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

async fn owner_coedit_write(t: &g4_common::T, tab: &str, ops: Value) -> Value {
    let base = t.rev().await;
    let (s, v) = coedit_cells(&t.f, t.wb, tab, base, ops).await;
    assert_eq!(s, 200, "{v}");
    v
}

async fn editor_read(t: &g4_common::T) -> Value {
    t.read(&t.f.editor_tok, "s1", None).await
}

async fn sql_orders(t: &g4_common::T) {
    let source = json!({ "type": "sql", "database_id": t.f.database,
                         "sql": "SELECT * FROM sales.orders" });
    let ops = json!([{ "op": "object_update", "object": g4_common::table("t1", "Orders", 0, 0, source) }]);
    t.ops(&t.f.owner_tok, "data", None, ops).await.ok();
}

#[tokio::test]
async fn qa_revoke_then_advance() {
    async fn run(coedit: bool, prior_read: bool) -> (Value, usize) {
        let on = Arc::new(AtomicBool::new(false));
        let on2 = on.clone();
        let t = g4_common::T::with(vec![], vec![], move |st| {
            st.sheets.coedit_ready = true;
            st.pdp = Arc::new(Deny {
                inner: st.pdp.clone(),
                on: on2,
            });
        })
        .await;
        let tok = t.f.editor_tok.clone();
        t.sees(t.f.editor, &[("secretville", 4321)]);
        sql_orders(&t).await;
        if coedit {
            coedit_setting_on(&t).await;
        }
        if prior_read {
            t.read(&tok, "s1", None).await;
        }
        let f = json!([{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])" }]);
        if coedit {
            owner_coedit_write(&t, "s1", f).await;
        } else {
            t.ops(&t.f.owner_tok, "s1", None, f).await.ok();
        }
        on.store(true, Ordering::SeqCst);
        t.pass(Duration::from_secs(600));
        let first = t.read(&tok, "s1", None).await;
        let n =
            t.e.log
                .lock()
                .unwrap()
                .iter()
                .filter(|(w, s)| *w == t.f.editor && s.contains("__one"))
                .count();
        (first["cells"].clone(), n)
    }
    let baseline = run(false, false).await;
    assert_ne!(at(&baseline.0, 0, 0), json!("4321"), "{baseline:?}");
    for (coedit, prior) in [(false, false), (false, true), (true, false), (true, true)] {
        let got = run(coedit, prior).await;
        assert_eq!(
            got, baseline,
            "coedit={coedit} prior_read={prior}: the answer matches a read with no earlier model"
        );
    }
}

#[tokio::test]
async fn qa_cleared_blocker_on_read() {
    for coedit in [false, true] {
        let t = g4_common::T::with(vec![g4_common::pivot("p1", 0, 0)], vec![], |st| {
            st.sheets.coedit_ready = true
        })
        .await;
        let tok = t.f.editor_tok.clone();
        t.sees(t.f.editor, &[("a", 1), ("b", 2)]);
        t.ops_unseen(
            "s1",
            json!([{ "op": "set", "r": 3, "c": 1, "input": "mine" },
                   { "op": "set", "r": 0, "c": 5, "input": "=B2" }]),
        )
        .await;
        if coedit {
            coedit_setting_on(&t).await;
        }
        let (_, s) = t.open(&tok, "s1").await;
        t.run(&tok, "s1", &s, &[]).await.ok();
        let before = t.read(&tok, "s1", Some(&s)).await;
        let clear = json!([{ "op": "set", "r": 3, "c": 1, "input": "" }]);
        if coedit {
            owner_coedit_write(&t, "s1", clear).await;
        } else {
            t.ops(&t.f.owner_tok, "s1", None, clear).await.ok();
        }
        let first = t.read(&tok, "s1", Some(&s)).await;
        let second = t.read(&tok, "s1", Some(&s)).await;
        for (r, c) in [(0, 0), (1, 1), (0, 5)] {
            assert_eq!(
                at(&first["cells"], r, c),
                at(&second["cells"], r, c),
                "coedit={coedit} cell ({r},{c}) first read: {first}; second: {second}; before: {before}"
            );
        }
        assert_ne!(
            at(&first["cells"], 0, 0),
            json!("#SPILL!"),
            "coedit={coedit} the first read after clearing shows the pivot: {first}"
        );
    }
}

#[tokio::test]
async fn revoked_query_run_is_decided_again_on_read() {
    let mut seen = Vec::new();
    for prior in [false, true] {
        let on = Arc::new(AtomicBool::new(false));
        let on2 = on.clone();
        let t = g4_common::T::with(vec![], vec![], move |st| {
            st.sheets.coedit_ready = true;
            st.pdp = Arc::new(Deny {
                inner: st.pdp.clone(),
                on: on2,
            });
        })
        .await;
        sql_orders(&t).await;
        t.sees(t.f.editor, &[("secretville", 4321)]);
        coedit_setting_on(&t).await;
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])" }]),
        )
        .await;
        if prior {
            let first = editor_read(&t).await;
            assert_eq!(at(&first["cells"], 0, 0), json!("4321"), "{first}");
        }
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 1, "c": 0, "input": "edit" }]),
        )
        .await;
        on.store(true, Ordering::SeqCst);
        let after = editor_read(&t).await;
        seen.push(at(&after["cells"], 0, 0));
    }
    assert_eq!(
        seen[0], seen[1],
        "prior_read vs no earlier read, query:run taken away: {seen:?}"
    );
    assert_ne!(seen[1], json!("4321"), "{seen:?}");
}

#[tokio::test]
async fn refused_source_is_decided_again_on_read() {
    let mut seen = Vec::new();
    for prior in [false, true] {
        let t = g4_common::T::with(vec![], vec![], |st| st.sheets.coedit_ready = true).await;
        t.sees(t.f.editor, &[("secretville", 4321)]);
        coedit_setting_on(&t).await;
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])" }]),
        )
        .await;
        if prior {
            let first = editor_read(&t).await;
            assert_eq!(at(&first["cells"], 0, 0), json!("4321"), "{first}");
        }
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 1, "c": 0, "input": "edit" }]),
        )
        .await;
        t.e.refused
            .lock()
            .unwrap()
            .insert((t.f.editor, "orders".into()));
        let after = editor_read(&t).await;
        seen.push(at(&after["cells"], 0, 0));
    }
    assert_eq!(
        seen[0], seen[1],
        "prior_read vs no earlier read, source refused: {seen:?}"
    );
    assert_ne!(seen[1], json!("4321"), "{seen:?}");
}

#[tokio::test]
async fn row_filter_added_is_decided_again_on_read() {
    let mut seen = Vec::new();
    for prior in [false, true] {
        let t = g4_common::T::with(vec![], vec![], |st| st.sheets.coedit_ready = true).await;
        t.sees(t.f.editor, &[("north", 3)]);
        coedit_setting_on(&t).await;
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])" }]),
        )
        .await;
        if prior {
            let first = editor_read(&t).await;
            assert_eq!(at(&first["cells"], 0, 0), json!("3"), "{first}");
        }
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 1, "c": 0, "input": "edit" }]),
        )
        .await;
        t.sees(t.f.editor, &[("north", 10)]);
        let after = editor_read(&t).await;
        seen.push(at(&after["cells"], 0, 0));
    }
    assert_eq!(
        seen[0], seen[1],
        "prior_read vs no earlier read, row filter added: {seen:?}"
    );
    assert_eq!(seen[1], json!("10"), "{seen:?}");
}

#[tokio::test]
async fn mask_added_is_decided_again_on_read() {
    let mut seen = Vec::new();
    for prior in [false, true] {
        let t = g4_common::T::with(vec![], vec![], |st| st.sheets.coedit_ready = true).await;
        t.sees(t.f.editor, &[("north", 3)]);
        let catalog = mask_common::mask_column(
            &t.f.db,
            &t.f.slug,
            t.f.database,
            "amount",
            t.f.editor,
            t.f.owner,
        )
        .await;
        sqlx::query("UPDATE query.databases SET delegated = false WHERE id = $1")
            .bind(t.f.database)
            .execute(&t.f.db.pool)
            .await
            .unwrap();
        let source = json!({ "type": "table", "database_id": t.f.database,
                             "catalog": catalog, "schema": "sales", "table": "orders" });
        t.ops(
            &t.f.owner_tok,
            "data",
            None,
            json!([{ "op": "object_update", "object": g4_common::table("t1", "Orders", 0, 0, source) }]),
        )
        .await
        .ok();
        coedit_setting_on(&t).await;
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])" }]),
        )
        .await;
        if prior {
            let first = editor_read(&t).await;
            assert_eq!(at(&first["cells"], 0, 0), json!("3"), "{first}");
        }
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 1, "c": 0, "input": "edit" }]),
        )
        .await;
        sqlx::query("UPDATE query.databases SET delegated = true WHERE id = $1")
            .bind(t.f.database)
            .execute(&t.f.db.pool)
            .await
            .unwrap();
        let after = editor_read(&t).await;
        seen.push(at(&after["cells"], 0, 0));
    }
    assert_eq!(
        seen[0], seen[1],
        "prior_read vs no earlier read, mask added: {seen:?}"
    );
    assert_ne!(seen[1], json!("3"), "{seen:?}");
}

#[tokio::test]
async fn removed_workspace_member_is_decided_again_on_read() {
    let mut seen = Vec::new();
    for prior in [false, true] {
        let t = g4_common::T::with(vec![], vec![], |st| st.sheets.coedit_ready = true).await;
        t.sees(t.f.editor, &[("secretville", 4321)]);
        coedit_setting_on(&t).await;
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 0, "c": 0, "input": "=SUM(Orders[amount])" }]),
        )
        .await;
        if prior {
            let first = editor_read(&t).await;
            assert_eq!(at(&first["cells"], 0, 0), json!("4321"), "{first}");
        }
        owner_coedit_write(
            &t,
            "s1",
            json!([{ "op": "set", "r": 1, "c": 0, "input": "edit" }]),
        )
        .await;
        let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
            .bind(&t.f.slug)
            .fetch_one(&t.f.db.pool)
            .await
            .unwrap();
        sqlx::query(
            "DELETE FROM access_grants WHERE principal_type = 'user'              AND principal_id = $1 AND scope_type = 'workspace' AND scope_id = $2",
        )
        .bind(t.f.editor)
        .bind(ws)
        .execute(&t.f.db.pool)
        .await
        .unwrap();
        let range = json!({ "r0": 0, "c0": 0, "r1": 199, "c1": 29 });
        let (s, v) =
            t.f.call(
                "POST",
                &format!("/{}/tabs/s1/cells/read", t.wb),
                &t.f.editor_tok,
                Some(json!({ "range": range })),
            )
            .await;
        seen.push((s, v));
    }
    assert_eq!(
        seen[0].0, seen[1].0,
        "prior_read vs no earlier read, member removed: {seen:?}"
    );
    assert_ne!(seen[0].0, StatusCode::OK, "{seen:?}");
}

// ── QA round 2: formulas keep inherited formats; overlays survive edits under them ──

#[tokio::test]
async fn formats_of_formulas_over_formatted_cells() {
    let t = g4_common::T::with(vec![], vec![], |_| {}).await;
    let tok = t.f.editor_tok.clone();
    let mut ops = vec![];
    for (c, v) in ["2026-12-29", "50%", "$5.00", "1,234.50"]
        .iter()
        .enumerate()
    {
        ops.push(json!({ "op": "set", "r": 0, "c": c, "input": v }));
    }
    for (c, f) in ["=A1+7", "=B1", "=SUM(C1:C1)", "=D1*2"].iter().enumerate() {
        ops.push(json!({ "op": "set", "r": 1, "c": c, "input": f }));
    }
    t.ops(&tok, "s1", None, json!(ops)).await.ok();
    let r = t.read(&tok, "s1", None).await;
    let f = |row: u32, col: u32| r_cell(&r, row, col)["f"].clone();
    assert_eq!(at(&r["cells"], 1, 0), json!("46392"), "{r}");
    assert_eq!(f(1, 0), json!("2027-01-05"), "{r}");
    assert_eq!(at(&r["cells"], 1, 1), json!("0.5"), "{r}");
    assert_eq!(f(1, 1), json!("50%"), "{r}");
    assert_eq!(at(&r["cells"], 1, 2), json!("5"), "{r}");
    assert_eq!(f(1, 2), json!("$5.00"), "{r}");
    assert_eq!(at(&r["cells"], 1, 3), json!("2469"), "{r}");
    assert_eq!(f(1, 3), json!("2,469.00"), "{r}");
}

fn r_cell(r: &Value, row: u32, col: u32) -> Value {
    r["cells"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["r"] == row && x["c"] == col && x.get("tab").is_none_or(Value::is_null))
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn an_edit_under_a_standing_pivot_keeps_its_values() {
    let cases = [
        (
            "bold B2",
            json!([{ "op": "format", "range": { "r0": 1, "c0": 1, "r1": 1, "c1": 1 },
                      "style": { "b": true } }]),
        ),
        (
            "bold whole A1:C5",
            json!([{ "op": "format", "range": { "r0": 0, "c0": 0, "r1": 4, "c1": 2 },
                      "style": { "b": true } }]),
        ),
        (
            "unrelated H9",
            json!([{ "op": "set", "r": 8, "c": 7, "input": "x" }]),
        ),
    ];
    for (name, edit) in cases {
        for coedit in [false, true] {
            let t = g4_common::T::with(vec![g4_common::pivot("p1", 0, 0)], vec![], |st| {
                st.sheets.coedit_ready = true
            })
            .await;
            let tok = t.f.editor_tok.clone();
            t.sees(t.f.editor, &[("a", 1), ("b", 2)]);
            t.ops_unseen(
                "s1",
                json!([{ "op": "set", "r": 0, "c": 5, "input": "=B2" },
                       { "op": "set", "r": 1, "c": 5, "input": "=SUM(B2:B3)" }]),
            )
            .await;
            if coedit {
                coedit_setting_on(&t).await;
            }
            let (_, s) = t.open(&tok, "s1").await;
            t.run(&tok, "s1", &s, &[]).await.ok();
            let before = t.read(&tok, "s1", Some(&s)).await;
            for (r, c, want) in [(1, 1, "1"), (0, 5, "1"), (1, 5, "3")] {
                assert_eq!(
                    at(&before["cells"], r, c),
                    json!(want),
                    "{name} coedit={coedit} before: {before}"
                );
            }
            if coedit {
                owner_coedit_write(&t, "s1", edit.clone()).await;
            } else {
                t.ops(&t.f.owner_tok, "s1", None, edit.clone()).await.ok();
            }
            let after = t.read(&tok, "s1", Some(&s)).await;
            let again = t.read(&tok, "s1", Some(&s)).await;
            for (r, c, want) in [(1, 1, "1"), (0, 5, "1"), (1, 5, "3")] {
                assert_eq!(
                    at(&after["cells"], r, c),
                    json!(want),
                    "{name} coedit={coedit} after: {after}"
                );
                assert_eq!(
                    at(&again["cells"], r, c),
                    json!(want),
                    "{name} coedit={coedit} next read: {again}"
                );
            }
        }
    }
}
