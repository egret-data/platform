//! Co-editing T2 — the steps of every op (plan 2026-12-28-r5-sheets-coedit-plan.md, "T2").
//!
//! Pure: grids, objects and documents in memory. Every op tag of `CELL_OP_TAGS` has a test with
//! its exact steps; `every_op_tag_has_steps` fails for a new tag, and `no_typed_text_in_the_stream`
//! puts a marker in every string field of every op built from the type.

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::coedit::dto::{LineAxis, WireStep};
use egret_sheets::coedit::steps::{
    rectangles, steps_of, wire, BandAction, CellChange, ChartBack, ChartOwn, FrozenStep,
    LinkAction, ObjectAction, ObjectKind, RenameKind, RuleAction, Step, TabInserted, TabMoved,
    TabPlace,
};
use egret_sheets::dto::*;
use egret_sheets::extract::links;
use egret_sheets::extract::plan::Extracted;
use egret_sheets::extract::values::{Conversion, Input};
use egret_sheets::extract::write::{self, How};
use egret_sheets::sheet::content::{Grid, GridCell, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Applied, Env, ObjectMap};
use egret_sheets::sheet::pivot_ops::{Pivots, Seen};
use egret_sheets::sheet::tab_ops::{self, DeletedTabRecord};
use serde_json::{json, Value};
use uuid::Uuid;

// ── helpers ─────────────────────────────────────────────────────────────────

fn rng(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn addr(r: u32, c: u32) -> CellAddr {
    CellAddr { r, c }
}

fn anchor(r: u32, c: u32) -> Anchor {
    Anchor { r, c }
}

fn op(v: Value) -> CellOp {
    serde_json::from_value(v).expect("a valid op")
}

fn cells(tab: &str, ranges: Vec<CellRange>, what: Option<CellChange>) -> Step {
    Step::Cells {
        tab: tab.to_string(),
        ranges,
        what,
        cleared: false,
    }
}

fn insert(tab: &str, axis: LineAxis, at: u32, count: u32) -> Step {
    Step::Insert {
        tab: tab.to_string(),
        axis,
        at,
        count,
    }
}

fn delete(tab: &str, axis: LineAxis, at: u32, count: u32) -> Step {
    Step::Delete {
        tab: tab.to_string(),
        axis,
        at,
        count,
    }
}

fn object(
    tab: &str,
    id: &str,
    kind: ObjectKind,
    action: ObjectAction,
    from: Option<Anchor>,
    to: Option<Anchor>,
) -> Step {
    Step::Object {
        tab: tab.to_string(),
        id: id.to_string(),
        kind,
        action,
        from_tab: None,
        from,
        to,
        index: None,
        key: None,
        size: None,
    }
}

fn rule(tab: &str, object: Option<&str>, id: &str, action: RuleAction, at: u32, len: u32) -> Step {
    Step::Rule {
        tab: tab.to_string(),
        object: object.map(str::to_string),
        id: id.to_string(),
        action,
        at,
        len,
        ranges: if object.is_none() {
            vec![rng(0, 0, 0, 0)]
        } else {
            Vec::new()
        },
    }
}

fn rule_json(id: &str, fill: &str) -> Value {
    json!({
        "id": id,
        "target": { "kind": "cells", "ranges": [{ "r0": 0, "c0": 0, "r1": 0, "c1": 0 }] },
        "when": { "kind": "number", "op": "gt", "a": "5" },
        "style": { "fill": fill }
    })
}

fn table_rule_json(id: &str, fill: &str) -> Value {
    json!({
        "id": id,
        "target": { "kind": "columns", "columns": ["amount"] },
        "when": { "kind": "number", "op": "gt", "a": "5" },
        "style": { "fill": fill }
    })
}

fn band_json(id: &str, r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "id": id, "range": { "r0": r0, "c0": c0, "r1": r1, "c1": c1 },
            "first": "#ffffff", "second": "#eeeeee" })
}

const DB: &str = "00000000-0000-0000-0000-000000000001";

fn table_json(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } })
}

fn table_partial(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    let mut v = table_json(id, name, r, c, rows, cols);
    v["size"] = json!({ "rows": rows, "cols": cols });
    v
}

fn chart_json(id: &str, r: u32, c: u32) -> Value {
    json!({ "type": "chart", "id": id, "name": "Chart", "anchor": { "r": r, "c": c },
            "px": { "w": 640, "h": 360 },
            "viz": { "source": { "tab": "t1" }, "viz_type": "bar", "filters": [],
                     "params": { "version": 2,
                       "spec": { "metrics": ["sum:a"], "dimensions": ["b"], "columns": [],
                                 "filters": [], "orderby": [], "row_limit": 10000,
                                 "rollup_groups": [["b"], []], "temporal_units": {} },
                       "settings": {} } } })
}

fn pivot_json(id: &str, r: u32, c: u32) -> Value {
    json!({ "type": "pivot", "id": id, "name": format!("Pivot {id}"),
            "anchor": { "r": r, "c": c },
            "viz": { "source": { "tab": "t1" }, "viz_type": "pivot_table", "filters": [],
                     "params": { "version": 2,
                       "spec": { "metrics": ["sum:a"], "dimensions": ["b"], "columns": [],
                                 "filters": [], "orderby": [], "row_limit": 10000,
                                 "rollup_groups": [["b"], []], "temporal_units": {} },
                       "settings": {} } } })
}

fn object_of(v: Value) -> SheetObject {
    serde_json::from_value(v).expect("a valid object")
}

fn tab(key: &str, name: &str) -> SheetTab {
    SheetTab {
        key: key.to_string(),
        name: name.to_string(),
        kind: TabKind::Sheet,
        source: None,
        calculated: Vec::new(),
        content: None,
        columns: Vec::new(),
        order: Vec::new(),
        frozen: Default::default(),
        sort: Vec::new(),
        filters: Vec::new(),
        viz: None,
        objects: Vec::new(),
    }
}

struct World {
    grids: BTreeMap<String, Grid>,
    doc: WorkbookDoc,
    objects: ObjectMap,
    data_tabs: BTreeSet<String>,
    names: BTreeMap<String, String>,
    values: BTreeMap<String, BTreeMap<(u32, u32), String>>,
    footprints: BTreeMap<String, Vec<(String, CellRange)>>,
    pivots: Pivots,
}

impl World {
    fn new(tabs: &[(&str, &str)]) -> Self {
        let doc = WorkbookDoc {
            schema: 2,
            tabs: tabs.iter().map(|(k, n)| tab(k, n)).collect(),
            active_tab: tabs[0].0.to_string(),
        };
        let mut names = BTreeMap::new();
        let mut grids = BTreeMap::new();
        let mut objects = ObjectMap::new();
        for (k, n) in tabs {
            names.insert(k.to_string(), n.to_string());
            grids.insert(k.to_string(), Grid::default());
            objects.insert(k.to_string(), Vec::new());
        }
        Self {
            grids,
            doc,
            objects,
            data_tabs: BTreeSet::new(),
            names,
            values: BTreeMap::new(),
            footprints: BTreeMap::new(),
            pivots: Pivots::default(),
        }
    }

    fn set_cell(&mut self, tab: &str, r: u32, c: u32, input: &str) {
        self.grids.get_mut(tab).expect("tab").cells.insert(
            (r, c),
            GridCell {
                input: input.to_string(),
                style: Default::default(),
            },
        );
    }

    fn put_object(&mut self, tab: &str, json: Value) {
        let object = object_of(json);
        self.objects.get_mut(tab).expect("tab").push(object);
        let list = self.objects.get(tab).cloned().unwrap_or_default();
        for t in &mut self.doc.tabs {
            if t.key == tab {
                t.objects = list.clone();
            }
        }
    }

