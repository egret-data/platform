//! G7a T5 — merged areas follow row and column inserts and deletes (plan
//! 2026-12-24-r5-sheets-g7a-format-plan.md §T5, Review Focus 3).

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::sheet::content::{hash, Grid, GridCell, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::merges::shift;
use egret_sheets::sheet::ops::{apply, Applied, OpFailure};
use egret_sheets::sheet::shift::Axis;
use egret_sheets::{CellOp, CellRange, MergeMode};

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

/// B2:D4.
fn b2d4() -> CellRange {
    range(1, 1, 3, 3)
}

fn run(grid: &mut Grid, ops: &[CellOp]) -> Result<Applied, OpFailure> {
    let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::from([("t1".to_string(), grid)]);
    apply(&mut grids, &BTreeSet::new(), "t1", ops)
}

/// Apply `ops`, then undo them; returns the inverse ops applied.
fn undo(grid: &mut Grid, applied: Applied) {
    run(grid, &applied.inverse).expect("undo applies");
}

fn ins_rows(at: u32, count: u32) -> CellOp {
    CellOp::InsertRows {
        tab: None,
        at,
        count,
    }
}

fn del_rows(at: u32, count: u32) -> CellOp {
    CellOp::DeleteRows {
        tab: None,
        at,
        count,
    }
}

fn ins_cols(at: u32, count: u32) -> CellOp {
    CellOp::InsertCols {
        tab: None,
        at,
        count,
    }
}

fn del_cols(at: u32, count: u32) -> CellOp {
    CellOp::DeleteCols {
        tab: None,
        at,
        count,
    }
}

fn put(g: &mut Grid, r: u32, c: u32, input: &str) {
    g.cells.insert(
        (r, c),
        GridCell {
            input: input.into(),
            ..GridCell::default()
        },
    );
}

fn input(g: &Grid, r: u32, c: u32) -> &str {
    g.cells.get(&(r, c)).map_or("", |x| x.input.as_str())
}

fn content_hash(g: &Grid) -> [u8; 32] {
    hash(&g.to_content())
}

/// B2:D4 merged, "v" in B2.
fn merged_b2d4() -> Grid {
    let mut g = Grid {
        merges: vec![b2d4()],
        ..Grid::default()
    };
    put(&mut g, 1, 1, "v");
    g
}

// ── pure shift ───────────────────────────────────────────────────────────────

#[test]
fn shift_insert_rows_before_at_inside_and_after() {
    let m = vec![b2d4()];
    // At the first row → moves down, does not grow.
    assert_eq!(shift(&m, Axis::Rows, 1, 2, true), vec![range(3, 1, 5, 3)]);
    // Before it → moves.
    assert_eq!(shift(&m, Axis::Rows, 0, 1, true), vec![range(2, 1, 4, 3)]);
    // Inside (after the first row, up to the last) → grows.
    assert_eq!(shift(&m, Axis::Rows, 2, 2, true), vec![range(1, 1, 5, 3)]);
    assert_eq!(shift(&m, Axis::Rows, 3, 1, true), vec![range(1, 1, 4, 3)]);
    // Just after its last row → unchanged.
    assert_eq!(shift(&m, Axis::Rows, 4, 5, true), vec![b2d4()]);
}

#[test]
fn shift_delete_rows_shrinks_moves_and_removes() {
    let m = vec![range(1, 1, 5, 3)];
    // Rows 2–4 (1..=3) out of B2:D6 → B2:D3.
    assert_eq!(shift(&m, Axis::Rows, 1, 3, false), vec![range(1, 1, 2, 3)]);
    // Above it → moves up.
    assert_eq!(shift(&m, Axis::Rows, 0, 1, false), vec![range(0, 1, 4, 3)]);
    // Crossing its top → starts at the delete, shrunk.
    assert_eq!(shift(&m, Axis::Rows, 0, 3, false), vec![range(0, 1, 2, 3)]);
    // Below it → unchanged.
    assert_eq!(shift(&m, Axis::Rows, 6, 3, false), m);
    // All its rows → removed.
    assert!(shift(&m, Axis::Rows, 0, 9, false).is_empty());
    // Leaving one cell → removed.
    let tall = vec![range(1, 1, 3, 1)];
    assert!(shift(&tall, Axis::Rows, 2, 2, false).is_empty());
}

#[test]
fn shift_columns_same_four_cases() {
    let m = vec![b2d4()];
    assert_eq!(shift(&m, Axis::Cols, 1, 2, true), vec![range(1, 3, 3, 5)]);
    assert_eq!(shift(&m, Axis::Cols, 2, 2, true), vec![range(1, 1, 3, 5)]);
    assert_eq!(shift(&m, Axis::Cols, 4, 1, true), vec![b2d4()]);
    assert!(shift(&m, Axis::Cols, 1, 3, false).is_empty());
    let wide = vec![range(1, 1, 1, 3)];
    assert!(shift(&wide, Axis::Cols, 2, 2, false).is_empty());
}

#[test]
fn shift_insert_between_two_adjacent_merges() {
    let m = vec![range(1, 1, 2, 3), range(3, 1, 4, 3)];
    assert_eq!(
        shift(&m, Axis::Rows, 3, 2, true),
        vec![range(1, 1, 2, 3), range(5, 1, 6, 3)]
    );
}

// ── wired into insert / delete ops ───────────────────────────────────────────

#[test]
fn review_focus_3_insert_through_then_delete_then_undo_twice() {
    let mut g = merged_b2d4();
    let start = content_hash(&g);
    let a = run(&mut g, &[ins_rows(2, 2)]).unwrap();
    assert_eq!(g.merges, vec![range(1, 1, 5, 3)], "B2:D6");
    assert!(a.merges.contains("t1"));
    let after_insert = content_hash(&g);
    let b = run(&mut g, &[del_rows(1, 3)]).unwrap();
    assert_eq!(g.merges, vec![range(1, 1, 2, 3)], "B2:D3");
    assert_eq!(input(&g, 1, 1), "", "B2's row was deleted");
    undo(&mut g, b);
    assert_eq!(g.merges, vec![range(1, 1, 5, 3)]);
    assert_eq!(content_hash(&g), after_insert);
    undo(&mut g, a);
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(input(&g, 1, 1), "v");
    assert_eq!(content_hash(&g), start);
}

#[test]
fn insert_at_the_first_row_moves_the_merge_with_its_value() {
    let mut g = merged_b2d4();
    let start = content_hash(&g);
    let a = run(&mut g, &[ins_rows(1, 1)]).unwrap();
    assert_eq!(g.merges, vec![range(2, 1, 4, 3)]);
    assert_eq!(input(&g, 2, 1), "v");
    undo(&mut g, a);
    assert_eq!(content_hash(&g), start);
}

#[test]
fn insert_just_after_the_last_row_leaves_it() {
    let mut g = merged_b2d4();
    let a = run(&mut g, &[ins_rows(4, 3)]).unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert!(!a.merges.contains("t1"), "merges did not change");
}

#[test]
fn delete_all_its_rows_removes_it_and_undo_brings_it_back_with_its_value() {
    let mut g = merged_b2d4();
    let start = content_hash(&g);
    let a = run(&mut g, &[del_rows(0, 5)]).unwrap();
    assert!(g.merges.is_empty());
    assert!(a.merges.contains("t1"));
    undo(&mut g, a);
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(input(&g, 1, 1), "v");
    assert_eq!(content_hash(&g), start);
}

#[test]
fn delete_leaving_one_cell_removes_it_and_undo_restores_it() {
    let mut g = Grid {
        merges: vec![range(1, 1, 2, 1)],
        ..Grid::default()
    };
    put(&mut g, 1, 1, "v");
    let start = content_hash(&g);
    let a = run(&mut g, &[del_rows(2, 1)]).unwrap();
    assert!(g.merges.is_empty());
    assert_eq!(input(&g, 1, 1), "v");
    undo(&mut g, a);
    assert_eq!(g.merges, vec![range(1, 1, 2, 1)]);
    assert_eq!(content_hash(&g), start);
}

#[test]
fn columns_insert_inside_grows_delete_all_removes_and_undo() {
    let mut g = merged_b2d4();
    let start = content_hash(&g);
    let a = run(&mut g, &[ins_cols(2, 2)]).unwrap();
    assert_eq!(g.merges, vec![range(1, 1, 3, 5)]);
    let b = run(&mut g, &[del_cols(1, 5)]).unwrap();
    assert!(g.merges.is_empty());
    undo(&mut g, b);
    undo(&mut g, a);
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(content_hash(&g), start);
}

#[test]
fn columns_insert_at_first_and_after_last_and_delete_leaving_one_cell() {
    let mut g = merged_b2d4();
    run(&mut g, &[ins_cols(1, 1)]).unwrap();
    assert_eq!(g.merges, vec![range(1, 2, 3, 4)]);
    run(&mut g, &[ins_cols(5, 1)]).unwrap();
    assert_eq!(g.merges, vec![range(1, 2, 3, 4)]);
    let mut w = Grid {
        merges: vec![range(1, 1, 1, 2)],
        ..Grid::default()
    };
    let start = content_hash(&w);
    let a = run(&mut w, &[del_cols(2, 1)]).unwrap();
    assert!(w.merges.is_empty());
    undo(&mut w, a);
    assert_eq!(content_hash(&w), start);
}

#[test]
fn delete_at_the_last_row_of_the_sheet() {
    let last = MAX_ROWS - 1;
    let mut g = Grid {
        merges: vec![range(last - 1, 0, last, 1)],
        ..Grid::default()
    };
    let start = content_hash(&g);
    let a = run(&mut g, &[del_rows(last, 1)]).unwrap();
    assert_eq!(g.merges, vec![range(last - 1, 0, last - 1, 1)]);
    undo(&mut g, a);
    assert_eq!(g.merges, vec![range(last - 1, 0, last, 1)]);
    assert_eq!(content_hash(&g), start);
}

#[test]
fn undo_of_a_delete_that_removed_three_merges_restores_all_three_sorted() {
    let mut g = Grid {
        merges: vec![range(1, 0, 2, 0), range(1, 2, 3, 3), range(2, 5, 2, 6)],
        ..Grid::default()
    };
    put(&mut g, 1, 0, "a");
    put(&mut g, 1, 2, "b");
    put(&mut g, 2, 5, "c");
    let start = content_hash(&g);
    let a = run(&mut g, &[del_rows(1, 3)]).unwrap();
    assert!(g.merges.is_empty());
    undo(&mut g, a);
    assert_eq!(
        g.merges,
        vec![range(1, 0, 2, 0), range(1, 2, 3, 3), range(2, 5, 2, 6)]
    );
    assert_eq!(content_hash(&g), start);
}

#[test]
fn insert_that_would_push_a_merge_past_the_last_column_is_refused() {
    let last = MAX_COLS - 1;
    let mut g = Grid {
        merges: vec![range(0, last - 1, 1, last)],
        ..Grid::default()
    };
    let start = content_hash(&g);
    let err = run(&mut g, &[ins_cols(0, 1)]).unwrap_err();
    assert!(matches!(err, OpFailure::Invalid { .. }), "{err:?}");
    assert_eq!(content_hash(&g), start, "nothing changed");
}

#[test]
fn merge_then_insert_in_one_batch_and_undo() {
    let mut g = Grid::default();
    put(&mut g, 0, 0, "x");
    let start = content_hash(&g);
    let a = run(
        &mut g,
        &[
            CellOp::Merge {
                tab: None,
                range: range(0, 0, 1, 1),
                mode: MergeMode::All,
            },
            ins_rows(1, 1),
        ],
    )
    .unwrap();
    assert_eq!(g.merges, vec![range(0, 0, 2, 1)]);
    undo(&mut g, a);
    assert_eq!(content_hash(&g), start);
}
