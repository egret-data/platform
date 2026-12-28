//! G5 T1 — the stacking order, moves between sheets and a chart's own sheet, as ops with their
//! inverses (plan 2026-12-25-r5-sheets-g5-floating-charts-plan.md). Pure: no database.

mod g5_common;

use egret_sheets::sheet::ops::OpFailure;
use egret_sheets::sheet::pivot_ops::Pivots;
use g5_common::*;
use serde_json::{json, Value};

fn four() -> World {
    let far = |id: &str| table_at(id, (100, 0), (5, 2));
    World::with(&[chart("a"), chart("b"), far("c"), chart("d")], &[])
}

fn order(id: &str, index: u32) -> Value {
    json!([{ "op": "object_order", "id": id, "index": index }])
}

#[track_caller]
fn overlap(r: Result<egret_sheets::sheet::ops::Applied, OpFailure>) -> (Option<String>, String) {
    match r {
        Err(OpFailure::ObjectOverlap { object, reason, .. }) => (object, reason),
        other => panic!("expected an overlap, got {other:?}"),
    }
}

#[track_caller]
fn invalid(r: Result<egret_sheets::sheet::ops::Applied, OpFailure>) -> String {
    match r {
        Err(OpFailure::Invalid { reason, .. }) => reason,
        other => panic!("expected an invalid op, got {other:?}"),
    }
}

// ── object_order ────────────────────────────────────────────────────────────

#[test]
fn an_object_goes_to_a_place_in_the_list_and_undo_restores_the_list() {
    for (id, index, want) in [
        ("b", 3, ["a", "c", "d", "b"]),
        ("b", 0, ["b", "a", "c", "d"]),
        ("b", 2, ["a", "c", "b", "d"]),
        ("d", 2, ["a", "b", "d", "c"]),
        ("a", 4, ["b", "c", "d", "a"]),
        ("a", u32::MAX, ["b", "c", "d", "a"]),
        ("c", 0, ["c", "a", "b", "d"]),
    ] {
        let mut w = four();
        let old = w.ids("s1").iter().position(|x| *x == id).unwrap();
        let done = w.there_and_back(order(id, index), Pivots::none());
        assert_eq!(w.ids("s1"), want, "{id} to {index}");
        assert_eq!(
            serde_json::to_value(&done.inverse).unwrap(),
            json!([{ "op": "object_order", "tab": "s1", "id": id, "index": old }])
        );
        assert_eq!(done.object_tabs.iter().collect::<Vec<_>>(), ["s1"]);
        assert_eq!(done.objects_changed, 1);
    }
}

#[test]
fn the_place_it_has_is_no_change() {
    for (id, index) in [("a", 0), ("b", 1), ("d", 3), ("d", 4), ("d", u32::MAX)] {
        let mut w = four();
        let before = w.state();
        let done = w.run(order(id, index));
        assert_eq!(w.state(), before);
        assert!(done.inverse.is_empty(), "{:?}", done.inverse);
        assert!(done.object_tabs.is_empty());
        assert_eq!(done.objects_changed, 0);
    }
}

#[test]
fn only_an_object_of_the_sheet_has_a_place_on_it() {
    for op in [
        json!({ "op": "object_order", "id": "zz", "index": 0 }),
        json!({ "op": "object_order", "tab": "s2", "id": "a", "index": 0 }),
        json!({ "op": "object_order", "tab": "gone", "id": "a", "index": 0 }),
    ] {
        invalid(four().try_run(json!([op])));
    }
}

// ── object_move ─────────────────────────────────────────────────────────────