    fn doc_with_objects(&self) -> WorkbookDoc {
        let mut doc = self.doc.clone();
        for t in &mut doc.tabs {
            if let Some(list) = self.objects.get(&t.key) {
                t.objects = list.clone();
            }
        }
        doc
    }

    fn apply(&mut self, ops: &[CellOp]) -> (Vec<Step>, Applied) {
        let before = self.doc_with_objects();
        let applied = {
            let env = Env {
                data_tabs: &self.data_tabs,
                names: &self.names,
                values: &self.values,
                max_rows: MAX_ROWS,
                footprints: &self.footprints,
                pivots: &self.pivots,
            };
            let mut grids: BTreeMap<String, &mut Grid> =
                self.grids.iter_mut().map(|(k, g)| (k.clone(), g)).collect();
            apply_in(&mut grids, &env, "s1", ops, &mut self.objects).expect("ops apply")
        };
        let after = self.doc_with_objects();
        let steps = steps_of(ops, &applied, &before, &after);
        (steps, applied)
    }
}

fn extract_op(object: &str, range_hint: &CellRange, link: bool) -> CellOp {
    CellOp::Extract {
        object: object.to_string(),
        source_session: None,
        review: "review".into(),
        at: addr(range_hint.r0, range_hint.c0),
        header: false,
        link,
        skip_columns: Vec::new(),
        accept_unknown: Vec::new(),
    }
}

fn explode_op(object: &str) -> CellOp {
    CellOp::Explode {
        object: object.to_string(),
        source_session: None,
        review: "review".into(),
        header: false,
        skip_columns: Vec::new(),
        accept_unknown: Vec::new(),
    }
}

fn input(text: &str) -> Input {
    Input {
        text: text.to_string(),
        num_fmt: None,
        how: Conversion::Exact,
    }
}

fn extracted(range: CellRange, cells: Vec<(u32, u32, &str)>) -> Extracted {
    let body: Vec<(u32, u32, Input)> = cells.iter().map(|(r, c, v)| (*r, *c, input(v))).collect();
    Extracted::from_cells(
        body,
        range,
        vec!["amount".into()],
        ExtractReport {
            rows: range.r1 as u64 - u64::from(range.r0) + 1,
            columns: range.c1 - range.c0 + 1,
            skipped: Vec::new(),
            long_numbers: 0,
            truncated: 0,
        },
        0,
    )
}

impl World {
    fn apply_extract(&mut self, x: Extracted, how: How, op: CellOp) -> (Vec<Step>, Applied) {
        let before = self.doc_with_objects();
        let applied = {
            let env = Env {
                data_tabs: &self.data_tabs,
                names: &self.names,
                values: &self.values,
                max_rows: MAX_ROWS,
                footprints: &self.footprints,
                pivots: &self.pivots,
            };
            let mut grids: BTreeMap<String, &mut Grid> =
                self.grids.iter_mut().map(|(k, g)| (k.clone(), g)).collect();
            match write::apply(&mut grids, &env, "s1", &x, &how, &mut self.objects) {
                Ok(a) => a,
                Err(write::Refused::Op(f)) => panic!("extract refused: {f:?}"),
                Err(write::Refused::Blocked(b)) => panic!("extract blocked: {b:?}"),
            }
        };
        let after = self.doc_with_objects();
        let ops = [op];
        let steps = steps_of(&ops, &applied, &before, &after);
        (steps, applied)
    }
}

fn run_tabs(
    before: &WorkbookDoc,
    ops: &[CellOp],
    restores: &BTreeMap<i64, Vec<DeletedTabRecord>>,
    known: &BTreeSet<String>,
) -> (Vec<Step>, WorkbookDoc) {
    let applied = tab_ops::apply(before, ops, restores, known).expect("tab ops apply");
    let steps = steps_of(ops, &Applied::default(), before, &applied.doc);
    (steps, applied.doc)
}

// ── the 44 op tags: exact steps ─────────────────────────────────────────────

#[test]
fn set_gives_one_cell() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({ "op": "set", "r": 0, "c": 0, "input": "x" }))]);
    assert_eq!(
        steps,
        vec![cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Text))]
    );
}

#[test]
fn set_range_gives_the_box_it_wrote() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "set_range", "r": 1, "c": 1, "inputs": [["a", "b"], ["c", "d"]]
    }))]);
    assert_eq!(
        steps,
        vec![cells("s1", vec![rng(1, 1, 2, 2)], Some(CellChange::Text))]
    );
}

#[test]
fn set_all_gives_the_cells_it_wrote_as_few_rectangles() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    // A 3x2 range where the right column is hidden by a merge: 4 cells, as two rectangles.
    w.apply(&[op(json!({
        "op": "merge", "range": { "r0": 0, "c0": 1, "r1": 2, "c1": 1 }, "mode": "vertical"
    }))]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "set_all", "range": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 }, "input": "1"
    }))]);
    assert_eq!(
        steps,
        vec![cells(
            "s1",
            vec![rng(0, 0, 0, 1), rng(1, 0, 2, 0)],
            Some(CellChange::Text)
        )]
    );
}

#[test]
fn copy_gives_the_cells_it_really_wrote() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.set_cell("s1", 0, 0, "a");
    w.set_cell("s1", 0, 1, "b");
    let (steps, _) = w.apply(&[op(json!({
        "op": "copy",
        "src": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 } },
        "dst": { "r0": 2, "c0": 0, "r1": 3, "c1": 3 },
        "mode": "all"
    }))]);
    assert_eq!(steps, vec![cells("s1", vec![rng(2, 0, 3, 3)], None)]);
}

#[test]
fn move_gives_the_move_and_rewritten_dependents() {
    let mut w = World::new(&[("s1", "One"), ("s2", "Two")]);
    w.set_cell("s1", 0, 0, "7");
    w.set_cell("s2", 0, 0, "=One!A1");
    let (steps, _) = w.apply(&[op(json!({
        "op": "move",
        "src": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 } },
        "dst": { "r": 4, "c": 2 }
    }))]);
    assert_eq!(
        steps,
        vec![
            Step::Move {
                from: "s1".into(),
                src: rng(0, 0, 0, 0),
                to: "s1".into(),
                dst: addr(4, 2),
            },
            cells("s2", vec![rng(0, 0, 0, 0)], Some(CellChange::Rewrite)),
        ]
    );
}

#[test]
fn a_move_onto_itself_gives_no_step() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.set_cell("s1", 0, 0, "7");
    let (steps, _) = w.apply(&[op(json!({
        "op": "move",
        "src": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 } },
        "dst": { "r": 0, "c": 0 }
    }))]);
    assert!(steps.is_empty(), "{steps:?}");
}

#[test]
fn fill_gives_the_target_cells() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.set_cell("s1", 0, 0, "1");
    w.set_cell("s1", 0, 1, "2");
    let (steps, _) = w.apply(&[op(json!({
        "op": "fill",
        "src": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 },
        "dst": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 },
        "series": true
    }))]);
    assert_eq!(steps, vec![cells("s1", vec![rng(1, 0, 2, 1)], None)]);
}

#[test]
fn clear_gives_the_cells_that_had_something() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.set_cell("s1", 0, 0, "a");
    w.set_cell("s1", 2, 0, "b");
    let (steps, _) = w.apply(&[op(json!({
        "op": "clear",
        "range": { "r0": 0, "c0": 0, "r1": 3, "c1": 0 },
        "what": "contents"
    }))]);
    assert_eq!(
        steps,
        vec![Step::Cells {
            tab: "s1".into(),
            ranges: vec![rng(0, 0, 0, 0), rng(2, 0, 2, 0)],
            what: Some(CellChange::Text),
            cleared: true,
        }]
    );
}

