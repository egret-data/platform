//! Co-editing T5 — transform: objects, extracts, sheets (plan 2026-12-28-r5-sheets-coedit-plan.md,
//! "T5" and the rows of "Transform rules: op against op").

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::coedit::dto::{DropReason, LineAxis, OpRejected, RejectReason};
use egret_sheets::coedit::steps::{
    CellChange, ChartBack, ChartOwn, LinkAction, ObjectAction, ObjectKind, RenameKind, RuleAction,
    Step, TabInserted, TabMoved, TabPlace,
};
use egret_sheets::coedit::transform::{
    rebase, rebase_extract, rebase_in, rebase_with_pivots, Entry, Names, PivotGroups, Rebased,
    Rejected,
};
use egret_sheets::collab::dto::Person;
use egret_sheets::dto::*;
use egret_sheets::sheet::content::{Grid, GridCell, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Applied, Env, ObjectMap, OpFailure};
use egret_sheets::sheet::pivot_ops::Pivots;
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

fn lan() -> Person {
    Person {
        id: Uuid::from_u128(9),
        name: "Lan".into(),
    }
}

fn entry(seq: i64, by: Option<Person>, steps: Vec<Step>) -> Entry {
    Entry {
        seq,
        author: by,
        client: None,
        steps,
        undoes: Vec::new(),
    }
}

fn op(v: Value) -> CellOp {
    serde_json::from_value(v).expect("a valid op")
}

fn insert_rows(tab: &str, at: u32, count: u32) -> CellOp {
    op(json!({ "op": "insert_rows", "tab": tab, "at": at, "count": count }))
}

fn tab_delete(key: &str) -> CellOp {
    op(json!({ "op": "tab_delete", "key": key }))
}

fn tab_insert(key: &str, name: &str, index: u32) -> CellOp {
    op(json!({ "op": "tab_insert", "key": key, "name": name, "index": index }))
}

fn tab_duplicate(from: &str, key: &str, name: &str) -> CellOp {
    op(json!({ "op": "tab_duplicate", "from": from, "key": key, "name": name, "ids": {} }))
}

fn tab_rename(key: &str, name: &str) -> CellOp {
    op(json!({ "op": "tab_rename", "key": key, "name": name }))
}

fn tab_move(key: &str, index: u32) -> CellOp {
    op(json!({ "op": "tab_move", "key": key, "index": index }))
}

fn tab_restore(key: &str, seq: i64) -> CellOp {
    op(json!({ "op": "tab_restore", "key": key, "seq": seq }))
}

fn object_insert(tab: &str, object: Value) -> CellOp {
    op(json!({ "op": "object_insert", "tab": tab, "object": object }))
}

fn object_move(tab: &str, id: &str, at: (u32, u32)) -> CellOp {
    op(json!({ "op": "object_move", "tab": tab, "id": id, "anchor": anchor(at.0, at.1) }))
}

fn object_resize_size(tab: &str, id: &str, rows: u32, cols: u32) -> CellOp {
    op(json!({ "op": "object_resize", "tab": tab, "id": id,
        "size": { "rows": rows, "cols": cols } }))
}

fn object_resize_px(tab: &str, id: &str, w: u32, h: u32) -> CellOp {
    op(json!({ "op": "object_resize", "tab": tab, "id": id, "px": { "w": w, "h": h } }))
}

fn object_order(tab: &str, id: &str, index: u32) -> CellOp {
    op(json!({ "op": "object_order", "tab": tab, "id": id, "index": index }))
}

fn object_update(tab: &str, object: Value) -> CellOp {
    op(json!({ "op": "object_update", "tab": tab, "object": object }))
}

fn object_delete(tab: &str, id: &str) -> CellOp {
    op(json!({ "op": "object_delete", "tab": tab, "id": id }))
}

fn pivot_toggle_at(tab: &str, id: &str, at: (u32, u32)) -> CellOp {
    op(json!({ "op": "pivot_toggle", "tab": tab, "id": id, "at": anchor(at.0, at.1) }))
}

fn pivot_toggle_key(tab: &str, id: &str, key: &str) -> CellOp {
    op(json!({ "op": "pivot_toggle", "tab": tab, "id": id, "key": key }))
}

fn extract_op(object: &str, at: (u32, u32)) -> CellOp {
    op(
        json!({ "op": "extract", "object": object, "source_session": null,
        "review": "rev", "at": addr(at.0, at.1), "header": false, "link": false,
        "skip_columns": [], "accept_unknown": [] }),
    )
}

fn extract_update_op(id: &str) -> CellOp {
    op(
        json!({ "op": "extract_update", "id": id, "source_session": null,
        "review": "rev", "skip_columns": [], "accept_unknown": [] }),
    )
}

fn explode_op(object: &str) -> CellOp {
    op(
        json!({ "op": "explode", "object": object, "source_session": null,
        "review": "rev", "header": false, "skip_columns": [], "accept_unknown": [] }),
    )
}

fn chart_own(id: &str, key: &str, name: &str) -> CellOp {
    op(json!({ "op": "chart_own_sheet", "id": id, "key": key, "name": name }))
}

fn chart_back(id: &str, to_tab: &str, at: (u32, u32)) -> CellOp {
    op(json!({ "op": "chart_move_back", "id": id, "to_tab": to_tab,
        "anchor": anchor(at.0, at.1) }))
}

fn ins(tab: &str, axis: LineAxis, at: u32, count: u32) -> Step {
    Step::Insert {
        tab: tab.into(),
        axis,
        at,
        count,
    }
}

fn del(tab: &str, axis: LineAxis, at: u32, count: u32) -> Step {
    Step::Delete {
        tab: tab.into(),
        axis,
        at,
        count,
    }
}

fn cells(tab: &str, ranges: Vec<CellRange>, what: Option<CellChange>) -> Step {
    Step::Cells {
        tab: tab.into(),
        ranges,
        what,
        cleared: false,
    }
}

fn cleared_cells(tab: &str, ranges: Vec<CellRange>) -> Step {
    Step::Cells {
        tab: tab.into(),
        ranges,
        what: Some(CellChange::Text),
        cleared: true,
    }
}

