//! G5 T2 — a chart moves and sizes with the lines under it, and undo gives back the exact old
//! size (plan 2026-12-25-r5-sheets-g5-floating-charts-plan.md). Pure: no database.

mod g5_common;

use std::collections::BTreeMap;

use egret_sheets::dto::{CellRange, ExtractLink, PivotExtent, SheetObject};
use egret_sheets::sheet::charts::chart_span;
use egret_sheets::sheet::content::Grid;
use egret_sheets::sheet::ops::OpFailure;
use egret_sheets::sheet::pivot_ops::{Pivots, Seen};
use g5_common::*;
use serde_json::{json, Value};

/// `a` at B2, 480 × 300, over the columns B (120), C (200), D (50) and 110 of E (120), and over
/// the rows 2 (21), 3 (100), 4 (30) and 149 of 5 (200).
fn sized() -> World {
    let mut w = World::with(&[chart("a")], &[]);
    w.g1.col_widths = [(2, 200), (3, 50)].into();
    w.g1.row_heights = [(2, 100), (3, 30), (4, 200)].into();
    w
}

fn lines(op: &str, at: u32, count: u32) -> Value {
    json!({ "op": op, "at": at, "count": count })
}

fn widths(list: &[(u32, u32)]) -> Value {
    let cols: BTreeMap<String, u32> = list.iter().map(|(i, w)| (i.to_string(), *w)).collect();
    json!({ "op": "resize", "cols": cols })
}

fn heights(list: &[(u32, u32)]) -> Value {
    let rows: BTreeMap<String, u32> = list.iter().map(|(i, h)| (i.to_string(), *h)).collect();
    json!({ "op": "resize", "rows": rows })
}

fn place(w: &World, id: &str) -> [u64; 4] {
    let o = w.object(id);
    [
        &o["anchor"]["r"],
        &o["anchor"]["c"],
        &o["px"]["w"],
        &o["px"]["h"],
    ]
    .map(|v| v.as_u64().unwrap())
}

/// Each op alone on [`sized`], with undo and redo; then the chart's row, column, width, height.
#[track_caller]
fn each(cases: Vec<(Value, [u64; 4])>) {
    for (op, want) in cases {
        let mut w = sized();
        w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(place(&w, "a"), want, "{op}");
    }
}

#[test]
fn a_chart_sizes_with_its_cells_and_undo_restores() {
    let mut w = sized();
    let done = w.there_and_back(json!([lines("insert_cols", 2, 2)]), Pivots::none());
    assert_eq!(place(&w, "a"), [1, 1, 720, 300]);
    assert_eq!(done.object_tabs.iter().collect::<Vec<_>>(), ["s1"]);
    assert_eq!(done.objects_changed, 1);
    let last = serde_json::to_value(done.inverse.last()).unwrap();
    assert_eq!(last["op"], "object_resize");
    assert_eq!(last["px"], json!({ "w": 480, "h": 300 }));
}

#[test]
fn lines_inserted_before_the_corner_move_the_chart() {
    each(vec![
        (lines("insert_cols", 0, 2), [1, 3, 480, 300]),
        (lines("insert_cols", 1, 2), [1, 3, 480, 300]),
        (lines("insert_rows", 0, 1), [2, 1, 480, 300]),
        (lines("insert_rows", 1, 5), [6, 1, 480, 300]),
    ]);
}

#[test]
fn lines_inserted_inside_the_chart_grow_it() {
    each(vec![
        (lines("insert_cols", 4, 1), [1, 1, 600, 300]),
        (lines("insert_rows", 2, 3), [1, 1, 480, 363]),
        (lines("insert_rows", 4, 1), [1, 1, 480, 321]),
        // After the last line under it, nothing.
        (lines("insert_cols", 5, 1), [1, 1, 480, 300]),
        (lines("insert_rows", 5, 1), [1, 1, 480, 300]),
    ]);
}

