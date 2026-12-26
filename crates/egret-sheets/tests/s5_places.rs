//! S5 B6: comments follow their cells (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §7.1). Pure: one test per line of the table of moves, at the borders, and a property test
//! against `sheet::ops::apply`. The routes are in `s5_places_routes.rs`.

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::collab::dto::PlaceDetached;
use egret_sheets::collab::places::{attach_ops, shift_places, Place};
use egret_sheets::dto::CellOp;
use egret_sheets::sheet::content::{Grid, GridCell, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::ops;
use serde_json::{json, Value};
use uuid::Uuid;

const DIMS: (u32, u32) = (MAX_ROWS, MAX_COLS);

fn op(v: Value) -> CellOp {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}: {e}"))
}

fn cell_at(tab: &str, r: u32, c: u32) -> Place {
    Place {
        thread: Uuid::new_v4(),
        tab: tab.into(),
        r: Some(r),
        c: Some(c),
        detached: None,
    }
}

fn row_at(tab: &str, r: u32) -> Place {
    Place {
        c: None,
        ..cell_at(tab, r, 0)
    }
}

/// The one place after `ops` on default tab `s1`.
fn after(p: &Place, ops: Vec<Value>) -> Place {
    let ops: Vec<CellOp> = ops.into_iter().map(op).collect();
    let out = shift_places(std::slice::from_ref(p), &ops, "s1", DIMS);
    assert_eq!(out.len(), 1);
    out[0].clone()
}

fn at(p: &Place) -> (String, Option<u32>, Option<u32>, Option<PlaceDetached>) {
    (p.tab.clone(), p.r, p.c, p.detached)
}

fn attached(
    tab: &str,
    r: u32,
    c: Option<u32>,
) -> (String, Option<u32>, Option<u32>, Option<PlaceDetached>) {
    (tab.into(), Some(r), c, None)
}

fn gone(
    tab: &str,
    r: u32,
    c: Option<u32>,
    why: PlaceDetached,
) -> (String, Option<u32>, Option<u32>, Option<PlaceDetached>) {
    (tab.into(), Some(r), c, Some(why))
}

