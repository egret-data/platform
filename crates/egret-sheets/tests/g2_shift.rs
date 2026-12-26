//! G2 T6 — row and column inserts and deletes move object anchors (plan
//! 2026-12-24-r5-sheets-g2-doc-v3-plan.md T6). Pure: grids and objects in memory.
#![allow(dead_code)]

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

fn anchor(w: &World, tab: &str, id: &str) -> (u32, u32) {
    match w.objects[tab]
        .iter()
        .find(|o| o.id() == id)
        .expect("object")
    {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => (anchor.r, anchor.c),
    }
}

fn rows(kind: &str, at: u32, count: u32) -> CellOp {
    op(json!({ "op": kind, "tab": "s1", "at": at, "count": count }))
}

fn world_with_table_at(r: u32, c: u32) -> World {
    let mut w = World::new();
    w.run(&[insert("s1", table("t1", "Orders", r, c, 15, 3))])
        .expect("insert");
    w
}

#[track_caller]
fn conflict(r: Result<egret_sheets::sheet::ops::Applied, OpFailure>) -> String {
    match r {
        Err(OpFailure::ObjectOverlap { reason, .. }) => reason,
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[test]
fn an_insert_at_or_before_the_anchor_shifts_the_table() {
    let mut w = world_with_table_at(5, 0);
    w.run(&[rows("insert_rows", 0, 3)]).expect("before");
    assert_eq!(anchor(&w, "s1", "t1"), (8, 0));
    w.run(&[rows("insert_rows", 8, 2)]).expect("at the anchor");
    assert_eq!(anchor(&w, "s1", "t1"), (10, 0));
}

#[test]
fn an_insert_inside_the_footprint_is_a_conflict_naming_the_table() {
    let mut w = world_with_table_at(5, 0);
    for at in [6, 12, 21] {
        let m = conflict(w.run(&[rows("insert_rows", at, 1)]));
        assert!(m.contains("\"Orders\""), "{m}");
    }
    assert_eq!(
        anchor(&w, "s1", "t1"),
        (5, 0),
        "a refused request changes nothing it keeps"
    );
}

#[test]
fn an_insert_just_below_the_footprint_does_not_move_it() {
    let mut w = world_with_table_at(5, 0);
    // Rows 5..=21 are the footprint (caption, header, 15 data rows).
    w.run(&[rows("insert_rows", 22, 4)]).expect("below");
    assert_eq!(anchor(&w, "s1", "t1"), (5, 0));
}

#[test]
fn column_inserts_follow_the_same_rule() {
    let mut w = world_with_table_at(0, 2);
    w.run(&[rows("insert_cols", 2, 1)])
        .expect("at the anchor column");
    assert_eq!(anchor(&w, "s1", "t1"), (0, 3));
    conflict(w.run(&[rows("insert_cols", 4, 1)]));
    w.run(&[rows("insert_cols", 6, 1)]).expect("right of it");
    assert_eq!(anchor(&w, "s1", "t1"), (0, 3));
}

#[test]
fn a_delete_above_moves_up_and_a_delete_through_the_footprint_conflicts() {
    let mut w = world_with_table_at(10, 0);
    w.run(&[rows("delete_rows", 2, 3)]).expect("above");
    assert_eq!(anchor(&w, "s1", "t1"), (7, 0));
    let m = conflict(w.run(&[rows("delete_rows", 5, 3)]));
    assert!(m.contains("\"Orders\""), "{m}");
    conflict(w.run(&[rows("delete_rows", 20, 5)]));
    w.run(&[rows("delete_rows", 30, 2)]).expect("below");
    assert_eq!(anchor(&w, "s1", "t1"), (7, 0));
}

#[test]
fn undo_restores_the_anchors_after_an_insert_and_after_a_delete() {
    let mut w = world_with_table_at(5, 0);
    let before = w.objects.clone();
    let a = w.run(&[rows("insert_rows", 0, 3)]).expect("insert");
    w.run(&a.inverse).expect("undo");
    assert_eq!(w.objects, before);
    let a = w.run(&[rows("delete_rows", 0, 4)]).expect("delete");
    assert_eq!(anchor(&w, "s1", "t1"), (1, 0));
    w.run(&a.inverse).expect("undo");
    assert_eq!(w.objects, before);
}

#[test]
fn a_chart_is_clamped_and_its_undo_puts_it_back() {
    let mut w = World::new();
    w.run(&[insert("s1", chart("c1", 5, 1))]).expect("insert");
    let before = w.objects.clone();
    let a = w
        .run(&[rows("delete_rows", 4, 2)])
        .expect("a chart never blocks a delete");
    assert_eq!(
        anchor(&w, "s1", "c1"),
        (4, 1),
        "its row is gone: it takes the next one"
    );
    w.run(&a.inverse).expect("undo");
    assert_eq!(w.objects, before);
}

#[test]
fn a_chart_below_a_delete_moves_up_and_one_above_stays() {
    let mut w = World::new();
    w.run(&[
        insert("s1", chart("c1", 10, 1)),
        insert("s1", chart("c2", 1, 1)),
    ])
    .expect("insert");
    w.run(&[rows("delete_rows", 3, 2)]).expect("delete");
    assert_eq!(anchor(&w, "s1", "c1"), (8, 1));
    assert_eq!(anchor(&w, "s1", "c2"), (1, 1));
}

#[test]
fn pushing_a_table_past_the_last_row_is_a_conflict() {
    let mut w = world_with_table_at(MAX_ROWS - 30, 0);
    let m = conflict(w.run(&[rows("insert_rows", 0, 100)]));
    assert!(m.contains("last row"), "{m}");
    assert_eq!(anchor(&w, "s1", "t1"), (MAX_ROWS - 30, 0));
}

#[test]
fn a_fill_sheet_table_takes_no_insert_or_delete() {
    let mut w = World::new();
    let mut full = table("f1", "Full", 0, 0, 15, 3);
    full["fill_sheet"] = json!(true);
    w.run(&[insert("s1", full)]).expect("insert");
    conflict(w.run(&[rows("insert_rows", 0, 1)]));
    conflict(w.run(&[rows("delete_cols", 0, 1)]));
}

#[test]
fn objects_on_other_sheets_do_not_move() {
    let mut w = World::new();
    w.run(&[insert("s2", table("t2", "Other", 5, 0, 15, 3))])
        .expect("insert");
    w.run(&[rows("insert_rows", 0, 3)]).expect("on s1");
    assert_eq!(anchor(&w, "s2", "t2"), (5, 0));
}