#[test]
fn lines_deleted_inside_the_chart_shrink_it_by_what_they_covered() {
    each(vec![
        (lines("delete_cols", 2, 1), [1, 1, 280, 300]),
        // D, the 110 px of E, and columns past it.
        (lines("delete_cols", 3, 5), [1, 1, 320, 300]),
        (lines("delete_rows", 3, 1), [1, 1, 480, 270]),
        (lines("delete_rows", 4, 1), [1, 1, 480, 151]),
        (lines("delete_cols", 5, 1), [1, 1, 480, 300]),
        (lines("delete_cols", 0, 1), [1, 0, 480, 300]),
    ]);
}

#[test]
fn a_chart_whose_corner_line_is_deleted_takes_the_next_line() {
    each(vec![
        (lines("delete_cols", 1, 1), [1, 1, 360, 300]),
        (lines("delete_cols", 0, 3), [1, 0, 160, 300]),
        (lines("delete_rows", 1, 1), [1, 1, 480, 279]),
        (lines("delete_rows", 0, 3), [0, 1, 480, 179]),
    ]);
}

#[test]
fn delete_every_column_under_the_chart() {
    each(vec![
        (lines("delete_cols", 1, 4), [1, 1, 120, 300]),
        (lines("delete_cols", 0, 9), [1, 0, 120, 300]),
        (lines("delete_rows", 1, 4), [1, 1, 480, 80]),
    ]);
}

#[test]
fn lines_resized_or_hidden_under_the_chart_change_it_by_the_difference() {
    each(vec![
        (widths(&[(2, 260)]), [1, 1, 540, 300]),
        (widths(&[(1, 20)]), [1, 1, 380, 300]),
        (widths(&[(2, 0)]), [1, 1, 280, 300]),
        (heights(&[(2, 0)]), [1, 1, 480, 200]),
        // The line it covers in part: never by more than it covered.
        (widths(&[(4, 60)]), [1, 1, 420, 300]),
        (widths(&[(4, 0)]), [1, 1, 370, 300]),
        (heights(&[(4, 0)]), [1, 1, 480, 151]),
        (widths(&[(4, 200)]), [1, 1, 560, 300]),
        // Beside it, and the size a line has already.
        (widths(&[(0, 300), (5, 300)]), [1, 1, 480, 300]),
        (heights(&[(0, 90), (5, 90)]), [1, 1, 480, 300]),
        (widths(&[(1, 120)]), [1, 1, 480, 300]),
        // Several at once, over both axes.
        (
            json!({ "op": "resize", "cols": { "1": 130, "2": 190, "3": 70, "9": 1 },
                    "rows": { "1": 41 } }),
            [1, 1, 500, 320],
        ),
    ]);
}

#[test]
fn a_line_that_starts_at_the_charts_edge_is_not_under_it() {
    // Four columns of 120 and ten rows of 30, exactly.
    let mut w = World::with(&[chart("a")], &[]);
    w.g1.row_heights = (1..=10).map(|r| (r, 30)).collect();
    for op in [
        lines("insert_cols", 5, 1),
        lines("delete_cols", 5, 1),
        widths(&[(5, 500)]),
        lines("insert_rows", 11, 1),
        lines("delete_rows", 11, 1),
        heights(&[(11, 0)]),
    ] {
        let mut w = w.clone();
        let done = w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(place(&w, "a"), [1, 1, 480, 300], "{op}");
        assert_eq!(done.objects_changed, 0, "{op}");
        assert!(done.object_tabs.is_empty(), "{op}");
    }
    w.there_and_back(json!([lines("insert_cols", 4, 1)]), Pivots::none());
    assert_eq!(place(&w, "a"), [1, 1, 600, 300]);
}