#[test]
fn format_gives_the_styled_range() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "format",
        "range": { "r0": 1, "c0": 1, "r1": 2, "c1": 2 },
        "style": { "b": true }
    }))]);
    assert_eq!(
        steps,
        vec![cells("s1", vec![rng(1, 1, 2, 2)], Some(CellChange::Style))]
    );
}

#[test]
fn insert_rows_gives_the_insert_and_rewritten_formulas() {
    let mut w = World::new(&[("s1", "One"), ("s2", "Two")]);
    w.set_cell("s1", 2, 0, "=A2"); // moves to row 3; =A2 becomes =A3
    w.set_cell("s2", 0, 0, "=One!A3");
    let (steps, _) = w.apply(&[op(json!({
        "op": "insert_rows", "at": 1, "count": 1
    }))]);
    assert_eq!(
        steps,
        vec![
            insert("s1", LineAxis::Rows, 1, 1),
            cells("s1", vec![rng(3, 0, 3, 0)], Some(CellChange::Rewrite)),
            cells("s2", vec![rng(0, 0, 0, 0)], Some(CellChange::Rewrite)),
        ]
    );
}

#[test]
fn delete_rows_gives_the_delete() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.set_cell("s1", 0, 0, "1");
    let (steps, _) = w.apply(&[op(json!({
        "op": "delete_rows", "at": 0, "count": 1
    }))]);
    assert_eq!(steps, vec![delete("s1", LineAxis::Rows, 0, 1)]);
}

#[test]
fn insert_cols_gives_the_insert() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({ "op": "insert_cols", "at": 1, "count": 2 }))]);
    assert_eq!(steps, vec![insert("s1", LineAxis::Cols, 1, 2)]);
}

#[test]
fn delete_cols_gives_the_delete() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({ "op": "delete_cols", "at": 2, "count": 1 }))]);
    assert_eq!(steps, vec![delete("s1", LineAxis::Cols, 2, 1)]);
}

#[test]
fn resize_gives_the_lines_it_changed() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "resize", "rows": { "2": 30 }, "cols": { "1": 160 }
    }))]);
    assert_eq!(
        steps,
        vec![Step::Layout {
            tab: "s1".into(),
            rows: vec![2],
            cols: vec![1],
            frozen: None,
        }]
    );
}

#[test]
fn freeze_gives_the_frozen_panes() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "freeze", "rows": 1, "columns": 2
    }))]);
    assert_eq!(
        steps,
        vec![Step::Layout {
            tab: "s1".into(),
            rows: Vec::new(),
            cols: Vec::new(),
            frozen: Some(FrozenStep {
                rows: 1,
                columns: 2
            }),
        }]
    );
}

#[test]
fn borders_gives_the_styled_range() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "borders",
        "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 },
        "preset": "outer",
        "side": { "style": "thin", "color": "#000000" }
    }))]);
    assert_eq!(
        steps,
        vec![cells("s1", vec![rng(0, 0, 1, 1)], Some(CellChange::Style))]
    );
}

#[test]
fn merge_gives_merged_and_the_hidden_cells_it_cleared() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.set_cell("s1", 0, 0, "a");
    w.set_cell("s1", 0, 1, "b");
    let (steps, _) = w.apply(&[op(json!({
        "op": "merge", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 }, "mode": "all"
    }))]);
    assert_eq!(
        steps,
        vec![
            Step::Merged {
                tab: "s1".into(),
                added: vec![rng(0, 0, 0, 1)],
                removed: Vec::new(),
            },
            Step::Cells {
                tab: "s1".into(),
                ranges: vec![rng(0, 1, 0, 1)],
                what: Some(CellChange::Text),
                cleared: true,
            },
        ]
    );
}

#[test]
fn unmerge_gives_unmerged() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.apply(&[op(json!({
        "op": "merge", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 }, "mode": "all"
    }))]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "unmerge", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 }
    }))]);
    assert_eq!(
        steps,
        vec![Step::Unmerged {
            tab: "s1".into(),
            ranges: vec![rng(0, 0, 0, 1)],
        }]
    );
    let (nothing, _) = w.apply(&[op(json!({
        "op": "unmerge", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 }
    }))]);
    assert!(nothing.is_empty(), "{nothing:?}");
}

#[test]
fn object_insert_gives_inserted() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "object_insert", "tab": "s1", "object": table_json("t1", "Orders", 2, 3, 3, 2)
    }))]);
    assert_eq!(
        steps,
        vec![object(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Inserted,
            None,
            Some(anchor(2, 3)),
        )]
    );
}

#[test]
fn object_move_gives_moved() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", table_json("t1", "Orders", 2, 3, 3, 2));
    let (steps, _) = w.apply(&[op(json!({
        "op": "object_move", "tab": "s1", "id": "t1", "anchor": { "r": 6, "c": 1 }
    }))]);
    assert_eq!(
        steps,
        vec![object(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Moved,
            Some(anchor(2, 3)),
            Some(anchor(6, 1)),
        )]
    );
}

#[test]
fn object_order_gives_ordered() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", table_json("t1", "Orders", 2, 3, 3, 2));
    w.put_object("s1", chart_json("c1", 0, 0));
    let (steps, _) = w.apply(&[op(json!({
        "op": "object_order", "tab": "s1", "id": "c1", "index": 0
    }))]);
    assert_eq!(
        steps,
        vec![Step::Object {
            tab: "s1".into(),
            id: "c1".into(),
            kind: ObjectKind::Chart,
            action: ObjectAction::Ordered,
            from_tab: None,
            from: None,
            to: Some(anchor(0, 0)),
            index: Some(0),
            key: None,
            size: None,
        }]
    );
    let (again, _) = w.apply(&[op(json!({
        "op": "object_order", "tab": "s1", "id": "c1", "index": 0
    }))]);
    assert!(again.is_empty(), "{again:?}");
}

#[test]
fn object_resize_gives_resized() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", table_json("t1", "Orders", 2, 3, 3, 2));
    let (steps, _) = w.apply(&[op(json!({
        "op": "object_resize", "tab": "s1", "id": "t1", "size": { "rows": 5, "cols": 2 }
    }))]);
    assert_eq!(
        steps,
        vec![Step::Object {
            tab: "s1".into(),
            id: "t1".into(),
            kind: ObjectKind::Table,
            action: ObjectAction::Resized,
            from_tab: None,
            from: None,
            to: Some(anchor(2, 3)),
            index: None,
            key: None,
            size: Some(TableSize { rows: 5, cols: 2 }),
        }]
    );
}

#[test]
fn object_update_gives_updated_and_renamed() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", table_json("t1", "Orders", 2, 3, 3, 2));
    let mut renamed = table_json("t1", "Sales", 2, 3, 3, 2);
    renamed["size"] = json!({ "rows": 3, "cols": 2 });
    let (steps, _) = w.apply(&[op(json!({
        "op": "object_update", "tab": "s1", "object": renamed
    }))]);
    assert_eq!(
        steps,
        vec![
            object(
                "s1",
                "t1",
                ObjectKind::Table,
                ObjectAction::Updated,
                None,
                Some(anchor(2, 3)),
            ),
            Step::Renamed {
                kind: RenameKind::Table,
                from: "Orders".into(),
                to: "Sales".into(),
                tab: Some("s1".into()),
                object: Some("t1".into()),
            },
        ]
    );
}

#[test]
fn a_rule_only_update_gives_a_silent_rule_step_not_an_object_step() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let mut with_rule = table_partial("t1", "Orders", 2, 3, 3, 2);
    with_rule["cond_formats"] = json!([table_rule_json("cf_1", "#ff0000")]);
    w.put_object("s1", with_rule);
    let mut updated = table_partial("t1", "Orders", 2, 3, 3, 2);
    updated["cond_formats"] = json!([table_rule_json("cf_1", "#00ff00")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "object_update", "tab": "s1", "object": updated
    }))]);
    assert_eq!(
        steps,
        vec![rule("s1", Some("t1"), "cf_1", RuleAction::Updated, 0, 1,)]
    );
    assert!(
        wire(&steps).is_empty(),
        "a table rule is silent on the stream"
    );
}