fn moved(from: &str, src: CellRange, to: &str, dst: CellAddr) -> Step {
    Step::Move {
        from: from.into(),
        src,
        to: to.into(),
        dst,
    }
}

#[allow(clippy::too_many_arguments)]
fn object_step(
    tab: &str,
    id: &str,
    kind: ObjectKind,
    action: ObjectAction,
    from_tab: Option<&str>,
    from: Option<Anchor>,
    to: Option<Anchor>,
    index: Option<u32>,
    key: Option<&str>,
    size: Option<TableSize>,
) -> Step {
    Step::Object {
        tab: tab.into(),
        id: id.into(),
        kind,
        action,
        from_tab: from_tab.map(str::to_string),
        from,
        to,
        index,
        key: key.map(str::to_string),
        size,
    }
}

fn rule_step(tab: &str, object: Option<&str>, id: &str, action: RuleAction) -> Step {
    Step::Rule {
        tab: tab.into(),
        object: object.map(str::to_string),
        id: id.into(),
        action,
        at: 0,
        len: 1,
        ranges: Vec::new(),
    }
}

fn link_step(tab: &str, id: &str, object: &str, range: CellRange, action: LinkAction) -> Step {
    Step::Link {
        tab: tab.into(),
        id: id.into(),
        object: object.into(),
        range,
        header: false,
        action,
    }
}

fn names_of(tabs: &[(&str, &str)], tables: &[(&str, &str)], kinds: &[(&str, ObjectKind)]) -> Names {
    Names {
        tabs: tabs
            .iter()
            .map(|(k, n)| (k.to_string(), n.to_string()))
            .collect(),
        tables: tables
            .iter()
            .map(|(k, n)| (k.to_string(), n.to_string()))
            .collect(),
        kinds: kinds.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
    }
}

fn default_names() -> Names {
    names_of(
        &[("s1", "Sheet1"), ("s2", "Sheet 2")],
        &[("t1", "Orders")],
        &[("t1", ObjectKind::Table)],
    )
}

fn rebase1(op: CellOp, log: &[Entry]) -> Rebased {
    rebase(vec![op], log, &default_names()).expect("rebased")
}

fn rebase1_named(op: CellOp, log: &[Entry], names: &Names) -> Rebased {
    rebase(vec![op], log, names).expect("rebased")
}

fn rebase_in1(op: CellOp, log: &[Entry]) -> Rebased {
    rebase_in(vec![op], "s1", log, &default_names()).expect("rebased")
}

fn rejected_named(op: CellOp, log: &[Entry], names: &Names) -> Rejected {
    rebase(vec![op], log, names).expect_err("refused")
}

fn rejected(op: CellOp, log: &[Entry]) -> OpRejected {
    match rejected_named(op, log, &default_names()) {
        Rejected::OpRejected(r) => r,
        other => panic!("not op_rejected: {other:?}"),
    }
}

fn tab(key: &str, name: &str) -> SheetTab {
    SheetTab {
        key: key.into(),
        name: name.into(),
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

fn tab_step(
    deleted: Option<DeletedTabRecord>,
    inserted: Option<TabInserted>,
    restored: Option<TabPlace>,
    moved: Option<TabMoved>,
    chart_own: Option<ChartOwn>,
    chart_back: Option<ChartBack>,
) -> Step {
    Step::Tab {
        deleted,
        inserted,
        restored,
        moved,
        chart_own,
        chart_back,
    }
}

fn deleted_tab(key: &str, name: &str) -> Step {
    tab_step(
        Some(DeletedTabRecord {
            tab: tab(key, name),
            index: 1,
            active: false,
        }),
        None,
        None,
        None,
        None,
        None,
    )
}

fn inserted_tab(key: &str, name: &str, index: u32) -> Step {
    tab_step(
        None,
        Some(TabInserted {
            key: key.into(),
            name: name.into(),
            index,
            from: None,
        }),
        None,
        None,
        None,
        None,
    )
}

fn renamed_tab(key: &str, from: &str, to: &str) -> Step {
    Step::Renamed {
        kind: RenameKind::Tab,
        from: from.into(),
        to: to.into(),
        tab: Some(key.into()),
        object: None,
    }
}

const DB: &str = "00000000-0000-0000-0000-000000000001";

fn table_json(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } })
}

fn chart_range_json(
    id: &str,
    r: u32,
    c: u32,
    w: u32,
    h: u32,
    tab: &str,
    range: CellRange,
) -> Value {
    json!({ "type": "chart", "id": id, "name": "Chart", "anchor": { "r": r, "c": c },
            "px": { "w": w, "h": h },
            "viz": { "source": { "range": { "tab": tab, "range": range, "headers": true } },
                     "viz_type": "bar", "filters": [],
                     "params": { "version": 2,
                       "spec": { "metrics": ["sum:a"], "dimensions": ["b"], "columns": [],
                                 "filters": [], "orderby": [], "row_limit": 10000,
                                 "rollup_groups": [["b"], []], "temporal_units": {} },
                       "settings": {} } } })
}

fn table_rule_json(id: &str, column: &str) -> Value {
    json!({ "id": id, "target": { "kind": "columns", "columns": [column] },
            "when": { "kind": "number", "op": "gt", "a": "5" },
            "style": { "fill": "#ff0000" } })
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
        let object: SheetObject = serde_json::from_value(json).expect("object");
        self.objects.get_mut(tab).expect("tab").push(object.clone());
        for t in &mut self.doc.tabs {
            if t.key == tab {
                t.objects.push(object.clone());
            }
        }
    }

    fn apply(&mut self, ops: &[CellOp]) -> Result<Applied, OpFailure> {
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
        apply_in(&mut grids, &env, "s1", ops, &mut self.objects)
    }

    fn apply_ok(&mut self, ops: &[CellOp]) -> Applied {
        self.apply(ops).expect("ops apply")
    }
}

fn object_json(v: &Value) -> SheetObject {
    serde_json::from_value(v.clone()).expect("object")
}

// ── object inserts and moves ────────────────────────────────────────────────