#[test]
fn undo_of_a_move_to_another_sheet_restores_the_order() {
    let to = |index: Option<u32>| {
        let mut op = json!({ "op": "object_move", "id": "b", "to_tab": "s2",
                             "anchor": { "r": 7, "c": 7 } });
        if let Some(i) = index {
            op["index"] = json!(i);
        }
        json!([op])
    };
    for (index, want) in [
        (None, ["x", "y", "b"]),
        (Some(0), ["b", "x", "y"]),
        (Some(1), ["x", "b", "y"]),
        (Some(2), ["x", "y", "b"]),
        (Some(u32::MAX), ["x", "y", "b"]),
    ] {
        let mut w = four();
        w.objects.insert(
            "s2".into(),
            World::with(&[chart("x"), chart("y")], &[]).objects["s1"].clone(),
        );
        let done = w.there_and_back(to(index), Pivots::none());
        assert_eq!(w.ids("s2"), want, "{index:?}");
        assert_eq!(w.ids("s1"), ["a", "c", "d"]);
        assert_eq!(
            serde_json::to_value(&done.inverse).unwrap(),
            json!([{ "op": "object_move", "tab": "s2", "id": "b", "anchor": { "r": 1, "c": 1 },
                     "to_tab": "s1", "index": 1 }])
        );
    }
}

#[test]
fn a_move_on_its_own_sheet_keeps_the_place_unless_it_names_one() {
    let to = |index: Value| json!([{ "op": "object_move", "id": "b", "anchor": { "r": 7, "c": 7 }, "index": index }]);
    for (index, want, back) in [
        (Value::Null, ["a", "b", "c", "d"], None),
        (json!(1), ["a", "b", "c", "d"], None),
        (json!(0), ["b", "a", "c", "d"], Some(1)),
        (json!(99), ["a", "c", "d", "b"], Some(1)),
    ] {
        let mut w = four();
        let done = w.there_and_back(to(index.clone()), Pivots::none());
        assert_eq!(w.ids("s1"), want, "{index}");
        assert_eq!(w.object("b")["anchor"], json!({ "r": 7, "c": 7 }));
        let inverse = serde_json::to_value(&done.inverse).unwrap();
        assert_eq!(inverse[0].get("index").and_then(Value::as_u64), back);
    }
}

#[test]
fn moves_and_orders_of_one_request_are_undone_together() {
    let mut w = four();
    w.there_and_back(
        json!([
            { "op": "object_order", "id": "d", "index": 0 },
            { "op": "object_move", "id": "a", "anchor": { "r": 0, "c": 0 }, "to_tab": "s2" },
            { "op": "object_move", "id": "d", "anchor": { "r": 0, "c": 0 }, "to_tab": "s2",
              "index": 0 },
            { "op": "object_delete", "id": "b" },
            { "op": "object_order", "tab": "s2", "id": "a", "index": 0 }
        ]),
        Pivots::none(),
    );
    assert_eq!(w.ids("s1"), ["c"]);
    assert_eq!(w.ids("s2"), ["a", "d"]);
}

#[test]
fn a_sheet_with_fifty_objects_takes_no_other_chart() {
    let fifty: Vec<Value> = (0..50).map(|n| chart(&format!("x{n}"))).collect();
    let mut w = World::with(&[chart("a")], &fifty);
    let before = w.state();
    let to = json!([{ "op": "object_move", "id": "a", "anchor": { "r": 0, "c": 0 },
                      "to_tab": "s2", "index": 0 }]);
    let reason = invalid(w.try_run(to.clone()));
    assert!(reason.contains("50"), "{reason}");
    assert_eq!(w.state(), before);
    // Restacking a full sheet does not add one.
    w.there_and_back(
        json!([{ "op": "object_order", "tab": "s2", "id": "x0", "index": 49 }]),
        Pivots::none(),
    );
    w.run(json!([{ "op": "object_delete", "tab": "s2", "id": "x1" }]));
    w.there_and_back(to, Pivots::none());
    assert_eq!(w.objects["s2"].len(), 50);
}

// ── object_update ───────────────────────────────────────────────────────────