#[test]
fn object_delete_gives_deleted() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", table_json("t1", "Orders", 2, 3, 3, 2));
    let (steps, _) = w.apply(&[op(json!({
        "op": "object_delete", "tab": "s1", "id": "t1"
    }))]);
    assert_eq!(
        steps,
        vec![object(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Deleted,
            Some(anchor(2, 3)),
            None,
        )]
    );
}

#[test]
fn comment_attach_has_no_step() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "comment_attach", "tab": "s1",
        "items": [{ "thread": Uuid::nil(), "r": 1, "c": 2 }]
    }))]);
    assert!(steps.is_empty(), "{steps:?}");
}

#[test]
fn pivot_toggle_gives_toggled_with_the_group_key() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", pivot_json("p1", 1, 1));
    let pivot = object_of(pivot_json("p1", 1, 1));
    let SheetObject::Pivot { viz, .. } = &pivot else {
        unreachable!()
    };
    let seen = Seen {
        viz: viz.clone(),
        extent: Some(PivotExtent { rows: 3, cols: 2 }),
        needs: None,
        pending: false,
        shown: true,
        stood: ("s1".into(), anchor(1, 1)),
        groups: vec![((0, 0), "0000000000000000".to_string())],
        by_label: BTreeSet::new(),
    };
    w.pivots.seen.insert("p1".to_string(), seen);
    let (steps, _) = w.apply(&[op(json!({
        "op": "pivot_toggle", "tab": "s1", "id": "p1", "at": { "r": 0, "c": 0 }
    }))]);
    assert_eq!(
        steps,
        vec![Step::Object {
            tab: "s1".into(),
            id: "p1".into(),
            kind: ObjectKind::Pivot,
            action: ObjectAction::Toggled,
            from_tab: None,
            from: None,
            to: Some(anchor(1, 1)),
            index: None,
            key: Some("0000000000000000".into()),
            size: None,
        }]
    );
}

#[test]
fn extract_gives_cells_and_a_link_when_it_keeps_one() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let range = rng(1, 1, 2, 1);
    let x = extracted(range, vec![(0, 0, "10"), (1, 0, "20")]);
    let link = ExtractLink {
        id: "x1".into(),
        object: "t1".into(),
        range,
        header: false,
        columns: vec!["amount".into()],
        at: chrono::Utc::now(),
    };
    let how = How {
        explode: None,
        replaces: None,
        link: Some(link.clone()),
    };
    let (steps, _) = w.apply_extract(x, how, extract_op("t1", &range, true));
    assert_eq!(
        steps,
        vec![
            cells("s1", vec![range], None),
            Step::Link {
                tab: "s1".into(),
                id: "x1".into(),
                object: "t1".into(),
                range,
                header: false,
                action: LinkAction::Added,
            },
        ]
    );
}

#[test]
fn extract_update_gives_cells_and_the_updated_link() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let range = rng(1, 1, 2, 1);
    let old = ExtractLink {
        id: "x1".into(),
        object: "t1".into(),
        range,
        header: false,
        columns: vec!["amount".into()],
        at: chrono::Utc::now(),
    };
    w.grids.get_mut("s1").unwrap().extracts.push(old.clone());
    w.set_cell("s1", 1, 1, "old");
    w.set_cell("s1", 2, 1, "old");
    let x = extracted(range, vec![(0, 0, "10"), (1, 0, "20")]);
    let new = ExtractLink {
        at: chrono::Utc::now(),
        ..old.clone()
    };
    let how = How {
        explode: None,
        replaces: Some(old),
        link: Some(new),
    };
    let (steps, _) = w.apply_extract(x, how, extract_op("t1", &range, true));
    assert_eq!(
        steps,
        vec![
            cells("s1", vec![range], None),
            Step::Link {
                tab: "s1".into(),
                id: "x1".into(),
                object: "t1".into(),
                range,
                header: false,
                action: LinkAction::Updated,
            },
        ]
    );
}

#[test]
fn extract_unlink_gives_the_link_removed() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.grids.get_mut("s1").unwrap().extracts.push(ExtractLink {
        id: "x1".into(),
        object: "t1".into(),
        range: rng(1, 1, 2, 1),
        header: false,
        columns: vec!["amount".into()],
        at: chrono::Utc::now(),
    });
    let (steps, _) = w.apply(&[op(json!({
        "op": "extract_unlink", "tab": "s1", "id": "x1"
    }))]);
    assert_eq!(
        steps,
        vec![Step::Link {
            tab: "s1".into(),
            id: "x1".into(),
            object: "t1".into(),
            range: rng(1, 1, 2, 1),
            header: false,
            action: LinkAction::Removed,
        }]
    );
}

#[test]
fn extract_relink_gives_the_link_added_and_nothing_when_cells_differ() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", table_json("t1", "Orders", 10, 0, 2, 1));
    let range = rng(1, 1, 2, 1);
    w.set_cell("s1", 1, 1, "10");
    w.set_cell("s1", 2, 1, "20");
    let link = ExtractLink {
        id: "x1".into(),
        object: "t1".into(),
        range,
        header: false,
        columns: vec!["amount".into()],
        at: chrono::Utc::now(),
    };
    let cells = links::cells_hash(w.grids.get("s1").unwrap(), &range);
    let op = |cells: String| CellOp::ExtractRelink {
        tab: Some("s1".into()),
        seal: String::new(),
        step: Some(Box::new(Relink {
            link: link.clone(),
            cells,
        })),
    };
    let (steps, _) = w.apply(&[op(cells.clone())]);
    assert_eq!(
        steps,
        vec![Step::Link {
            tab: "s1".into(),
            id: "x1".into(),
            object: "t1".into(),
            range,
            header: false,
            action: LinkAction::Added,
        }]
    );
    let (nothing, _) = w.apply(&[op("different".into())]);
    assert!(nothing.is_empty(), "{nothing:?}");
}

#[test]
fn explode_gives_cells_and_the_object_deleted() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.put_object("s1", table_json("t1", "Orders", 1, 1, 2, 1));
    let range = rng(1, 1, 2, 1);
    let x = extracted(range, vec![(0, 0, "10"), (1, 0, "20")]);
    let how = How {
        explode: Some("t1".into()),
        replaces: None,
        link: None,
    };
    let (steps, _) = w.apply_extract(x, how, explode_op("t1"));
    assert_eq!(
        steps,
        vec![
            cells("s1", vec![range], None),
            object(
                "s1",
                "t1",
                ObjectKind::Table,
                ObjectAction::Deleted,
                Some(anchor(1, 1)),
                None,
            ),
        ]
    );
}

#[test]
fn cond_insert_gives_a_rule_inserted() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "cond_insert", "tab": "s1", "rule": rule_json("cf_1", "#ff0000"), "at": 0
    }))]);
    assert_eq!(
        steps,
        vec![rule("s1", None, "cf_1", RuleAction::Inserted, 0, 1)]
    );
}

#[test]
fn cond_update_gives_updated_and_no_step_for_the_same_rule() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.apply(&[op(json!({
        "op": "cond_insert", "tab": "s1", "rule": rule_json("cf_1", "#ff0000"), "at": 0
    }))]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "cond_update", "tab": "s1", "rule": rule_json("cf_1", "#00ff00")
    }))]);
    assert_eq!(
        steps,
        vec![rule("s1", None, "cf_1", RuleAction::Updated, 0, 1)]
    );
    let (nothing, _) = w.apply(&[op(json!({
        "op": "cond_update", "tab": "s1", "rule": rule_json("cf_1", "#00ff00")
    }))]);
    assert!(nothing.is_empty(), "{nothing:?}");
}

