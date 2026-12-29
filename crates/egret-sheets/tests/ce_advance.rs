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

// ── a shown pivot and the number formats stored under it ────────────────────

/// Seeds of the 600 histories; fixed, so a failure runs again.
const PIVOT_FORMAT_SEEDS: [u64; 600] = [
    0x151b97791c118b99,
    0xd85a0d38214ef1f8,
    0x6c6144e12b28bf82,
    0x18e6e50474af7a5a,
    0x5eee08f306110211,
    0x61dab952019d8c11,
    0x8ea126fad3e6c9e6,
    0x45c26fb8fb7ebe56,
    0xfbe27e16c4c3a5f3,
    0x7bde441f76def547,
    0xbaf638dfdee6a355,
    0x52f185539577b83c,
    0x43cee4f3c81061cb,
    0x2a369d580dcf41e9,
    0x973632a60574c929,
    0x18bf544e045c9976,
    0x0699766e5581340a,
    0xab8436ce535824ee,
    0x23456978a0cf6423,
    0x39be78af4727c63a,
    0xabf21f6b11fd892f,
    0xbabd3effc4c52d06,
    0xed9651471a5a32d2,
    0xc9311ffcb7ecf108,
    0x7053415bb70918bb,
    0x57a0f57b999808c8,
    0x4203c96e79b68cb4,
    0x9e5893ee533c6791,
    0x537f3b594db6a398,
    0x856dffa93828007f,
    0x21891924368231c4,
    0x8e047a6f545c4108,
    0xde27c854f2a2920f,
    0x45d58c8f305697fb,
    0x9d9be0d1cfb10fee,
    0x0f23c5a37826a004,
    0x7e9e26927a071251,
    0x6449c5b71a388fa5,
    0x4f1bea5ed0f31ce8,
    0x31429a82469dfadd,
    0x50c02dc97ba9a6cd,
    0xe657b3205aa5f5fd,
    0xef08f8e3ce4bb7a2,
    0x7847f7f5962cd13d,
    0xe84591b5575a1647,
    0x6076fd152bb0dcf9,
    0x20caaf0dcb524eb8,
    0xb9e5858e6f760a45,
    0xed04cb18619d8bce,
    0x103cddc764bbb491,
    0x31135d080b44367c,
    0xb3e5b1fc6bfcdd0f,
    0x1625db84778f1fac,
    0x6422d7ef2e2e2feb,
    0x3a606ac498c8d998,
    0xece8c2708c4085ba,
    0xecab17e38375593d,
    0xd6ffa44040a38318,
    0x1712945556c8720a,
    0x9a0001159d8c9b05,
    0x51052af9f5bbe26d,
    0x1485284666499370,
    0xbe40420486a528f9,
    0xb858740980f00df3,
    0xb40775af4e81003c,
    0xaf5c32ce6ee0a738,
    0x2275ddf4a570fd06,
    0x6eea39afe1b15701,
    0x568b6e125962ce4e,
    0x3dfba2c0ed06ed9d,
    0xa2fe00804e45bb35,
    0x34c74a6379f93586,
    0x1ce4166721e744fd,
    0xdf5a99f052cc340a,
    0xcb73a98cc0859067,
    0x79c064f2109d6df8,
    0xb091d2b7e6f9a5f0,
    0x9e4d5f453af9e094,
    0xdd47ef9513b44df0,
    0xf031cd80ae82b2de,
    0x6d4ea23eb403bc21,
    0xd1b9dd5b49d97b5d,
    0x8a0e85d5f18e130f,
    0xb8944a842f5b15af,
    0xc1700146bd052485,
    0x5e89541cbb7255d8,
    0x3219cd247ef00679,
    0xac7c53a62c9dfc70,
    0xb31be5558927d500,
    0xfefc8b7535d948c9,
    0x5ee73e3937c14828,
    0x517b301488776228,
    0xa28e006d339c7209,
    0x05b1f31072b8b10c,
    0x70015ae7fd3a1bdb,
    0xaf4eedb2f901512a,
    0xb9b0e968a796ca05,
    0x44ce4723fca35fde,
    0x9cf79e830122a8cb,
    0xad02d6f308821f26,
    0x6037dbce9d08f7d5,
    0x71279a4f8e28fb51,
    0xf28bed74f51b42bb,
    0xf474eaae894f8156,
    0x7f7f8b6529921c5d,
    0x759ec5d5d4d274ac,
    0x222d9d8bd1b389e3,
    0xd9520fcfb8297fd4,
    0x4a358e82d64f8cd9,
    0x8edd8c77a0addacf,
    0xe9c67d7ff995fd70,
    0xa52f2e6adf535a1d,
    0x1417dad95dc8a1c3,
    0x06f794ab441ad63e,
    0x3a127b24c65a634c,
    0x1033f2f88f7f056f,
    0xef8b4b0d11fc63f6,
    0x502be75cd574d4d5,
    0x1d5e434e2e7e7015,
    0xdc79d51397324364,
    0x6347d9f287cfc091,
    0xed5d5b20e260ae3d,
    0xb9b1112d2b8561f8,
    0x233a545d8e4ef84f,
    0xd95b66a82b1a7354,
    0x997bc3be2cb5a10f,
    0x4b33f4f5940768e4,
    0x5d089c627090ccc9,
    0x539418924e12f82b,
    0x747528859793b075,
    0x8be1df85bc591f73,
    0xf1e88b6ab9fe3e54,
    0x126c35f25ecde7ad,
    0xc5b4eb7fa3ff41b9,
    0xb53a001cbe534da6,
    0xd08c896ef35dd0d7,
    0x860d510475e15d14,
    0xea448718f9b201a2,
    0x596681e69c626a9d,
    0x69bd3a77aebaae9a,
    0x86b7c8d888facc94,
    0x17465fed612c02c4,
    0xc199017a51ab5749,
    0xa82cf4a943d42fa5,
    0xa40e2554a5e3761d,
    0x33fa2c8d3f22aaf3,
    0xa2865942c303819f,
    0x963d68263e11c0f6,
    0xab0e940e2b7fe587,
    0xe8b8b82079609cb7,
    0xd4edf5db4b2fd817,
    0xce57fc64b23cca8e,
    0x53964fe856b81dea,
    0x85cf1874dded3eff,
    0xb860c5242b2ee409,
    0x7439958d202e1c6c,
    0x849125eea2cad23e,
    0xfa9519d39b71f643,
    0x0d43ecfaf189f13c,
    0x30e5282e408403d8,
    0xc0911c703064ee48,
    0xd5d35559ae911760,
    0x6c760742bc7db614,
    0x38112a2eb6e8ea3c,
    0x6340c01a02497978,
    0x78c3f2bf7d704708,
    0xb5d0f3f28e1300e6,
    0xe5c036adc9e04093,
    0x3ce42e77cfd6e656,
    0x779353c109428847,
    0x5543cda642871fd9,
    0x7e9d10dea75a609c,
    0x8ce10a36e1ef103b,
    0x2d268fafa3106657,
    0xf05f32de7defb8a5,
    0x9ee8e3121c2faf71,
    0x368a1ed085a09c9b,
    0x05dc268e5d4ac451,
    0x4b7ea196961a217f,
    0xcf2a417b42ff2869,
    0xebfb530c996756d8,
    0x4529c60d23250a32,
    0xe3232315df628e67,
    0xf1315d93180eb8fc,
    0xe4aaf866cbe288ee,
    0xdc33d5b967569056,
    0xf4498118dad4c2ea,
    0x05cffac43c3efcb4,
    0x471bb2e26268faed,
    0x3df930eda46a2eb2,
    0xdc035fb01d77a26b,
    0xde72d9bbc2d8db27,
    0x5ffb39d3ccdb08e4,
    0x2ba3561ab42feb31,
    0x25201f715850d6db,
    0xbf73a82dd53717af,
    0x93e2ca716b8527eb,
    0x934fe762e2d12edd,
    0xd554cfa61b459572,
    0xf032ab7066fb54a0,
    0x89decc618ad6b1b7,
    0x9aedd9b43708532b,
    0x37c9155fef077787,
    0x91b9fc3e6e618ef3,
    0xc49ab7e056cdb42a,
    0x8e8f96b27582b4d2,
    0x35886adc9dd29933,
    0xcff36d510cfe709d,
    0x2e42dd27a3afe802,
    0x9c148fd968304694,
    0x8b92b7f8e0477406,
    0xa33634bfb0535fda,
    0x0cd8de0a6548941c,
    0x16ce47fbc4e79ea2,
    0x0a7a89ec9a7b1951,
    0xf35f37c3c39342b1,
    0xc5475968ab289606,
    0xb1e5fa0cb8dcbea8,
    0x313a3c7b4cc7b0f2,
    0xf1e979a22b45ab67,
    0x54678f4e20d943b8,
    0x4194836596c85e32,
    0xe1359394589520a7,
    0xf3d61a5d6edceee3,
    0xf3bdc9042e1f1d85,
    0xc2cf8148e51c2a7d,
    0x58147e783b0ad0d2,
    0x335ffcf6612370ba,
    0x29127c64ab60107b,
    0x069338e89921319d,
    0xdfac3f4779d06bc7,
    0x47018626ebd4c04b,
    0xe8cf9542d06d76e9,
    0x9b67f5d5d8219dd5,
    0x577c8b708b8dcc7e,
    0x07f4c6ce9046f710,
    0x4cc2f17af42b9f1b,
    0x44a51cbde0ae92a3,
    0x21425cb2ac417e82,
    0x60aa7f8860de549e,
    0x793ffc49790ddb06,
    0xdc2f3bb983d374de,
    0x727a3e284a5296e0,
    0xad34ec9e6cdab0ee,
    0x960ce6a0866da4b4,
    0x3dc28752eda10d5b,
    0x03aafd284f102966,
    0x93d7c686688bf727,
    0xe7efb2101d38d15b,
    0x1d43ecf0077be950,
    0x686e21fc9d3c8742,
    0x0e67a7aa655fb104,
    0x5ff55de8011f9e3c,
    0xf88f7509e28a565d,
    0xc260dd7c409cc17e,
    0x488e7036c01b4f72,
    0xbdd1811e60151b9a,
    0x7f5dcd3066877314,
    0x6139e89648916694,
    0xe2a5593690b40f42,
    0x0f3ecfb154e54e6a,
    0x58782aea40cb1432,
    0x7c7212e1139e71ee,
    0xfcf6a48ada420acd,
    0x3ec0deb7799f530a,
    0x11dec0dd3d36f086,
    0x51889271d318ae69,
    0x9decb09500e7621a,
    0xd6f7d9d8916baecd,
    0x3ed4891577b2a0f5,
    0x9558459460f42c5b,
    0x1d89a39edceae064,
    0x49a174206dbb8f23,
    0x571159e654875a69,
    0x7828aef988f59146,
    0x202de643ed45875d,
    0x5b2d0bd9fdc52a91,
    0x4ee52fd424cd99b0,
    0x0a066b35198ca0a8,
    0xf71f00362029c9c5,
    0x46a33533c2592474,
    0x55a1ee2b334f5d21,
    0x4741cc108b1c5b2e,
    0x8c06e6acbe15d34d,
    0x65a65deb626d7076,
    0xbef5dbd49c43fc50,
    0x3077cd2dfa96ab62,
    0xaf87ac69b78b2a46,
    0x155a4f7927f073f7,
    0xaef849c81d098e23,
    0xd072ab8cd1c37b03,
    0xfbe18676cd27d085,
    0xf598101d9907fca3,
    0xf957b42296601bf7,
    0xa7a1a9057e037b91,
    0x7237a0b3d326b418,
    0xf5cf1926a95723f6,
    0xc7351053ac594065,
    0xb8e34499381b3944,
    0xf5d5e259f9a2c042,
    0xf2a2db6cb4fed924,
    0xd37aaf9ce3a6c86c,
    0x1eb39af4084a5a69,
    0x7567af0a487af596,
    0x218c661b25bded6a,
    0xb6a0cfb1bbe06741,
    0xd5dcc1207684e4a6,
    0x637624c45bd6425b,
    0x4e7a03b65623cb4d,
    0xe8366256ebb89544,
    0x3f3ea3840f40812a,
    0x735e2c94188c1060,
    0x4e5ad75d80ccc076,
    0x962e6672c1a92427,
    0xdbd265db528c1b20,
    0xf19b0ae75a040edc,
    0xb50915235da45df2,
    0x33a5ce938c2b478b,
    0x7e96b32ac9ec2120,
    0x262374980cc26191,
    0x4e41f23578ccecff,
    0x5e7ea5ba348aef70,
    0xee1a3c2db3309933,
    0x73bc24251f9712ea,
    0x2a276a8c6225603c,
    0x7b7231b120987e1f,
    0x8b987f4e74ec3cd3,
    0x6113b3c3ad17ce5c,
    0x2d7851ed51a4c8a8,
    0x058a1a28e0c6c2e9,
    0x9706168a777e41c3,
    0x309d0217188cf99e,
    0x223826f0424f55ca,
    0x7b42054e847a485d,
    0xa72e2a54d9425307,
    0x0105f2babde8a7ac,
    0x3a9190635675f663,
    0xf9c3178145d54164,
    0x93c85b8334affcbd,
    0xfce12c04390f4f0c,
    0x2c7de2728e60a06d,
    0x85e2d518f56bfaa7,
    0xda45fd589404f728,
    0x9a01f3f86db0f2fa,
    0xa4adbd193ca68601,
    0x7ae9ddda88c72808,
    0x55359b6a527802cc,
    0x897e2477ccd10593,
    0xeeb9c7909cef882d,
    0x143112d670ba2fe8,
    0x0bdd5b8a2765ffe4,
    0x4fc991a0d6106b0b,
    0x49f2c94301e93ec2,
    0x51fd90adea6816e5,
    0x95ac8fc051795934,
    0x8f8ef2c75185b778,
    0x17f5d62b1847c8b6,
    0x8fbfca5bc10aeb4b,
    0xe6182b567d801789,
    0xc08ce209d84f8f32,
    0x8e3f3a03144218a8,
    0x641da3e03100321e,
    0xfc0972c7f99c53ad,
    0xc6001debd49fa9ae,
    0x6e6c115b9f0f012c,
    0x8e27770b304c132d,
    0x76b9064eec614724,
    0xc6e81a8a1f010cfe,
    0x07ecd038c8fea68f,
    0xdc187c32deacd1ca,
    0x6edae0ebe0380d5c,
    0x470c753bad7810e5,
    0xf207b5c18f510f07,
    0x79da3c65b1478a7a,
    0xd604252188ca53eb,
    0x3a5335ccf394c9f2,
    0x341113f53560a7e1,
    0xbc4d3ed1abf25268,
    0xe189badcb6e24f78,
    0xc0264af8c57c6b2f,
    0x46c637a7ab779382,
    0xbe1f0c8cde0ed400,
    0x777a49e00a249e96,
    0x14eecff94bfcd7ac,
    0xbbefa94083e12495,
    0x691463bb56c15e5b,
    0x25b48254b2a9a1ee,
    0x8ceaf6453ba6b6fe,
    0xaa61c23d98eef6ce,
    0x73d3b189c286ab96,
    0x71b0ac00a0f00197,
    0xb94a43464bf8be9a,
    0xea2a088e283cf07b,
    0x8c69823a4315ed7f,
    0xc219baccdfb0f1f9,
    0x8bc5caf374d5ed4f,
    0xcdf7557ceb779490,
    0xb16e8cc64d27fb91,
    0x1c52df4da06bac69,
    0x48c6917e5c2ea0e3,
    0x608c6723f5897de8,
    0x02febe32f44e031b,
    0x7b1487b2a9f17681,
    0xcbb96f141a91bef6,
    0x15b057304d2166cc,
    0x56a3934af6225e27,
    0x897cc0a78a3cee3b,
    0x6aeafdd82ad6c58b,
    0x0a174f2e0b47a3dd,
    0x2c447d31d540b20e,
    0xd1d35d815e11b0fe,
    0xc9f184c87a88844a,
    0x883729022b69bdd8,
    0x16399aefedf7aa33,
    0x083345b03cf7fe41,
    0xc88d7b4fbde54683,
    0xfde50e26fe15d436,
    0x54bb16a5a6ad29f7,
    0x0a3343e260cbc419,
    0x36722ef8cf6dfc46,
    0xc0847a08d16f8c30,
    0x3cae96953d0b23f7,
    0x6f83f62b72b728a7,
    0xb19a4c912afee0a0,
    0x1033b69b49bd63b8,
    0xe6f733390d7d5348,
    0xaef7ef3f3411f904,
    0xd1f181e6eda63ecb,
    0x8b739d02c6ad4bc4,
    0x52e4a485266d7f22,
    0x0e9bdafdf1247262,
    0x37267b706f761e1e,
    0x5c4ed0854eeb06c0,
    0x79b1165d8081fac8,
    0x4a8ef74485ba9cfb,
    0x86963ffd0d126a9c,
    0x2c8571baa312b90d,
    0xbad5d3f5f60a546a,
    0x7e4f3e8a3e271520,
    0x80646fa3627ab972,
    0xa44614994d6f3ac6,
    0xa92a350170804c61,
    0x9f62f14b7972067b,
    0x317d330a1651a5ab,
    0x8c481dee834c2d2c,
    0xa6d69ecbad4e62e7,
    0x3fb43e5baa707c61,
    0xeffb1c644f5a5825,
    0xb9dc4454c3c6fd70,
    0x1b47805c14e5618f,
    0x5d07b6c324a0e257,
    0x41571d6405a8da62,
    0x45d0712b0a37b243,
    0x82c058b3de18caa4,
    0xdcc11783fffbdacf,
    0x2300097d2d6d4e85,
    0x1f1106a14b6cd324,
    0x01875cac4aa89433,
    0xc36bdbae614b6c53,
    0x7d9e60264994a0cc,
    0xda217d55d8c774d5,
    0xffb219433797b69d,
    0x9a97a1c10e3ca09d,
    0x73a36f15307b0567,
    0xc9408f73347a6799,
    0x6d0c07e2bb57069d,
    0x594693f552204834,
    0x08a4fcd29ede00e3,
    0x6b4cefe347ef6d38,
    0x2bcec3e0ec59f7c6,
    0xad9e6c43d12edf48,
    0x082ca09d7565bff9,
    0xf6811059431378d8,
    0x7d250fa80c0f6081,
    0x832b891fecab27a1,
    0x5aff660029bcdc67,
    0xc6b34062e85b2031,
    0x8d7d8970cc4e667c,
    0xf56cf969aeb4b608,
    0x9a7a84b9b278b5ac,
    0x2867120bf0c2c09d,
    0x7067dee8f43d8a5c,
    0x8694cbc82e11808f,
    0x2f15d29f5d266139,
    0x190d3f5cf1206a97,
    0x42ed37c04e724fa5,
    0xd4331071dcc18320,
    0x437c6fc418fa2d84,
    0x72c254cfb8923da8,
    0xed6f1cce63dc6f07,
    0xfadc433efc91642b,
    0x50feaf95ae276acc,
    0x2d870e9bd4ea9a69,
    0x0c9ef4e8c6da7f6e,
    0x5e90c5633ebce816,
    0xa9615c8be43cca59,
    0x747e2270fa9c5597,
    0x0a182ff0f3efbbc0,
    0x4885a4642a07f76c,
    0xa939daac51d86f25,
    0x8dfb5e1fc6e6550f,
    0xc452d8e17735bd99,
    0xfca4d9770087130d,
    0xe2c3a6045c59490d,
    0xa848063888c93df8,
    0x9ffb960e65971db6,
    0x141b11615ccc691d,
    0x6df182aef5cf4152,
    0xdcd51d6e97eacf97,
    0x796ca4e9529f943c,
    0x95271703b3da032e,
    0x248cc831d46fb949,
    0x32b2b3f7f93e7489,
    0x502d10cc1e2bce09,
    0xb90aa6634ffad883,
    0x476d371482c4790c,
    0x036b492aa5d6eb48,
    0xc62306f86ce2bb20,
    0xe18b6d9276ea9bf4,
    0xfb63a901d2186427,
    0xc2869112df47657e,
    0x2ae1901709dd54ce,
    0xcd679e2fecfe7341,
    0xfaddc70053dbd918,
    0xc502957920285fea,
    0xda16a164952af323,
    0x8c5c7de0fcae51b6,
    0xb56a3013dd5b02e0,
    0xce2766d3ba660644,
    0x641d5066c02f2c6f,
    0xb32a1528f741c70d,
    0xbea09be789f19fbe,
    0xb1a1f3d3a424dced,
    0xe8bdb4cd3e13f612,
    0xa4826abc30973dfc,
    0x2bd0243cea83f3b1,
    0x0b18105d375b46dd,
    0x73f5c533497e4b2e,
    0x8bde322c095e1bc8,
    0xfa13a29b320708bd,
    0x9a2ff7c6c3f11ae7,
    0x79bc020b3557e13e,
    0x052ba60d94b72d8b,
    0x30d55e144224cf07,
    0xba5a6617e7029ee7,
    0xe57c250adcd2440a,
    0x1fbd1684dc4987a6,
    0x68207f94ff462e80,
    0x32a222569035ea44,
    0xd6836fd7b9dcb7d8,
    0xfa46f18b1716b63b,
    0x1b11b23795f0a272,
    0xf176d11ce209bb3e,
    0xa2d0044e5b00badd,
    0x695b524cd935f599,
    0x9188fc852dde8819,
    0x81d05f182e143f3f,
    0xbe47cacbb6e6cefc,
    0xc912e60650a54a07,
    0x25ae3d17267e4201,
    0x008cf9ddfd6cd5a1,
    0x85842ba6e982f9ce,
    0x38c617a1222ba35b,
    0xa89b7cd2e7f27e4a,
    0x74a7e9b631130aa6,
    0x0429cc0aa5b196b0,
    0x6a5d4fe9407c1c0d,
    0x3818bd6b6d47d767,
    0x6e26f6f5475abf2b,
    0xe825772ad469214f,
    0x87f16d111fd7d1c1,
    0xf2e06eb04ebc614d,
    0x5d094c8f26cb327c,
    0xc52f0c4bd776bb59,
    0x53a7217fe3f7b62b,
    0x49ead275e549c262,
    0x88a0f8845f4c0a2d,
    0x373e0ed5643e8035,
    0x3a4fd2ae31c928f9,
    0x6d6c30b005a49682,
    0x549fe22116164325,
    0x384df242ad698783,
    0xec289a48989703ef,
    0x7a6e074d3858d616,
    0xee1f83ad2f794494,
    0xc49169638892b8e4,
    0x3ca3e42f124638bb,
    0x95820da80b301b77,
    0xf60e353f38e873e0,
    0x0c7e252c3a2f8707,
    0xf0a719db3e137e5a,
    0xe4ad1359092ab18b,
    0x670b407c21e11a6f,
    0x8e59d43077528f07,
    0x61864394892b1143,
    0xf558173a7273de5b,
    0x3e69009df6f64c38,
    0xde95bcee9b3bcdcc,
    0xb369da38435b8131,
    0xd4a5d41424d8c931,
];

