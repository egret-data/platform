//! G2 T5 — object ops with inverses and the overlap rule for cell ops (plan
//! 2026-12-24-r5-sheets-g2-doc-v3-plan.md T5). Pure: grids and objects in memory.

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::sheet::content::{Grid, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Env, ObjectMap, OpFailure};
use egret_sheets::{CellOp, SheetObject};
use serde_json::{json, Value};

const DB: &str = "00000000-0000-0000-0000-000000000001";

fn op(v: Value) -> CellOp {
    serde_json::from_value(v).expect("op")
}

fn table(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } })
}

fn chart(id: &str, r: u32, c: u32) -> Value {
    json!({ "type": "chart", "id": id, "name": "Chart", "anchor": { "r": r, "c": c },
            "px": { "w": 640, "h": 360 },
            "viz": { "source": { "tab": "t1" }, "viz_type": "bar", "filters": [],
                     "params": { "version": 2,
                       "spec": { "metrics": ["sum:a"], "dimensions": ["b"], "columns": [],
                                 "filters": [], "orderby": [], "row_limit": 10000,
                                 "rollup_groups": [["b"], []], "temporal_units": {} },
                       "settings": {} } } })
}

fn insert(tab: &str, object: Value) -> CellOp {
    op(json!({ "op": "object_insert", "tab": tab, "object": object }))
}

fn set(tab: &str, r: u32, c: u32, input: &str) -> CellOp {
    op(json!({ "op": "set", "tab": tab, "r": r, "c": c, "input": input }))
}

struct World {
    g1: Grid,
    g2: Grid,
    objects: ObjectMap,
}

impl World {
    fn new() -> Self {
        let mut objects = ObjectMap::new();
        objects.insert("s1".into(), Vec::new());
        objects.insert("s2".into(), Vec::new());
        Self {
            g1: Grid::default(),
            g2: Grid::default(),
            objects,
        }
    }

    fn run(&mut self, ops: &[CellOp]) -> Result<egret_sheets::sheet::ops::Applied, OpFailure> {
        let data = BTreeSet::new();
        let names: BTreeMap<String, String> = [
            ("s1".into(), "Sheet 1".into()),
            ("s2".into(), "Sheet 2".into()),
        ]
        .into();
        let values = BTreeMap::new();
        let footprints = BTreeMap::new();
        let env = Env {
            data_tabs: &data,
            names: &names,
            values: &values,
            max_rows: MAX_ROWS,
            footprints: &footprints,
            pivots: egret_sheets::sheet::pivot_ops::Pivots::none(),
        };
        let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::new();
        grids.insert("s1".into(), &mut self.g1);
        grids.insert("s2".into(), &mut self.g2);
        apply_in(&mut grids, &env, "s1", ops, &mut self.objects)
    }

    fn ids(&self, tab: &str) -> Vec<String> {
        self.objects[tab]
            .iter()
            .map(|o| o.id().to_string())
            .collect()
    }
}

#[track_caller]
fn overlap(r: Result<egret_sheets::sheet::ops::Applied, OpFailure>) -> String {
    match r {
        Err(OpFailure::ObjectOverlap { reason, .. }) => reason,
        other => panic!("expected an overlap, got {other:?}"),
    }
}

#[test]
fn insert_a_table_then_set_inside_it_conflicts_naming_the_table() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    let m = overlap(w.run(&[set("s1", 2, 1, "x")]));
    assert!(m.contains("\"Orders\""), "{m}");
    assert!(m.contains("A1:F17"), "{m}");
}

#[test]
fn setting_just_outside_a_table_is_fine() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    w.run(&[set("s1", 0, 6, "right of it"), set("s1", 17, 0, "below it")])
        .expect("outside");
}

#[test]
fn insert_over_a_filled_cell_conflicts() {
    let mut w = World::new();
    w.run(&[set("s1", 4, 2, "hello")]).expect("set");
    let m = overlap(w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))]));
    assert!(m.contains("filled"), "{m}");
    assert!(w.ids("s1").is_empty());
}

#[test]
fn move_then_undo_restores_the_objects_and_the_grid() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    let before = w.objects.clone();
    let applied = w
        .run(&[op(json!({ "op": "object_move", "tab": "s1", "id": "t1",
                          "anchor": { "r": 30, "c": 2 } }))])
        .expect("move");
    assert_ne!(w.objects, before);
    w.run(&applied.inverse).expect("undo");
    assert_eq!(w.objects, before);
    assert_eq!(w.g1, Grid::default());
}