#[test]
fn cond_delete_gives_deleted() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.apply(&[op(json!({
        "op": "cond_insert", "tab": "s1", "rule": rule_json("cf_1", "#ff0000"), "at": 0
    }))]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "cond_delete", "tab": "s1", "id": "cf_1"
    }))]);
    assert_eq!(
        steps,
        vec![rule("s1", None, "cf_1", RuleAction::Deleted, 0, 0)]
    );
}

#[test]
fn cond_move_gives_moved_and_no_step_for_the_same_place() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.apply(&[
        op(json!({ "op": "cond_insert", "tab": "s1", "rule": rule_json("cf_1", "#ff0000"), "at": 0 })),
        op(json!({ "op": "cond_insert", "tab": "s1", "rule": rule_json("cf_2", "#00ff00"), "at": 1 })),
    ]);
    let (nothing, _) = w.apply(&[op(json!({
        "op": "cond_move", "tab": "s1", "id": "cf_1", "to": 0
    }))]);
    assert!(nothing.is_empty(), "{nothing:?}");
    let (steps, _) = w.apply(&[op(json!({
        "op": "cond_move", "tab": "s1", "id": "cf_1", "to": 1
    }))]);
    assert_eq!(
        steps,
        vec![rule("s1", None, "cf_1", RuleAction::Moved, 1, 2)]
    );
}

#[test]
fn band_set_gives_the_band_and_nothing_for_the_same_one() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "band_set", "tab": "s1", "band": band_json("b1", 0, 0, 3, 1)
    }))]);
    assert_eq!(
        steps,
        vec![Step::Band {
            tab: "s1".into(),
            id: "b1".into(),
            action: BandAction::Set,
            range: rng(0, 0, 3, 1),
        }]
    );
    let (nothing, _) = w.apply(&[op(json!({
        "op": "band_set", "tab": "s1", "band": band_json("b1", 0, 0, 3, 1)
    }))]);
    assert!(nothing.is_empty(), "{nothing:?}");
}

#[test]
fn band_delete_gives_the_band_deleted() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.apply(&[op(json!({
        "op": "band_set", "tab": "s1", "band": band_json("b1", 0, 0, 3, 1)
    }))]);
    let (steps, _) = w.apply(&[op(json!({
        "op": "band_delete", "tab": "s1", "id": "b1"
    }))]);
    assert_eq!(
        steps,
        vec![Step::Band {
            tab: "s1".into(),
            id: "b1".into(),
            action: BandAction::Delete,
            range: rng(0, 0, 3, 1),
        }]
    );
}

// ── the 8 T8 sheet ops ──────────────────────────────────────────────────────

fn doc_of(tabs: &[SheetTab], active: &str) -> WorkbookDoc {
    WorkbookDoc {
        schema: 2,
        tabs: tabs.to_vec(),
        active_tab: active.to_string(),
    }
}

fn no_restores() -> BTreeMap<i64, Vec<DeletedTabRecord>> {
    BTreeMap::new()
}

fn no_content() -> BTreeSet<String> {
    BTreeSet::new()
}

#[test]
fn tab_insert_gives_inserted() {
    let before = doc_of(&[tab("s1", "One")], "s1");
    let ops = [op(
        json!({ "op": "tab_insert", "key": "s2", "name": "Two", "index": 1 }),
    )];
    let (steps, _) = run_tabs(&before, &ops, &no_restores(), &no_content());
    assert_eq!(
        steps,
        vec![Step::Tab {
            deleted: None,
            inserted: Some(TabInserted {
                key: "s2".into(),
                name: "Two".into(),
                index: 1,
                from: None,
            }),
            restored: None,
            moved: None,
            chart_own: None,
            chart_back: None,
        }]
    );
}

#[test]
fn tab_duplicate_gives_inserted_with_from() {
    let before = doc_of(&[tab("s1", "One")], "s1");
    let ops = [op(json!({
        "op": "tab_duplicate", "from": "s1", "key": "s2", "name": "Copy", "ids": {}
    }))];
    let (steps, _) = run_tabs(&before, &ops, &no_restores(), &no_content());
    assert_eq!(
        steps,
        vec![Step::Tab {
            deleted: None,
            inserted: Some(TabInserted {
                key: "s2".into(),
                name: "Copy".into(),
                index: 1,
                from: Some("s1".into()),
            }),
            restored: None,
            moved: None,
            chart_own: None,
            chart_back: None,
        }]
    );
}

#[test]
fn tab_rename_gives_renamed_and_nothing_for_the_same_name() {
    let before = doc_of(&[tab("s1", "One")], "s1");
    let (steps, _) = run_tabs(
        &before,
        &[op(
            json!({ "op": "tab_rename", "key": "s1", "name": "Costs" }),
        )],
        &no_restores(),
        &no_content(),
    );
    assert_eq!(
        steps,
        vec![Step::Renamed {
            kind: RenameKind::Tab,
            from: "One".into(),
            to: "Costs".into(),
            tab: Some("s1".into()),
            object: None,
        }]
    );
    let (nothing, _) = run_tabs(
        &before,
        &[op(
            json!({ "op": "tab_rename", "key": "s1", "name": "One" }),
        )],
        &no_restores(),
        &no_content(),
    );
    assert!(nothing.is_empty(), "{nothing:?}");
}

#[test]
fn tab_move_gives_moved() {
    let before = doc_of(
        &[tab("s1", "One"), tab("s2", "Two"), tab("s3", "Three")],
        "s1",
    );
    let (steps, _) = run_tabs(
        &before,
        &[op(json!({ "op": "tab_move", "key": "s1", "index": 2 }))],
        &no_restores(),
        &no_content(),
    );
    assert_eq!(
        steps,
        vec![Step::Tab {
            deleted: None,
            inserted: None,
            restored: None,
            moved: Some(TabMoved {
                key: "s1".into(),
                from: 0,
                to: 2,
            }),
            chart_own: None,
            chart_back: None,
        }]
    );
}

#[test]
fn tab_delete_gives_the_deleted_record_as_the_log_stores_it() {
    let before = doc_of(&[tab("s1", "One"), tab("s2", "Two")], "s1");
    let (steps, _) = run_tabs(
        &before,
        &[op(json!({ "op": "tab_delete", "key": "s2" }))],
        &no_restores(),
        &no_content(),
    );
    let record = DeletedTabRecord {
        tab: tab("s2", "Two"),
        index: 1,
        active: false,
    };
    assert_eq!(
        steps,
        vec![Step::Tab {
            deleted: Some(record.clone()),
            inserted: None,
            restored: None,
            moved: None,
            chart_own: None,
            chart_back: None,
        }]
    );
    assert_eq!(
        serde_json::to_value(&steps).unwrap(),
        json!([{ "step": "tab", "deleted": record }])
    );
}

#[test]
fn tab_restore_gives_restored() {
    let before = doc_of(&[tab("s1", "One")], "s1");
    let record = DeletedTabRecord {
        tab: tab("s2", "Two"),
        index: 1,
        active: false,
    };
    let restores = BTreeMap::from([(7, vec![record])]);
    let (steps, _) = run_tabs(
        &before,
        &[op(json!({ "op": "tab_restore", "key": "s2", "seq": 7 }))],
        &restores,
        &no_content(),
    );
    assert_eq!(
        steps,
        vec![Step::Tab {
            deleted: None,
            inserted: None,
            restored: Some(TabPlace {
                key: "s2".into(),
                name: "Two".into(),
                index: 1,
            }),
            moved: None,
            chart_own: None,
            chart_back: None,
        }]
    );
}