#[test]
fn an_object_lands_below_inserted_rows() {
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    let x = object_insert("s1", table_json("t1", "Orders", 2, 2, 3, 2));
    let got = rebase1(x, &log);
    let object = match &got.ops[0] {
        CellOp::ObjectInsert { object, .. } => object,
        other => panic!("{other:?}"),
    };
    let SheetObject::Table { anchor: at, .. } = object else {
        panic!("table");
    };
    assert_eq!(*at, anchor(4, 2));
    // A move's new anchor follows lines too.
    let x = object_move("s1", "t1", (2, 2));
    let got = rebase1(x, &log);
    let CellOp::ObjectMove { anchor: at, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*at, anchor(4, 2));
    // Columns shift the column only.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Cols, 0, 1)])];
    let got = rebase1(object_move("s1", "t1", (2, 2)), &log);
    let CellOp::ObjectMove { anchor: at, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*at, anchor(2, 3));
}

#[test]
fn an_anchor_on_a_deleted_row() {
    // A chart takes the next line: the anchor stays at the deleted line's place.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 2, 1)])];
    let chart = chart_range_json("c1", 2, 0, 300, 200, "s1", rng(0, 0, 1, 1));
    let got = rebase1(object_insert("s1", chart), &log);
    let CellOp::ObjectInsert { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Chart { anchor: at, .. } = object else {
        panic!("chart");
    };
    assert_eq!(*at, anchor(2, 0));
    // Deleting a range that holds the line moves the anchor to the first deleted line's place.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 1, 3)])];
    let chart = chart_range_json("c1", 2, 0, 300, 200, "s1", rng(0, 0, 1, 1));
    let got = rebase1(object_insert("s1", chart), &log);
    let CellOp::ObjectInsert { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Chart { anchor: at, .. } = object else {
        panic!("chart");
    };
    assert_eq!(*at, anchor(1, 0));
    // A table or pivot whose anchor line is deleted is refused.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 2, 1)])];
    let r = rejected(
        object_insert("s1", table_json("t1", "Orders", 2, 0, 2, 1)),
        &log,
    );
    assert_eq!(r.reason, RejectReason::Changed);
    assert_eq!(r.by, Some(lan()));
    // An existing table moved onto a deleted line: refused; a chart: takes the line.
    let names = names_of(
        &[("s1", "Sheet1"), ("s2", "Sheet 2")],
        &[("t1", "Orders")],
        &[("t1", ObjectKind::Table), ("c1", ObjectKind::Chart)],
    );
    let err = rejected_named(object_move("s1", "t1", (2, 0)), &log, &names);
    let Rejected::OpRejected(r) = err else {
        panic!("{err:?}");
    };
    assert_eq!(r.reason, RejectReason::Changed);
    let got = rebase1_named(object_move("s1", "c1", (2, 0)), &log, &names);
    let CellOp::ObjectMove { anchor: at, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*at, anchor(2, 0));
}

#[test]
fn an_object_never_covers_new_text() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Text))],
    )];
    let x = object_insert("s1", table_json("t1", "Orders", 0, 0, 2, 2));
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.set_cell("s1", 0, 0, "typed");
    let err = w.apply(&got.ops).expect_err("overlap");
    assert!(matches!(err, OpFailure::ObjectOverlap { .. }), "{err:?}");
    // A merge in the way too.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![Step::Merged {
            tab: "s1".into(),
            added: vec![rng(1, 0, 1, 1)],
            removed: Vec::new(),
        }],
    )];
    let x = object_insert("s1", table_json("t1", "Orders", 0, 0, 3, 2));
    let got = rebase1(x, &log);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.grids.get_mut("s1").unwrap().merges.push(rng(1, 0, 1, 1));
    let err = w.apply(&got.ops).expect_err("overlap");
    assert!(matches!(err, OpFailure::ObjectOverlap { .. }), "{err:?}");
    // Another table standing there.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t2",
            ObjectKind::Table,
            ObjectAction::Inserted,
            None,
            None,
            Some(anchor(0, 0)),
            None,
            None,
            None,
        )],
    )];
    let got = rebase1(
        object_insert("s1", table_json("t1", "Orders", 0, 0, 2, 2)),
        &log,
    );
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t2", "Other", 0, 0, 2, 2));
    let err = w.apply(&got.ops).expect_err("overlap");
    assert!(matches!(err, OpFailure::ObjectOverlap { .. }), "{err:?}");
}

#[test]
fn last_move_resize_and_order_win() {
    // Move after move: the late one wins, on the sheet the object is on now.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s2",
            "t1",
            ObjectKind::Table,
            ObjectAction::Moved,
            Some("s1"),
            Some(anchor(1, 1)),
            Some(anchor(5, 5)),
            None,
            None,
            None,
        )],
    )];
    let got = rebase1(object_move("s1", "t1", (7, 7)), &log);
    let CellOp::ObjectMove {
        tab, anchor: at, ..
    } = &got.ops[0]
    else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(tab.as_deref(), Some("s2"));
    assert_eq!(*at, anchor(7, 7));
    // Resize after resize: the late size wins.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Resized,
            None,
            None,
            Some(anchor(1, 1)),
            None,
            None,
            Some(TableSize { rows: 4, cols: 2 }),
        )],
    )];
    let x = object_resize_size("s1", "t1", 6, 2);
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t1", "Orders", 1, 1, 4, 2));
    w.apply_ok(&got.ops);
    let SheetObject::Table { size, .. } = &w.objects["s1"][0] else {
        panic!();
    };
    assert_eq!(*size, TableSize { rows: 6, cols: 2 });
}

#[test]
fn a_resize_beats_the_size_from_lines() {
    let mut w = World::new(&[("s1", "Sheet1")]);
    let chart = chart_range_json("c1", 0, 0, 200, 100, "s1", rng(0, 0, 1, 1));
    w.put_object("s1", chart);
    // Lines inserted under the chart make it taller first; the late resize sets its own size.
    w.apply_ok(&[insert_rows("s1", 2, 2)]);
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 2, 2)])];
    let got = rebase1(object_resize_px("s1", "c1", 300, 200), &log);
    w.apply_ok(&got.ops);
    let SheetObject::Chart { px, .. } = &w.objects["s1"][0] else {
        panic!();
    };
    assert_eq!(*px, ChartPx { w: 300, h: 200 });
}

