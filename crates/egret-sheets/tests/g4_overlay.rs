//! G4 T4: pivot output as read-only cells of the viewer's model. Formulas read them; the stored
//! content never holds them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use egret_sheets::dto::{Anchor, Cell, CellRange, SheetCell, VizColumn, VizRunResponse};
use egret_sheets::sheet::cache::{CacheKey, ModelCache};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::{SheetModel, SNAPSHOT_MAX_CELLS};
use egret_sheets::sheet::overlay::{Overlay, OverlayOutcome, MAX_OVERLAY_CELLS, SPILL};
use egret_sheets::viz::layout::{layout, LayoutInput, PivotLayout, MAX_PIVOT_CELLS};
use egret_sheets::viz::{SheetViz, VizParams, VizSource, VizSpec};
use serde_json::{json, Value};
use uuid::Uuid;

/// A pivot of `rows` (label, value): a header row, then a label and a value per row.
fn pivot(rows: &[(Value, Value)], unit: Option<&str>) -> PivotLayout {
    let mut settings = serde_json::Map::new();
    settings.insert("pivot.rows".into(), json!(["g"]));
    settings.insert("pivot.metrics".into(), json!(["sum:v"]));
    settings.insert("pivot.showColTotals".into(), json!(false));
    let mut spec = VizSpec {
        dimensions: vec!["g".into()],
        metrics: vec!["sum:v".into()],
        ..VizSpec::default()
    };
    if let Some(u) = unit {
        spec.temporal_units.insert("g".into(), u.into());
    }
    let viz = SheetViz {
        viz_type: "pivot_table".into(),
        params: VizParams {
            version: 2,
            settings: Value::Object(settings),
            spec,
        },
        filters: Vec::new(),
        source: VizSource::default(),
    };
    let col = |name: &str| VizColumn {
        name: name.into(),
        ty: "varchar".into(),
    };
    let result = VizRunResponse {
        columns: vec![col("g"), col("sum:v"), col("__grp_0")],
        rows: rows
            .iter()
            .map(|(g, v)| vec![g.clone(), v.clone(), json!(0)])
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

fn numbered(n: usize) -> PivotLayout {
    let rows: Vec<(Value, Value)> = (0..n)
        .map(|i| (json!(format!("g{i:05}")), json!(i.to_string())))
        .collect();
    pivot(&rows, None)
}

fn at(object: &str, r: u32, c: u32, l: PivotLayout) -> Overlay {
    Overlay {
        object: object.into(),
        anchor: Anchor { r, c },
        outcome: OverlayOutcome::Placed(l),
        computed_at: Instant::now(),
        styles: Vec::new(),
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

fn model(cells: &[(u32, u32, &str)]) -> SheetModel {
    SheetModel::build(vec![
        ("s1".into(), "One".into(), grid(cells)),
        ("s2".into(), "Two".into(), grid(&[(0, 0, "=One!B2*10")])),
    ])
    .unwrap()
}

fn cells(m: &SheetModel, r0: u32, c0: u32, r1: u32, c1: u32) -> Vec<SheetCell> {
    m.read("s1", CellRange { r0, c0, r1, c1 }).unwrap()
}

fn value(m: &SheetModel, r: u32, c: u32) -> Cell {
    let mut found = cells(m, r, c, r, c);
    found.pop().map_or(Cell::Null, |x| x.v)
}

fn n(v: &str) -> Cell {
    Cell::N { v: v.into() }
}

fn s(v: &str) -> Cell {
    Cell::S { v: v.into() }
}

fn err(v: &str) -> Cell {
    Cell::E {
        v: v.into(),
        m: None,
    }
}

/// `set` an input as an edit does: the grid, then `sync`.
fn edit(m: &mut SheetModel, r: u32, c: u32, input: &str) -> Vec<(String, SheetCell)> {
    let cell = GridCell {
        input: input.into(),
        style: StyleAttrs::default(),
    };
    m.grids_mut()
        .get_mut("s1")
        .unwrap()
        .cells
        .insert((r, c), cell);
    let touched = BTreeMap::from([("s1".to_string(), BTreeSet::from([(r, c)]))]);
    m.sync(&touched).unwrap().0
}

#[test]
fn formulas_read_pivot_cells() {
    let mut m = model(&[
        (0, 5, "=B2*2"),
        (1, 5, "=SUM(B2:B4)"),
        (2, 5, "=A3"),
        (3, 5, "=COUNTA(A1:B4)"),
    ]);
    assert_eq!(value(&m, 0, 5), n("0"));
    m.set_overlays("s1", vec![at("p1", 0, 0, numbered(3))])
        .unwrap();
    // Header, then g00000 0, g00001 1, g00002 2.
    assert_eq!(value(&m, 0, 1), s("sum:v"));
    assert_eq!(value(&m, 3, 1), n("2"));
    assert_eq!(value(&m, 0, 5), n("0"));
    assert_eq!(value(&m, 1, 5), n("3"));
    assert_eq!(value(&m, 2, 5), s("g00001"));
    assert_eq!(value(&m, 3, 5), n("8"));
    // Another sheet, and what `sync` tells the client.
    let (changed, _) = m.sync(&BTreeMap::new()).unwrap();
    assert!(changed
        .iter()
        .any(|(t, c)| t == "s1" && (c.r, c.c) == (1, 5)));
    m.set_overlays(
        "s1",
        vec![at("p1", 0, 0, pivot(&[(json!("x"), json!("4.5"))], None))],
    )
    .unwrap();
    let two = m.snapshot("s2", 10).unwrap().cells;
    assert_eq!(two[0].v, n("45"));
}

#[test]
fn labels_are_never_formulas() {
    let labels = [
        "=1+1",
        "+A1",
        "-A1",
        "@SUM(A1)",
        "'x",
        "#REF!",
        "TRUE",
        "1e5",
        "10%",
        "$5",
        "2026-01-02",
        "",
        " =1",
        "a@b.co",
        "=HYPERLINK(\"http://x\")",
    ];
    let rows: Vec<(Value, Value)> = labels.iter().map(|l| (json!(l), json!("1"))).collect();
    let mut m = model(&[]);
    m.set_overlays("s1", vec![at("p1", 0, 0, pivot(&rows, None))])
        .unwrap();
    // Read back in the layout's order, each beside a formula that points at it.
    let shown: Vec<(u32, String)> = cells(&m, 1, 0, 30, 0)
        .into_iter()
        .map(|c| match c.v {
            Cell::S { v } => (c.r, v),
            other => panic!("a label is text: {other:?}"),
        })
        .collect();
    let mut got: Vec<&str> = shown.iter().map(|(_, v)| v.as_str()).collect();
    let mut want = labels.to_vec();
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got, want);
    for (r, v) in &shown {
        edit(&mut m, *r, 6, &format!("=A{}", r + 1));
        edit(&mut m, *r, 7, &format!("=ISTEXT(A{})", r + 1));
        assert_eq!(value(&m, *r, 7), Cell::B { v: true }, "{v:?}");
        assert_eq!(value(&m, *r, 6), s(v));
    }
    // Pasted as values, they come back as the same text.
    let all = CellRange {
        r0: 1,
        c0: 0,
        r1: 30,
        c1: 0,
    };
    let pasted: Vec<(u32, u32, String)> = m
        .value_inputs("s1", all)
        .into_iter()
        .map(|((r, c), i)| (r, c, i))
        .collect();
    assert_eq!(pasted.len(), labels.len());
    let refs: Vec<(u32, u32, &str)> = pasted
        .iter()
        .map(|(r, c, i)| (*r, *c, i.as_str()))
        .collect();
    let copy = model(&refs);
    for (r, v) in shown.iter().filter(|(_, v)| !v.is_empty()) {
        assert_eq!(value(&copy, *r, 0), s(v));
    }
}

fn hash(t: &egret_sheets::sheet::model::ModelTab) -> [u8; 32] {
    egret_sheets::store::NewContent::of(t.grid.to_content(), t.grid.filled()).hash
}

#[test]
fn stored_content_never_holds_pivot_cells() {
    let typed = [(0, 8, "7"), (1, 8, "=I1+1"), (2, 8, "=SUM(B1:B50)")];
    let mut with = model(&typed);
    let mut without = model(&typed);
    // Reaches past the default 1,000 rows, so a leak would grow the extent too.
    with.set_overlays("s1", vec![at("p1", 0, 0, numbered(1500))])
        .unwrap();
    for m in [&mut with, &mut without] {
        edit(m, 5, 8, "secretless");
    }
    let (a, b) = (with.tab("s1").unwrap(), without.tab("s1").unwrap());
    assert_eq!(a.grid.to_content(), b.grid.to_content());
    assert_eq!(hash(a), hash(b));
    assert_eq!(a.grid.extent(), b.grid.extent());
    assert_eq!(a.grid.filled(), b.grid.filled());
    assert_eq!(with.filled(), without.filled());
    let stored = serde_json::to_string(&a.grid.to_content()).unwrap();
    assert!(!stored.contains("g00") && !stored.contains("sum:v"));
    // The viewer's own snapshot does reach the pivot's last row.
    assert_eq!(with.snapshot("s1", 10).unwrap().rows, 1501);
    assert_eq!(without.snapshot("s1", 10).unwrap().rows, 1000);
}

#[test]
fn shrinking_clears_old_cells() {
    let mut m = model(&[(0, 5, "=COUNTA(A1:A100)"), (1, 5, "=B40")]);
    m.set_overlays("s1", vec![at("p1", 0, 0, numbered(40))])
        .unwrap();
    m.sync(&BTreeMap::new()).unwrap();
    assert_eq!(value(&m, 0, 5), n("41"));
    m.set_overlays("s1", vec![at("p1", 0, 0, numbered(10))])
        .unwrap();
    assert!(cells(&m, 11, 0, 60, 3).is_empty());
    assert_eq!(value(&m, 0, 5), n("11"));
    assert_eq!(value(&m, 1, 5), n("0"));
    let (changed, _) = m.sync(&BTreeMap::new()).unwrap();
    let gone: BTreeSet<(u32, u32)> = changed
        .iter()
        .filter(|(t, c)| t == "s1" && c.v == Cell::Null)
        .map(|(_, c)| (c.r, c.c))
        .collect();
    let want: BTreeSet<(u32, u32)> = (11..=40).flat_map(|r| [(r, 0), (r, 1)]).collect();
    assert_eq!(gone, want);
    // Told once.
    assert!(m.sync(&BTreeMap::new()).unwrap().0.is_empty());
    // Removed altogether.
    m.set_overlays("s1", Vec::new()).unwrap();
    assert!(cells(&m, 0, 0, 60, 3).is_empty());
    assert_eq!(value(&m, 0, 5), n("0"));
    assert!(m.overlay_at("s1", 0, 0).is_none() && m.lifted_since().is_none());
}

#[test]
fn the_snapshot_orders_and_cuts_grid_and_pivot_cells_together() {
    let mut m = model(&[(0, 9, "1"), (1, 9, "2"), (2, 9, "3"), (3, 9, "4")]);
    m.set_overlays("s1", vec![at("p1", 1, 3, numbered(1))])
        .unwrap();
    let snap = m.snapshot("s1", 5).unwrap();
    let keys: Vec<(u32, u32)> = snap.cells.iter().map(|c| (c.r, c.c)).collect();
    assert_eq!(keys, [(0, 9), (1, 3), (1, 4), (1, 9), (2, 3)]);
    assert!(snap.truncated);
    assert!(!m.snapshot("s1", 8).unwrap().truncated);
    // 50,000 in total: a pivot of 49,998 and three typed cells.
    m.set_overlays("s1", vec![at("p1", 10, 0, numbered(24_998))])
        .unwrap();
    assert!(!m.snapshot("s1", SNAPSHOT_MAX_CELLS + 2).unwrap().truncated);
    let snap = m.snapshot("s1", SNAPSHOT_MAX_CELLS).unwrap();
    assert!(snap.truncated && snap.cells.len() == SNAPSHOT_MAX_CELLS);
}

#[test]
fn a_model_weighs_its_pivots_and_ages_with_the_oldest() {
    let mut m = model(&[]);
    let bare = m.approx_bytes();
    let mut old = at("p1", 0, 0, numbered(1000));
    old.computed_at = Instant::now() - Duration::from_millis(250);
    let since = old.computed_at;
    m.set_overlays("s1", vec![old, at("p2", 0, 4, numbered(3))])
        .unwrap();
    assert!(m.approx_bytes() > bare + 2000 * 256);
    assert_eq!(m.lifted_since(), Some(since));

    let key = CacheKey::new(Uuid::nil(), 1, Uuid::nil(), None, &BTreeMap::new());
    let kept = ModelCache::with_lift_ttl(usize::MAX, Duration::from_secs(60));
    kept.put(key.clone(), m);
    let m = kept.take(&key).expect("not 60 s old");
    let aged = ModelCache::with_lift_ttl(usize::MAX, Duration::from_millis(200));
    aged.put(key.clone(), m);
    assert!(aged.take(&key).is_none(), "the oldest pivot is past it");
}

#[test]
fn a_decimal_keeps_its_digits_while_formulas_use_a_double() {
    let exact = "123456789012345678901.123456789";
    let rows = [
        (json!("a"), json!(exact)),
        (json!("b"), json!("1e999")),
        (json!("c"), json!("-0.10")),
    ];
    let mut m = model(&[(0, 5, "=B2/1E20"), (1, 5, "=B4*10"), (2, 5, "=B3")]);
    m.set_overlays("s1", vec![at("p1", 0, 0, pivot(&rows, None))])
        .unwrap();
    assert_eq!(value(&m, 1, 1), n(exact));
    assert_eq!(value(&m, 3, 1), n("-0.10"));
    let Cell::N { v } = value(&m, 0, 5) else {
        panic!("a number")
    };
    assert!((v.parse::<f64>().unwrap() - 1.2345678901234568).abs() < 1e-12);
    assert_eq!(value(&m, 1, 5), n("-1"));
    assert_eq!(value(&m, 2, 5), err("#NUM!"));
}

#[test]
fn a_date_label_is_a_date_for_formulas() {
    let rows = [
        (json!("2026-03-01"), json!("1")),
        (json!("0001-01-01"), json!("2")),
    ];
    let mut m = model(&[
        (0, 5, "=YEAR(A3)"),
        (1, 5, "=A3-DATE(2026,2,28)"),
        (2, 5, "=ISTEXT(A2)"),
    ]);
    m.set_overlays("s1", vec![at("p1", 0, 0, pivot(&rows, Some("month")))])
        .unwrap();
    assert_eq!(
        value(&m, 2, 0),
        Cell::D {
            v: "2026-03-01".into()
        }
    );
    assert_eq!(value(&m, 0, 5), n("2026"));
    assert_eq!(value(&m, 1, 5), n("1"));
    // Before 1900 there is no serial: text, as a spreadsheet keeps it.
    assert_eq!(value(&m, 2, 5), Cell::B { v: true });
}

#[test]
fn styles_under_a_pivot_stay_stored_and_are_not_shown() {
    let mut g = grid(&[(0, 5, "=B2"), (30, 0, "x")]);
    for k in [(1, 1), (30, 0)] {
        let cell = g.cells.entry(k).or_insert_with(|| GridCell {
            input: String::new(),
            style: StyleAttrs::default(),
        });
        cell.style.num_fmt = Some("0.000".into());
    }
    g.row_heights.insert(1, 0); // a hidden row
    let before = g.to_content();
    let mut m = SheetModel::build(vec![("s1".into(), "One".into(), g)]).unwrap();
    m.set_overlays("s1", vec![at("p1", 0, 0, numbered(3))])
        .unwrap();
    let shown = &cells(&m, 1, 1, 1, 1)[0];
    assert_eq!(
        (shown.s, shown.f.as_deref(), shown.i.as_deref()),
        (0, None, None)
    );
    assert_eq!(shown.v, n("0"));
    assert_eq!(m.tab("s1").unwrap().grid.to_content(), before);
    // The pivot goes: the style is back, in the grid and in the calculation.
    m.set_overlays("s1", Vec::new()).unwrap();
    let back = &cells(&m, 1, 1, 1, 1)[0];
    assert_ne!(back.s, 0);
    edit_keeping_style(&mut m, 1, 1, "2");
    assert_eq!(cells(&m, 1, 1, 1, 1)[0].f.as_deref(), Some("2.000"));
}

fn edit_keeping_style(m: &mut SheetModel, r: u32, c: u32, input: &str) {
    let mut grids = m.grids_mut();
    grids
        .get_mut("s1")
        .unwrap()
        .cells
        .get_mut(&(r, c))
        .unwrap()
        .input = input.into();
    drop(grids);
    let touched = BTreeMap::from([("s1".to_string(), BTreeSet::from([(r, c)]))]);
    m.sync(&touched).unwrap();
}

#[test]
fn a_cell_that_panics_the_engine_leaves_the_pivot_alone() {
    let mut m = model(&[(0, 5, "=DATE(2020,B3,1)"), (1, 5, "=B2+1")]);
    let rows = [(json!("a"), json!("5")), (json!("b"), json!("99999999"))];
    m.set_overlays("s1", vec![at("p1", 0, 0, pivot(&rows, None))])
        .unwrap();
    assert!(matches!(value(&m, 0, 5), Cell::E { v, .. } if v == "#NUM!"));
    assert_eq!(value(&m, 1, 5), n("6"));
    assert_eq!(value(&m, 2, 1), n("99999999"));
    // The value that caused it goes, and the formula works again.
    let rows = [(json!("a"), json!("5")), (json!("b"), json!("2"))];
    m.set_overlays("s1", vec![at("p1", 0, 0, pivot(&rows, None))])
        .unwrap();
    assert_eq!(value(&m, 0, 5), n("43862"), "2020-02-01");
}

#[test]
fn a_typed_cell_is_never_covered() {
    let mut m = model(&[(2, 1, "mine"), (0, 5, "=B3")]);
    m.set_overlays("s1", vec![at("p1", 0, 0, numbered(3))])
        .unwrap();
    assert_eq!(value(&m, 0, 0), err(SPILL));
    assert_eq!(value(&m, 2, 1), s("mine"));
    assert_eq!(cells(&m, 0, 0, 4, 1).len(), 2);
    assert_eq!(value(&m, 0, 5), s("mine"));
    // Typed under a pivot that is shown: stored, not shown, and found by the next placement.
    let mut m = model(&[]);
    let p = || at("p1", 0, 0, numbered(3));
    m.set_overlays("s1", vec![p()]).unwrap();
    edit(&mut m, 2, 1, "mine");
    assert_eq!(value(&m, 2, 1), n("1"));
    m.set_overlays("s1", vec![p()]).unwrap();
    assert_eq!((value(&m, 0, 0), value(&m, 2, 1)), (err(SPILL), s("mine")));
    assert_eq!(value(&m, 1, 0), Cell::Null);
    // Typed under a blank of the pivot: it is there, for formulas too, once the pivot goes.
    let mut m = model(&[(0, 5, "=B2*2")]);
    let blank = pivot(&[(json!("a"), Value::Null)], None);
    m.set_overlays("s1", vec![at("p1", 0, 0, blank)]).unwrap();
    edit(&mut m, 1, 1, "21");
    assert_eq!((value(&m, 1, 1), value(&m, 0, 5)), (Cell::Null, n("0")));
    m.set_overlays("s1", Vec::new()).unwrap();
    assert_eq!((value(&m, 1, 1), value(&m, 0, 5)), (n("21"), n("42")));
    // Typed on the anchor itself: the typed cell shows, not the error.
    let mut m = model(&[(0, 0, "mine")]);
    m.set_overlays("s1", vec![p()]).unwrap();
    assert_eq!(value(&m, 0, 0), s("mine"));
    assert_eq!(cells(&m, 0, 0, 4, 1).len(), 1);
}

#[test]
fn pivots_never_share_a_cell_and_never_leave_the_sheet() {
    let mut m = model(&[]);
    m.set_overlays(
        "s1",
        vec![
            at("p1", 0, 0, numbered(3)),
            at("p2", 3, 1, numbered(1)),
            at("p3", 99_998, 0, numbered(3)),
            at("p4", 10, 701, numbered(1)),
        ],
    )
    .unwrap();
    assert_eq!(value(&m, 3, 1), n("2"), "the first keeps its cells");
    let spilled = |i: usize| m.overlays("s1")[i].outcome == OverlayOutcome::Error(SPILL);
    assert!(!spilled(0) && spilled(1) && spilled(2) && spilled(3));
    assert_eq!(value(&m, 99_998, 0), err(SPILL));
    let (o, r, c) = m.overlay_at("s1", 2, 1).unwrap();
    assert_eq!((o.object.as_str(), r, c), ("p1", 2, 1));
    assert!(m.overlay_at("s1", 4, 0).is_none());
}

#[test]
fn the_pivot_that_passes_the_cap_is_not_shown() {
    // Four of 49,998 cells and one of 8 make 200,000 exactly.
    let big = numbered(24_998);
    let list = |last: usize| {
        let mut v: Vec<Overlay> = (0..4)
            .map(|i| at(&format!("p{i}"), 0, i * 3, big.clone()))
            .collect();
        v.push(at("p4", 0, 20, numbered(last)));
        v
    };
    assert_eq!(4 * 49_998 + 8, MAX_OVERLAY_CELLS);
    let mut m = model(&[(0, 30, "=SUM(A1:K24999)")]);
    let t = Instant::now();
    m.set_overlays("s1", list(3)).unwrap();
    eprintln!("200,000 cells placed in {:?}", t.elapsed());
    assert_eq!(
        value(&m, 0, 30),
        n((4u64 * 24_997 * 24_998 / 2).to_string().as_str())
    );
    assert_eq!(value(&m, 3, 21), n("2"));
    // The cap is the model's, not the sheet's.
    m.set_overlays("s2", vec![at("p9", 5, 0, numbered(1))])
        .unwrap();
    assert_eq!(m.overlays("s2")[0].outcome, OverlayOutcome::Error("#N/A"));
    m.set_overlays("s1", list(4)).unwrap();
    assert_eq!(value(&m, 0, 20), err("#N/A"));
    assert_eq!(value(&m, 3, 21), Cell::Null);
    assert_eq!(value(&m, 1, 0), s("g00000"));
}

#[test]
fn a_loop_count_in_a_pivot_cell_is_counted_in_full() {
    let mut m = model(&[
        (0, 5, "=FACT(B2)"),
        (1, 5, "=FACT(B3)"),
        (2, 5, "=FACT(B4)"),
    ]);
    let rows = [
        (json!("a"), json!("1000000000000")),
        (json!("b"), json!("5")),
        (json!("c"), Value::Null),
    ];
    let t = Instant::now();
    m.set_overlays("s1", vec![at("p1", 0, 0, pivot(&rows, None))])
        .unwrap();
    assert!(t.elapsed() < Duration::from_secs(5), "it was evaluated");
    let refused = value(&m, 0, 5);
    let Cell::E { v, m: Some(why) } = &refused else {
        panic!("{refused:?}")
    };
    assert_eq!(v, "#NUM!");
    assert!(why.starts_with("FACT would take too long"), "{why}");
    assert_eq!(value(&m, 1, 5), n("120"), "a small count still computes");
    assert_eq!(value(&m, 2, 5), n("1"), "a blank of the pivot is 0");
    // The large count goes: the formula computes again.
    let rows = [(json!("a"), json!("4"))];
    m.set_overlays("s1", vec![at("p1", 0, 0, pivot(&rows, None))])
        .unwrap();
    assert_eq!(value(&m, 0, 5), n("24"));
    // An error is no loop count: the formula shows it.
    let error = Overlay {
        outcome: OverlayOutcome::Error("#N/A"),
        ..at("p1", 1, 1, numbered(1))
    };
    m.set_overlays("s1", vec![error]).unwrap();
    assert!(matches!(value(&m, 0, 5), Cell::E { v, .. } if v == "#N/A"));
}

#[test]
fn a_blank_of_a_styled_part_has_the_look_and_no_value() {
    let mut m = model(&[(0, 5, "=COUNT(A1:B3)")]);
    let mut o = at(
        "p1",
        0,
        0,
        pivot(&[(json!("a"), Value::Null), (json!("b"), json!("2"))], None),
    );
    let fill = json!([{ "part": "values", "style": { "fill": "#ffeedd" } }]);
    o.styles = serde_json::from_value(fill).unwrap();
    m.set_overlays("s1", vec![o]).unwrap();
    let snap = m.snapshot("s1", 100).unwrap();
    let blank = snap.cells.iter().find(|x| (x.r, x.c) == (1, 1)).unwrap();
    let look = snap.styles.iter().find(|s| s.id == blank.s).unwrap();
    assert_eq!(
        (&blank.v, look.fill.as_deref()),
        (&Cell::Null, Some("#ffeedd"))
    );
    assert_eq!(value(&m, 0, 5), n("1"), "it is still blank for formulas");
    // The stored styles do not know it.
    let stored = m.tab("s1").unwrap().grid.to_content();
    assert!(!serde_json::to_string(&stored).unwrap().contains("ffeedd"));
}

/// Three pivots of 25,000 rows by 2: 150,000 cells of the workbook's 200,000.
fn three_large() -> Vec<Overlay> {
    (0..3)
        .map(|i| at(&format!("b{i}"), 0, i * 3, numbered(24_998)))
        .collect()
}

fn shown_on(m: &SheetModel, tab: &str) -> usize {
    let shown = |o: &&Overlay| matches!(o.outcome, OverlayOutcome::Placed(_));
    m.overlays(tab).iter().filter(shown).count()
}

/// Two sheets swap a large and a small pivot in one call: 150k cells at most in total.
#[test]
fn qa_cap_does_not_depend_on_what_was_there_before() {
    let small = || vec![at("s", 1, 0, numbered(1))];
    let mut m = model(&[]);
    m.set_overlays_on(vec![("s1".into(), small()), ("s2".into(), three_large())])
        .unwrap();
    for _ in 0..2 {
        m.set_overlays_on(vec![("s1".into(), three_large()), ("s2".into(), small())])
            .unwrap();
        assert_eq!((shown_on(&m, "s1"), shown_on(&m, "s2")), (3, 1));
    }
}

/// What one sheet of the call got counts for the next: the workbook's limit holds.
#[test]
fn the_cell_limit_counts_the_sheets_placed_before_in_the_same_call() {
    let mut m = model(&[]);
    for _ in 0..2 {
        m.set_overlays_on(vec![
            ("s1".into(), three_large()),
            ("s2".into(), three_large()),
        ])
        .unwrap();
        assert_eq!((shown_on(&m, "s1"), shown_on(&m, "s2")), (3, 1));
    }
}

#[test]
fn a_date_bucket_shows_its_period_until_a_format_says_otherwise() {
    let rows = [(json!("2026-03-01"), json!("1"))];
    let shown = |styles| {
        let mut m = model(&[]);
        let overlay = Overlay {
            styles,
            ..at("p1", 0, 0, pivot(&rows, Some("month")))
        };
        m.set_overlays("s1", vec![overlay]).unwrap();
        cells(&m, 1, 0, 1, 0).pop().unwrap().f
    };
    assert_eq!(shown(Vec::new()).as_deref(), Some("March 2026"));
    let style = egret_sheets::dto::PivotPartStyle {
        part: egret_sheets::dto::PivotPart::RowLabels,
        metric: None,
        style: serde_json::from_value(json!({ "num_fmt": "dd/mm/yyyy" })).unwrap(),
    };
    assert_eq!(shown(vec![style]).as_deref(), Some("01/03/2026"));
}