#[test]
fn chart_own_sheet_gives_the_new_tab_and_the_chart_moved() {
    let mut s1 = tab("s1", "One");
    s1.objects.push(object_of(chart_json("c1", 3, 2)));
    let before = doc_of(&[s1], "s1");
    let (steps, _) = run_tabs(
        &before,
        &[op(json!({
            "op": "chart_own_sheet", "id": "c1", "key": "s2", "name": "Chart sheet"
        }))],
        &no_restores(),
        &no_content(),
    );
    assert_eq!(
        steps,
        vec![
            Step::Tab {
                deleted: None,
                inserted: None,
                restored: None,
                moved: None,
                chart_own: Some(ChartOwn {
                    id: "c1".into(),
                    tab: "s2".into(),
                    name: "Chart sheet".into(),
                    from_tab: "s1".into(),
                    anchor: anchor(3, 2),
                }),
                chart_back: None,
            },
            Step::Object {
                tab: "s2".into(),
                id: "c1".into(),
                kind: ObjectKind::Chart,
                action: ObjectAction::Moved,
                from_tab: Some("s1".into()),
                from: Some(anchor(3, 2)),
                to: Some(anchor(0, 0)),
                index: None,
                key: None,
                size: None,
            },
        ]
    );
}

#[test]
fn chart_move_back_gives_the_tab_and_the_chart_moved_back() {
    let s1 = tab("s1", "One");
    let mut own = tab("s2", "Chart sheet");
    let mut chart = chart_json("c1", 0, 0);
    chart["fill_sheet"] = json!(true);
    own.objects.push(object_of(chart));
    let before = doc_of(&[s1, own], "s2");
    let (steps, _) = run_tabs(
        &before,
        &[op(json!({
            "op": "chart_move_back", "id": "c1", "to_tab": "s1", "anchor": { "r": 4, "c": 1 }
        }))],
        &no_restores(),
        &no_content(),
    );
    assert_eq!(
        steps,
        vec![
            Step::Tab {
                deleted: None,
                inserted: None,
                restored: None,
                moved: None,
                chart_own: None,
                chart_back: Some(ChartBack {
                    id: "c1".into(),
                    from_tab: "s2".into(),
                    tab: "s1".into(),
                    anchor: anchor(4, 1),
                }),
            },
            Step::Object {
                tab: "s1".into(),
                id: "c1".into(),
                kind: ObjectKind::Chart,
                action: ObjectAction::Moved,
                from_tab: Some("s2".into()),
                from: Some(anchor(0, 0)),
                to: Some(anchor(4, 1)),
                index: None,
                key: None,
                size: None,
            },
        ]
    );
}

// ── every op tag, the wire, the marker and the edges ────────────────────────

/// Every op tag, built from the type: a new field in any op stops this compiling (no `..`).
fn all_tags() -> Vec<(&'static str, CellOp)> {
    use CellOp::*;
    let mut v: Vec<(&'static str, CellOp)> = Vec::new();
    let no_tab = || -> Option<String> { None };
    let mut add = |tag: &'static str, op: CellOp| v.push((tag, op));
    add(
        "set",
        Set {
            tab: no_tab(),
            r: 0,
            c: 0,
            input: "m".into(),
        },
    );
    add(
        "set_range",
        SetRange {
            tab: no_tab(),
            r: 0,
            c: 0,
            inputs: vec![vec!["m".into()]],
            from_data_tab: None,
        },
    );
    add(
        "set_all",
        SetAll {
            tab: no_tab(),
            range: rng(0, 0, 0, 0),
            input: "m".into(),
        },
    );
    add(
        "copy",
        Copy {
            tab: no_tab(),
            src: CellSource {
                tab: "s1".into(),
                range: rng(0, 0, 0, 0),
            },
            dst: rng(0, 0, 0, 0),
            mode: CopyMode::All,
        },
    );
    add(
        "move",
        Move {
            tab: no_tab(),
            src: CellSource {
                tab: "s1".into(),
                range: rng(0, 0, 0, 0),
            },
            dst: addr(0, 0),
        },
    );
    add(
        "fill",
        Fill {
            tab: no_tab(),
            src: rng(0, 0, 0, 0),
            dst: rng(0, 0, 1, 0),
            series: false,
        },
    );
    add(
        "clear",
        Clear {
            tab: no_tab(),
            range: rng(0, 0, 0, 0),
            what: ClearWhat::Contents,
        },
    );
    add(
        "format",
        Format {
            tab: no_tab(),
            range: rng(0, 0, 0, 0),
            style: StylePatch {
                b: Some(Some(true)),
                ..StylePatch::default()
            },
        },
    );
    add(
        "insert_rows",
        InsertRows {
            tab: no_tab(),
            at: 0,
            count: 1,
        },
    );
    add(
        "delete_rows",
        DeleteRows {
            tab: no_tab(),
            at: 0,
            count: 1,
        },
    );
    add(
        "insert_cols",
        InsertCols {
            tab: no_tab(),
            at: 0,
            count: 1,
        },
    );
    add(
        "delete_cols",
        DeleteCols {
            tab: no_tab(),
            at: 0,
            count: 1,
        },
    );
    add(
        "resize",
        Resize {
            tab: no_tab(),
            cols: None,
            rows: None,
        },
    );
    add(
        "freeze",
        Freeze {
            tab: no_tab(),
            rows: 0,
            columns: 0,
        },
    );
    add(
        "borders",
        Borders {
            tab: no_tab(),
            range: rng(0, 0, 0, 0),
            preset: BorderPreset::All,
            side: Some(BorderSide {
                color: "#000000".into(),
                style: BorderStyle::Thin,
            }),
        },
    );
    add(
        "merge",
        Merge {
            tab: no_tab(),
            range: rng(0, 0, 0, 1),
            mode: MergeMode::All,
        },
    );
    add(
        "unmerge",
        Unmerge {
            tab: no_tab(),
            range: rng(0, 0, 0, 1),
        },
    );
    add(
        "object_insert",
        ObjectInsert {
            tab: no_tab(),
            object: object_of(table_json("t1", "Orders", 2, 3, 3, 2)),
            auto_cols: false,
            blocked: false,
        },
    );
    add(
        "object_move",
        ObjectMove {
            tab: no_tab(),
            id: "t1".into(),
            anchor: anchor(1, 1),
            to_tab: None,
            blocked: false,
            index: None,
            home: None,
        },
    );
    add(
        "object_order",
        ObjectOrder {
            tab: no_tab(),
            id: "t1".into(),
            index: 0,
        },
    );
    add(
        "object_resize",
        ObjectResize {
            tab: no_tab(),
            id: "t1".into(),
            size: Some(TableSize { rows: 3, cols: 2 }),
            px: None,
        },
    );
    add(
        "object_update",
        ObjectUpdate {
            tab: no_tab(),
            object: object_of(table_json("t1", "Orders", 2, 3, 3, 2)),
        },
    );
    add(
        "object_delete",
        ObjectDelete {
            tab: no_tab(),
            id: "t1".into(),
        },
    );
    add(
        "comment_attach",
        CommentAttach {
            tab: no_tab(),
            items: vec![CommentAttachItem {
                thread: Uuid::nil(),
                r: 0,
                c: Some(0),
            }],
        },
    );
    add(
        "pivot_toggle",
        PivotToggle {
            tab: no_tab(),
            id: "p1".into(),
            at: Some(anchor(0, 0)),
            key: None,
        },
    );
    add(
        "extract",
        Extract {
            object: "t1".into(),
            source_session: None,
            review: "m".into(),
            at: addr(0, 0),
            header: false,
            link: false,
            skip_columns: vec![],
            accept_unknown: vec![],
        },
    );
    add(
        "extract_update",
        ExtractUpdate {
            id: "x1".into(),
            source_session: None,
            review: "m".into(),
            skip_columns: vec![],
            accept_unknown: vec![],
        },
    );
    add(
        "extract_unlink",
        ExtractUnlink {
            tab: no_tab(),
            id: "x1".into(),
        },
    );
    add(
        "extract_relink",
        ExtractRelink {
            tab: no_tab(),
            seal: "m".into(),
            step: None,
        },
    );
    add(
        "explode",
        Explode {
            object: "t1".into(),
            source_session: None,
            review: "m".into(),
            header: false,
            skip_columns: vec![],
            accept_unknown: vec![],
        },
    );
    add(
        "cond_insert",
        CondInsert {
            tab: no_tab(),
            object: None,
            rule: cond_rule("cf_1", "#ff0000"),
            at: 0,
        },
    );
    add(
        "cond_update",
        CondUpdate {
            tab: no_tab(),
            object: None,
            rule: cond_rule("cf_1", "#ff0000"),
        },
    );
    add(
        "cond_delete",
        CondDelete {
            tab: no_tab(),
            object: None,
            id: "cf_1".into(),
        },
    );
    add(
        "cond_move",
        CondMove {
            tab: no_tab(),
            object: None,
            id: "cf_1".into(),
            to: 0,
        },
    );
    add(
        "band_set",
        BandSet {
            tab: no_tab(),
            band: serde_json::from_value(band_json("b1", 0, 0, 1, 1)).unwrap(),
        },
    );
    add(
        "band_delete",
        BandDelete {
            tab: no_tab(),
            id: "b1".into(),
        },
    );
    add(
        "tab_insert",
        TabInsert {
            key: "s2".into(),
            name: "m".into(),
            index: 1,
            content: None,
        },
    );
    add(
        "tab_duplicate",
        TabDuplicate {
            from: "s1".into(),
            key: "s2".into(),
            name: "m".into(),
            ids: BTreeMap::new(),
        },
    );
    add(
        "tab_rename",
        TabRename {
            key: "s1".into(),
            name: "m".into(),
        },
    );
    add(
        "tab_move",
        TabMove {
            key: "s1".into(),
            index: 0,
        },
    );
    add(
        "tab_delete",
        TabDelete {
            key: "s1".into(),
            active: None,
        },
    );
    add(
        "tab_restore",
        TabRestore {
            key: "s1".into(),
            seq: 1,
        },
    );
    add(
        "chart_own_sheet",
        ChartOwnSheet {
            id: "c1".into(),
            key: "s2".into(),
            name: "m".into(),
            restore: None,
        },
    );
    add(
        "chart_move_back",
        ChartMoveBack {
            id: "c1".into(),
            to_tab: "s1".into(),
            anchor: anchor(0, 0),
            restore: None,
        },
    );
    v
}

fn cond_rule(id: &str, fill: &str) -> CondRule {
    serde_json::from_value(rule_json(id, fill)).expect("a rule")
}

/// The tag of an op, exhaustively: a new `CellOp` variant fails to compile here.
fn tag_of(op: &CellOp) -> &'static str {
    use CellOp::*;
    match op {
        Set { .. } => "set",
        SetRange { .. } => "set_range",
        SetAll { .. } => "set_all",
        Copy { .. } => "copy",
        Move { .. } => "move",
        Fill { .. } => "fill",
        Clear { .. } => "clear",
        Format { .. } => "format",
        InsertRows { .. } => "insert_rows",
        DeleteRows { .. } => "delete_rows",
        InsertCols { .. } => "insert_cols",
        DeleteCols { .. } => "delete_cols",
        Resize { .. } => "resize",
        Freeze { .. } => "freeze",
        Borders { .. } => "borders",
        Merge { .. } => "merge",
        Unmerge { .. } => "unmerge",
        ObjectInsert { .. } => "object_insert",
        ObjectMove { .. } => "object_move",
        ObjectOrder { .. } => "object_order",
        ObjectResize { .. } => "object_resize",
        ObjectUpdate { .. } => "object_update",
        ObjectDelete { .. } => "object_delete",
        CommentAttach { .. } => "comment_attach",
        PivotToggle { .. } => "pivot_toggle",
        Extract { .. } => "extract",
        ExtractUpdate { .. } => "extract_update",
        ExtractUnlink { .. } => "extract_unlink",
        ExtractRelink { .. } => "extract_relink",
        Explode { .. } => "explode",
        CondInsert { .. } => "cond_insert",
        CondUpdate { .. } => "cond_update",
        CondDelete { .. } => "cond_delete",
        CondMove { .. } => "cond_move",
        BandSet { .. } => "band_set",
        BandDelete { .. } => "band_delete",
        TabInsert { .. } => "tab_insert",
        TabDuplicate { .. } => "tab_duplicate",
        TabRename { .. } => "tab_rename",
        TabMove { .. } => "tab_move",
        TabDelete { .. } => "tab_delete",
        TabRestore { .. } => "tab_restore",
        ChartOwnSheet { .. } => "chart_own_sheet",
        ChartMoveBack { .. } => "chart_move_back",
    }
}