#[test]
fn a_size_at_its_limit_comes_back_exactly() {
    for (px, op, want) in [
        // Nothing left to grow or shrink: undo would shrink or grow it all the same.
        ((4000, 300), lines("insert_cols", 2, 1), [4000, 300]),
        ((3950, 300), lines("insert_cols", 2, 1), [4000, 300]),
        ((480, 4000), lines("insert_rows", 2, 1), [480, 4000]),
        ((480, 300), lines("insert_rows", 2, 5000), [480, 4000]),
        ((120, 80), lines("delete_cols", 1, 1), [120, 80]),
        ((130, 90), lines("delete_rows", 1, 2), [130, 80]),
        ((120, 80), widths(&[(1, 0)]), [120, 80]),
        ((4000, 80), widths(&[(1, 2000)]), [4000, 80]),
        ((130, 80), widths(&[(1, 10)]), [120, 80]),
    ] {
        let mut w = World::with(&[chart_at("a", (1, 1), px)], &[]);
        w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(place(&w, "a")[2..], want, "{px:?} {op}");
    }
}

#[test]
fn hidden_lines_count_as_nothing() {
    let mut w = World::with(&[chart_at("a", (1, 1), (240, 80))], &[]);
    // B is hidden, C shows, D is hidden, E shows and ends the chart; F is hidden past its edge.
    w.g1.col_widths = [(1, 0), (3, 0), (5, 0)].into();
    let span = |w: &World| {
        let o: SheetObject = serde_json::from_value(w.object("a")).unwrap();
        let s = chart_span(&o, &w.g1).unwrap();
        (s.c0, s.c1)
    };
    assert_eq!(span(&w), (1, 4));
    for (op, want) in [
        (lines("delete_cols", 3, 1), [1, 1, 240, 80]),
        (lines("delete_cols", 1, 1), [1, 1, 240, 80]),
        (lines("insert_cols", 2, 1), [1, 1, 360, 80]),
        (lines("insert_cols", 4, 1), [1, 1, 360, 80]),
        (lines("insert_cols", 5, 1), [1, 1, 240, 80]),
        (widths(&[(3, 70)]), [1, 1, 310, 80]),
        (widths(&[(1, 70)]), [1, 1, 310, 80]),
        (widths(&[(5, 70)]), [1, 1, 240, 80]),
    ] {
        let mut w = w.clone();
        w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(place(&w, "a"), want, "{op}");
    }
}

#[test]
fn the_span_is_the_cells_under_a_chart() {
    let w = sized();
    let span = |o: &Value, g: &Grid| {
        let o: SheetObject = serde_json::from_value(o.clone()).unwrap();
        chart_span(&o, g).map(|s| [s.r0, s.c0, s.r1, s.c1])
    };
    assert_eq!(span(&w.object("a"), &w.g1), Some([1, 1, 4, 4]));
    // Past the last used column and row the defaults count: 120 and 21.
    let plain = Grid::default();
    let far = chart_at("a", (500, 300), (241, 84));
    assert_eq!(span(&far, &plain), Some([500, 300, 503, 302]));
    // It stops at the sheet's edge.
    let corner = chart_at("a", (99_999, 700), (4000, 4000));
    assert_eq!(span(&corner, &plain), Some([99_999, 700, 99_999, 701]));
    assert_eq!(span(&table_at("t", (0, 0), (5, 2)), &plain), None);
    assert_eq!(span(&own("a"), &plain), None);
}

#[test]
fn a_chart_at_the_last_column_comes_back() {
    for at in [700, 701] {
        for op in [
            lines("insert_cols", 0, 5),
            lines("insert_cols", at, 1),
            lines("delete_cols", 699, 3),
            lines("delete_cols", 701, 1),
        ] {
            let mut w = World::with(&[chart_at("a", (1, at), (480, 300))], &[]);
            w.there_and_back(json!([op]), Pivots::none());
        }
    }
}

#[test]
fn a_chart_on_its_own_sheet_never_changes() {
    let mut w = World::with(&[own("a")], &[]);
    let done = w.there_and_back(
        json!([{ "op": "resize", "cols": { "1": 0, "2": 400 }, "rows": { "1": 200 } }]),
        Pivots::none(),
    );
    assert_eq!(w.object("a"), own("a"));
    assert_eq!(done.objects_changed, 0);
    for op in [lines("insert_cols", 2, 1), lines("delete_rows", 2, 1)] {
        let refused = w.try_run(json!([op]));
        assert!(matches!(refused, Err(OpFailure::ObjectOverlap { .. })));
        assert_eq!(w.object("a"), own("a"));
    }
}

