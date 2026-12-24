//! G7a T4 — writes, copy, move and fill around merged areas (plan
//! 2026-12-24-r5-sheets-g7a-format-plan.md §T4, Review Focus 4).

mod g7a_common;

use std::collections::{BTreeMap, BTreeSet};

use axum::http::StatusCode;
use egret_sheets::sheet::content::{hash, Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::ops::{apply, Applied, OpFailure};
use egret_sheets::{CellAddr, CellOp, CellRange, CellSource, CopyMode, MergeMode};
use serde_json::json;

use g7a_common::{etag_of, fixture, get, one_sheet_workbook, ops};

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn b2d4() -> CellRange {
    range(1, 1, 3, 3)
}

fn run(grid: &mut Grid, ops: &[CellOp]) -> Result<Applied, OpFailure> {
    let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::from([("t1".to_string(), grid)]);
    apply(&mut grids, &BTreeSet::new(), "t1", ops)
}

fn run2(t1: &mut Grid, t2: &mut Grid, ops: &[CellOp]) -> Result<Applied, OpFailure> {
    let mut grids: BTreeMap<String, &mut Grid> =
        BTreeMap::from([("t1".to_string(), t1), ("t2".to_string(), t2)]);
    apply(&mut grids, &BTreeSet::new(), "t1", ops)
}

fn merge(r: CellRange) -> CellOp {
    CellOp::Merge {
        tab: None,
        range: r,
        mode: MergeMode::All,
    }
}

fn copy(tab: &str, src: CellRange, dst: CellRange, mode: CopyMode) -> CellOp {
    CellOp::Copy {
        tab: None,
        src: CellSource {
            tab: tab.into(),
            range: src,
        },
        dst,
        mode,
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

fn h(g: &Grid) -> [u8; 32] {
    hash(&g.to_content())
}

/// B2:D4 merged, B2 = "v".
fn merged() -> Grid {
    let mut g = Grid::default();
    put(&mut g, 1, 1, "v");
    run(&mut g, &[merge(b2d4())]).unwrap();
    g
}

fn hidden_c3() -> OpFailure {
    OpFailure::Merged {
        index: 0,
        reason: "C3 is inside the merged area B2:D4. Type in B2 instead.".into(),
    }
}

// ── writes into hidden cells ─────────────────────────────────────────────────

#[test]
fn set_and_set_range_into_a_hidden_cell_are_refused() {
    let mut g = merged();
    let before = h(&g);
    let set = CellOp::Set {
        tab: None,
        r: 2,
        c: 2,
        input: "x".into(),
    };
    assert_eq!(run(&mut g, &[set]).unwrap_err(), hidden_c3());
    let mut g = merged();
    let sr = CellOp::SetRange {
        tab: None,
        r: 2,
        c: 2,
        inputs: vec![vec!["x".into()]],
        from_data_tab: None,
    };
    assert_eq!(run(&mut g, &[sr]).unwrap_err(), hidden_c3());
    assert_eq!(h(&g), before);
}

#[test]
fn an_empty_input_landing_on_a_hidden_cell_is_fine() {
    let mut g = merged();
    let sr = CellOp::SetRange {
        tab: None,
        r: 2,
        c: 1,
        inputs: vec![vec![String::new(), String::new(), "ok".into()]],
        from_data_tab: None,
    };
    // C3 and B3 are hidden but get "", D3 is hidden too … so only empties on hidden cells.
    let e = run(&mut g, &[sr]).unwrap_err();
    assert!(matches!(e, OpFailure::Merged { .. }), "D3 is hidden: {e:?}");
    let mut g = merged();
    let sr = CellOp::SetRange {
        tab: None,
        r: 2,
        c: 2,
        inputs: vec![vec![String::new(), String::new(), "ok".into()]],
        from_data_tab: None,
    };
    run(&mut g, &[sr]).unwrap();
    assert_eq!(input(&g, 2, 4), "ok", "E3 is outside the merge");
    assert_eq!(input(&g, 2, 2), "");
}

#[test]
fn set_all_over_a_merge_writes_only_the_anchor() {
    let mut g = merged();
    run(
        &mut g,
        &[CellOp::SetAll {
            tab: None,
            range: range(0, 0, 4, 4),
            input: "1".into(),
        }],
    )
    .unwrap();
    assert_eq!(input(&g, 0, 0), "1");
    assert_eq!(input(&g, 1, 1), "1", "the anchor");
    assert_eq!(input(&g, 2, 2), "", "hidden cells are skipped");
    assert_eq!(input(&g, 3, 3), "");
    assert_eq!(input(&g, 4, 4), "1");
}

// ── copy ─────────────────────────────────────────────────────────────────────

#[test]
fn copy_all_of_a_merged_area_recreates_the_merge_and_undo_removes_it() {
    let mut g = merged();
    let start = h(&g);
    let a = run(
        &mut g,
        &[copy("t1", b2d4(), range(1, 5, 1, 5), CopyMode::All)],
    )
    .unwrap();
    assert_eq!(g.merges, vec![b2d4(), range(1, 5, 3, 7)]);
    assert_eq!(input(&g, 1, 5), "v");
    assert!(a.merges.contains("t1"));
    run(&mut g, &a.inverse).unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(h(&g), start);
}

#[test]
fn copy_to_twice_the_source_repeats_the_merge_twice() {
    let mut g = merged();
    run(
        &mut g,
        &[copy("t1", b2d4(), range(1, 5, 6, 7), CopyMode::All)],
    )
    .unwrap();
    assert_eq!(g.merges, vec![b2d4(), range(1, 5, 3, 7), range(4, 5, 6, 7)]);
}

#[test]
fn copy_formats_paints_styles_and_the_merge_and_keeps_inputs() {
    let mut g = Grid::default();
    put(&mut g, 1, 1, "src");
    g.cells.get_mut(&(1, 1)).unwrap().style = StyleAttrs {
        b: true,
        ..StyleAttrs::default()
    };
    run(&mut g, &[merge(b2d4())]).unwrap();
    put(&mut g, 1, 5, "keep");
    put(&mut g, 4, 5, "below");
    let start = h(&g);
    let a = run(
        &mut g,
        &[copy("t1", b2d4(), range(1, 5, 1, 5), CopyMode::Formats)],
    )
    .unwrap();
    assert_eq!(g.merges, vec![b2d4(), range(1, 5, 3, 7)]);
    assert_eq!(input(&g, 1, 5), "keep", "inputs are not copied");
    assert!(g.cells[&(1, 5)].style.b, "the style is");
    assert_eq!(input(&g, 4, 5), "below");
    run(&mut g, &a.inverse).unwrap();
    assert_eq!(h(&g), start);
}

#[test]
fn copy_values_ignores_merges() {
    let mut g = merged();
    run(
        &mut g,
        &[copy("t1", b2d4(), range(1, 5, 1, 5), CopyMode::Values)],
    )
    .unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(input(&g, 1, 5), "v");
}

#[test]
fn copy_onto_a_merge_of_the_same_shape_replaces_it() {
    let mut g = merged();
    run(&mut g, &[merge(range(1, 5, 3, 7))]).unwrap();
    run(
        &mut g,
        &[copy("t1", b2d4(), range(1, 5, 1, 5), CopyMode::All)],
    )
    .unwrap();
    assert_eq!(g.merges, vec![b2d4(), range(1, 5, 3, 7)]);
}

#[test]
fn copy_whose_destination_cuts_through_a_merge_is_refused() {
    let mut g = merged();
    run(&mut g, &[merge(range(2, 6, 5, 8))]).unwrap();
    let e = run(
        &mut g,
        &[copy("t1", b2d4(), range(1, 5, 1, 5), CopyMode::All)],
    )
    .unwrap_err();
    assert_eq!(
        e,
        OpFailure::Merged {
            index: 0,
            reason: "You can't paste across part of a merged area (G3:I6).".into()
        }
    );
}

#[test]
fn copy_values_onto_a_hidden_cell_is_refused() {
    let mut g = merged();
    put(&mut g, 10, 0, "x");
    let e = run(
        &mut g,
        &[copy(
            "t1",
            range(10, 0, 10, 0),
            range(2, 2, 2, 2),
            CopyMode::Values,
        )],
    )
    .unwrap_err();
    assert_eq!(e, hidden_c3());
}

#[test]
fn cross_tab_copy_carries_merges_to_the_destination_tab() {
    let mut t1 = Grid::default();
    let mut t2 = merged();
    let a = run2(
        &mut t1,
        &mut t2,
        &[copy("t2", b2d4(), range(1, 5, 1, 5), CopyMode::All)],
    )
    .unwrap();
    assert_eq!(t1.merges, vec![range(1, 5, 3, 7)]);
    assert_eq!(t2.merges, vec![b2d4()]);
    assert_eq!(a.merges, BTreeSet::from(["t1".to_string()]));
}

// ── move ─────────────────────────────────────────────────────────────────────

#[test]
fn move_carries_the_merge_and_its_value_and_undo_moves_them_back() {
    let mut g = merged();
    let start = h(&g);
    let a = run(
        &mut g,
        &[CellOp::Move {
            tab: None,
            src: CellSource {
                tab: "t1".into(),
                range: b2d4(),
            },
            dst: CellAddr { r: 9, c: 5 },
        }],
    )
    .unwrap();
    assert_eq!(g.merges, vec![range(9, 5, 11, 7)]);
    assert_eq!(input(&g, 9, 5), "v");
    assert_eq!(input(&g, 1, 1), "");
    run(&mut g, &a.inverse).unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(h(&g), start);
}

#[test]
fn move_whose_destination_cuts_through_a_merge_is_refused() {
    let mut g = merged();
    run(&mut g, &[merge(range(10, 6, 12, 9))]).unwrap();
    let e = run(
        &mut g,
        &[CellOp::Move {
            tab: None,
            src: CellSource {
                tab: "t1".into(),
                range: b2d4(),
            },
            dst: CellAddr { r: 9, c: 5 },
        }],
    )
    .unwrap_err();
    assert!(matches!(e, OpFailure::Merged { .. }), "{e:?}");
}

// ── fill ─────────────────────────────────────────────────────────────────────

#[test]
fn fill_down_across_a_merge_is_refused() {
    let mut g = Grid::default();
    put(&mut g, 0, 0, "1");
    run(&mut g, &[merge(range(2, 0, 3, 1))]).unwrap();
    let e = run(
        &mut g,
        &[CellOp::Fill {
            tab: None,
            src: range(0, 0, 0, 0),
            dst: range(0, 0, 9, 0),
            series: false,
        }],
    )
    .unwrap_err();
    assert_eq!(
        e,
        OpFailure::Merged {
            index: 0,
            reason: "You can't fill across part of a merged area (A3:B4).".into()
        }
    );
}

#[test]
fn fill_into_a_hidden_cell_of_a_merge_inside_the_destination_is_refused() {
    let mut g = Grid::default();
    put(&mut g, 0, 0, "1");
    run(&mut g, &[merge(range(2, 0, 3, 0))]).unwrap();
    let e = run(
        &mut g,
        &[CellOp::Fill {
            tab: None,
            src: range(0, 0, 0, 0),
            dst: range(0, 0, 9, 0),
            series: false,
        }],
    )
    .unwrap_err();
    assert_eq!(
        e,
        OpFailure::Merged {
            index: 0,
            reason: "A4 is inside the merged area A3:A4. Type in A3 instead.".into()
        }
    );
}

// ── route (Review Focus 4) ───────────────────────────────────────────────────

#[tokio::test]
async fn review_focus_4_paste_into_a_hidden_cell_is_400_and_nothing_is_written() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, hd, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "merge", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 }, "mode": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let etag = etag_of(&hd);
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "set_range", "r": 2, "c": 2, "inputs": [["pasted"]] }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "merged_cell", "{b}");
    assert_eq!(
        b["details"]["reason"], "C3 is inside the merged area B2:D4. Type in B2 instead.",
        "{b}"
    );
    assert_eq!(get(&f, id).await.1, etag, "rev unchanged");
}