#[test]
fn move_to_another_sheet_and_undo_returns_it() {
    let mut w = World::new();
    w.run(&[insert("s1", chart("c1", 1, 1))]).expect("insert");
    let before = w.objects.clone();
    let applied = w
        .run(&[op(json!({ "op": "object_move", "tab": "s1", "id": "c1",
                          "anchor": { "r": 5, "c": 5 }, "to_tab": "s2" }))])
        .expect("move");
    assert_eq!(w.ids("s2"), ["c1"]);
    assert!(w.ids("s1").is_empty());
    w.run(&applied.inverse).expect("undo");
    assert_eq!(w.objects, before);
}

#[test]
fn resizing_a_table_into_a_cell_conflicts() {
    let mut w = World::new();
    w.run(&[
        insert("s1", table("t1", "Orders", 0, 0, 15, 6)),
        set("s1", 29, 0, "x"),
    ])
    .expect("setup");
    let m = overlap(
        w.run(&[op(json!({ "op": "object_resize", "tab": "s1", "id": "t1",
                                       "size": { "rows": 40, "cols": 6 } }))]),
    );
    assert!(m.contains("filled"), "{m}");
}

#[test]
fn resize_undo_restores_the_previous_size() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    let before = w.objects.clone();
    let applied = w
        .run(&[op(json!({ "op": "object_resize", "tab": "s1", "id": "t1",
                          "size": { "rows": 40, "cols": 3 } }))])
        .expect("resize");
    w.run(&applied.inverse).expect("undo");
    assert_eq!(w.objects, before);
}

#[test]
fn delete_then_undo_restores_calculated_columns_and_filters() {
    let mut w = World::new();
    let mut t = table("t1", "Orders", 0, 0, 15, 6);
    t["calculated"] = json!([{ "id": "x1", "name": "Double", "formula": "=[amount]*2" }]);
    t["filters"] = json!([{ "column": "region", "op": "eq", "values": ["N"] }]);
    w.run(&[insert("s1", t)]).expect("insert");
    let before = w.objects.clone();
    let applied = w
        .run(&[op(
            json!({ "op": "object_delete", "tab": "s1", "id": "t1" }),
        )])
        .expect("delete");
    assert!(w.ids("s1").is_empty());
    w.run(&applied.inverse).expect("undo");
    assert_eq!(w.objects, before);
    assert_eq!(
        serde_json::to_value(&w.objects["s1"][0]).unwrap()["filters"][0]["column"],
        "region"
    );
}

#[test]
fn deleting_the_middle_object_and_undoing_keeps_the_z_order() {
    let mut w = World::new();
    w.run(&[
        insert("s1", table("t1", "A", 0, 0, 3, 2)),
        insert("s1", chart("c1", 10, 0)),
        insert("s1", chart("c2", 10, 10)),
        insert("s1", chart("c3", 30, 0)),
    ])
    .expect("insert");
    let before = w.objects.clone();
    for id in ["t1", "c1", "c2", "c3"] {
        let applied = w
            .run(&[op(json!({ "op": "object_delete", "tab": "s1", "id": id }))])
            .expect("delete");
        w.run(&applied.inverse).expect("undo");
        assert_eq!(w.objects, before, "undo of deleting {id}");
        // Redo then undo again lands in the same place.
        let again = w
            .run(&[op(json!({ "op": "object_delete", "tab": "s1", "id": id }))])
            .expect("delete again");
        w.run(&again.inverse).expect("undo again");
        assert_eq!(w.ids("s1"), ["t1", "c1", "c2", "c3"], "second undo of {id}");
    }
}

#[test]
fn update_undo_restores_the_previous_definition() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    let before = w.objects.clone();
    let mut changed = table("t1", "Orders", 0, 0, 15, 6);
    changed["sort"] = json!([{ "column": "region", "dir": "desc" }]);
    let applied = w
        .run(&[op(
            json!({ "op": "object_update", "tab": "s1", "object": changed }),
        )])
        .expect("update");
    assert_ne!(w.objects, before);
    w.run(&applied.inverse).expect("undo");
    assert_eq!(w.objects, before);
}

#[test]
fn updating_the_anchor_or_type_is_refused() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    let r = w.run(&[op(json!({ "op": "object_update", "tab": "s1",
                               "object": table("t1", "Orders", 3, 0, 15, 6) }))]);
    assert!(matches!(r, Err(OpFailure::Invalid { .. })), "{r:?}");
    let r = w.run(&[op(
        json!({ "op": "object_update", "tab": "s1", "object": chart("t1", 0, 0) }),
    )]);
    assert!(matches!(r, Err(OpFailure::Invalid { .. })), "{r:?}");
}