/// A sheet whose pivot at (12, 0) covers blank cells with a number format, and formulas that read
/// them.
fn pivot_format_grids(layout: &PivotLayout) -> BTreeMap<String, Grid> {
    let anchor = overlay().anchor;
    let number = layout
        .cells
        .iter()
        .find(|x| matches!(&x.v, egret_sheets::dto::Cell::N { .. }))
        .map(|x| (anchor.r + x.r, anchor.c + x.c))
        .expect("the pivot shows a number");
    let corner = (anchor.r + layout.rows - 1, anchor.c + layout.cols - 1);
    let reads = format!("={}+0", address(number.0, number.1));
    let sum = format!(
        "=SUM({}:{})",
        address(anchor.r, anchor.c),
        address(corner.0, corner.1)
    );
    let mut s1 = grid_with(&[
        (0, 0, reads.as_str()),
        (0, 1, sum.as_str()),
        (0, 3, "3"),
        (4, 0, "=D1+0"),
    ]);
    for r in anchor.r..anchor.r + layout.rows {
        for c in anchor.c..anchor.c + layout.cols {
            let mut blank = cell("");
            blank.style.num_fmt = Some("$#,##0.00".into());
            s1.cells.insert((r, c), blank);
        }
    }
    let s2 = grid_with(&[(0, 0, "=One!A1+0")]);
    BTreeMap::from([("s1".to_string(), s1), ("s2".to_string(), s2)])
}