#[test]
fn order_is_clamped() {
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t1", "Orders", 0, 0, 2, 2));
    w.put_object(
        "s1",
        chart_range_json("c1", 5, 5, 200, 100, "s1", rng(0, 0, 1, 1)),
    );
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Deleted,
            None,
            Some(anchor(0, 0)),
            None,
            None,
            None,
            None,
        )],
    )];
    let got = rebase1(object_order("s1", "c1", 99), &log);
    // The head has one object; the order stops at the end.
    w.objects.get_mut("s1").unwrap().retain(|o| o.id() != "t1");
    w.apply_ok(&got.ops);
    assert_eq!(w.objects["s1"][0].id(), "c1");
    // After another object was inserted, an index in the middle stays where asked.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "c2",
            ObjectKind::Chart,
            ObjectAction::Inserted,
            None,
            None,
            Some(anchor(9, 9)),
            None,
            None,
            None,
        )],
    )];
    let got = rebase1(object_order("s1", "c1", 0), &log);
    let CellOp::ObjectOrder { index, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*index, 0);
}

// ── object updates and deletes ──────────────────────────────────────────────

#[test]
fn an_update_keeps_the_new_place() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Moved,
            None,
            Some(anchor(1, 1)),
            Some(anchor(4, 4)),
            None,
            None,
            None,
        )],
    )];
    let x = object_update("s1", table_json("t1", "Orders", 1, 1, 3, 2));
    let got = rebase1(x, &log);
    let CellOp::ObjectUpdate { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Table { anchor: at, .. } = object else {
        panic!("table");
    };
    assert_eq!(*at, anchor(4, 4));
    // And after a resize, the size of the head is kept too.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            object_step(
                "s1",
                "t1",
                ObjectKind::Table,
                ObjectAction::Moved,
                None,
                Some(anchor(1, 1)),
                Some(anchor(4, 4)),
                None,
                None,
                None,
            ),
            object_step(
                "s1",
                "t1",
                ObjectKind::Table,
                ObjectAction::Resized,
                None,
                None,
                Some(anchor(4, 4)),
                None,
                None,
                Some(TableSize { rows: 5, cols: 3 }),
            ),
        ],
    )];
    let x = object_update("s1", table_json("t1", "Orders", 1, 1, 3, 2));
    let got = rebase1(x, &log);
    let CellOp::ObjectUpdate { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Table {
        anchor: at, size, ..
    } = object
    else {
        panic!("table");
    };
    assert_eq!(*at, anchor(4, 4));
    assert_eq!(*size, TableSize { rows: 5, cols: 3 });
    // It applies on the head.
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t1", "Orders", 4, 4, 5, 3));
    w.apply_ok(&got.ops);
    assert_eq!(*size, TableSize { rows: 5, cols: 3 });
}

#[test]
fn the_second_update_is_refused() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Updated,
            None,
            None,
            Some(anchor(1, 1)),
            None,
            None,
            None,
        )],
    )];
    let r = rejected(
        object_update("s1", table_json("t1", "Orders", 1, 1, 3, 2)),
        &log,
    );
    assert_eq!(r.reason, RejectReason::Changed);
    assert_eq!(r.by, Some(lan()));
    // A pivot toggled since: the panel reloads too.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "p1",
            ObjectKind::Pivot,
            ObjectAction::Toggled,
            None,
            None,
            Some(anchor(1, 1)),
            None,
            Some("0123456789abcdef"),
            None,
        )],
    )];
    let pivot = json!({ "type": "pivot", "id": "p1", "name": "Pivot",
        "anchor": { "r": 1, "c": 1 },
        "viz": { "source": { "tab": "s2" }, "viz_type": "pivot_table", "filters": [],
                 "params": { "version": 2, "spec": {
                    "metrics": ["sum:a"], "dimensions": ["b"], "columns": [], "filters": [],
                    "orderby": [], "row_limit": 10000, "rollup_groups": [], "temporal_units": {} },
                 "settings": {} } } });
    let r = rejected(object_update("s1", pivot), &log);
    assert_eq!(r.reason, RejectReason::Changed);
    assert_eq!(r.by, Some(lan()));
}

#[test]
fn an_update_does_not_tell_of_hidden_rules() {
    // Someone changed only the table's rules since the base rev; a writer who does not see the
    // rules updates the table: it applies, the stored rules stay, nothing in the answer says so.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![rule_step(
            "s1",
            Some("t1"),
            "cf_secret",
            RuleAction::Updated,
        )],
    )];
    let mut sent = table_json("t1", "Orders", 1, 1, 3, 2);
    sent["cond_formats"] = json!([]);
    let got = rebase1(object_update("s1", sent), &log);
    assert_eq!(got.ops.len(), 1);
    assert!(got.dropped.is_empty());
    let text = serde_json::to_string(&got.ops).unwrap();
    assert!(!text.contains("cf_secret"), "{text}");
    assert!(!text.contains("#ff0000"), "{text}");
    let mut w = World::new(&[("s1", "Sheet1")]);
    let mut stored = table_json("t1", "Orders", 1, 1, 3, 2);
    stored["cond_formats"] = json!([table_rule_json("cf_secret", "amount")]);
    let mut stored = object_json(&stored);
    if let SheetObject::Table { size, .. } = &mut stored {
        *size = TableSize { rows: 3, cols: 2 };
    }
    w.objects.get_mut("s1").unwrap().push(stored);
    w.apply_ok(&got.ops);
    let SheetObject::Table { cond_formats, .. } = &w.objects["s1"][0] else {
        panic!("table");
    };
    assert_eq!(cond_formats.len(), 1);
    assert_eq!(cond_formats[0].id, "cf_secret");
}

#[test]
fn ops_on_a_deleted_object_are_dropped() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Deleted,
            None,
            Some(anchor(1, 1)),
            None,
            None,
            None,
            None,
        )],
    )];
    let x = table_json("t1", "Orders", 1, 1, 3, 2);
    for op in [
        object_move("s1", "t1", (2, 2)),
        object_resize_size("s1", "t1", 4, 2),
        object_order("s1", "t1", 0),
        object_update("s1", x.clone()),
        object_delete("s1", "t1"),
        pivot_toggle_key("s1", "t1", "0123456789abcdef"),
    ] {
        let got = rebase1(op.clone(), &log);
        assert!(got.ops.is_empty(), "{op:?}");
        assert_eq!(got.dropped.len(), 1, "{op:?}");
        assert_eq!(got.dropped[0].reason, DropReason::Deleted);
        assert_eq!(got.dropped[0].by, Some(lan()));
    }
}