#[test]
fn a_paste_half_on_a_footprint_conflicts() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    let paste = op(json!({ "op": "set_range", "tab": "s1", "r": 10, "c": 3,
                           "inputs": (0..10).map(|r| (0..10).map(|c| format!("{r}{c}")).collect::<Vec<_>>()).collect::<Vec<_>>() }));
    let m = overlap(w.run(&[paste]));
    assert!(m.contains("\"Orders\""), "{m}");
}

#[test]
fn a_chart_floats_over_filled_cells() {
    let mut w = World::new();
    w.run(&[set("s1", 2, 2, "x")]).expect("set");
    w.run(&[insert("s1", chart("c1", 0, 0))])
        .expect("a chart never blocks cells");
    w.run(&[set("s1", 3, 3, "y")])
        .expect("and cells never block it");
}

#[test]
fn two_objects_can_swap_places_in_one_request() {
    let mut w = World::new();
    w.run(&[
        insert("s1", table("a1", "A", 0, 0, 5, 2)),
        insert("s1", table("b1", "B", 0, 10, 5, 2)),
    ])
    .expect("setup");
    let mv = |id: &str, r: u32, c: u32| {
        op(json!({ "op": "object_move", "tab": "s1", "id": id, "anchor": { "r": r, "c": c } }))
    };
    // A out of the way, B into A's place, A into B's old place.
    w.run(&[mv("a1", 50, 0), mv("b1", 0, 0), mv("a1", 0, 10)])
        .expect("swap");
    let at = |id: &str| match w.objects["s1"].iter().find(|o| o.id() == id).unwrap() {
        SheetObject::Table { anchor, .. } => (anchor.r, anchor.c),
        _ => unreachable!(),
    };
    assert_eq!(at("a1"), (0, 10));
    assert_eq!(at("b1"), (0, 0));
}

#[test]
fn moving_a_table_onto_another_conflicts() {
    let mut w = World::new();
    w.run(&[
        insert("s1", table("a1", "A", 0, 0, 5, 2)),
        insert("s1", table("b1", "B", 0, 10, 5, 2)),
    ])
    .expect("setup");
    let m = overlap(
        w.run(&[op(json!({ "op": "object_move", "tab": "s1", "id": "b1",
                                       "anchor": { "r": 2, "c": 1 } }))]),
    );
    assert!(m.contains("\"A\""), "{m}");
}

#[test]
fn moving_into_a_fill_sheet_table_conflicts() {
    let mut w = World::new();
    let mut full = table("f1", "Full", 0, 0, 15, 3);
    full["fill_sheet"] = json!(true);
    w.run(&[
        insert("s2", full),
        insert("s1", table("a1", "A", 0, 0, 5, 2)),
    ])
    .expect("setup");
    let m = overlap(
        w.run(&[op(json!({ "op": "object_move", "tab": "s1", "id": "a1",
                                       "anchor": { "r": 0, "c": 0 }, "to_tab": "s2" }))]),
    );
    assert!(m.contains("\"Full\""), "{m}");
}

#[test]
fn clear_over_a_footprint_keeps_the_object() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    w.run(&[op(
        json!({ "op": "clear", "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 20, "c1": 8 },
                       "what": "all" }),
    )])
    .expect("clear is not a write");
    assert_eq!(w.ids("s1"), ["t1"]);
}

#[test]
fn an_unknown_object_id_is_an_invalid_op() {
    let mut w = World::new();
    let r = w.run(&[op(
        json!({ "op": "object_delete", "tab": "s1", "id": "nope" }),
    )]);
    assert!(matches!(r, Err(OpFailure::Invalid { .. })), "{r:?}");
}

#[test]
fn the_applied_result_names_the_changed_sheets_and_counts_object_ops() {
    let mut w = World::new();
    let a = w
        .run(&[
            insert("s1", chart("c1", 0, 0)),
            op(json!({ "op": "object_move", "tab": "s1", "id": "c1",
                          "anchor": { "r": 1, "c": 1 }, "to_tab": "s2" })),
            set("s1", 0, 0, "x"),
        ])
        .expect("ops");
    assert_eq!(
        a.object_tabs,
        BTreeSet::from(["s1".to_string(), "s2".to_string()])
    );
    assert_eq!(a.objects_changed, 2);
}

#[test]
fn nudging_a_table_down_by_one_row_does_not_collide_with_itself() {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", 0, 0, 15, 6))])
        .expect("insert");
    w.run(&[op(
        json!({ "op": "object_move", "tab": "s1", "id": "t1", "anchor": { "r": 1, "c": 0 } }),
    )])
    .expect("a footprint never blocks its own move");
}