#[test]
fn other_sheets_and_other_kinds_keep_their_size() {
    let mut w = World::with(
        &[chart("a"), table_at("t", (0, 9), (5, 2))],
        &[chart("b"), chart("c")],
    );
    let done = w.there_and_back(
        json!([lines("insert_cols", 2, 1), widths(&[(3, 200), (10, 300)])]),
        Pivots::none(),
    );
    assert_eq!(place(&w, "a"), [1, 1, 680, 300]);
    assert_eq!(place(&w, "b"), [1, 1, 480, 300]);
    assert_eq!(w.object("t")["size"], json!({ "rows": 5, "cols": 2 }));
    assert_eq!(done.object_tabs.iter().collect::<Vec<_>>(), ["s1"]);
    // `a` twice, the table once: a chart that moves and sizes in one op counts once.
    assert_eq!(done.objects_changed, 3);
    let done = w.run(json!([lines("delete_cols", 0, 2)]));
    assert_eq!(place(&w, "a")[..2], [1, 0]);
    assert_eq!(done.objects_changed, 2);
}

#[test]
fn one_request_with_an_insert_a_resize_and_a_delete() {
    let mut w = sized();
    w.there_and_back(
        json!([
            lines("insert_cols", 2, 2),
            widths(&[(2, 40), (3, 0), (6, 400)]),
            lines("delete_cols", 1, 1),
            { "op": "object_resize", "id": "a", "px": { "w": 700, "h": 90 } },
            lines("delete_rows", 0, 3),
            { "op": "object_move", "id": "a", "anchor": { "r": 0, "c": 3 }, "to_tab": "s2" },
            { "op": "insert_cols", "tab": "s2", "at": 4, "count": 1 },
        ]),
        Pivots::none(),
    );
    // 480 + 240, then 720 − 80 − 120 + 280 (E was covered by 110 of its 120), − 120 (B) = 680;
    // set to 700 × 90, of which the rows took all; + 120 on the other sheet.
    assert_eq!(place(&w, "a"), [0, 3, 820, 80]);
}

// ── with pivots, tables, links and merges on the sheet ──────────────────────

/// `p` as the caller sees it: `rows` × `cols` from its anchor.
fn seeing(w: &World, id: &str, rows: u32, cols: u32) -> Pivots {
    let object: SheetObject = serde_json::from_value(w.object(id)).unwrap();
    let SheetObject::Pivot { viz, anchor, .. } = object else {
        panic!("a pivot")
    };
    let extent = Some(PivotExtent { rows, cols });
    let seen = Seen {
        viz,
        extent,
        needs: extent,
        pending: false,
        shown: true,
        stood: ("s1".into(), anchor),
        groups: Vec::new(),
        by_label: Default::default(),
    };
    Pivots {
        seen: [(id.to_string(), seen)].into(),
        ..Pivots::default()
    }
}

fn pivot_at(id: &str, r: u32, c: u32) -> Value {
    let mut viz = viz();
    viz["viz_type"] = json!("pivot_table");
    json!({ "type": "pivot", "id": id, "name": format!("Pivot {id}"),
            "anchor": { "r": r, "c": c }, "viz": viz })
}