fn rng(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

// ── Insert rows or columns at or before it: moves along ─────────────────────────────────────

#[test]
fn insert_rows_at_the_row_moves_it() {
    let p = cell_at("s1", 5, 2);
    let q = after(
        &p,
        vec![json!({ "op": "insert_rows", "at": 5, "count": 3 })],
    );
    assert_eq!(at(&q), attached("s1", 8, Some(2)));
}

#[test]
fn insert_rows_one_above_moves_it_one_below_leaves_it() {
    let p = cell_at("s1", 5, 2);
    let up = after(
        &p,
        vec![json!({ "op": "insert_rows", "at": 4, "count": 1 })],
    );
    assert_eq!(at(&up), attached("s1", 6, Some(2)));
    let down = after(
        &p,
        vec![json!({ "op": "insert_rows", "at": 6, "count": 1 })],
    );
    assert_eq!(at(&down), attached("s1", 5, Some(2)));
}

#[test]
fn insert_cols_at_before_and_after_the_column() {
    let p = cell_at("s1", 1, 4);
    let on = after(
        &p,
        vec![json!({ "op": "insert_cols", "at": 4, "count": 2 })],
    );
    assert_eq!(at(&on), attached("s1", 1, Some(6)));
    let left = after(
        &p,
        vec![json!({ "op": "insert_cols", "at": 3, "count": 1 })],
    );
    assert_eq!(at(&left), attached("s1", 1, Some(5)));
    let right = after(
        &p,
        vec![json!({ "op": "insert_cols", "at": 5, "count": 1 })],
    );
    assert_eq!(at(&right), attached("s1", 1, Some(4)));
}

#[test]
fn row_threads_follow_rows_not_columns() {
    let p = row_at("s1", 5);
    let q = after(
        &p,
        vec![json!({ "op": "insert_rows", "at": 5, "count": 2 })],
    );
    assert_eq!(at(&q), attached("s1", 7, None));
    let q = after(
        &p,
        vec![json!({ "op": "insert_cols", "at": 0, "count": 2 })],
    );
    assert_eq!(at(&q), attached("s1", 5, None));
    let q = after(
        &p,
        vec![json!({ "op": "delete_cols", "at": 0, "count": 2 })],
    );
    assert_eq!(at(&q), attached("s1", 5, None));
    let q = after(
        &p,
        vec![json!({ "op": "delete_rows", "at": 5, "count": 1 })],
    );
    assert_eq!(at(&q), gone("s1", 5, None, PlaceDetached::LineDeleted));
}

#[test]
fn inserts_on_another_tab_leave_it() {
    let p = cell_at("s1", 5, 2);
    let q = after(
        &p,
        vec![json!({ "op": "insert_rows", "tab": "s2", "at": 0, "count": 3 })],
    );
    assert_eq!(at(&q), attached("s1", 5, Some(2)));
}

// ── Delete other rows or columns before it: moves along; its own line: detached ─────────────

#[test]
fn delete_rows_before_it_moves_it_up_after_it_leaves_it() {
    let p = cell_at("s1", 5, 2);
    let q = after(
        &p,
        vec![json!({ "op": "delete_rows", "at": 1, "count": 4 })],
    );
    assert_eq!(at(&q), attached("s1", 1, Some(2)));
    let q = after(
        &p,
        vec![json!({ "op": "delete_rows", "at": 6, "count": 4 })],
    );
    assert_eq!(at(&q), attached("s1", 5, Some(2)));
}

#[test]
fn delete_range_that_starts_ends_or_lies_around_it_detaches() {
    let p = cell_at("s1", 5, 2);
    for (a, n) in [(5, 3), (3, 3), (4, 3), (5, 1)] {
        let q = after(
            &p,
            vec![json!({ "op": "delete_rows", "at": a, "count": n })],
        );
        assert_eq!(
            at(&q),
            gone("s1", 5, Some(2), PlaceDetached::LineDeleted),
            "delete {n} at {a}"
        );
    }
    let q = after(
        &p,
        vec![json!({ "op": "delete_cols", "at": 1, "count": 2 })],
    );
    assert_eq!(at(&q), gone("s1", 5, Some(2), PlaceDetached::LineDeleted));
    let q = after(
        &p,
        vec![json!({ "op": "delete_cols", "at": 0, "count": 2 })],
    );
    assert_eq!(at(&q), attached("s1", 5, Some(0)));
}

#[test]
fn a_detached_thread_does_not_move_again() {
    let p = cell_at("s1", 5, 2);
    let q = after(
        &p,
        vec![
            json!({ "op": "delete_rows", "at": 5, "count": 1 }),
            json!({ "op": "insert_rows", "at": 0, "count": 10 }),
        ],
    );
    assert_eq!(at(&q), gone("s1", 5, Some(2), PlaceDetached::LineDeleted));
}

// ── Pushed off the sheet: detached ──────────────────────────────────────────────────────────

#[test]
fn pushed_off_the_last_row_and_column_detaches() {
    let p = cell_at("s1", MAX_ROWS - 1, 0);
    let q = after(
        &p,
        vec![json!({ "op": "insert_rows", "at": 0, "count": 1 })],
    );
    assert_eq!(
        at(&q),
        gone("s1", MAX_ROWS - 1, Some(0), PlaceDetached::LineDeleted)
    );
    let p = cell_at("s1", MAX_ROWS - 2, 0);
    let q = after(
        &p,
        vec![json!({ "op": "insert_rows", "at": 0, "count": 1 })],
    );
    assert_eq!(
        at(&q),
        attached("s1", MAX_ROWS - 1, Some(0)),
        "the last row still holds it"
    );
    let p = cell_at("s1", 0, MAX_COLS - 1);
    let q = after(
        &p,
        vec![json!({ "op": "insert_cols", "at": MAX_COLS - 1, "count": 1 })],
    );
    assert_eq!(
        at(&q),
        gone("s1", 0, Some(MAX_COLS - 1), PlaceDetached::LineDeleted)
    );
}

// ── move of a range ─────────────────────────────────────────────────────────────────────────

fn mv(src_tab: &str, src: Value, r: u32, c: u32) -> Value {
    json!({ "op": "move", "src": { "tab": src_tab, "range": src }, "dst": { "r": r, "c": c } })
}

#[test]
fn move_carries_cell_threads_and_detaches_the_overwritten_ones() {
    let inside = cell_at("s1", 1, 1);
    let dest = cell_at("s1", 11, 1);
    let outside = cell_at("s1", 0, 5);
    let row = row_at("s1", 1);
    let places = vec![inside.clone(), dest.clone(), outside.clone(), row.clone()];
    let out = shift_places(&places, &[op(mv("s1", rng(0, 0, 2, 2), 10, 0))], "s1", DIMS);
    assert_eq!(at(&out[0]), attached("s1", 11, Some(1)));
    assert_eq!(
        at(&out[1]),
        gone("s1", 11, Some(1), PlaceDetached::Overwritten)
    );
    assert_eq!(at(&out[2]), attached("s1", 0, Some(5)));
    assert_eq!(at(&out[3]), attached("s1", 1, None), "row threads stay");
}

#[test]
fn move_onto_itself_changes_nothing() {
    let p = cell_at("s1", 1, 1);
    let q = after(&p, vec![mv("s1", rng(0, 0, 2, 2), 0, 0)]);
    assert_eq!(at(&q), attached("s1", 1, Some(1)));
}

#[test]
fn overlapping_move_keeps_moved_threads_attached() {
    // Rows 0..=2 move down by one: (2,0) lands on (3,0), (1,0) on (2,0), a source cell.
    let a = cell_at("s1", 1, 0);
    let b = cell_at("s1", 2, 0);
    let out = shift_places(&[a, b], &[op(mv("s1", rng(0, 0, 2, 0), 1, 0))], "s1", DIMS);
    assert_eq!(at(&out[0]), attached("s1", 2, Some(0)));
    assert_eq!(at(&out[1]), attached("s1", 3, Some(0)));
}

#[test]
fn move_across_tabs_takes_the_thread_to_the_other_tab() {
    let p = cell_at("s1", 1, 1);
    let on_s2 = cell_at("s2", 4, 4);
    let out = shift_places(
        &[p, on_s2],
        // The op's tab is the destination; the source names its own tab.
        &[op(
            json!({ "op": "move", "tab": "s2", "src": { "tab": "s1", "range": rng(1, 1, 1, 1) },
                     "dst": { "r": 4, "c": 4 } }),
        )],
        "s1",
        DIMS,
    );
    assert_eq!(at(&out[0]), attached("s2", 4, Some(4)));
    assert_eq!(
        at(&out[1]),
        gone("s2", 4, Some(4), PlaceDetached::Overwritten)
    );
}

// ── copy, fill, clear, formats: stays ───────────────────────────────────────────────────────

#[test]
fn copy_fill_clear_and_format_leave_threads() {
    let p = cell_at("s1", 1, 1);
    let q = after(
        &p,
        vec![
            json!({ "op": "copy", "src": { "tab": "s1", "range": rng(5, 5, 5, 5) }, "dst": rng(1, 1, 1, 1), "mode": "all" }),
            json!({ "op": "fill", "src": rng(0, 1, 0, 1), "dst": rng(1, 1, 3, 1), "series": false }),
            json!({ "op": "clear", "range": rng(0, 0, 3, 3), "what": "all" }),
            json!({ "op": "set", "r": 1, "c": 1, "input": "x" }),
            json!({ "op": "unmerge", "range": rng(0, 0, 3, 3) }),
        ],
    );
    assert_eq!(at(&q), attached("s1", 1, Some(1)));
}

// ── Merge: §7.1 says nothing; the thread belongs to the merge's top-left cell ───────────────

#[test]
fn merge_moves_hidden_cell_threads_to_the_top_left() {
    let hidden = cell_at("s1", 2, 3);
    let corner = cell_at("s1", 1, 1);
    let outside = cell_at("s1", 9, 9);
    let out = shift_places(
        &[hidden, corner, outside],
        &[op(
            json!({ "op": "merge", "range": rng(1, 1, 3, 3), "mode": "all" }),
        )],
        "s1",
        DIMS,
    );
    assert_eq!(at(&out[0]), attached("s1", 1, Some(1)));
    assert_eq!(at(&out[1]), attached("s1", 1, Some(1)));
    assert_eq!(at(&out[2]), attached("s1", 9, Some(9)));
    // One area per row: each goes to the first cell of its own row.
    let q = after(
        &cell_at("s1", 2, 3),
        vec![json!({ "op": "merge", "range": rng(1, 1, 3, 3), "mode": "horizontal" })],
    );
    assert_eq!(at(&q), attached("s1", 2, Some(1)));
}

// ── Several ops in one request, in order ────────────────────────────────────────────────────

#[test]
fn several_ops_apply_in_order() {
    let p = cell_at("s1", 5, 5);
    let q = after(
        &p,
        vec![
            json!({ "op": "insert_rows", "at": 0, "count": 2 }), // (7,5)
            json!({ "op": "delete_cols", "at": 0, "count": 3 }), // (7,2)
            mv("s1", rng(7, 2, 7, 2), 0, 0),                     // (0,0)
            json!({ "op": "insert_cols", "at": 0, "count": 1 }), // (0,1)
        ],
    );
    assert_eq!(at(&q), attached("s1", 0, Some(1)));
    // Deleted by the second op: the third does not bring it back.
    let q = after(
        &p,
        vec![
            json!({ "op": "delete_rows", "at": 5, "count": 1 }),
            json!({ "op": "insert_rows", "at": 0, "count": 1 }),
        ],
    );
    assert_eq!(at(&q), gone("s1", 5, Some(5), PlaceDetached::LineDeleted));
}

// ── comment_attach and the inverse ──────────────────────────────────────────────────────────

#[test]
fn comment_attach_puts_threads_back_and_ignores_strangers() {
    let p = Place {
        detached: Some(PlaceDetached::LineDeleted),
        ..cell_at("s1", 5, 2)
    };
    let row = row_at("s1", 3);
    let stranger = Uuid::new_v4();
    let out = shift_places(
        &[p.clone(), row.clone()],
        &[op(json!({ "op": "comment_attach", "tab": "s2", "items": [
            { "thread": p.thread, "r": 6, "c": 1 },
            { "thread": stranger, "r": 0, "c": 0 },
            // A row thread is not turned into a cell thread.
            { "thread": row.thread, "r": 9, "c": 9 },
        ] }))],
        "s1",
        DIMS,
    );
    assert_eq!(out.len(), 2, "an unknown thread adds nothing");
    assert_eq!(at(&out[0]), attached("s2", 6, Some(1)));
    assert_eq!(at(&out[1]), attached("s1", 3, None));
}

#[test]
fn attach_ops_put_back_every_thread_that_moved_and_was_attached() {
    let moved = cell_at("s1", 5, 2);
    let still = cell_at("s1", 1, 1);
    let was_detached = Place {
        detached: Some(PlaceDetached::Overwritten),
        ..cell_at("s1", 7, 7)
    };
    let cross = cell_at("s2", 0, 0);
    let before = vec![
        moved.clone(),
        still.clone(),
        was_detached.clone(),
        cross.clone(),
    ];
    let mut after = before.clone();
    after[0].r = Some(9);
    after[2].detached = None;
    after[3].tab = "s1".into();
    let ops = attach_ops(&before, &after);
    let as_json: Vec<Value> = ops
        .iter()
        .map(|o| serde_json::to_value(o).unwrap())
        .collect();
    assert_eq!(
        as_json,
        vec![
            json!({ "op": "comment_attach", "tab": "s1", "items": [{ "thread": moved.thread, "r": 5, "c": 2 }] }),
            json!({ "op": "comment_attach", "tab": "s2", "items": [{ "thread": cross.thread, "r": 0, "c": 0 }] }),
        ]
    );
    assert!(
        attach_ops(&before, &before).is_empty(),
        "nothing moved: no op"
    );
}

#[test]
fn attach_ops_split_at_1000_items() {
    let before: Vec<Place> = (0..2500).map(|i| cell_at("s1", i, 0)).collect();
    let after: Vec<Place> = before
        .iter()
        .map(|p| Place {
            r: p.r.map(|r| r + 1),
            ..p.clone()
        })
        .collect();
    let ops = attach_ops(&before, &after);
    let sizes: Vec<usize> = ops
        .iter()
        .map(|o| match o {
            CellOp::CommentAttach { items, .. } => items.len(),
            _ => 0,
        })
        .collect();
    assert_eq!(sizes, vec![1000, 1000, 500]);
}

#[test]
fn undo_through_the_inverse_restores_every_place() {
    let places = vec![cell_at("s1", 5, 2), row_at("s1", 6), cell_at("s1", 1, 1)];
    let fwd: Vec<CellOp> = vec![op(json!({ "op": "delete_rows", "at": 5, "count": 1 }))];
    let done = shift_places(&places, &fwd, "s1", DIMS);
    let mut undo = vec![op(
        json!({ "op": "insert_rows", "tab": "s1", "at": 5, "count": 1 }),
    )];
    undo.extend(attach_ops(&places, &done));
    let back = shift_places(&done, &undo, "s1", DIMS);
    assert_eq!(back, places);
}

// ── Property: a thread follows a unique marker through `sheet::ops::apply` ──────────────────

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }
}