#[test]
fn an_update_changes_what_a_chart_shows_and_not_its_size_or_sheet() {
    let mut w = World::with(&[chart("a")], &[own("b")]);
    let mut new = chart("a");
    new["name"] = json!("Renamed");
    new["viz"]["viz_type"] = json!("line");
    let mut sent = new.clone();
    sent["px"] = json!({ "w": 200, "h": 200 });
    sent["fill_sheet"] = json!(true);
    sent["home"] = json!({ "tab": "s2", "anchor": { "r": 9, "c": 9 } });
    let done = w.there_and_back(
        json!([{ "op": "object_update", "object": sent }]),
        Pivots::none(),
    );
    assert_eq!(w.object("a"), new);
    let back = serde_json::to_value(&done.inverse).unwrap();
    assert_eq!(back[0]["object"], chart("a"));
    // The other way round: a chart on its own sheet stays there and keeps its way home.
    let mut floats = chart("b");
    floats["name"] = json!("Renamed");
    w.there_and_back(
        json!([{ "op": "object_update", "tab": "s2", "object": floats }]),
        Pivots::none(),
    );
    let mut want = own("b");
    want["name"] = json!("Renamed");
    assert_eq!(w.object("b"), want);
}

// ── a chart on its own sheet ────────────────────────────────────────────────

#[test]
fn a_filling_chart_is_deleted_moved_and_resized_and_comes_back() {
    for op in [
        json!({ "op": "object_delete", "id": "a" }),
        json!({ "op": "object_resize", "id": "a", "px": { "w": 200, "h": 200 } }),
        json!({ "op": "object_move", "id": "a", "anchor": { "r": 0, "c": 0 }, "to_tab": "s2" }),
    ] {
        let mut w = World::with(&[own("a")], &[]);
        // A lowered row limit is about rows in use, not about a chart that covers them all.
        w.max_rows = 100;
        w.there_and_back(json!([op]), Pivots::none());
    }
    let mut w = World::with(&[], &[]);
    w.there_and_back(
        json!([{ "op": "object_insert", "object": own("a") }]),
        Pivots::none(),
    );
    assert_eq!(w.object("a"), own("a"));
}

#[test]
fn nothing_shares_a_sheet_with_a_filling_chart() {
    let land = |to: &str| json!([{ "op": "object_move", "id": "a", "anchor": { "r": 3, "c": 3 }, "to_tab": to }]);
    // A floating chart, which covers no cell, on a filling one: by a move and as a new object.
    let mut w = World::with(&[chart("a")], &[own("b")]);
    let (object, reason) = overlap(w.try_run(land("s2")));
    assert_eq!(object.as_deref(), Some("Chart b"));
    assert!(reason.contains("the chart \"Chart b\" (A1:"), "{reason}");
    let insert = |o: Value| json!([{ "op": "object_insert", "tab": "s2", "object": o }]);
    for o in [chart("n"), own("n"), table_at("n", (0, 0), (1, 1))] {
        assert_eq!(overlap(w.try_run(insert(o))).0.as_deref(), Some("Chart b"));
    }
    // A filling one on a sheet that holds something.
    let mut w = World::with(&[own("a")], &[chart("b")]);
    let (object, reason) = overlap(w.try_run(land("s2")));
    assert_eq!(object.as_deref(), Some("Chart b"));
    assert!(reason.contains("(B2)"), "{reason}");
    let mut w = World::with(&[own("a")], &[]);
    w.run(json!([{ "op": "set", "tab": "s2", "r": 900, "c": 30, "input": "typed" }]));
    assert_eq!(overlap(w.try_run(land("s2"))).0, None);
    let mut w = World::with(&[own("a")], &[]);
    w.run(json!([{ "op": "merge", "tab": "s2", "mode": "all",
                   "range": { "r0": 4, "c0": 4, "r1": 5, "c1": 5 } }]));
    assert_eq!(overlap(w.try_run(land("s2"))).0, None);
    // The request is judged as it goes: a sheet it empties first is free.
    let mut w = World::with(&[chart("a")], &[own("b")]);
    w.there_and_back(
        json!([{ "op": "object_delete", "tab": "s2", "id": "b" }, land("s2")[0]]),
        Pivots::none(),
    );
    assert_eq!(w.ids("s2"), ["a"]);
}