#[test]
fn a_chart_over_a_pivot_sizes_beside_it_and_not_through_it() {
    // The pivot shows B2:D6 to this person; the chart starts on it and reaches F.
    let w = World::with(
        &[pivot_at("p", 1, 1), chart_at("a", (2, 2), (480, 300))],
        &[],
    );
    let seen = seeing(&w, "p", 5, 3);
    for (op, want) in [
        (lines("insert_cols", 4, 1), [2, 2, 600, 300]),
        (lines("delete_cols", 5, 1), [2, 2, 360, 300]),
        (lines("insert_rows", 6, 1), [2, 2, 480, 321]),
        (lines("insert_cols", 1, 2), [2, 4, 480, 300]),
        (widths(&[(3, 20)]), [2, 2, 380, 300]),
        (widths(&[(3, 0)]), [2, 2, 360, 300]),
    ] {
        let mut w = w.clone();
        let pivot = w.object("p");
        w.there_and_back(json!([op]), &seen);
        assert_eq!(place(&w, "a"), want, "{op}");
        // Nothing about the pivot but its corner is in the document, so nothing else moved.
        let mut now = w.object("p");
        assert!(now.get("size").is_none() && now.get("px").is_none());
        now["anchor"] = pivot["anchor"].clone();
        assert_eq!(now, pivot);
    }
    for op in [lines("insert_cols", 2, 1), lines("delete_rows", 3, 1)] {
        let mut w = w.clone();
        let ops = serde_json::from_value::<Vec<_>>(json!([op])).unwrap();
        let refused = w.apply(&ops, &seen);
        assert!(
            matches!(&refused, Err(OpFailure::ObjectOverlap { object: Some(o), .. }) if o == "Pivot p"),
            "{op}: {refused:?}"
        );
    }
}

#[test]
fn a_chart_and_a_linked_extract_follow_the_same_lines() {
    // The table far below, its extract in B2:D5 under the chart.
    let mut w = World::with(&[chart("a"), table_at("t", (50, 20), (5, 3))], &[]);
    let mut cells = Vec::new();
    for r in 1..5 {
        cells.push(json!([format!("a{r}"), format!("b{r}"), format!("c{r}")]));
    }
    w.run(json!([{ "op": "set_range", "r": 1, "c": 1, "inputs": cells }]));
    w.g1.extracts = vec![ExtractLink {
        id: "x1".into(),
        object: "t".into(),
        range: CellRange {
            r0: 1,
            c0: 1,
            r1: 4,
            c1: 3,
        },
        header: false,
        columns: vec!["a".into(), "b".into(), "c".into()],
        at: chrono::DateTime::UNIX_EPOCH,
    }];
    for (op, want) in [
        (lines("insert_rows", 2, 2), [1, 1, 480, 342]),
        (lines("insert_cols", 2, 1), [1, 1, 600, 300]),
        (lines("delete_cols", 2, 1), [1, 1, 360, 300]),
        (lines("delete_rows", 1, 4), [1, 1, 480, 216]),
        (lines("delete_cols", 0, 5), [1, 0, 120, 300]),
        (widths(&[(2, 0)]), [1, 1, 360, 300]),
    ] {
        let mut w = w.clone();
        w.there_and_back(json!([op]), Pivots::none());
        assert_eq!(place(&w, "a"), want, "{op}");
    }
}

#[test]
fn lines_through_a_chart_beside_a_table_and_a_merge_in_one_request() {
    let mut w = World::with(&[chart("a"), table_at("t", (30, 1), (5, 3))], &[]);
    w.run(json!([
        { "op": "set", "r": 3, "c": 3, "input": "x" },
        { "op": "set", "r": 40, "c": 3, "input": "=D4&1" },
        { "op": "merge", "mode": "all", "range": { "r0": 5, "c0": 2, "r1": 7, "c1": 3 } },
        widths(&[(2, 200)]),
    ]));
    w.there_and_back(
        json!([
            lines("insert_rows", 6, 2),
            lines("delete_rows", 2, 2),
            lines("insert_cols", 1, 1),
            lines("delete_rows", 0, 1),
        ]),
        Pivots::none(),
    );
    // C is 80 px wider since the chart was put there.
    assert_eq!(place(&w, "a"), [0, 2, 560, 300]);
    assert_eq!(w.object("t")["anchor"], json!({ "r": 29, "c": 2 }));
}