#[test]
fn an_object_op_finds_its_sheet() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s2",
            "t1",
            ObjectKind::Table,
            ObjectAction::Moved,
            Some("s1"),
            Some(anchor(1, 1)),
            Some(anchor(5, 5)),
            None,
            None,
            None,
        )],
    )];
    for op in [
        object_resize_size("s1", "t1", 4, 2),
        object_order("s1", "t1", 0),
        object_delete("s1", "t1"),
        object_update("s1", table_json("t1", "Orders", 5, 5, 4, 2)),
        object_move("s1", "t1", (8, 8)),
    ] {
        let got = rebase1(op.clone(), &log);
        let tab = match &got.ops[0] {
            CellOp::ObjectResize { tab, .. }
            | CellOp::ObjectOrder { tab, .. }
            | CellOp::ObjectDelete { tab, .. }
            | CellOp::ObjectUpdate { tab, .. }
            | CellOp::ObjectMove { tab, .. } => tab.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(tab.as_deref(), Some("s2"), "{op:?}");
    }
}

#[test]
fn undo_of_a_delete_has_the_last_definition() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Updated,
            None,
            None,
            Some(anchor(1, 1)),
            None,
            None,
            None,
        )],
    )];
    let got = rebase1(object_delete("s1", "t1"), &log);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t1", "Sales", 1, 1, 5, 2));
    let applied = w.apply_ok(&got.ops);
    let found = applied.inverse.iter().find_map(|o| match o {
        CellOp::ObjectInsert { object, .. } => Some(object.clone()),
        _ => None,
    });
    let Some(SheetObject::Table { name, size, .. }) = found else {
        panic!("{:?}", applied.inverse);
    };
    assert_eq!(name, "Sales");
    assert_eq!(size, TableSize { rows: 5, cols: 2 });
}

// ── pivot toggles ───────────────────────────────────────────────────────────

#[test]
fn a_toggle_hits_the_group_that_was_clicked() {
    // Another person's sort moved the groups after the base rev.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "p1",
            ObjectKind::Pivot,
            ObjectAction::Updated,
            None,
            None,
            Some(anchor(1, 1)),
            None,
            None,
            None,
        )],
    )];
    let names = names_of(
        &[("s1", "Sheet1"), ("s2", "Sheet 2")],
        &[],
        &[("p1", ObjectKind::Pivot)],
    );
    let pivots = PivotGroups::new().with("p1", 0, 1, "aaaa1111bbbb2222");
    let got = rebase_with_pivots(
        vec![pivot_toggle_at("s1", "p1", (0, 1))],
        &log,
        &names,
        &pivots,
    )
    .expect("rebased");
    let CellOp::PivotToggle { tab, id, at, key } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(tab.as_deref(), Some("s1"));
    assert_eq!(id, "p1");
    assert_eq!(*at, None);
    assert_eq!(key.as_deref(), Some("aaaa1111bbbb2222"));
    // No such group on the writer's base: dropped.
    let got = rebase_with_pivots(
        vec![pivot_toggle_at("s1", "p1", (9, 9))],
        &log,
        &names,
        &pivots,
    )
    .expect("rebased");
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::ChangedByOther);
    // Nothing on the pivot since the base: the click still names its group on the head.
    let x = pivot_toggle_at("s1", "p1", (0, 1));
    let got = rebase1(x.clone(), &[]);
    assert_eq!(got.ops, vec![x]);
}

#[test]
fn two_people_open_one_group_once() {
    let key = "aaaa1111bbbb2222";
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "p1",
            ObjectKind::Pivot,
            ObjectAction::Toggled,
            None,
            None,
            Some(anchor(1, 1)),
            None,
            Some(key),
            None,
        )],
    )];
    // Both clicked the same group: the second is dropped.
    let got = rebase1(pivot_toggle_key("s1", "p1", key), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::ChangedByOther);
    assert_eq!(got.dropped[0].by, Some(lan()));
    // A click that names the same group by its cell is dropped too.
    let names = names_of(&[("s1", "Sheet1"), ("s2", "Sheet 2")], &[], &[]);
    let pivots = PivotGroups::new().with("p1", 0, 1, key);
    let got = rebase_with_pivots(
        vec![pivot_toggle_at("s1", "p1", (0, 1))],
        &log,
        &names,
        &pivots,
    )
    .expect("rebased");
    assert!(got.ops.is_empty());
    // Another group still applies.
    let x = pivot_toggle_key("s1", "p1", "ffff0000ffff0000");
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
}

// ── extracts ────────────────────────────────────────────────────────────────

