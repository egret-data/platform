//! The cells a chart reads follow inserted, deleted and moved rows and columns as a formula over
//! the same cells does, and undo gives back exactly the old range (co-editing plan
//! 2026-12-28-r5-sheets-coedit-plan.md, open point 4). Pure: no database.

mod g5_common;

use egret_sheets::sheet::content::GridCell;
use egret_sheets::sheet::ops::OpFailure;
use egret_sheets::sheet::pivot_ops::Pivots;
use g5_common::*;
use serde_json::{json, Value};

type Cells = [u32; 4];
/// B3:D6.
const START: Cells = [2, 1, 5, 3];

fn lines(op: &str, at: u32, count: u32) -> Value {
    json!({ "op": op, "at": at, "count": count })
}

/// `chart` reading `r` of `tab`.
fn reads(mut chart: Value, tab: &str, [r0, c0, r1, c1]: Cells) -> Value {
    let range = json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 });
    chart["viz"]["source"] = json!({ "range": { "tab": tab, "headers": true, "range": range } });
    chart
}

/// The sheet and the cells the chart `id` reads, `None` when they are gone.
fn source(w: &World, id: &str) -> (String, Option<Cells>) {
    let s = w.object(id)["viz"]["source"]["range"].clone();
    let at = |k: &str| s["range"][k].as_u64().unwrap() as u32;
    let cells = [at("r0"), at("c0"), at("r1"), at("c1")];
    let gone = s["gone"] == json!(true);
    (s["tab"].as_str().unwrap().into(), (!gone).then_some(cells))
}

/// What a formula over B3:D6 of `s1` reads after the same op: the oracle.
fn formula(op: &Value) -> Option<Cells> {
    let mut w = World::with(&[], &[]);
    let input = "='Sheet 1'!B3:D6".to_string();
    w.g2.cells.insert(
        (0, 0),
        GridCell {
            input,
            style: Default::default(),
        },
    );
    w.run(json!([op]));
    let now = &w.g2.cells[&(0, 0)].input;
    if now.contains("#REF!") {
        return None;
    }
    let (_, r) = egret_sheets::sheet::shift::refs(now).remove(0);
    Some([r.r0, r.c0, r.r1, r.c1])
}

/// Each op alone, with undo and redo: the chart reads what is written here and what a formula does.
#[track_caller]
fn each(cases: Vec<(Value, Option<Cells>)>) {
    for (op, want) in cases {
        let mut w = World::with(&[], &[reads(chart("a"), "s1", START)]);
        w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(source(&w, "a"), ("s1".into(), want), "{op}");
        assert_eq!(formula(&op), want, "a formula, {op}");
    }
}

#[test]
fn lines_inserted_before_the_range_move_it() {
    each(vec![
        (lines("insert_rows", 0, 2), Some([4, 1, 7, 3])),
        (lines("insert_rows", 2, 1), Some([3, 1, 6, 3])),
        (lines("insert_cols", 1, 3), Some([2, 4, 5, 6])),
    ]);
}

#[test]
fn lines_inserted_inside_the_range_grow_it() {
    each(vec![
        (lines("insert_rows", 3, 2), Some([2, 1, 7, 3])),
        (lines("insert_rows", 5, 1), Some([2, 1, 6, 3])),
        (lines("insert_cols", 2, 1), Some([2, 1, 5, 4])),
    ]);
}

#[test]
fn lines_inserted_after_the_range_leave_it() {
    each(vec![
        (lines("insert_rows", 6, 2), Some(START)),
        (lines("insert_cols", 4, 2), Some(START)),
    ]);
}

#[test]
fn lines_deleted_shrink_or_move_the_range() {
    each(vec![
        (lines("delete_rows", 0, 1), Some([1, 1, 4, 3])),
        (lines("delete_rows", 3, 1), Some([2, 1, 4, 3])),
        // The first and the last lines: putting them back alone would not bring them into the range.
        (lines("delete_rows", 1, 2), Some([1, 1, 3, 3])),
        (lines("delete_rows", 5, 3), Some([2, 1, 4, 3])),
        (lines("delete_cols", 0, 2), Some([2, 0, 5, 1])),
        (lines("delete_cols", 3, 1), Some([2, 1, 5, 2])),
        (lines("delete_rows", 6, 2), Some(START)),
    ]);
}

