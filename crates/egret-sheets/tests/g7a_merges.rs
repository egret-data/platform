//! G7a T3 — merge and unmerge with inverses (plan 2026-12-24-r5-sheets-g7a-format-plan.md §T3,
//! Review Focus 2, QA T1 review #4).

mod g7a_common;

use std::collections::{BTreeMap, BTreeSet};

use axum::http::StatusCode;
use egret_sheets::sheet::content::{hash, Grid, GridCell};
use egret_sheets::sheet::merges::{areas, hidden_owner, partial_overlap, MAX_MERGES};
use egret_sheets::sheet::ops::{apply, apply_in, Applied, Env, ObjectMap, OpFailure};
use egret_sheets::{CellOp, CellRange, MergeMode};
use serde_json::{json, Value};

use g7a_common::{etag_of, fixture, get, one_sheet_workbook, ops};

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

fn merge(r: CellRange, mode: MergeMode) -> CellOp {
    CellOp::Merge {
        tab: None,
        range: r,
        mode,
    }
}

fn unmerge(r: CellRange) -> CellOp {
    CellOp::Unmerge {
        tab: None,
        range: r,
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

/// B2, C3 and D4 hold values (Review Focus 2).
fn diagonal() -> Grid {
    let mut g = Grid::default();
    put(&mut g, 1, 1, "1");
    put(&mut g, 2, 2, "2");
    put(&mut g, 3, 3, "3");
    g
}

// ── pure helpers ─────────────────────────────────────────────────────────────

#[test]
fn areas_all_horizontal_vertical_and_one_cell_areas_skipped() {
    assert_eq!(areas(&b2d4(), MergeMode::All), vec![b2d4()]);
    assert_eq!(
        areas(&b2d4(), MergeMode::Horizontal),
        vec![range(1, 1, 1, 3), range(2, 1, 2, 3), range(3, 1, 3, 3)]
    );
    assert_eq!(
        areas(&b2d4(), MergeMode::Vertical),
        vec![range(1, 1, 3, 1), range(1, 2, 3, 2), range(1, 3, 3, 3)]
    );
    assert!(areas(&range(1, 1, 1, 3), MergeMode::Vertical).is_empty());
    assert!(areas(&range(1, 1, 3, 1), MergeMode::Horizontal).is_empty());
    assert!(areas(&range(4, 4, 4, 4), MergeMode::All).is_empty());
}

#[test]
fn partial_overlap_and_hidden_owner() {
    let merges = vec![range(1, 1, 2, 2), range(5, 5, 6, 6)];
    // Fully inside → not partial; crossing → partial; apart → none.
    assert_eq!(partial_overlap(&merges, &range(0, 0, 3, 3)), None);
    assert_eq!(
        partial_overlap(&merges, &range(2, 2, 4, 4)),
        Some(&range(1, 1, 2, 2))
    );
    assert_eq!(partial_overlap(&merges, &range(3, 3, 4, 4)), None);
    assert_eq!(
        hidden_owner(&merges, 1, 1),
        None,
        "the anchor is not hidden"
    );
    assert_eq!(hidden_owner(&merges, 2, 2), Some(range(1, 1, 2, 2)));
    assert_eq!(hidden_owner(&merges, 1, 2), Some(range(1, 1, 2, 2)));
    assert_eq!(hidden_owner(&merges, 3, 3), None);
}

// ── merge / unmerge ops ──────────────────────────────────────────────────────

#[test]
fn review_focus_2_merge_clears_hidden_inputs_and_undo_restores_the_hash() {
    let mut g = diagonal();
    let start = content_hash(&g);
    let a = run(&mut g, &[merge(b2d4(), MergeMode::All)]).unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(input(&g, 1, 1), "1", "the top-left input is kept");
    assert_eq!(input(&g, 2, 2), "");
    assert_eq!(input(&g, 3, 3), "");
    let touched = &a.touched["t1"];
    assert!(
        touched.contains(&(2, 2)) && touched.contains(&(3, 3)),
        "{touched:?}"
    );
    assert!(a.merges.contains("t1"), "the tab's merges changed");
    run(&mut g, &a.inverse).unwrap();
    assert!(g.merges.is_empty());
    assert_eq!(input(&g, 2, 2), "2");
    assert_eq!(input(&g, 3, 3), "3");
    assert_eq!(content_hash(&g), start);
}

#[test]
fn horizontal_on_b2_d4_makes_three_row_merges() {
    let mut g = Grid::default();
    run(&mut g, &[merge(b2d4(), MergeMode::Horizontal)]).unwrap();
    assert_eq!(
        g.merges,
        vec![range(1, 1, 1, 3), range(2, 1, 2, 3), range(3, 1, 3, 3)]
    );
}

#[test]
fn vertical_on_a_single_row_has_nothing_to_merge() {
    let mut g = Grid::default();
    let e = run(&mut g, &[merge(range(1, 1, 1, 3), MergeMode::Vertical)]).unwrap_err();
    assert_eq!(
        e,
        OpFailure::Invalid {
            index: 0,
            reason: "Select at least two cells to merge.".into()
        }
    );
}

#[test]
fn merge_across_part_of_a_merged_area_is_refused_naming_it() {
    let mut g = Grid::default();
    run(&mut g, &[merge(range(1, 1, 2, 2), MergeMode::All)]).unwrap();
    let e = run(&mut g, &[merge(range(2, 2, 4, 4), MergeMode::All)]).unwrap_err();
    assert_eq!(
        e,
        OpFailure::Merged {
            index: 0,
            reason: "You can't merge across part of a merged area (B2:C3).".into()
        }
    );
    assert_eq!(g.merges, vec![range(1, 1, 2, 2)]);
}

#[test]
fn merge_replacing_an_inner_merge_then_undo_brings_the_inner_merge_back() {
    let mut g = diagonal();
    run(&mut g, &[merge(range(2, 2, 3, 3), MergeMode::All)]).unwrap();
    let before = content_hash(&g);
    let a = run(&mut g, &[merge(range(1, 1, 4, 4), MergeMode::All)]).unwrap();
    assert_eq!(g.merges, vec![range(1, 1, 4, 4)]);
    run(&mut g, &a.inverse).unwrap();
    assert_eq!(g.merges, vec![range(2, 2, 3, 3)]);
    assert_eq!(content_hash(&g), before);
}

#[test]
fn unmerge_touching_one_cell_removes_the_whole_area_and_undo_restores_it() {
    let mut g = Grid::default();
    run(&mut g, &[merge(b2d4(), MergeMode::All)]).unwrap();
    let before = content_hash(&g);
    let a = run(&mut g, &[unmerge(range(3, 3, 5, 5))]).unwrap();
    assert!(g.merges.is_empty());
    assert!(a.merges.contains("t1"));
    run(&mut g, &a.inverse).unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert_eq!(content_hash(&g), before);
}

#[test]
fn unmerge_of_a_range_without_merges_changes_nothing() {
    let mut g = Grid::default();
    run(&mut g, &[merge(b2d4(), MergeMode::All)]).unwrap();
    let a = run(&mut g, &[unmerge(range(6, 6, 8, 8))]).unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert!(!a.merges.contains("t1"));
}

#[test]
fn merge_over_a_connected_object_footprint_is_409_naming_it() {
    let mut g = Grid::default();
    let names = BTreeMap::from([("t1".to_string(), "Sheet1".to_string())]);
    let values = BTreeMap::new();
    let footprints = BTreeMap::from([(
        "t1".to_string(),
        vec![("Orders".to_string(), range(0, 0, 16, 5))],
    )]);
    let data_tabs = BTreeSet::new();
    let env = Env {
        data_tabs: &data_tabs,
        names: &names,
        values: &values,
        max_rows: 100_000,
        footprints: &footprints,
        pivots: egret_sheets::sheet::pivot_ops::Pivots::none(),
    };
    let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::from([("t1".to_string(), &mut g)]);
    let e = apply_in(
        &mut grids,
        &env,
        "t1",
        &[merge(range(5, 4, 20, 8), MergeMode::All)],
        &mut ObjectMap::new(),
    )
    .unwrap_err();
    match e {
        OpFailure::ObjectOverlap {
            index,
            object,
            reason,
        } => {
            assert_eq!(index, 0);
            assert_eq!(object.as_deref(), Some("Orders"));
            assert!(reason.contains("Orders"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    // Outside the footprint merges fine.
    run(&mut g, &[merge(range(20, 0, 21, 1), MergeMode::All)]).unwrap();
    let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::from([("t1".to_string(), &mut g)]);
    apply_in(
        &mut grids,
        &env,
        "t1",
        &[merge(range(30, 0, 31, 1), MergeMode::All)],
        &mut ObjectMap::new(),
    )
    .unwrap();
}

#[test]
fn merge_of_an_empty_range_is_ok() {
    let mut g = Grid::default();
    let a = run(&mut g, &[merge(b2d4(), MergeMode::All)]).unwrap();
    assert_eq!(g.merges, vec![b2d4()]);
    assert!(g.cells.is_empty());
    assert!(a.touched.is_empty() || a.touched["t1"].is_empty());
}

#[test]
fn the_10_001st_merge_is_refused() {
    let mut g = Grid {
        merges: (0..MAX_MERGES as u32).map(|r| range(r, 0, r, 1)).collect(),
        ..Grid::default()
    };
    let e = run(&mut g, &[merge(range(0, 5, 0, 6), MergeMode::All)]).unwrap_err();
    assert_eq!(
        e,
        OpFailure::Invalid {
            index: 0,
            reason: "A sheet tab can hold at most 10,000 merged areas.".into()
        }
    );
    // Replacing one keeps the count: allowed.
    run(&mut g, &[merge(range(0, 0, 0, 2), MergeMode::All)]).unwrap();
    assert_eq!(g.merges.len(), MAX_MERGES);
}

#[test]
fn merge_a1_to_zz1_is_ok() {
    let mut g = Grid::default();
    run(&mut g, &[merge(range(0, 0, 0, 701), MergeMode::All)]).unwrap();
    assert_eq!(g.merges, vec![range(0, 0, 0, 701)]);
}

#[test]
fn merges_are_sorted_in_stored_content_whatever_the_op_order() {
    let (a, b) = (range(5, 5, 6, 6), range(1, 1, 2, 2));
    let mut g1 = Grid::default();
    run(
        &mut g1,
        &[merge(a, MergeMode::All), merge(b, MergeMode::All)],
    )
    .unwrap();
    let mut g2 = Grid::default();
    run(
        &mut g2,
        &[merge(b, MergeMode::All), merge(a, MergeMode::All)],
    )
    .unwrap();
    assert_eq!(content_hash(&g1), content_hash(&g2));
    assert_eq!(g1.to_content().merges, vec![[1, 1, 2, 2], [5, 5, 6, 6]]);
}

#[test]
fn to_content_keeps_merges_and_from_content_reads_them_back() {
    // QA T1 review #4: `to_content` wrote `merges: []`, so a save lost them.
    let mut g = diagonal();
    g.merges = vec![range(5, 5, 6, 6), b2d4()];
    let c = g.to_content();
    assert_eq!(c.merges, vec![[1, 1, 3, 3], [5, 5, 6, 6]]);
    let back = Grid::from_content(&c).unwrap();
    assert_eq!(back.merges, vec![b2d4(), range(5, 5, 6, 6)]);
    assert_eq!(hash(&back.to_content()), hash(&c));
}

#[test]
fn from_content_drops_one_cell_merges_and_refuses_ones_outside_the_sheet() {
    let mut c = Grid::default().to_content();
    c.merges = vec![[1, 1, 1, 1], [2, 2, 3, 3]];
    assert_eq!(
        Grid::from_content(&c).unwrap().merges,
        vec![range(2, 2, 3, 3)]
    );
    c.merges = vec![[3, 3, 2, 2]];
    assert!(Grid::from_content(&c).is_err(), "an inverted merge");
    c.merges = vec![[0, 0, 0, 702]];
    assert!(Grid::from_content(&c).is_err(), "past the last column");
}

#[test]
fn a_merge_extends_the_used_extent() {
    let mut g = Grid::default();
    run(&mut g, &[merge(range(1500, 30, 1501, 31), MergeMode::All)]).unwrap();
    assert_eq!(g.extent(), (1502, 32));
}

// ── route ────────────────────────────────────────────────────────────────────

fn content_of(doc: &Value) -> String {
    doc["doc"]["tabs"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn cell(changed: &Value, r: u64, c: u64) -> Option<&Value> {
    changed
        .as_array()?
        .iter()
        .find(|x| x["r"] == r && x["c"] == c)
}

#[tokio::test]
async fn review_focus_2_at_the_route_formula_reads_empty_and_undo_restores_it() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, h, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([
            { "op": "set", "r": 1, "c": 1, "input": "1" },
            { "op": "set", "r": 2, "c": 2, "input": "2" },
            { "op": "set", "r": 3, "c": 3, "input": "3" },
            { "op": "set", "r": 0, "c": 0, "input": "=C3" }
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let a1_before = cell(&b["changed"], 0, 0).expect("A1").clone();
    let start = content_of(&get(&f, id).await.0);

    let (s, h, b) = ops(
        &f,
        id,
        "s1",
        &etag_of(&h),
        json!([{ "op": "merge", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 }, "mode": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["merges"],
        json!([{ "tab": "s1", "ranges": [{ "r0": 1, "c0": 1, "r1": 3, "c1": 3 }] }]),
        "{b}"
    );
    assert!(cell(&b["changed"], 2, 2).is_some(), "C3 is listed: {b}");
    assert!(cell(&b["changed"], 3, 3).is_some(), "D4 is listed: {b}");
    let a1 = cell(&b["changed"], 0, 0).expect("A1 recomputed");
    assert_ne!(a1["v"], a1_before["v"], "=C3 no longer reads 2: {b}");

    let (s, _, b) = ops(&f, id, "s1", &etag_of(&h), b["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["merges"], json!([{ "tab": "s1", "ranges": [] }]), "{b}");
    assert_eq!(cell(&b["changed"], 0, 0).expect("A1")["v"], a1_before["v"]);
    assert_eq!(content_of(&get(&f, id).await.0), start);
}

#[tokio::test]
async fn partial_overlap_at_the_route_is_400_merged_cell_and_nothing_is_written() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, h, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "merge", "range": { "r0": 1, "c0": 1, "r1": 2, "c1": 2 }, "mode": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let etag = etag_of(&h);
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "merge", "range": { "r0": 2, "c0": 2, "r1": 4, "c1": 4 }, "mode": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "merged_cell", "{b}");
    assert_eq!(b["details"]["index"], 0, "{b}");
    assert_eq!(
        b["details"]["reason"], "You can't merge across part of a merged area (B2:C3).",
        "{b}"
    );
    assert_eq!(get(&f, id).await.1, etag, "nothing was written");
}

#[tokio::test]
async fn a_viewer_snapshot_has_the_merges() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "merge", "range": { "r0": 1, "c0": 1, "r1": 3, "c1": 3 }, "mode": "horizontal" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, snap) = g7a_common::open(&f, &f.viewer_tok, id, "s1").await;
    assert_eq!(s, StatusCode::OK, "{snap}");
    assert_eq!(
        snap["sheet"]["merges"],
        json!([
            { "r0": 1, "c0": 1, "r1": 1, "c1": 3 },
            { "r0": 2, "c0": 1, "r1": 2, "c1": 3 },
            { "r0": 3, "c0": 1, "r1": 3, "c1": 3 }
        ]),
        "{snap}"
    );
}

#[tokio::test]
async fn ops_that_do_not_touch_merges_send_no_merges_key() {
    let f = fixture().await;
    let (id, etag) = one_sheet_workbook(&f).await;
    let (s, _, b) = ops(
        &f,
        id,
        "s1",
        &etag,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "x" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b.get("merges").is_none(), "{b}");
}