#[test]
fn an_extract_is_reviewed_again() {
    let check = |op: CellOp, log: &[Entry]| -> Result<CellOp, Rejected> {
        rebase_in(vec![op], "s1", log, &default_names()).map(|r| r.ops[0].clone())
    };
    // Applies with no change.
    let x = extract_op("t1", (3, 0));
    assert_eq!(check(x.clone(), &[]), Ok(x));
    // Lines on the target sheet: review changed; never moved.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 1)])];
    let err = check(extract_op("t1", (3, 0)), &log).expect_err("review");
    assert!(matches!(
        err,
        Rejected::ExtractReviewChanged { index: 0, by: Some(ref p) } if p.id == lan().id
    ));
    // Input at the target.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(3, 0, 3, 0)], Some(CellChange::Text))],
    )];
    assert!(matches!(
        check(extract_op("t1", (3, 0)), &log),
        Err(Rejected::ExtractReviewChanged { .. })
    ));
    // Another sheet's changes are ignored.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s2", LineAxis::Rows, 0, 1),
            cells("s2", vec![rng(0, 0, 0, 0)], None),
        ],
    )];
    assert_eq!(
        check(extract_op("t1", (3, 0)), &log),
        Ok(extract_op("t1", (3, 0)))
    );
    // Cells moved onto the target (from another sheet or within it): review changed.
    let log = vec![entry(
        6,
        Some(lan()),
        vec![moved("s2", rng(0, 0, 0, 0), "s1", addr(3, 0))],
    )];
    assert!(matches!(
        check(extract_op("t1", (3, 0)), &log),
        Err(Rejected::ExtractReviewChanged { by: Some(ref p), .. }) if p.id == lan().id
    ));
    let log = vec![entry(
        7,
        Some(lan()),
        vec![moved("s1", rng(0, 0, 0, 0), "s1", addr(3, 0))],
    )];
    assert!(matches!(
        check(extract_op("t1", (3, 0)), &log),
        Err(Rejected::ExtractReviewChanged { .. })
    ));
    // Table moved or changed: review changed.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s2",
            "t1",
            ObjectKind::Table,
            ObjectAction::Moved,
            Some("s1"),
            Some(anchor(0, 0)),
            Some(anchor(5, 5)),
            None,
            None,
            None,
        )],
    )];
    assert!(matches!(
        check(extract_op("t1", (3, 0)), &log),
        Err(Rejected::ExtractReviewChanged { .. })
    ));
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Updated,
            None,
            None,
            Some(anchor(0, 0)),
            None,
            None,
            None,
        )],
    )];
    assert!(matches!(
        check(extract_op("t1", (3, 0)), &log),
        Err(Rejected::ExtractReviewChanged { .. })
    ));
    // Table deleted: source gone.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "t1",
            ObjectKind::Table,
            ObjectAction::Deleted,
            None,
            Some(anchor(0, 0)),
            None,
            None,
            None,
            None,
        )],
    )];
    assert!(matches!(
        check(extract_op("t1", (3, 0)), &log),
        Err(Rejected::ExtractSourceGone { .. })
    ));
    assert!(matches!(
        check(explode_op("t1"), &log),
        Err(Rejected::ExtractSourceGone { .. })
    ));
    // Link moved or gone: review changed for an update.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![link_step(
            "s1",
            "x1",
            "t1",
            rng(4, 0, 5, 0),
            LinkAction::Updated,
        )],
    )];
    assert!(matches!(
        check(extract_update_op("x1"), &log),
        Err(Rejected::ExtractReviewChanged { .. })
    ));
    let log = vec![entry(
        5,
        Some(lan()),
        vec![link_step(
            "s1",
            "x1",
            "t1",
            rng(1, 0, 2, 0),
            LinkAction::Removed,
        )],
    )];
    assert!(matches!(
        check(extract_update_op("x1"), &log),
        Err(Rejected::ExtractReviewChanged { .. })
    ));
    // Explode after lines on its sheet: review changed.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 1)])];
    assert!(matches!(
        check(explode_op("t1"), &log),
        Err(Rejected::ExtractReviewChanged { .. })
    ));
}

#[test]
fn an_extract_ignores_other_sheets() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s2", LineAxis::Rows, 0, 1),
            moved("s2", rng(0, 0, 1, 1), "s2", addr(5, 5)),
        ],
    )];
    let x = extract_op("t1", (3, 0));
    let got = rebase_in1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let x = extract_update_op("x1");
    let got = rebase_in1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let x = explode_op("t1");
    let got = rebase_in1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
}

// ── maps of chart ranges ────────────────────────────────────────────────────

#[test]
fn a_late_chart_reads_the_moved_cells() {
    let log = vec![entry(5, Some(lan()), vec![ins("s2", LineAxis::Rows, 1, 2)])];
    let chart = chart_range_json("c1", 0, 0, 200, 100, "s2", rng(1, 0, 2, 1));
    let got = rebase1(object_insert("s1", chart), &log);
    let CellOp::ObjectInsert { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Chart {
        viz: SheetViz {
            source: VizSource::Range(src),
            ..
        },
        ..
    } = object
    else {
        panic!("chart");
    };
    assert_eq!(src.tab, "s2");
    assert_eq!(src.range, rng(3, 0, 4, 1));
    assert!(!src.gone);
    // A move of those cells carries the range too.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s2", rng(1, 0, 2, 1), "s2", addr(6, 3))],
    )];
    let chart = chart_range_json("c1", 0, 0, 200, 100, "s2", rng(1, 0, 2, 1));
    let got = rebase1(object_insert("s1", chart), &log);
    let CellOp::ObjectInsert { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Chart {
        viz: SheetViz {
            source: VizSource::Range(src),
            ..
        },
        ..
    } = object
    else {
        panic!("chart");
    };
    assert_eq!(src.range, rng(6, 3, 7, 4));
    // All the cells deleted: the source is gone.
    let log = vec![entry(5, Some(lan()), vec![del("s2", LineAxis::Rows, 0, 5)])];
    let chart = chart_range_json("c1", 0, 0, 200, 100, "s2", rng(1, 0, 2, 1));
    let got = rebase1(object_insert("s1", chart), &log);
    let CellOp::ObjectInsert { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Chart {
        viz: SheetViz {
            source: VizSource::Range(src),
            ..
        },
        ..
    } = object
    else {
        panic!("chart");
    };
    assert!(src.gone);
}

#[test]
fn a_moved_range_is_not_a_conflict() {
    let log = vec![entry(5, Some(lan()), vec![ins("s2", LineAxis::Rows, 0, 1)])];
    let chart = chart_range_json("c1", 2, 2, 200, 100, "s2", rng(0, 0, 1, 1));
    let got = rebase1(object_update("s1", chart), &log);
    assert_eq!(got.ops.len(), 1);
    let CellOp::ObjectUpdate { object, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let SheetObject::Chart {
        viz: SheetViz {
            source: VizSource::Range(src),
            ..
        },
        anchor: at,
        ..
    } = object
    else {
        panic!("chart");
    };
    assert_eq!(*at, anchor(2, 2));
    assert_eq!(src.range, rng(1, 0, 2, 1));
}

// ── sheets ──────────────────────────────────────────────────────────────────

#[test]
fn sheet_order_is_clamped() {
    // One tab went since the base: an insert stops at the end.
    let log = vec![entry(5, Some(lan()), vec![deleted_tab("s2", "Sheet 2")])];
    let got = rebase1(tab_insert("s3", "Three", 5), &log);
    let CellOp::TabInsert { index, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*index, 1);
    // A tab came: an insert past the end and a move past the end clamp.
    let log = vec![entry(5, Some(lan()), vec![inserted_tab("s3", "Three", 2)])];
    let got = rebase1(tab_insert("s4", "Four", 9), &log);
    let CellOp::TabInsert { index, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*index, 3);
    let got = rebase1(tab_move("s1", 99), &log);
    let CellOp::TabMove { index, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*index, 2);
}

#[test]
fn a_sheet_name_is_taken_once() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![renamed_tab("s1", "Sheet1", "Taken")],
    )];
    let r = rejected(tab_insert("s3", "Taken", 0), &log);
    assert_eq!(r.reason, RejectReason::NameTaken);
    assert_eq!(r.by, Some(lan()));
    let r = rejected(tab_rename("s2", "taken"), &log);
    assert_eq!(r.reason, RejectReason::NameTaken);
    let r = rejected(tab_duplicate("s1", "s3", "TAKEN"), &log);
    assert_eq!(r.reason, RejectReason::NameTaken);
    // A table's name shares the namespace.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![renamed_tab("s2", "Sheet 2", "Other")],
    )];
    let r = rejected(tab_insert("s3", "orders", 0), &log);
    assert_eq!(r.reason, RejectReason::NameTaken);
    // Renaming a tab to the name it has is not a clash.
    let x = tab_rename("s1", "Taken");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn two_renames_keep_formulas() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![renamed_tab("s1", "Sheet1", "Middle")],
    )];
    let x = tab_rename("s1", "Final");
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
}