#[test]
fn a_chart_whose_cells_are_all_deleted_has_no_source_until_undo() {
    each(vec![
        (lines("delete_rows", 2, 4), None),
        (lines("delete_rows", 0, 9), None),
        (lines("delete_cols", 1, 3), None),
    ]);
    // What happens to the sheet later does not reach it, and does not give it cells again.
    let mut w = World::with(&[], &[reads(chart("a"), "s1", START)]);
    let ops = json!([
        lines("delete_rows", 2, 4),
        lines("insert_rows", 0, 3),
        lines("delete_cols", 0, 1),
    ]);
    w.there_and_back(ops, Pivots::none());
    assert_eq!(source(&w, "a"), ("s1".into(), None));
    // It still says where they were.
    let range = &w.object("a")["viz"]["source"]["range"]["range"];
    assert_eq!(range, &json!({ "r0": 2, "c0": 1, "r1": 5, "c1": 3 }));
}

/// Undo has a step for the chart only where taking the lines back would not do.
#[test]
fn undo_puts_the_chart_back_only_where_the_lines_do_not() {
    for (op, needed) in [
        (lines("insert_rows", 0, 2), false),
        (lines("insert_rows", 3, 1), false),
        (lines("delete_rows", 0, 1), false),
        (lines("delete_rows", 3, 1), false),
        (lines("delete_rows", 5, 1), true),
        (lines("delete_rows", 2, 4), true),
    ] {
        let mut w = World::with(&[], &[reads(chart("a"), "s1", START)]);
        let done = w.run(json!([op]));
        let steps = serde_json::to_value(&done.inverse).unwrap();
        let updates = |v: &&Value| v["op"] == "object_update";
        let found = steps.as_array().unwrap().iter().filter(updates).count();
        assert_eq!(found, usize::from(needed), "{op}");
    }
}

#[test]
fn a_moved_block_takes_the_range_with_it() {
    let cut = |src: Cells, dst: (u32, u32)| {
        json!({ "op": "move", "src": { "tab": "s1", "range":
                { "r0": src[0], "c0": src[1], "r1": src[2], "c1": src[3] } },
                "dst": { "r": dst.0, "c": dst.1 } })
    };
    each(vec![
        (cut(START, (10, 5)), Some([10, 5, 13, 7])),
        (cut([0, 0, 8, 8], (1, 2)), Some([3, 3, 6, 5])),
        // A part of it: the range stays.
        (cut([2, 1, 3, 3], (20, 0)), Some(START)),
        // Another block over all of it.
        (cut([20, 1, 23, 3], (2, 1)), None),
        // Over a part of it.
        (cut([20, 1, 21, 3], (2, 1)), Some(START)),
    ]);
}

#[test]
fn a_block_moved_to_another_sheet_takes_the_range_there() {
    let mut w = World::with(&[reads(chart("a"), "s1", START)], &[]);
    let cut = json!([{ "op": "move", "tab": "s2", "dst": { "r": 0, "c": 0 },
        "src": { "tab": "s1", "range": { "r0": 2, "c0": 1, "r1": 5, "c1": 3 } } }]);
    let done = w.there_and_back(cut, Pivots::none());
    assert_eq!(source(&w, "a"), ("s2".into(), Some([0, 0, 3, 2])));
    assert!(done.object_tabs.contains("s1"), "the sheet the chart is on");
    // And it follows that sheet from now on.
    w.run(json!([{ "op": "insert_rows", "tab": "s2", "at": 0, "count": 1 }]));
    assert_eq!(source(&w, "a"), ("s2".into(), Some([1, 0, 4, 2])));
}