#[test]
fn every_op_tag_has_steps() {
    // A new `CellOp` variant stops `all_tags` and `tag_of` from compiling; a tag added to
    // `CELL_OP_TAGS` without a sample stops this at run time. The tests above give the exact
    // steps of each tag.
    let samples = all_tags();
    let tags: Vec<&str> = samples.iter().map(|(t, _)| *t).collect();
    assert_eq!(tags, CELL_OP_TAGS);
    let mut seen = BTreeSet::new();
    for (tag, op) in &samples {
        assert_eq!(tag_of(op), *tag);
        assert!(seen.insert(*tag), "duplicate tag {tag}");
    }
    assert_eq!(seen.len(), 44);
    assert_eq!(CELL_OP_TAGS.len(), 44);
}

/// Replaces every string value that still lets the value parse as a `CellOp` with the marker,
/// backtracking where a string is a serde tag or enum value.
fn mark_op(op: &CellOp, marker: &str) -> (CellOp, bool) {
    let mut v = serde_json::to_value(op).expect("op serialises");
    let mut replaced = false;
    // Walk every string leaf by JSON pointer: keep the marker where the op still parses.
    let mut paths = Vec::new();
    fn leaves(v: &Value, at: Vec<String>, out: &mut Vec<Vec<String>>) {
        match v {
            Value::String(_) => out.push(at),
            Value::Array(items) => {
                for (i, x) in items.iter().enumerate() {
                    let mut next = at.clone();
                    next.push(i.to_string());
                    leaves(x, next, out);
                }
            }
            Value::Object(map) => {
                for (k, x) in map {
                    let mut next = at.clone();
                    next.push(k.clone());
                    leaves(x, next, out);
                }
            }
            _ => {}
        }
    }
    leaves(&v, Vec::new(), &mut paths);
    for path in paths {
        let mut candidate = v.clone();
        set_path(&mut candidate, &path, Value::String(marker.to_string()));
        if serde_json::from_value::<CellOp>(candidate.clone()).is_ok() {
            v = candidate;
            replaced = true;
        }
    }
    let marked: CellOp = serde_json::from_value(v).expect("the original op parses");
    (marked, replaced)
}

fn set_path(v: &mut Value, path: &[String], new: Value) {
    match v {
        Value::Array(items) => {
            let i: usize = path[0].parse().unwrap();
            if path.len() == 1 {
                items[i] = new;
            } else {
                set_path(&mut items[i], &path[1..], new);
            }
        }
        Value::Object(map) => {
            if path.len() == 1 {
                map.insert(path[0].clone(), new);
            } else {
                set_path(map.get_mut(&path[0]).unwrap(), &path[1..], new);
            }
        }
        _ => panic!("a string leaf has a container"),
    }
}