#[test]
fn a_restored_sheet_gets_a_free_name() {
    // Another tab took the deleted sheet's name since: restoring it gives it " (2)".
    let log = vec![entry(5, Some(lan()), vec![renamed_tab("s1", "One", "Two")])];
    let x = tab_restore("s2", 7);
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let before = WorkbookDoc {
        schema: 2,
        tabs: vec![tab("s1", "Two")],
        active_tab: "s1".into(),
    };
    let record = DeletedTabRecord {
        tab: tab("s2", "Two"),
        index: 1,
        active: false,
    };
    let restores = BTreeMap::from([(7i64, vec![record])]);
    let applied = tab_ops::apply(&before, &[got.ops[0].clone()], &restores, &BTreeSet::new())
        .expect("restored");
    let restored = applied
        .doc
        .tabs
        .iter()
        .find(|t| t.key == "s2")
        .expect("s2 back");
    assert_eq!(restored.name, "Two (2)");
    // An unclaimed name stays as it was.
    let before = WorkbookDoc {
        schema: 2,
        tabs: vec![tab("s1", "One")],
        active_tab: "s1".into(),
    };
    let applied = tab_ops::apply(&before, &[got.ops[0].clone()], &restores, &BTreeSet::new())
        .expect("restored");
    assert_eq!(
        applied
            .doc
            .tabs
            .iter()
            .find(|t| t.key == "s2")
            .unwrap()
            .name,
        "Two"
    );
}

#[test]
fn a_chart_moves_to_its_own_sheet_once() {
    // The chart already has its own sheet: a second own_sheet is dropped.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![tab_step(
            None,
            None,
            None,
            None,
            Some(ChartOwn {
                id: "c1".into(),
                tab: "s3".into(),
                name: "Chart 1".into(),
                from_tab: "s1".into(),
                anchor: anchor(1, 1),
            }),
            None,
        )],
    )];
    let got = rebase1(chart_own("c1", "s4", "Chart 2"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::ChangedByOther);
    // The chart was deleted: dropped, reason Deleted.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s1",
            "c1",
            ObjectKind::Chart,
            ObjectAction::Deleted,
            None,
            Some(anchor(1, 1)),
            None,
            None,
            None,
            None,
        )],
    )];
    for op in [
        chart_own("c1", "s3", "Chart 1"),
        chart_back("c1", "s1", (1, 1)),
    ] {
        let got = rebase1(op, &log);
        assert!(got.ops.is_empty());
        assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    }
    // Already moved back: a second move_back is dropped.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![tab_step(
            None,
            None,
            None,
            None,
            None,
            Some(ChartBack {
                id: "c1".into(),
                from_tab: "s2".into(),
                tab: "s1".into(),
                anchor: anchor(1, 1),
            }),
        )],
    )];
    let got = rebase1(chart_back("c1", "s1", (1, 1)), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].reason, DropReason::ChangedByOther);
}

#[test]
fn home_follows_the_rows_of_its_sheet() {
    // `object_move` with a home: both anchors follow the lines of their own sheet.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s2", LineAxis::Rows, 1, 2),
            ins("s1", LineAxis::Rows, 0, 1),
        ],
    )];
    let x = op(json!({ "op": "object_move", "tab": "s1", "id": "c1",
        "anchor": anchor(1, 1), "home": { "tab": "s2", "anchor": anchor(3, 1) } }));
    let got = rebase1(x, &log);
    let CellOp::ObjectMove {
        anchor: at, home, ..
    } = &got.ops[0]
    else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*at, anchor(2, 1));
    let home = home.as_ref().expect("home");
    assert_eq!(home.tab, "s2");
    assert_eq!(home.anchor, anchor(5, 1));
    // A chart moving back to its sheet follows that sheet's lines too.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    let got = rebase1(chart_back("c1", "s1", (3, 1)), &log);
    let CellOp::ChartMoveBack {
        anchor: at, to_tab, ..
    } = &got.ops[0]
    else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(to_tab, "s1");
    assert_eq!(*at, anchor(5, 1));
}

#[test]
fn move_back_without_a_home_sheet() {
    let log = vec![entry(5, Some(lan()), vec![deleted_tab("s1", "Sheet1")])];
    let r = rejected(chart_back("c1", "s1", (1, 1)), &log);
    assert_eq!(r.reason, RejectReason::Changed);
    assert_eq!(r.by, Some(lan()));
}