/// The sheet the lines are on decides, not the one the chart is on; a chart on its own sheet too.
#[test]
fn only_charts_that_read_the_edited_sheet_follow() {
    let mut away = reads(own("o"), "s1", START);
    away["home"]["anchor"] = json!({ "r": 40, "c": 9 });
    let on_s1 = reads(chart("other"), "s2", START);
    let mut w = World::with(&[on_s1], &[away]);
    let done = w.there_and_back(json!([lines("insert_rows", 0, 2)]), Pivots::none());
    assert_eq!(source(&w, "o"), ("s1".into(), Some([4, 1, 7, 3])));
    assert_eq!(source(&w, "other"), ("s2".into(), Some(START)));
    assert_eq!(w.object("o")["home"]["anchor"]["r"], 42);
    assert!(done.object_tabs.contains("s2"));
    // The copy of a sheet has a chart that reads the copy: the original does not move it.
    let copy = reads(chart("copy"), "s2", START);
    let mut w = World::with(&[reads(chart("a"), "s1", START)], &[copy]);
    w.there_and_back(json!([lines("delete_rows", 3, 1)]), Pivots::none());
    assert_eq!(source(&w, "a").1, Some([2, 1, 4, 3]));
    assert_eq!(source(&w, "copy").1, Some(START));
}

/// Anchor, size and range of one chart change in one request, with a chart whose cells are gone.
#[test]
fn many_lines_in_one_request_come_back_exactly() {
    let mut w = World::with(
        &[
            reads(chart_at("a", (3, 2), (480, 300)), "s1", START),
            reads(chart_at("b", (1, 1), (120, 80)), "s1", [8, 0, 9, 9]),
        ],
        &[reads(own("o"), "s1", [0, 0, 89, 89])],
    );
    let ops = json!([
        lines("insert_rows", 3, 2),
        lines("delete_rows", 9, 3),
        lines("delete_cols", 1, 2),
        lines("insert_cols", 0, 1),
        lines("delete_rows", 2, 1),
        { "op": "move", "src": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 30, "c1": 20 } },
          "dst": { "r": 3, "c": 3 } },
    ]);
    w.there_and_back(ops, Pivots::none());
}

#[test]
fn a_range_at_the_edge_stays_on_the_sheet() {
    // The last rows are empty, so the insert is allowed.
    let mut w = World::with(&[], &[reads(chart("a"), "s1", [99_990, 0, 99_999, 1])]);
    w.there_and_back(json!([lines("insert_rows", 0, 4)]), Pivots::none());
    assert_eq!(source(&w, "a").1, Some([99_994, 0, 99_999, 1]));
    let mut w = World::with(&[], &[reads(chart("a"), "s1", [99_998, 0, 99_999, 1])]);
    w.there_and_back(json!([lines("insert_rows", 0, 4)]), Pivots::none());
    assert_eq!(source(&w, "a").1, None);
}

/// A chart reads at most 10,000 cells: rather than leave some out in silence, the insert says so.
#[test]
fn an_insert_that_makes_the_range_too_large_is_refused_by_name() {
    let mut w = World::with(&[], &[reads(chart("a"), "s1", [0, 0, 999, 9])]);
    let e = w.try_run(json!([lines("insert_rows", 5, 1)]));
    let Err(OpFailure::Invalid { reason, .. }) = e else {
        panic!("{e:?}")
    };
    assert!(
        reason.contains("Chart a") && reason.contains("10,000"),
        "{reason}"
    );
    w.there_and_back(json!([lines("insert_rows", 0, 1)]), Pivots::none());
}

/// A chart whose cells did not move is not reported as changed.
#[test]
fn an_edit_past_the_range_changes_no_object() {
    let mut w = World::with(&[], &[reads(chart("a"), "s1", START)]);
    let done = w.run(json!([lines("insert_rows", 50, 1)]));
    assert!(done.object_tabs.is_empty());
    assert_eq!(done.objects_changed, 0);
    let done = w.run(json!([lines("insert_rows", 0, 1)]));
    assert_eq!(done.objects_changed, 1);
}