const TABS: [&str; 2] = ["s1", "s2"];
const SPAN: u32 = 14;

fn random_op(g: &mut Rng) -> Value {
    let tab = TABS[g.below(2) as usize];
    let at = g.below(SPAN);
    let count = 1 + g.below(3);
    match g.below(6) {
        0 => json!({ "op": "insert_rows", "tab": tab, "at": at, "count": count }),
        1 => json!({ "op": "delete_rows", "tab": tab, "at": at, "count": count }),
        2 => json!({ "op": "insert_cols", "tab": tab, "at": at, "count": count }),
        3 => json!({ "op": "delete_cols", "tab": tab, "at": at, "count": count }),
        _ => {
            let src_tab = TABS[g.below(2) as usize];
            let (r0, c0) = (g.below(SPAN), g.below(SPAN));
            let (h, w) = (g.below(4), g.below(4));
            json!({ "op": "move", "tab": tab,
                    "src": { "tab": src_tab, "range": rng(r0, c0, r0 + h, c0 + w) },
                    "dst": { "r": g.below(SPAN), "c": g.below(SPAN) } })
        }
    }
}

fn marker_of(grids: &BTreeMap<String, Grid>, m: &str) -> Option<(String, u32, u32)> {
    grids.iter().find_map(|(k, g)| {
        g.cells
            .iter()
            .find(|(_, cell)| cell.input == m)
            .map(|((r, c), _)| (k.clone(), *r, *c))
    })
}