#[test]
fn a_sheet_with_new_text_is_not_deleted() {
    // Someone typed on the sheet since the base rev: refused, naming them.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s2", vec![rng(0, 0, 0, 0)], Some(CellChange::Text))],
    )];
    let r = rejected(tab_delete("s2"), &log);
    assert_eq!(r.reason, RejectReason::SheetInUse);
    assert_eq!(r.by, Some(lan()));
    // Text moved onto the sheet (from another sheet or within it): same.
    let log = vec![entry(
        6,
        Some(lan()),
        vec![moved("s1", rng(0, 0, 1, 1), "s2", addr(1, 1))],
    )];
    let r = rejected(tab_delete("s2"), &log);
    assert_eq!(r.reason, RejectReason::SheetInUse);
    assert_eq!(r.by, Some(lan()));
    let log = vec![entry(
        7,
        Some(lan()),
        vec![moved("s2", rng(0, 0, 0, 0), "s2", addr(1, 1))],
    )];
    let r = rejected(tab_delete("s2"), &log);
    assert_eq!(r.reason, RejectReason::SheetInUse);
    assert_eq!(r.by, Some(lan()));
    // Text moved off the sheet leaves none behind: the delete applies.
    let log = vec![entry(
        8,
        Some(lan()),
        vec![moved("s2", rng(0, 0, 0, 0), "s1", addr(1, 1))],
    )];
    let x = tab_delete("s2");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    // An object added there: same.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![object_step(
            "s2",
            "t1",
            ObjectKind::Table,
            ObjectAction::Inserted,
            None,
            None,
            Some(anchor(0, 0)),
            None,
            None,
            None,
        )],
    )];
    let r = rejected(tab_delete("s2"), &log);
    assert_eq!(r.reason, RejectReason::SheetInUse);
    assert_eq!(r.by, Some(lan()));
    // Typed then cleared: nothing new remains, the delete applies.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            cells("s2", vec![rng(0, 0, 0, 0)], Some(CellChange::Text)),
            cleared_cells("s2", vec![rng(0, 0, 0, 0)]),
        ],
    )];
    let x = tab_delete("s2");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    // A style-only change is not input.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s2", vec![rng(0, 0, 0, 0)], Some(CellChange::Style))],
    )];
    let x = tab_delete("s2");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn ops_on_a_deleted_sheet_are_dropped_sheet_ops() {
    let log = vec![entry(5, Some(lan()), vec![deleted_tab("s2", "Sheet 2")])];
    for x in [
        tab_rename("s2", "Renamed"),
        tab_move("s2", 0),
        tab_delete("s2"),
        tab_duplicate("s2", "s3", "Copy"),
    ] {
        let got = rebase1(x.clone(), &log);
        assert!(got.ops.is_empty(), "{x:?}");
        assert_eq!(got.dropped.len(), 1, "{x:?}");
        assert_eq!(got.dropped[0].reason, DropReason::Deleted);
        assert_eq!(got.dropped[0].by, Some(lan()));
    }
}

#[test]
fn property_object_anchors_against_a_slow_oracle() {
    // Independent oracle: a test-local scan over the line steps only.
    let mut seed: u64 = 0x5EED_0000_0000_0B1E;
    let mut next = |m: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % m
    };
    for round in 0..300u32 {
        let mut steps = Vec::new();
        let mut oracle_line = 2i64;
        let mut ok = true;
        let n = 1 + next(4) as usize;
        for _ in 0..n {
            let axis = if next(2) == 0 {
                LineAxis::Rows
            } else {
                LineAxis::Cols
            };
            let insert = next(2) == 0;
            let at = next(6) as u32;
            let count = 1 + next(2) as u32;
            if axis == LineAxis::Rows {
                if insert {
                    if oracle_line >= i64::from(at) {
                        oracle_line += i64::from(count);
                    }
                } else if oracle_line >= i64::from(at) + i64::from(count) {
                    oracle_line -= i64::from(count);
                } else if oracle_line >= i64::from(at) {
                    oracle_line = i64::from(at);
                }
                if oracle_line < 0 || oracle_line >= i64::from(MAX_ROWS) {
                    ok = false;
                }
            }
            steps.push(if insert {
                ins("s1", axis, at, count)
            } else {
                del("s1", axis, at, count)
            });
        }
        let log = vec![entry(5, Some(lan()), steps)];
        let chart = chart_range_json("c1", 2, 0, 200, 100, "s1", rng(0, 0, 1, 1));
        let got =
            rebase(vec![object_insert("s1", chart)], &log, &default_names()).expect("rebased");
        if !ok {
            continue;
        }
        let CellOp::ObjectInsert { object, .. } = &got.ops[0] else {
            panic!("round {round}: {:?}", got.ops);
        };
        let SheetObject::Chart { anchor: at, .. } = object else {
            panic!("chart");
        };
        if at.r as i64 != oracle_line {
            panic!(
                "round {round}: row {} oracle {oracle_line} steps {log:?}",
                at.r
            );
        }
    }
}

/// With what the write covers known, only that is minded.
#[test]
fn an_extract_minds_only_what_it_covers() {
    let covers = [rng(3, 0, 5, 1)];
    let check = |steps: Vec<Step>| {
        let log = vec![entry(5, Some(lan()), steps)];
        let op = extract_op("t1", (3, 0));
        rebase_extract(vec![op], "s1", &log, &default_names(), &covers).map(|r| r.ops.len())
    };
    let typed = |r, c| vec![cells("s1", vec![rng(r, c, r, c)], Some(CellChange::Text))];
    assert_eq!(check(typed(6, 0)), Ok(1));
    assert_eq!(check(typed(3, 2)), Ok(1));
    assert!(check(typed(5, 1)).is_err());
    let styled = cells("s1", vec![rng(3, 0, 3, 0)], Some(CellChange::Style));
    assert_eq!(check(vec![styled]), Ok(1));
    assert_eq!(check(vec![ins("s1", LineAxis::Rows, 6, 1)]), Ok(1));
    assert!(check(vec![ins("s1", LineAxis::Rows, 5, 1)]).is_err());
    assert!(check(vec![ins("s1", LineAxis::Cols, 0, 1)]).is_err());
    assert_eq!(check(vec![ins("s1", LineAxis::Cols, 2, 1)]), Ok(1));
    let off = moved("s1", rng(3, 0, 3, 0), "s1", addr(9, 9));
    assert!(check(vec![off]).is_err());
    let on = moved("s2", rng(0, 0, 0, 0), "s1", addr(5, 1));
    assert!(check(vec![on]).is_err());
    let away = moved("s1", rng(9, 9, 9, 9), "s1", addr(10, 10));
    assert_eq!(check(vec![away]), Ok(1));
}