/// Any list of line edits, on charts of any size: undo and redo are exact.
#[test]
fn random_edits_are_undone_and_done_again() {
    let mut seed: u64 = 0x5eed_2026;
    let mut next = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % u64::from(n)) as u32
    };
    for round in 0..600 {
        let mut w = World::with(
            &[
                chart_at("a", (1, 1), (120 + next(900), 80 + next(400))),
                chart_at("b", (next(12), next(8)), (120 + next(40), 80 + next(40))),
                chart_at("c", (next(5), next(5)), (3900 + next(101), 3950 + next(51))),
                chart_at("d", (99_998 + next(2), 699 + next(3)), (480, 300)),
            ],
            &[],
        );
        let mut ops = Vec::new();
        for _ in 0..1 + next(5) {
            let (at, count) = (next(12), 1 + next(4));
            let size = [0, 1, 21, 60, 120, 300, 2000][next(7) as usize];
            ops.push(match next(7) {
                0 => lines("insert_rows", at, count),
                1 => lines("insert_cols", at, count),
                2 => lines("delete_rows", at, count),
                3 => lines("delete_cols", at, count),
                4 => widths(&[(at, size), (at + count, 120)]),
                5 => heights(&[(at, size), (at + count, 0)]),
                _ => json!({ "op": "resize", "cols": { at.to_string(): size },
                             "rows": { count.to_string(): size } }),
            });
        }
        let what = format!("round {round}: {}", json!(ops));
        let there = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.there_and_back(json!(ops), Pivots::none());
        }));
        assert!(there.is_ok(), "{what}");
        for id in ["a", "b", "c", "d"] {
            let [_, _, width, height] = place(&w, id);
            assert!((120..=4000).contains(&width), "{what}");
            assert!((80..=4000).contains(&height), "{what}");
        }
    }
}

/// Conditional formatting, alternating colours, a chart and the way back of another chart, all
/// moved by the same lines and put back by one undo.
#[test]
fn rules_charts_and_homes_follow_the_same_lines_in_one_undo() {
    let mut w = World::with(&[chart("a")], &[own("c")]);
    let rule = json!({ "id": "r",
        "target": { "kind": "cells", "ranges": [{ "r0": 2, "c0": 1, "r1": 9, "c1": 1 }] },
        "when": { "kind": "formula", "formula": "=B3>5" }, "style": { "fill": "#fde2e1" } });
    let band = json!({ "id": "b", "range": { "r0": 0, "c0": 0, "r1": 19, "c1": 3 },
        "first": "#ffffff", "second": "#f3f4f6" });
    w.run(json!([{ "op": "cond_insert", "rule": rule, "at": 0 },
                 { "op": "band_set", "band": band }]));
    let ops = json!([
        // Inside the rule and the chart.
        lines("insert_rows", 4, 2),
        // Before all of them.
        lines("insert_rows", 0, 1),
        lines("delete_rows", 5, 1),
        lines("delete_cols", 0, 1),
        heights(&[(4, 50)]),
    ]);
    let done = w.there_and_back(ops, Pivots::none());
    assert_eq!(place(&w, "a"), [2, 0, 480, 300 + 42 - 21 + 29]);
    let home = &w.object("c")["home"]["anchor"];
    assert_eq!(home, &json!({ "r": 2, "c": 0 }));
    let rule = serde_json::to_value(&w.g1.cond_formats).unwrap();
    let want = json!([{ "r0": 3, "c0": 0, "r1": 11, "c1": 0 }]);
    assert_eq!(rule[0]["target"]["ranges"], want);
    assert_eq!(rule[0]["when"]["formula"], "=A4>5");
    let band = serde_json::to_value(&w.g1.banding).unwrap();
    let want = json!({ "r0": 1, "c0": 0, "r1": 21, "c1": 2 });
    assert_eq!(band[0]["range"], want);
    assert_eq!(done.object_tabs.iter().collect::<Vec<_>>(), ["s1", "s2"]);
}