#[test]
fn property_threads_follow_their_markers_through_ops_apply() {
    let no_data = BTreeSet::new();
    let mut checked = 0usize;
    for seed in 0..500u64 {
        let mut g = Rng(seed);
        let mut grids: BTreeMap<String, Grid> = TABS
            .iter()
            .map(|t| ((*t).to_string(), Grid::default()))
            .collect();
        // Filler cells, so a move also overwrites cells without a thread.
        for _ in 0..12 {
            let t = TABS[g.below(2) as usize];
            let pos = (g.below(SPAN), g.below(SPAN));
            grids.get_mut(t).unwrap().cells.insert(
                pos,
                GridCell {
                    input: "x".into(),
                    ..Default::default()
                },
            );
        }
        let mut places = Vec::new();
        let mut markers = Vec::new();
        for i in 0..6 {
            let t = TABS[g.below(2) as usize];
            let (r, c) = (g.below(SPAN), g.below(SPAN));
            if marker_of(&grids, &format!("M{i}")).is_some()
                || places
                    .iter()
                    .any(|p: &Place| p.tab == t && p.r == Some(r) && p.c == Some(c))
            {
                continue;
            }
            let m = format!("M{i}");
            grids.get_mut(t).unwrap().cells.insert(
                (r, c),
                GridCell {
                    input: m.clone(),
                    ..Default::default()
                },
            );
            places.push(cell_at(t, r, c));
            markers.push(m);
        }
        for _ in 0..6 {
            let batch: Vec<CellOp> = (0..1 + g.below(3)).map(|_| op(random_op(&mut g))).collect();
            let mut trial = grids.clone();
            let ok = {
                let mut refs: BTreeMap<String, &mut Grid> =
                    trial.iter_mut().map(|(k, v)| (k.clone(), v)).collect();
                ops::apply(&mut refs, &no_data, "s1", &batch).is_ok()
            };
            if !ok {
                continue; // refused: nothing moves, the places neither
            }
            grids = trial;
            places = shift_places(&places, &batch, "s1", DIMS);
            for (p, m) in places.iter().zip(&markers) {
                match marker_of(&grids, m) {
                    Some((t, r, c)) => {
                        assert_eq!(
                            at(p),
                            attached(&t, r, Some(c)),
                            "seed {seed}: {m} after {batch:?}"
                        );
                    }
                    None => assert!(
                        p.detached.is_some(),
                        "seed {seed}: {m} is gone but its thread is at {p:?} after {batch:?}"
                    ),
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 5_000, "only {checked} checks ran");
}