/// 600 random histories over that sheet: an advanced model shows the same cells, formats
/// included, as a new one.
#[test]
fn an_advanced_model_keeps_the_number_formats_under_a_pivot_as_a_new_one() {
    let layout = pivot_layout();
    let lifter = Fake::new(3.0);
    let env = env_of(lifter, "Orders", &[]);
    const STEPS: usize = 4;
    let mut bad: Vec<u64> = Vec::new();
    for &seed in &PIVOT_FORMAT_SEEDS {
        let mut rng = Rng(seed);
        let mut grids = pivot_format_grids(&layout);
        let mut advanced = model_from(&grids, Some(env.clone()));
        advanced.set_overlays("s1", vec![overlay()]).unwrap();
        for _ in 0..STEPS {
            let count = 1 + rng.below(3) as usize;
            let list: Vec<Value> = (0..count).map(|_| random_op(&mut rng)).collect();
            let before = grids.clone();
            if apply_ops(&mut grids, &json!(list)).is_err() {
                grids = before;
                continue;
            }
            advanced
                .put_grids(tabs_of(&grids))
                .expect("the same sheets advance");
            advanced.set_overlays("s1", vec![overlay()]).unwrap();
            let mut fresh = SheetModel::assemble(tabs_owned(&grids), Some(env.clone())).unwrap();
            fresh.set_overlays("s1", vec![overlay()]).unwrap();
            if ["s1", "s2"]
                .iter()
                .any(|tab| snapshot(&advanced, tab) != snapshot(&fresh, tab))
            {
                bad.push(seed);
                break;
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {} histories differ, first seeds {:?}",
        bad.len(),
        PIVOT_FORMAT_SEEDS.len(),
        &bad[..bad.len().min(8)]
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