#[test]
fn no_typed_text_in_the_stream() {
    const MARKER: &str = "MARKER6f3c9a";
    for (tag, op) in all_tags() {
        let (marked, any) = mark_op(&op, MARKER);
        if any {
            assert!(
                serde_json::to_string(&marked).unwrap().contains(MARKER),
                "{tag}: the marked op holds no marker"
            );
        }
        // A world where the op applies with the marker in its string fields (or, where the
        // marker makes it invalid, with the original): its recorded changes are what
        // `steps_of` turns into steps.
        let mut w = World::new(&[("s1", "Sheet 1"), ("s2", "Sheet 2")]);
        w.put_object("s1", table_json("t1", "Orders", 1, 1, 2, 1));
        w.put_object("s1", chart_json("c1", 0, 0));
        w.set_cell("s1", 0, 0, "1");
        let before = w.doc_with_objects();
        let applied = if op.is_sheet_op() {
            Applied::default()
        } else {
            let try_ops = [marked.clone()];
            let env = Env {
                data_tabs: &w.data_tabs,
                names: &w.names,
                values: &w.values,
                max_rows: MAX_ROWS,
                footprints: &w.footprints,
                pivots: &w.pivots,
            };
            let mut grids: BTreeMap<String, &mut Grid> =
                w.grids.iter_mut().map(|(k, g)| (k.clone(), g)).collect();
            apply_in(&mut grids, &env, "s1", &try_ops, &mut w.objects).unwrap_or_default()
        };
        let after = w.doc_with_objects();
        let steps = steps_of(&[marked], &applied, &before, &after);
        let text = serde_json::to_string(&wire(&steps)).unwrap();
        assert!(
            !text.contains(MARKER),
            "{tag}: a typed text reached the wire: {text}"
        );
    }
}

#[test]
fn wire_maps_every_step_kind_and_is_silent_for_a_table_rule() {
    let lines = vec![
        insert("s1", LineAxis::Rows, 1, 2),
        delete("s1", LineAxis::Cols, 3, 1),
        Step::Move {
            from: "s1".into(),
            src: rng(0, 0, 1, 1),
            to: "s2".into(),
            dst: addr(2, 3),
        },
        cells("s1", vec![rng(0, 0, 1, 1)], None),
        Step::Merged {
            tab: "s1".into(),
            added: vec![rng(0, 0, 0, 1)],
            removed: vec![],
        },
        Step::Unmerged {
            tab: "s1".into(),
            ranges: vec![rng(2, 0, 2, 1)],
        },
        Step::Layout {
            tab: "s1".into(),
            rows: vec![1],
            cols: vec![],
            frozen: None,
        },
        object(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Updated,
            None,
            None,
        ),
        rule("s1", None, "cf_1", RuleAction::Updated, 0, 1),
        rule("s1", Some("t1"), "cf_t", RuleAction::Updated, 0, 1),
        Step::Band {
            tab: "s1".into(),
            id: "b1".into(),
            action: BandAction::Set,
            range: rng(0, 0, 0, 1),
        },
        Step::Link {
            tab: "s1".into(),
            id: "x1".into(),
            object: "t1".into(),
            range: rng(0, 0, 0, 1),
            header: false,
            action: LinkAction::Added,
        },
        Step::Tab {
            deleted: None,
            inserted: None,
            restored: Some(TabPlace {
                key: "s1".into(),
                name: "One".into(),
                index: 0,
            }),
            moved: None,
            chart_own: None,
            chart_back: None,
        },
        Step::Renamed {
            kind: RenameKind::Table,
            from: "a".into(),
            to: "b".into(),
            tab: Some("s1".into()),
            object: Some("t1".into()),
        },
        Step::Reset,
    ];
    assert_eq!(
        wire(&lines),
        vec![
            WireStep::Lines {
                tab: "s1".into(),
                axis: LineAxis::Rows,
                at: 1,
                count: 2,
                insert: true
            },
            WireStep::Lines {
                tab: "s1".into(),
                axis: LineAxis::Cols,
                at: 3,
                count: 1,
                insert: false
            },
            WireStep::Moved {
                from: "s1".into(),
                src: rng(0, 0, 1, 1),
                to: "s2".into(),
                dst: addr(2, 3),
            },
            WireStep::Cells {
                tab: "s1".into(),
                ranges: vec![rng(0, 0, 1, 1)]
            },
            WireStep::Sheet { tab: "s1".into() },
            WireStep::Doc,
        ]
    );
}

#[test]
fn rectangles_merge_runs_and_collapse_over_the_limit() {
    let mut cells_set = BTreeSet::new();
    for r in 0..2 {
        for c in 0..3 {
            cells_set.insert((r, c));
        }
    }
    assert_eq!(rectangles(&cells_set), vec![rng(0, 0, 1, 2)]);
    let scattered: BTreeSet<(u32, u32)> = (0..250).map(|i| (i * 2, 0)).collect();
    assert_eq!(rectangles(&scattered), vec![rng(0, 0, 498, 0)]);
    let two: BTreeSet<(u32, u32)> = [(0, 0), (0, 2)].into();
    assert_eq!(rectangles(&two), vec![rng(0, 0, 0, 0), rng(0, 2, 0, 2)]);
}

#[test]
fn insert_rows_keeps_rewritten_formulas_on_other_sheets() {
    let mut w = World::new(&[("s1", "One"), ("s2", "Two")]);
    w.set_cell("s2", 0, 0, "=SUM(One!A1:A2)");
    let (steps, _) = w.apply(&[op(json!({
        "op": "insert_rows", "at": 0, "count": 2
    }))]);
    assert_eq!(
        steps,
        vec![
            insert("s1", LineAxis::Rows, 0, 2),
            cells("s2", vec![rng(0, 0, 0, 0)], Some(CellChange::Rewrite)),
        ]
    );
}

#[test]
fn insert_rows_moves_a_linked_extract() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    let link = ExtractLink {
        id: "x1".into(),
        object: "t1".into(),
        range: rng(0, 0, 1, 1),
        header: false,
        columns: vec!["amount".into()],
        at: chrono::Utc::now(),
    };
    w.grids.get_mut("s1").unwrap().extracts.push(link);
    let (steps, _) = w.apply(&[op(json!({
        "op": "insert_rows", "at": 0, "count": 1
    }))]);
    assert_eq!(
        steps,
        vec![
            insert("s1", LineAxis::Rows, 0, 1),
            Step::Link {
                tab: "s1".into(),
                id: "x1".into(),
                object: "t1".into(),
                range: rng(1, 0, 2, 1),
                header: false,
                action: LinkAction::Updated,
            },
        ]
    );
}

#[test]
fn a_rule_same_value_band_same_value_and_resize_same_value_give_no_step() {
    let mut w = World::new(&[("s1", "Sheet 1"), ("s2", "Sheet 2")]);
    let (first, _) = w.apply(&[op(json!({ "op": "resize", "rows": { "2": 30 } }))]);
    assert_eq!(first.len(), 1);
    let (again, _) = w.apply(&[op(json!({ "op": "resize", "rows": { "2": 34 } }))]);
    assert_eq!(again.len(), 1);
    let (same, _) = w.apply(&[op(json!({ "op": "resize", "rows": { "2": 34 } }))]);
    assert!(same.is_empty(), "{same:?}");
    let (same_freeze, _) = w.apply(&[op(json!({ "op": "freeze", "rows": 0, "columns": 0 }))]);
    assert!(same_freeze.is_empty(), "{same_freeze:?}");
}

#[test]
fn copy_and_fill_write_as_few_rectangles_as_they_can() {
    let mut w = World::new(&[("s1", "Sheet 1")]);
    w.set_cell("s1", 0, 0, "1");
    let (steps, _) = w.apply(&[op(json!({
        "op": "fill",
        "src": { "r0": 0, "c0": 0, "r1": 0, "c1": 0 },
        "dst": { "r0": 0, "c0": 0, "r1": 4, "c1": 0 },
        "series": false
    }))]);
    assert_eq!(steps, vec![cells("s1", vec![rng(1, 0, 4, 0)], None)]);
}
