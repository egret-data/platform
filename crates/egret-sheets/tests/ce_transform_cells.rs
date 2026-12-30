//! Co-editing T3 — transform: cells, lines and formulas (plan 2026-12-28-r5-sheets-coedit-plan.md,
//! "T3" and "Transform rules: op against op").
//!
//! Pure: the log is a list of `Entry { seq, author, steps }`, the batch is `Vec<CellOp>`. Each row
//! of the plan's table with X = write, formula text, borders, resize, freeze, insert, delete,
//! copy, fill or move has a test named as in the table. An op tag that T3 does not transform fails
//! in the open.

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::coedit::dto::{DropReason, Dropped, LineAxis, OpRejected, RejectReason};
use egret_sheets::coedit::position::{map_cell, Position};
use egret_sheets::coedit::steps::{
    BandAction, CellChange, FrozenStep, LinkAction, ObjectAction, ObjectKind, RenameKind,
    RuleAction, Step,
};
use egret_sheets::coedit::transform::{op_tag_of, rebase, Rejected};
use egret_sheets::coedit::transform::{Entry, Names, Rebased};
use egret_sheets::collab::dto::Person;
use egret_sheets::dto::*;
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Applied, Env, ObjectMap, OpFailure};
use egret_sheets::sheet::pivot_ops::Pivots;
use egret_sheets::sheet::shift::{Axis as SAxis, Edit as SEdit};
use egret_sheets::sheet::tab_ops::DeletedTabRecord;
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

fn first_name() -> Person {
    Person {
        id: Uuid::from_u128(7),
        name: "An".into(),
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

fn set(tab: &str, r: u32, c: u32, input: &str) -> CellOp {
    op(json!({ "op": "set", "tab": tab, "r": r, "c": c, "input": input }))
}

fn set_range(tab: &str, r: u32, c: u32, rows: &[&[&str]]) -> CellOp {
    op(json!({ "op": "set_range", "tab": tab, "r": r, "c": c,
        "inputs": rows.iter().map(|row| row.to_vec()).collect::<Vec<_>>() }))
}

fn set_all(tab: &str, range: CellRange, input: &str) -> CellOp {
    op(json!({ "op": "set_all", "tab": tab, "range": range, "input": input }))
}

fn clear(tab: &str, range: CellRange, what: &str) -> CellOp {
    op(json!({ "op": "clear", "tab": tab, "range": range, "what": what }))
}

fn format(tab: &str, range: CellRange, bold: bool) -> CellOp {
    op(json!({ "op": "format", "tab": tab, "range": range, "style": { "b": bold } }))
}

fn copy(tab: &str, src_tab: &str, src: CellRange, dst: CellRange, mode: &str) -> CellOp {
    op(json!({ "op": "copy", "tab": tab,
        "src": { "tab": src_tab, "range": src }, "dst": dst, "mode": mode }))
}

fn fill(tab: &str, src: CellRange, dst: CellRange) -> CellOp {
    op(json!({ "op": "fill", "tab": tab, "src": src, "dst": dst, "series": false }))
}

fn cut(tab: &str, src_tab: &str, src: CellRange, dst: CellAddr) -> CellOp {
    op(json!({ "op": "move", "tab": tab,
        "src": { "tab": src_tab, "range": src }, "dst": dst }))
}

fn insert_rows(tab: &str, at: u32, count: u32) -> CellOp {
    op(json!({ "op": "insert_rows", "tab": tab, "at": at, "count": count }))
}

fn delete_rows(tab: &str, at: u32, count: u32) -> CellOp {
    op(json!({ "op": "delete_rows", "tab": tab, "at": at, "count": count }))
}

fn insert_cols(tab: &str, at: u32, count: u32) -> CellOp {
    op(json!({ "op": "insert_cols", "tab": tab, "at": at, "count": count }))
}

fn delete_cols(tab: &str, at: u32, count: u32) -> CellOp {
    op(json!({ "op": "delete_cols", "tab": tab, "at": at, "count": count }))
}

fn resize(tab: &str, rows: Option<&[(&str, u32)]>, cols: Option<&[(&str, u32)]>) -> CellOp {
    let mut v = json!({ "op": "resize", "tab": tab });
    if let Some(rows) = rows {
        v["rows"] = json!(rows
            .iter()
            .map(|(k, x)| (k.to_string(), *x))
            .collect::<BTreeMap<_, _>>());
    }
    if let Some(cols) = cols {
        v["cols"] = json!(cols
            .iter()
            .map(|(k, x)| (k.to_string(), *x))
            .collect::<BTreeMap<_, _>>());
    }
    op(v)
}

fn freeze(tab: &str, rows: u32, columns: u32) -> CellOp {
    op(json!({ "op": "freeze", "tab": tab, "rows": rows, "columns": columns }))
}

fn borders(tab: &str, range: CellRange, preset: &str, side: Option<(&str, &str)>) -> CellOp {
    let mut v = json!({ "op": "borders", "tab": tab, "range": range, "preset": preset });
    if let Some((style, color)) = side {
        v["side"] = json!({ "style": style, "color": color });
    }
    op(v)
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

fn moved(from: &str, src: CellRange, to: &str, dst: CellAddr) -> Step {
    Step::Move {
        from: from.into(),
        src,
        to: to.into(),
        dst,
    }
}

fn merged(tab: &str, added: Vec<CellRange>) -> Step {
    Step::Merged {
        tab: tab.into(),
        added,
        removed: Vec::new(),
    }
}

fn unmerged(tab: &str, ranges: Vec<CellRange>) -> Step {
    Step::Unmerged {
        tab: tab.into(),
        ranges,
    }
}

fn layout(tab: &str, rows: Vec<u32>, cols: Vec<u32>, frozen: Option<FrozenStep>) -> Step {
    Step::Layout {
        tab: tab.into(),
        rows,
        cols,
        frozen,
    }
}

fn renamed(
    kind: RenameKind,
    from: &str,
    to: &str,
    tab: Option<&str>,
    object: Option<&str>,
) -> Step {
    Step::Renamed {
        kind,
        from: from.into(),
        to: to.into(),
        tab: tab.map(str::to_string),
        object: object.map(str::to_string),
    }
}

fn names_of(tabs: &[(&str, &str)], tables: &[(&str, &str)]) -> Names {
    Names {
        tabs: tabs
            .iter()
            .map(|(k, n)| (k.to_string(), n.to_string()))
            .collect(),
        tables: tables
            .iter()
            .map(|(k, n)| (k.to_string(), n.to_string()))
            .collect(),
        kinds: BTreeMap::new(),
    }
}

fn default_names() -> Names {
    names_of(&[("s1", "Sheet1"), ("s2", "Sheet 2")], &[])
}

fn rebase1(op: CellOp, log: &[Entry]) -> Rebased {
    rebase(vec![op], log, &default_names()).expect("rebased")
}

fn rebase1_named(op: CellOp, log: &[Entry], names: &Names) -> Rebased {
    rebase(vec![op], log, names).expect("rebased")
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

fn deleted_tab(key: &str, name: &str) -> Step {
    Step::Tab {
        deleted: Some(DeletedTabRecord {
            tab: tab(key, name),
            index: 0,
            active: false,
        }),
        inserted: None,
        restored: None,
        moved: None,
        chart_own: None,
        chart_back: None,
    }
}

const DB: &str = "00000000-0000-0000-0000-000000000001";

fn table_json(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } })
}

fn chart_json(id: &str, r: u32, c: u32) -> Value {
    json!({ "type": "chart", "id": id, "name": "Chart", "anchor": { "r": r, "c": c },
            "px": { "w": 640, "h": 360 },
            "viz": { "source": { "tab": "s1" }, "viz_type": "bar", "filters": [],
                     "params": { "version": 2,
                       "spec": { "metrics": ["sum:a"], "dimensions": ["b"], "columns": [],
                                 "filters": [], "orderby": [], "row_limit": 10000,
                                 "rollup_groups": [["b"], []], "temporal_units": {} },
                       "settings": {} } } })
}

fn rule_json(id: &str, range: CellRange) -> Value {
    json!({ "id": id, "target": { "kind": "cells", "ranges": [range] },
            "when": { "kind": "number", "op": "gt", "a": "5" },
            "style": { "fill": "#ff0000" } })
}

fn band_json(id: &str, range: CellRange) -> Value {
    json!({ "id": id, "range": range, "first": "#ffffff", "second": "#eeeeee" })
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

    fn input(&self, tab: &str, r: u32, c: u32) -> Option<&str> {
        self.grids
            .get(tab)?
            .cells
            .get(&(r, c))
            .map(|x| x.input.as_str())
    }
}

// ── write against write, lines, move, merge, table ──────────────────────────

#[test]
fn last_write_wins_on_a_cell() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Text))],
    )];
    let x = set("s1", 0, 0, "mine");
    let got = rebase1(x.clone(), &log);
    assert_eq!(
        got,
        Rebased {
            ops: vec![x.clone()],
            dropped: vec![]
        }
    );

    // A style-only write does not stop a text write, and a style write applies after a text write.
    let log = vec![entry(
        6,
        Some(lan()),
        vec![cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Style))],
    )];
    for x in [
        set("s1", 0, 0, "mine"),
        format("s1", rng(0, 0, 0, 0), true),
        clear("s1", rng(0, 0, 0, 0), "all"),
    ] {
        assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    }
}

#[test]
fn a_write_moves_below_inserted_rows() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s1", LineAxis::Rows, 2, 2),
            ins("s1", LineAxis::Cols, 3, 1),
        ],
    )];
    let got = rebase1(set("s1", 1, 0, "a"), &log);
    assert_eq!(got.ops, vec![set("s1", 1, 0, "a")]);
    let got = rebase1(set("s1", 2, 0, "b"), &log);
    assert_eq!(got.ops, vec![set("s1", 4, 0, "b")]);
    let got = rebase1(set("s1", 0, 3, "c"), &log);
    assert_eq!(got.ops, vec![set("s1", 0, 4, "c")]);
    // Another sheet is not moved.
    let got = rebase1(set("s2", 2, 0, "d"), &log);
    assert_eq!(got.ops, vec![set("s2", 2, 0, "d")]);
}

#[test]
fn a_range_splits_around_inserted_rows() {
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 2, 2)])];
    let x = set_range("s1", 1, 0, &[&["a"], &["b"], &["c"]]);
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![
            set_range("s1", 1, 0, &[&["a"]]),
            set_range("s1", 4, 0, &[&["b"], &["c"]]),
        ]
    );

    let x = clear("s1", rng(0, 0, 3, 1), "all");
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![
            clear("s1", rng(0, 0, 1, 1), "all"),
            clear("s1", rng(4, 0, 5, 1), "all"),
        ]
    );

    // Insert at the first line moves the range whole; at the line after the last it is untouched.
    let log = vec![entry(6, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 1)])];
    let x = set_range("s1", 1, 0, &[&["a"], &["b"]]);
    assert_eq!(
        rebase1(x, &log).ops,
        vec![set_range("s1", 2, 0, &[&["a"], &["b"]])]
    );
    let log = vec![entry(7, Some(lan()), vec![ins("s1", LineAxis::Rows, 3, 1)])];
    let x = set_range("s1", 1, 0, &[&["a"], &["b"]]);
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn cells_in_deleted_rows_are_dropped() {
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 1, 1)])];
    let x = set_range("s1", 0, 0, &[&["a", "b"], &["c", "d"], &["e", "f"]]);
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![set_range("s1", 0, 0, &[&["a", "b"], &["e", "f"]])]
    );
    assert_eq!(
        got.dropped,
        vec![Dropped {
            index: 0,
            cells: 2,
            reason: DropReason::Deleted,
            by: Some(lan()),
        }]
    );

    let got = rebase1(set("s1", 1, 0, "gone"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].cells, 1);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);

    // Columns too, and after a delete cells below shift up.
    let log = vec![entry(6, Some(lan()), vec![del("s1", LineAxis::Cols, 1, 2)])];
    let x = set_range("s1", 0, 0, &[&["a", "b", "c", "d"], &["e", "f", "g", "h"]]);
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![set_range("s1", 0, 0, &[&["a", "d"], &["e", "h"]])]
    );
    assert_eq!(got.dropped[0].cells, 4);
}

#[test]
fn a_write_follows_a_cut_block() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s2", addr(4, 2))],
    )];
    let got = rebase1(set("s1", 2, 1, "x"), &log);
    assert_eq!(got.ops, vec![set("s2", 5, 3, "x")]);

    // A range partly inside the cut block: the part inside follows, the rest stays.
    let x = set_range("s1", 0, 0, &[&["a", "b"], &["c", "d"], &["e", "f"]]);
    let got = rebase1(x, &log);
    let mut want = vec![
        set_range("s2", 4, 2, &[&["c", "d"], &["e", "f"]]),
        set_range("s1", 0, 0, &[&["a", "b"]]),
    ];
    want.sort_by_key(|o| (op_tag_of(o).to_string(), format!("{o:?}")));
    let mut got_ops = got.ops.clone();
    got_ops.sort_by_key(|o| (op_tag_of(o).to_string(), format!("{o:?}")));
    assert_eq!(got_ops, want);

    // A range wholly inside follows as one range on the other sheet.
    let x = set_range("s1", 1, 0, &[&["a"], &["b"]]);
    let got = rebase1(x, &log);
    assert_eq!(got.ops, vec![set_range("s2", 4, 2, &[&["a"], &["b"]])]);
}

#[test]
fn a_write_on_a_move_target_stays() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(0, 0, 1, 1), "s1", addr(4, 4))],
    )];
    let got = rebase1(set("s1", 4, 4, "mine"), &log);
    assert_eq!(got.ops, vec![set("s1", 4, 4, "mine")]);
    let got = rebase1(set("s1", 5, 5, "mine"), &log);
    assert_eq!(got.ops, vec![set("s1", 5, 5, "mine")]);
    // A format applies there as well.
    let x = format("s1", rng(4, 4, 5, 5), true);
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn input_under_a_new_merge_is_dropped() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![merged("s1", vec![rng(2, 2, 3, 4)])],
    )];
    // Hidden cell: dropped with Merged.
    let got = rebase1(set("s1", 2, 3, "x"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(
        got.dropped,
        vec![Dropped {
            index: 0,
            cells: 1,
            reason: DropReason::Merged,
            by: Some(lan()),
        }]
    );
    // The top-left cell and empty writes are fine.
    for x in [
        set("s1", 2, 2, "x"),
        set("s1", 2, 3, ""),
        format("s1", rng(2, 3, 2, 3), true),
        clear("s1", rng(2, 3, 2, 3), "contents"),
    ] {
        assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    }
    // A range keeps its visible cells and reports the hidden non-empty cells dropped.
    let x = set_range(
        "s1",
        1,
        2,
        &[&["a", "b", "c"], &["d", "e", "f"], &["g", "h", "i"]],
    );
    let got = rebase1(x, &log);
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Merged);
    assert_eq!(got.dropped[0].cells, 5);
    assert_eq!(got.dropped[0].by, Some(lan()));
    // The visible cells are still all written with their own inputs.
    let wrote: Vec<(u32, u32, String)> = got
        .ops
        .iter()
        .flat_map(|o| match o {
            CellOp::SetRange { r, c, inputs, .. } => {
                let mut v = Vec::new();
                for (dr, row) in inputs.iter().enumerate() {
                    for (dc, s) in row.iter().enumerate() {
                        v.push((r + dr as u32, c + dc as u32, s.clone()));
                    }
                }
                v
            }
            _ => panic!("expected set_ranges, got {:?}", got.ops),
        })
        .collect();
    assert!(wrote.contains(&(1, 2, "a".into())));
    assert!(wrote.contains(&(1, 3, "b".into())));
    assert!(wrote.contains(&(1, 4, "c".into())));
    assert_eq!(wrote.len(), 4, "{wrote:?}");
    assert!(wrote.contains(&(2, 2, "d".into())));
}

#[test]
fn an_unmerge_changes_no_write() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![unmerged("s1", vec![rng(2, 2, 3, 4)])],
    )];
    for x in [
        set("s1", 2, 3, "x"),
        set_range("s1", 2, 2, &[&["a", "b"], &["c", "d"]]),
        format("s1", rng(2, 2, 3, 3), true),
    ] {
        assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    }
}

#[test]
fn a_write_under_a_new_table_is_refused() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![Step::Object {
            tab: "s1".into(),
            id: "t1".into(),
            kind: ObjectKind::Table,
            action: ObjectAction::Inserted,
            from_tab: None,
            from: None,
            to: Some(anchor(0, 0)),
            index: None,
            key: None,
            size: None,
        }],
    )];
    let x = set("s1", 0, 0, "x");
    let got = rebase1(x.clone(), &log);
    assert_eq!(
        got.ops,
        vec![x.clone()],
        "the transform leaves apply to refuse"
    );
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t1", "Orders", 0, 0, 3, 2));
    let err = w.apply(&got.ops).expect_err("overlap");
    assert!(matches!(err, OpFailure::ObjectOverlap { .. }), "{err:?}");
}

// ── formula text ────────────────────────────────────────────────────────────

#[test]
fn set_all_keeps_each_cells_references() {
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 1)])];
    let x = set_all("s1", rng(2, 1, 3, 2), "=A1+$B$2+A$1+$B2");
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![set_range(
            "s1",
            3,
            1,
            &[
                &["=A1+$B$3+A$1+$B3", "=B1+$B$3+B$1+$B3"],
                &["=A3+$B$3+A$1+$B4", "=B3+$B$3+B$1+$B4"],
            ]
        )]
    );
}

#[test]
fn a_late_formula_is_rewritten_like_a_stored_one() {
    // Insert rows inside a range, delete columns, move a block and rename a sheet: every edit the
    // stored-formula rewriter knows.
    let log = vec![
        entry(
            5,
            Some(lan()),
            vec![
                ins("s1", LineAxis::Rows, 1, 2),
                del("s1", LineAxis::Cols, 2, 1),
            ],
        ),
        entry(
            6,
            Some(first_name()),
            vec![
                moved("s1", rng(0, 0, 0, 0), "s2", addr(2, 2)),
                renamed(RenameKind::Tab, "Sheet 2", "Q1 plan", Some("s2"), None),
            ],
        ),
    ];
    let input = "=\"A1\"&SUM(A1:B3)+$C$1+A:A+1:1+Sheet1!C1+'Sheet 2'!A1";
    let got = rebase1(set("s1", 0, 0, input), &log);
    // Compare against the stored-formula rewriter on the same edits (the rule says "like a
    // stored formula").
    let name_s1 = "Sheet1";
    let edit1 = egret_sheets::sheet::shift::Edit::Insert {
        tab: name_s1,
        axis: egret_sheets::sheet::shift::Axis::Rows,
        at: 1,
        count: 2,
    };
    let edit2 = egret_sheets::sheet::shift::Edit::Delete {
        tab: name_s1,
        axis: egret_sheets::sheet::shift::Axis::Cols,
        at: 2,
        count: 1,
    };
    let edit3 = egret_sheets::sheet::shift::Edit::Move {
        from: "Sheet1",
        src: rng(0, 0, 0, 0),
        to: "Sheet 2",
        dr: 2,
        dc: 2,
    };
    let edit4 = egret_sheets::sheet::shift::Edit::Rename {
        sheets: &[("Sheet 2".into(), "Q1 plan".into())],
        tables: &[],
    };
    let mut want = input.to_string();
    for edit in [&edit1, &edit2, &edit3] {
        if let Some(v) = egret_sheets::sheet::shift::rewrite(&want, "Sheet1", edit) {
            want = v;
        }
    }
    // The formula cell itself moved from Sheet1 to Sheet 2, so its unqualified refs were
    // qualified with Sheet1 before Sheet 2 was renamed.
    let qualify = egret_sheets::sheet::shift::Edit::Qualify { tab: "Sheet1" };
    if let Some(v) = egret_sheets::sheet::shift::rewrite(&want, "Sheet1", &qualify) {
        want = v;
    }
    if let Some(v) = egret_sheets::sheet::shift::rewrite(&want, "Sheet 2", &edit4) {
        want = v;
    }
    assert_eq!(got.ops, vec![set("s2", 2, 2, &want)]);
}

#[test]
fn formulas_quoted_sheet_names_whole_lines_dollars_own_sheet_and_text() {
    let names = names_of(
        &[("s1", "Data 2026"), ("s2", "My Sheet"), ("s3", "Other")],
        &[],
    );
    // Delete rows on "Other": quoted sheet ref, `$` parts mixed, whole rows/columns, own sheet
    // name, and text in quotes (never touched).
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            del("s3", LineAxis::Rows, 1, 1),
            del("s2", LineAxis::Cols, 1, 1),
        ],
    )];
    let input =
        "=Other!A3+Other!$A$3+'Other'!A3+SUM(Other!A1:A5)+SUM(Other!A:A)+SUM(Other!3:3)+\"Other!A3\"&A3+B3";
    let got = rebase1_named(set("s1", 0, 0, input), &log, &names);
    assert_eq!(
        got.ops,
        vec![set(
            "s1",
            0,
            0,
            "=Other!A2+Other!$A$2+'Other'!A2+SUM(Other!A1:A4)+SUM(Other!A:A)+SUM(Other!2:2)+\"Other!A3\"&A3+B3"
        )]
    );

    // A formula that names its own sheet follows a delete on that sheet.
    let log = vec![entry(6, Some(lan()), vec![del("s1", LineAxis::Rows, 0, 1)])];
    let got = rebase1_named(
        set("s1", 1, 0, "='Data 2026'!A2+Data 2026!A2"),
        &log,
        &names,
    );
    assert_eq!(
        got.ops,
        vec![set("s1", 0, 0, "='Data 2026'!A1+Data 2026!A1")]
    );
}

#[test]
fn a_late_formula_follows_a_rename() {
    let names = names_of(&[("s1", "Sheet1"), ("s2", "Old")], &[("t1", "Sales")]);
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            renamed(RenameKind::Tab, "Old", "Q1 plan", Some("s2"), None),
            renamed(RenameKind::Table, "Orders", "Sales", Some("s1"), Some("t1")),
            renamed(
                RenameKind::Column,
                "OldCol",
                "NewCol",
                Some("s1"),
                Some("t1"),
            ),
        ],
    )];
    let input = "=Old!A1+'old'!B2+SUM(Orders[OldCol])+\"Old!A1\"";
    let got = rebase1_named(set("s1", 0, 0, input), &log, &names);
    assert_eq!(
        got.ops,
        vec![set(
            "s1",
            0,
            0,
            "='Q1 plan'!A1+'Q1 plan'!B2+SUM(Sales[NewCol])+\"Old!A1\""
        )]
    );
}

#[test]
fn a_late_formula_to_a_deleted_sheet() {
    let log = vec![entry(5, Some(lan()), vec![deleted_tab("s2", "Sheet 2")])];
    let got = rebase1(set("s1", 0, 0, "=Sheet 2!A1+Sheet 2!B2"), &log);
    assert_eq!(got.ops, vec![set("s1", 0, 0, "=Sheet 2!A1+Sheet 2!B2")]);
    let got = rebase1(set("s2", 0, 0, "=A1"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
}

// ── borders, resize, freeze ─────────────────────────────────────────────────

#[test]
fn borders_grow_with_inserted_rows() {
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 2, 1)])];
    let x = borders("s1", rng(1, 0, 2, 1), "outer", Some(("thin", "#000000")));
    let got = rebase1(x.clone(), &log);
    assert_eq!(
        got.ops,
        vec![borders(
            "s1",
            rng(1, 0, 3, 1),
            "outer",
            Some(("thin", "#000000"))
        )]
    );

    // Insert before moves the range whole; after leaves it.
    let log = vec![entry(6, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    let got = rebase1(x.clone(), &log);
    assert_eq!(
        got.ops,
        vec![borders(
            "s1",
            rng(3, 0, 4, 1),
            "outer",
            Some(("thin", "#000000"))
        )]
    );

    // Delete part shrinks, all drops.
    let log = vec![entry(7, Some(lan()), vec![del("s1", LineAxis::Rows, 1, 1)])];
    let got = rebase1(x.clone(), &log);
    assert_eq!(
        got.ops,
        vec![borders(
            "s1",
            rng(1, 0, 1, 1),
            "outer",
            Some(("thin", "#000000"))
        )]
    );
    assert_eq!(got.dropped[0].cells, 2);
    let log = vec![entry(8, Some(lan()), vec![del("s1", LineAxis::Rows, 1, 2)])];
    let got = rebase1(x, &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].cells, 4);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    assert_eq!(got.dropped[0].by, Some(lan()));
}

#[test]
fn last_border_wins_per_side() {
    let y = borders("s1", rng(0, 0, 0, 0), "all", Some(("thin", "#111111")));
    let x = borders("s1", rng(0, 0, 0, 0), "top", Some(("thick", "#222222")));
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Style))],
    )];
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x.clone()]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.apply_ok(&[y]);
    w.apply_ok(&got.ops);
    let style = &w.grids["s1"].cells[&(0, 0)].style;
    assert_eq!(style.borders.top.as_ref().unwrap().color, "#222222");
    assert_eq!(style.borders.bottom.as_ref().unwrap().color, "#111111");

    // A format and a clear by someone else do not change what the late borders set.
    for y in [
        format("s1", rng(0, 0, 0, 0), true),
        clear("s1", rng(0, 0, 0, 0), "formats"),
    ] {
        let mut w = World::new(&[("s1", "Sheet1")]);
        w.apply_ok(&[y]);
        w.apply_ok(&got.ops);
        assert_eq!(
            w.grids["s1"].cells[&(0, 0)]
                .style
                .borders
                .top
                .as_ref()
                .unwrap()
                .color,
            "#222222"
        );
    }
}

#[test]
fn resize_follows_its_line() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s1", LineAxis::Rows, 1, 2),
            del("s1", LineAxis::Cols, 1, 1),
        ],
    )];
    let x = resize(
        "s1",
        Some(&[("0", 20), ("2", 40)]),
        Some(&[("0", 80), ("1", 100)]),
    );
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![resize(
            "s1",
            Some(&[("0", 20), ("4", 40)]),
            Some(&[("0", 80)]),
        )]
    );

    // Everything deleted leaves no op.
    let log = vec![entry(6, Some(lan()), vec![del("s1", LineAxis::Rows, 2, 1)])];
    let x = resize("s1", Some(&[("2", 40)]), None);
    let got = rebase1(x, &log);
    assert!(got.ops.is_empty());
}

#[test]
fn last_resize_and_freeze_win() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![layout(
            "s1",
            vec![2],
            vec![1],
            Some(FrozenStep {
                rows: 3,
                columns: 3,
            }),
        )],
    )];
    for x in [
        resize("s1", Some(&[("2", 40)]), None),
        resize("s1", None, Some(&[("1", 100)])),
        freeze("s1", 1, 0),
    ] {
        assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    }
    // Applying the late resize/freeze on the head gives its values.
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.apply_ok(&[resize("s1", Some(&[("2", 10)]), None), freeze("s1", 2, 2)]);
    w.apply_ok(&[resize("s1", Some(&[("2", 40)]), None), freeze("s1", 1, 0)]);
    assert_eq!(w.grids["s1"].row_heights[&2], 40);
    assert_eq!(w.grids["s1"].frozen.rows, 1);
}

#[test]
fn freeze_ignores_lines() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s1", LineAxis::Rows, 0, 1),
            del("s1", LineAxis::Cols, 0, 2),
        ],
    )];
    let x = freeze("s1", 1, 2);
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

// ── insert and delete ───────────────────────────────────────────────────────

#[test]
fn two_inserts_at_one_line_keep_server_order() {
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 2, 2)])];
    // Same line: X lands after Y's lines.
    let got = rebase1(insert_rows("s1", 2, 1), &log);
    assert_eq!(got.ops, vec![insert_rows("s1", 4, 1)]);
    // Before Y's line: shifts.
    let got = rebase1(insert_rows("s1", 3, 1), &log);
    assert_eq!(got.ops, vec![insert_rows("s1", 5, 1)]);
    // After Y's line: stays.
    let got = rebase1(insert_rows("s1", 1, 1), &log);
    assert_eq!(got.ops, vec![insert_rows("s1", 1, 1)]);
    // Columns are independent.
    let got = rebase1(insert_cols("s1", 2, 1), &log);
    assert_eq!(got.ops, vec![insert_cols("s1", 2, 1)]);
}

#[test]
fn an_insert_in_deleted_rows_clamps() {
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 2, 3)])];
    for (at, want) in [
        (0, 0),
        (1, 1),
        (2, 2),
        (3, 2),
        (4, 2),
        (5, 2),
        (6, 3),
        (9, 6),
    ] {
        let got = rebase1(insert_rows("s1", at, 1), &log);
        assert_eq!(got.ops, vec![insert_rows("s1", want, 1)], "at {at}");
    }
}

#[test]
fn lines_ignore_a_move() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(0, 0, 1, 1), "s2", addr(3, 3))],
    )];
    for x in [
        insert_rows("s1", 2, 1),
        delete_rows("s1", 2, 1),
        insert_cols("s1", 2, 1),
        delete_cols("s1", 2, 1),
    ] {
        assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    }
}

#[test]
fn an_insert_grows_a_new_merge() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![merged("s1", vec![rng(2, 1, 4, 2)])],
    )];
    let x = insert_rows("s1", 3, 1);
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x.clone()]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.grids.get_mut("s1").unwrap().merges.push(rng(2, 1, 4, 2));
    w.apply_ok(&[x]);
    assert_eq!(w.grids["s1"].merges, vec![rng(2, 1, 5, 2)]);
}

#[test]
fn lines_through_a_new_table_are_refused() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![Step::Object {
            tab: "s1".into(),
            id: "t1".into(),
            kind: ObjectKind::Table,
            action: ObjectAction::Inserted,
            from_tab: None,
            from: None,
            to: Some(anchor(2, 2)),
            index: None,
            key: None,
            size: None,
        }],
    )];
    let x = insert_rows("s1", 3, 1);
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x.clone()]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t1", "Orders", 2, 2, 3, 2));
    let err = w.apply(&got.ops).expect_err("overlap");
    assert!(matches!(err, OpFailure::ObjectOverlap { .. }), "{err:?}");
}

#[test]
fn lines_carry_everything_added_since() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            merged("s1", vec![rng(1, 0, 2, 1)]),
            Step::Rule {
                tab: "s1".into(),
                object: None,
                id: "r1".into(),
                action: RuleAction::Inserted,
                at: 0,
                len: 1,
                ranges: Vec::new(),
            },
            Step::Band {
                tab: "s1".into(),
                id: "b1".into(),
                action: BandAction::Set,
                range: rng(1, 0, 2, 1),
            },
            Step::Link {
                tab: "s1".into(),
                id: "l1".into(),
                object: "t1".into(),
                range: rng(1, 0, 2, 1),
                header: false,
                action: LinkAction::Added,
            },
            Step::Object {
                tab: "s1".into(),
                id: "c1".into(),
                kind: ObjectKind::Chart,
                action: ObjectAction::Inserted,
                from_tab: None,
                from: None,
                to: Some(anchor(3, 2)),
                index: None,
                key: None,
                size: None,
            },
        ],
    )];
    let x = insert_rows("s1", 2, 1);
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    // Applied on the head, the line operation moves what was added since (today's rules).
    let mut w = World::new(&[("s1", "Sheet1")]);
    {
        let grid = w.grids.get_mut("s1").unwrap();
        grid.merges.push(rng(1, 0, 2, 1));
        grid.cond_formats
            .push(serde_json::from_value(rule_json("r1", rng(1, 0, 2, 1))).unwrap());
        grid.banding
            .push(serde_json::from_value(band_json("b1", rng(1, 0, 2, 1))).unwrap());
    }
    w.put_object("s1", chart_json("c1", 3, 2));
    let applied = w.apply_ok(&got.ops);
    let grid = &w.grids["s1"];
    assert_eq!(grid.merges, vec![rng(1, 0, 3, 1)]);
    assert_eq!(
        grid.cond_formats[0].target,
        serde_json::from_value(json!({ "kind": "cells", "ranges": [rng(1, 0, 3, 1)] })).unwrap()
    );
    assert_eq!(grid.banding[0].range, rng(1, 0, 3, 1));
    let anchor = match &w.objects["s1"][0] {
        SheetObject::Chart { anchor, .. } => *anchor,
        _ => panic!("a chart"),
    };
    assert_eq!(anchor, anchor_of(4, 2));
    assert!(applied
        .changes
        .iter()
        .any(|c| c.head.iter().any(|s| matches!(s, Step::Insert { .. }))));
}

fn anchor_of(r: u32, c: u32) -> Anchor {
    Anchor { r, c }
}

#[test]
fn a_delete_spares_inserted_rows() {
    // Lan inserted at row 2 since the base rev: the head has r0..r5 with LAN-NEW between r1
    // and r2. A late delete of base rows 1..3 removes r1, r2 and r3, leaving LAN-NEW and r4.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 2, 1)])];
    let got = rebase1(delete_rows("s1", 1, 3), &log);
    let mut w = World::new(&[("s1", "Sheet1")]);
    for (i, label) in ["r0", "r1", "LAN-NEW", "r2", "r3", "r4", "r5"]
        .iter()
        .enumerate()
    {
        w.set_cell("s1", i as u32, 0, label);
    }
    w.apply_ok(&got.ops);
    let left: Vec<String> = (0..4)
        .map(|r| w.input("s1", r, 0).unwrap_or("").to_string())
        .collect();
    assert_eq!(left, vec!["r0", "LAN-NEW", "r4", "r5"]);
    assert_eq!(w.input("s1", 4, 0), None);

    // Columns too: LAN-NEW inserted at col 2; late delete of base cols 1..3.
    let log = vec![entry(6, Some(lan()), vec![ins("s1", LineAxis::Cols, 2, 1)])];
    let got = rebase1(delete_cols("s1", 1, 3), &log);
    let mut w = World::new(&[("s1", "Sheet1")]);
    for (i, label) in ["c0", "c1", "LAN-NEW", "c2", "c3", "c4", "c5"]
        .iter()
        .enumerate()
    {
        w.set_cell("s1", 0, i as u32, label);
    }
    w.apply_ok(&got.ops);
    let left: Vec<String> = (0..4)
        .map(|c| w.input("s1", 0, c).unwrap_or("").to_string())
        .collect();
    assert_eq!(left, vec!["c0", "LAN-NEW", "c4", "c5"]);

    // Insert at the first line shifts; at the line after the last leaves the delete.
    let log = vec![entry(7, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    assert_eq!(
        rebase1(delete_rows("s1", 1, 3), &log).ops,
        vec![delete_rows("s1", 3, 3)]
    );
    let log = vec![entry(8, Some(lan()), vec![ins("s1", LineAxis::Rows, 4, 2)])];
    let x = delete_rows("s1", 1, 3);
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn a_paste_target_follows_a_cut_block() {
    // The whole destination lies in the block someone cut and pasted: it follows.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s1", addr(4, 4))],
    )];
    let x = copy("s1", "s1", rng(0, 3, 0, 3), rng(1, 0, 1, 1), "all");
    assert_eq!(
        rebase1(x.clone(), &log).ops,
        vec![copy("s1", "s1", rng(0, 3, 0, 3), rng(4, 4, 4, 5), "all")]
    );
    // To another sheet: the paste's target sheet follows too.
    let log = vec![entry(
        6,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s2", addr(4, 4))],
    )];
    assert_eq!(
        rebase1(x.clone(), &log).ops,
        vec![copy("s2", "s1", rng(0, 3, 0, 3), rng(4, 4, 4, 5), "all")]
    );
    // Part of the destination moved: refused.
    let log = vec![entry(
        7,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 1, 1), "s1", addr(4, 4))],
    )];
    let x = copy("s1", "s1", rng(0, 3, 0, 3), rng(1, 1, 1, 2), "all");
    let err = rebase(vec![x], &log, &default_names()).expect_err("refused");
    let Rejected::OpRejected(OpRejected { reason, by, .. }) = err else {
        panic!("{err:?}");
    };
    assert_eq!(reason, RejectReason::Changed);
    assert_eq!(by, Some(lan()));
    // Fill: the destination follows on the same sheet; to another sheet it is refused.
    let log = vec![entry(
        8,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s1", addr(4, 4))],
    )];
    let x = fill("s1", rng(0, 3, 0, 3), rng(1, 0, 1, 1));
    assert_eq!(
        rebase1(x, &log).ops,
        vec![fill("s1", rng(0, 3, 0, 3), rng(4, 4, 4, 5))]
    );
    let log = vec![entry(
        9,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s2", addr(4, 4))],
    )];
    let err = rebase(
        vec![fill("s1", rng(0, 3, 0, 3), rng(1, 0, 1, 1))],
        &log,
        &default_names(),
    )
    .expect_err("refused");
    assert!(matches!(err, Rejected::OpRejected(_)), "{err:?}");
    // A cut whose destination moved follows it.
    let log = vec![entry(
        10,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s1", addr(4, 4))],
    )];
    assert_eq!(
        rebase1(cut("s1", "s1", rng(0, 3, 0, 3), addr(1, 0)), &log).ops,
        vec![cut("s1", "s1", rng(0, 3, 0, 3), addr(4, 4))]
    );
}

#[test]
fn a_late_border_follows_a_cut_block() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s1", addr(4, 4))],
    )];
    let x = borders("s1", rng(1, 0, 2, 1), "all", Some(("thin", "#000000")));
    assert_eq!(
        rebase1(x, &log).ops,
        vec![borders(
            "s1",
            rng(4, 4, 5, 5),
            "all",
            Some(("thin", "#000000"))
        )]
    );
    // Across sheets the border follows to the target sheet.
    let log = vec![entry(
        6,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s2", addr(4, 4))],
    )];
    let x = borders("s1", rng(1, 0, 2, 1), "all", Some(("thin", "#000000")));
    assert_eq!(
        rebase1(x, &log).ops,
        vec![borders(
            "s2",
            rng(4, 4, 5, 5),
            "all",
            Some(("thin", "#000000"))
        )]
    );
    // Partly moved: each part follows on its own sheet.
    let log = vec![entry(
        7,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 1), "s2", addr(4, 4))],
    )];
    let x = borders("s1", rng(1, 0, 2, 2), "all", Some(("thin", "#000000")));
    let got = rebase1(x, &log);
    let spreadsheet = borders("s1", rng(1, 2, 2, 2), "all", Some(("thin", "#000000")));
    let moved_one = borders("s2", rng(4, 4, 5, 5), "all", Some(("thin", "#000000")));
    assert_eq!(got.ops, vec![spreadsheet, moved_one]);
}

#[test]
fn set_all_formula_is_bounded_before_the_rebase() {
    // One over the per-request cell limit: refused before writing the range out.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 1)])];
    let over = set_all("s1", rng(0, 0, 999, 100), "=A1");
    let err = rebase(vec![over], &log, &default_names()).expect_err("too large");
    assert!(
        matches!(err, Rejected::InvalidOp { index: 0, .. }),
        "{err:?}"
    );
    // Exactly the limit is allowed and expands.
    let at_limit = set_all("s1", rng(0, 0, 999, 99), "=A1");
    let got = rebase(vec![at_limit], &log, &default_names()).expect("bounded");
    assert_eq!(got.ops.len(), 1);
    assert_eq!(op_tag_of(&got.ops[0]), "set_range");
    // A range at the edge of the sheet or past it is refused with checked arithmetic.
    let whole = set_all("s1", rng(0, 0, MAX_ROWS - 1, MAX_COLS - 1), "=A1");
    let err = rebase(vec![whole], &log, &default_names()).expect_err("too large");
    assert!(matches!(err, Rejected::InvalidOp { .. }), "{err:?}");
    let huge = op(json!({
        "op": "set_all", "tab": "s1",
        "range": rng(0, 0, u32::MAX, u32::MAX), "input": "=A1"
    }));
    let err = rebase(vec![huge], &log, &default_names()).expect_err("outside");
    assert!(matches!(err, Rejected::InvalidOp { .. }), "{err:?}");
    let off = set("s1", MAX_ROWS, 0, "x");
    let err = rebase(vec![off], &log, &default_names()).expect_err("outside");
    assert!(
        matches!(err, Rejected::InvalidOp { index: 0, .. }),
        "{err:?}"
    );
    let ins_off = insert_rows("s1", MAX_ROWS, 1);
    let err = rebase(vec![ins_off], &log, &default_names()).expect_err("outside");
    assert!(
        matches!(err, Rejected::InvalidOp { index: 0, .. }),
        "{err:?}"
    );
}

#[test]
fn a_split_delete_carried_in_a_batch_keeps_its_order() {
    // Y deleted base rows 1 and 2. X1 inserts at base row 2 (head row 1 after Y); the
    // carried delete splits into (1, 1) and (3, 1), which must stay higher range first.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 1, 2)])];
    let batch = vec![insert_rows("s1", 2, 1), set("s1", 4, 0, "X")];
    let got = rebase(batch, &log, &default_names()).expect("rebased");
    assert_eq!(got.ops, vec![insert_rows("s1", 1, 1), set("s1", 2, 0, "X")]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    for (i, label) in ["A0", "A3", "A4", "A5"].iter().enumerate() {
        w.set_cell("s1", i as u32, 0, label);
    }
    w.apply_ok(&got.ops);
    assert_eq!(w.input("s1", 0, 0), Some("A0"));
    assert_eq!(w.input("s1", 1, 0), None);
    assert_eq!(w.input("s1", 2, 0), Some("X"));
    assert_eq!(w.input("s1", 3, 0), Some("A4"));
    assert_eq!(w.input("s1", 4, 0), Some("A5"));
}

#[test]
fn two_deletes_delete_once() {
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 4, 1)])];
    let got = rebase1(delete_rows("s1", 2, 4), &log);
    assert_eq!(got.ops, vec![delete_rows("s1", 2, 3)]);
    // The same lines: dropped.
    let log = vec![entry(6, Some(lan()), vec![del("s1", LineAxis::Rows, 2, 3)])];
    let got = rebase1(delete_rows("s1", 2, 3), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    // A delete that covers the late one drops it; a delete before shifts it.
    let log = vec![entry(
        7,
        Some(lan()),
        vec![del("s1", LineAxis::Rows, 1, 10)],
    )];
    assert!(rebase1(delete_rows("s1", 3, 2), &log).ops.is_empty());
    let log = vec![entry(8, Some(lan()), vec![del("s1", LineAxis::Rows, 0, 2)])];
    assert_eq!(
        rebase1(delete_rows("s1", 3, 2), &log).ops,
        vec![delete_rows("s1", 1, 2)]
    );
}

#[test]
fn undo_of_a_delete_restores_the_late_text() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(5, 0, 5, 0)], Some(CellChange::Text))],
    )];
    let x = delete_rows("s1", 5, 1);
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x.clone()]);
    // Applied on the head (where Lan's new text is), the inverse restores Lan's text.
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.set_cell("s1", 5, 0, "late text");
    let applied = w.apply_ok(&got.ops);
    let has_late = applied.inverse.iter().any(|o| match o {
        CellOp::SetRange { r, c, inputs, .. } => *r == 5 && *c == 0 && inputs[0][0] == "late text",
        _ => false,
    });
    assert!(has_late, "{:?}", applied.inverse);
}

// ── copy, fill, move ────────────────────────────────────────────────────────

#[test]
fn copy_reads_the_head() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(1, 0, 1, 0)], Some(CellChange::Text))],
    )];
    let x = copy("s1", "s1", rng(1, 0, 1, 0), rng(3, 0, 3, 0), "all");
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.set_cell("s1", 1, 0, "head text");
    w.apply_ok(&got.ops);
    assert_eq!(w.input("s1", 3, 0), Some("head text"));
}

#[test]
fn a_paste_shifts_as_a_whole() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s1", LineAxis::Rows, 0, 2),
            del("s1", LineAxis::Cols, 0, 1),
        ],
    )];
    let x = copy("s1", "s1", rng(2, 1, 3, 1), rng(5, 1, 6, 1), "all");
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![copy("s1", "s1", rng(4, 0, 5, 0), rng(7, 0, 8, 0), "all")]
    );
    let x = fill("s1", rng(2, 1, 2, 1), rng(2, 1, 3, 1));
    let got = rebase1(x, &log);
    assert_eq!(got.ops, vec![fill("s1", rng(4, 0, 4, 0), rng(4, 0, 5, 0))]);
    let x = cut("s1", "s1", rng(2, 1, 3, 1), addr(5, 1));
    let got = rebase1(x, &log);
    assert_eq!(got.ops, vec![cut("s1", "s1", rng(4, 0, 5, 0), addr(7, 0))]);
}

#[test]
fn a_paste_across_changed_lines_is_refused() {
    for (step, op_) in [
        (
            ins("s1", LineAxis::Rows, 2, 1),
            copy("s1", "s1", rng(1, 0, 3, 0), rng(5, 0, 5, 0), "all"),
        ),
        (
            del("s1", LineAxis::Rows, 2, 1),
            copy("s1", "s1", rng(1, 0, 3, 0), rng(5, 0, 5, 0), "all"),
        ),
        (
            ins("s1", LineAxis::Cols, 2, 1),
            fill("s1", rng(0, 0, 0, 3), rng(1, 0, 1, 3)),
        ),
        (
            del("s1", LineAxis::Rows, 2, 1),
            cut("s1", "s1", rng(1, 0, 3, 0), addr(5, 0)),
        ),
        (
            ins("s1", LineAxis::Rows, 6, 1),
            cut("s1", "s1", rng(1, 0, 3, 0), addr(5, 0)),
        ),
    ] {
        let log = vec![entry(5, Some(lan()), vec![step.clone()])];
        let err = rebase(vec![op_.clone()], &log, &default_names()).expect_err("refused");
        let Rejected::OpRejected(OpRejected { index, reason, by }) = err else {
            panic!("{err:?}");
        };
        assert_eq!(index, 0);
        assert_eq!(by, Some(lan()));
        assert!(
            matches!(reason, RejectReason::SourceGone | RejectReason::Changed),
            "{step:?}: {reason:?}"
        );
    }
}

#[test]
fn a_paste_follows_its_source() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 3, 1), "s2", addr(4, 2))],
    )];
    let x = copy("s1", "s1", rng(1, 0, 2, 0), rng(6, 0, 6, 0), "all");
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![copy("s1", "s2", rng(4, 2, 5, 2), rng(6, 0, 6, 0), "all")]
    );
    let x = cut("s1", "s1", rng(1, 0, 2, 0), addr(6, 0));
    let got = rebase1(x, &log);
    assert_eq!(got.ops, vec![cut("s1", "s2", rng(4, 2, 5, 2), addr(6, 0))]);
    // A fill moved inside the same sheet follows.
    let log = vec![entry(
        6,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 1, 0), "s1", addr(4, 0))],
    )];
    let got = rebase1(fill("s1", rng(1, 0, 1, 0), rng(1, 0, 2, 0)), &log);
    assert_eq!(got.ops, vec![fill("s1", rng(4, 0, 4, 0), rng(4, 0, 5, 0))]);
    // Part of the source cut: refused.
    let log = vec![entry(
        7,
        Some(lan()),
        vec![moved("s1", rng(2, 0, 3, 0), "s2", addr(0, 0))],
    )];
    let err = rebase(
        vec![copy("s1", "s1", rng(1, 0, 2, 0), rng(6, 0, 6, 0), "all")],
        &log,
        &default_names(),
    )
    .expect_err("refused");
    let Rejected::OpRejected(OpRejected { reason, .. }) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(
        reason,
        RejectReason::SourceGone | RejectReason::Cut
    ));
}

#[test]
fn two_cuts_of_one_block_move_once() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 0), "s1", addr(5, 2))],
    )];
    let err = rebase(
        vec![cut("s1", "s1", rng(1, 0, 2, 0), addr(0, 4))],
        &log,
        &default_names(),
    )
    .expect_err("refused");
    let Rejected::OpRejected(OpRejected { index, reason, by }) = err else {
        panic!("{err:?}");
    };
    assert_eq!(index, 0);
    assert_eq!(reason, RejectReason::Cut);
    assert_eq!(by, Some(lan()));
}

#[test]
fn a_paste_onto_a_new_merge_or_table() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![merged("s1", vec![rng(4, 0, 5, 1)])],
    )];
    let x = copy("s1", "s1", rng(0, 0, 0, 0), rng(4, 0, 4, 0), "all");
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.set_cell("s1", 0, 0, "src");
    w.grids.get_mut("s1").unwrap().merges.push(rng(4, 0, 5, 1));
    let err = w.apply(&got.ops).expect_err("merge refuses");
    assert!(matches!(err, OpFailure::Merged { .. }), "{err:?}");

    let log = vec![entry(
        6,
        Some(lan()),
        vec![Step::Object {
            tab: "s1".into(),
            id: "t1".into(),
            kind: ObjectKind::Table,
            action: ObjectAction::Inserted,
            from_tab: None,
            from: None,
            to: Some(anchor(4, 0)),
            index: None,
            key: None,
            size: None,
        }],
    )];
    let x = set("s1", 4, 0, "x");
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
}

#[test]
fn copy_of_a_pivot_is_the_writers_view() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Text))],
    )];
    let x = copy("s1", "s1", rng(0, 0, 0, 0), rng(2, 0, 2, 0), "all");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

// ── sheets and restores ─────────────────────────────────────────────────────

#[test]
fn ops_on_a_deleted_sheet_are_dropped() {
    let log = vec![entry(5, Some(lan()), vec![deleted_tab("s2", "Sheet 2")])];
    for x in [
        set("s2", 0, 0, "x"),
        set_range("s2", 0, 0, &[&["x"]]),
        clear("s2", rng(0, 0, 0, 0), "all"),
        format("s2", rng(0, 0, 0, 0), true),
        borders("s2", rng(0, 0, 0, 0), "all", Some(("thin", "#000000"))),
        insert_rows("s2", 0, 1),
        delete_rows("s2", 0, 1),
        resize("s2", Some(&[("0", 30)]), None),
        freeze("s2", 1, 0),
    ] {
        let got = rebase1(x.clone(), &log);
        assert!(got.ops.is_empty(), "{x:?}");
        assert_eq!(got.dropped.len(), 1, "{x:?}");
        assert_eq!(got.dropped[0].reason, DropReason::Deleted);
        assert_eq!(got.dropped[0].by, Some(lan()));
    }
    // Copy/move from the deleted sheet: refused.
    let err = rebase(
        vec![copy("s1", "s2", rng(0, 0, 0, 0), rng(1, 0, 1, 0), "all")],
        &log,
        &default_names(),
    )
    .expect_err("refused");
    assert!(matches!(err, Rejected::OpRejected(_)), "{err:?}");
    // Writing into the deleted sheet from an alive sheet: dropped.
    let got = rebase1(
        copy("s2", "s1", rng(0, 0, 0, 0), rng(1, 0, 1, 0), "all"),
        &log,
    );
    assert!(got.ops.is_empty());
}

#[test]
fn nothing_passes_a_restore() {
    let log = vec![entry(5, Some(lan()), vec![Step::Reset])];
    for x in [set("s1", 0, 0, "x"), insert_rows("s1", 0, 1)] {
        let err = rebase(vec![x], &log, &default_names()).expect_err("too old");
        assert_eq!(err, Rejected::VersionTooOld { current_rev: 5 });
    }
    // A gap in the log is old too.
    let log = vec![entry(5, Some(lan()), vec![]), entry(7, Some(lan()), vec![])];
    let err = rebase(vec![set("s1", 0, 0, "x")], &log, &default_names()).expect_err("gap");
    assert_eq!(err, Rejected::VersionTooOld { current_rev: 7 });
}

// ── batches (C3) ────────────────────────────────────────────────────────────

#[test]
fn later_ops_of_a_batch_see_the_earlier_ones() {
    // [insert row 1, set A6] against "row 4 deleted": the set's cell was at base row 5, and
    // after the earlier insert it is the row that was deleted, so it is dropped.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 4, 1)])];
    let batch = vec![insert_rows("s1", 1, 1), set("s1", 5, 0, "x")];
    let got = rebase(batch, &log, &default_names()).expect("rebased");
    assert_eq!(got.ops, vec![insert_rows("s1", 1, 1)]);
    assert_eq!(
        got.dropped,
        vec![Dropped {
            index: 1,
            cells: 1,
            reason: DropReason::Deleted,
            by: Some(lan()),
        }]
    );

    // An undo of a delete against an insert above it: both ops shift by the other person's lines.
    let log = vec![entry(6, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 2)])];
    let batch = vec![insert_rows("s1", 2, 1), set_range("s1", 2, 0, &[&["old"]])];
    let got = rebase(batch, &log, &default_names()).expect("rebased");
    assert_eq!(
        got.ops,
        vec![insert_rows("s1", 4, 1), set_range("s1", 4, 0, &[&["old"]]),]
    );

    // Three ops: the log is carried past the first op too, so the second insert shifts the
    // delete again and the third op's cell is the one that was deleted.
    let log = vec![entry(7, Some(lan()), vec![del("s1", LineAxis::Rows, 4, 1)])];
    let batch = vec![
        insert_rows("s1", 1, 1),
        insert_rows("s1", 1, 1),
        set("s1", 6, 0, "late"),
    ];
    let got = rebase(batch, &log, &default_names()).expect("rebased");
    assert_eq!(
        got.ops,
        vec![insert_rows("s1", 1, 1), insert_rows("s1", 1, 1)]
    );
    assert_eq!(
        got.dropped,
        vec![Dropped {
            index: 2,
            cells: 1,
            reason: DropReason::Deleted,
            by: Some(lan()),
        }]
    );
}

#[test]
fn a_line_or_move_batch_against_a_move_is_refused() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(0, 0, 1, 1), "s1", addr(4, 4))],
    )];
    let batch = vec![insert_rows("s1", 1, 1), delete_rows("s1", 3, 1)];
    let err = rebase(batch, &log, &default_names()).expect_err("refused");
    match err {
        Rejected::OpRejected(OpRejected { index, reason, by }) => {
            assert_eq!(index, 0);
            assert!(matches!(reason, RejectReason::Changed | RejectReason::Cut));
            assert_eq!(by, Some(lan()));
        }
        other => panic!("{other:?}"),
    }
    // One op only, no carrying needed: allowed.
    let got = rebase(vec![insert_rows("s1", 1, 1)], &log, &default_names()).expect("allowed");
    assert_eq!(got.ops, vec![insert_rows("s1", 1, 1)]);
}

// ── edges and limits ────────────────────────────────────────────────────────

#[test]
fn line_zero_and_the_last_line() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s1", LineAxis::Rows, 0, 1),
            del("s1", LineAxis::Rows, 0, 1),
        ],
    )];
    // Insert at 0 and delete at 0 cancel for lines; cells at row 0 are not moved net.
    let got = rebase1(set("s1", 0, 0, "x"), &log);
    assert_eq!(got.ops, vec![set("s1", 0, 0, "x")]);
    let got = rebase1(insert_rows("s1", 0, 1), &log);
    assert_eq!(got.ops, vec![insert_rows("s1", 0, 1)]);

    // The last line of the sheet: deleting it drops a write there; inserting pushes a cell off.
    let log = vec![entry(
        6,
        Some(lan()),
        vec![del("s1", LineAxis::Rows, MAX_ROWS - 1, 1)],
    )];
    let got = rebase1(set("s1", MAX_ROWS - 1, 0, "x"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].cells, 1);

    let log = vec![entry(7, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 1)])];
    let got = rebase1(set("s1", MAX_ROWS - 1, 0, "x"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);

    let log = vec![entry(8, Some(lan()), vec![ins("s1", LineAxis::Cols, 0, 1)])];
    let got = rebase1(set("s1", 0, MAX_COLS - 1, "x"), &log);
    assert!(got.ops.is_empty());
}

#[test]
fn set_range_with_rows_of_unequal_length() {
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Cols, 1, 1)])];
    let x = set_range("s1", 0, 0, &[&["a", "b"], &["c"]]);
    let got = rebase1(x, &log);
    assert_eq!(got.ops, vec![set_range("s1", 0, 0, &[&["a"], &["c"]])]);
    assert_eq!(got.dropped[0].cells, 1);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
}

#[test]
fn base_rev_equals_head_returns_the_same_ops() {
    let batch = vec![
        set("s1", 0, 0, "=A1"),
        set_all("s1", rng(1, 1, 2, 2), "x"),
        insert_rows("s1", 1, 1),
    ];
    let got = rebase(batch.clone(), &[], &default_names()).expect("same");
    assert_eq!(
        got,
        Rebased {
            ops: batch,
            dropped: vec![]
        }
    );
}

#[test]
fn more_than_5000_ops_after_splitting_is_too_old() {
    let mut steps = Vec::new();
    for i in 0..80u32 {
        steps.push(ins("s1", LineAxis::Rows, 1 + i * 2, 1));
    }
    for i in 0..70u32 {
        steps.push(ins("s1", LineAxis::Cols, 1 + i * 2, 1));
    }
    let log = vec![entry(9, Some(lan()), steps)];
    let x = clear("s1", rng(0, 0, 400, 400), "all");
    let err = rebase(vec![x], &log, &default_names()).expect_err("too many ops");
    assert_eq!(err, Rejected::VersionTooOld { current_rev: 9 });

    // Over 5,000 entries in the log is too old for a batch (E5).
    let many: Vec<Entry> = (1..=5001)
        .map(|seq| entry(seq, Some(lan()), Vec::new()))
        .collect();
    let err =
        rebase(vec![set("s1", 0, 0, "x")], &many, &default_names()).expect_err("over 5000 entries");
    assert_eq!(err, Rejected::VersionTooOld { current_rev: 5001 });
}

#[test]
fn position_walks_lines_moves_and_parks_deleted_cells() {
    let log = vec![
        entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 1)]),
        entry(
            6,
            Some(lan()),
            vec![
                del("s1", LineAxis::Rows, 2, 2),
                moved("s1", rng(0, 0, 0, 1), "s2", addr(3, 2)),
            ],
        ),
        entry(7, Some(lan()), vec![ins("s2", LineAxis::Cols, 0, 1)]),
    ];
    let names = default_names();
    // A row at or after the insert moves; a cut block moves to the other sheet and follows its
    // insert; a row the delete took is parked at that write with its offset.
    assert_eq!(
        map_cell("s1", 0, 0, &log, &names),
        ("s2".into(), Position::Live(3, 3))
    );
    assert_eq!(
        map_cell("s1", 4, 0, &log, &names),
        ("s1".into(), Position::Live(3, 0))
    );
    assert_eq!(
        map_cell("s1", 1, 1, &log, &names),
        (
            "s1".into(),
            Position::Parked {
                seq: 6,
                offset: addr(0, 1),
            }
        )
    );
}

#[test]
fn every_op_tag_has_a_rule_and_none_is_not_implemented() {
    // At the end of T5 no op tag answers NotImplemented; with an empty log every op passes
    // through unchanged. The bodies cover every tag, so a new tag stops this compiling.
    let mut checked = 0;
    for tag in CELL_OP_TAGS {
        let body = match *tag {
            "set" => json!({ "op": tag, "tab": "s1", "r": 0, "c": 0, "input": "x" }),
            "set_range" => json!({ "op": tag, "tab": "s1", "r": 0, "c": 0, "inputs": [["x"]] }),
            "set_all" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 0, 0), "input": "x" }),
            "copy" => json!({ "op": tag, "tab": "s1",
                "src": { "tab": "s1", "range": rng(0, 0, 0, 0) }, "dst": rng(1, 0, 1, 0), "mode": "all" }),
            "move" => json!({ "op": tag, "tab": "s1",
                "src": { "tab": "s1", "range": rng(0, 0, 0, 0) }, "dst": addr(2, 0) }),
            "fill" => json!({ "op": tag, "tab": "s1", "src": rng(0, 0, 0, 0),
                "dst": rng(1, 0, 1, 0), "series": false }),
            "clear" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 0, 0), "what": "all" }),
            "format" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 0, 0),
                "style": { "b": true } }),
            "insert_rows" | "delete_rows" | "insert_cols" | "delete_cols" => {
                json!({ "op": tag, "tab": "s1", "at": 0, "count": 1 })
            }
            "resize" => json!({ "op": tag, "tab": "s1", "rows": { "0": 30 } }),
            "freeze" => json!({ "op": tag, "tab": "s1", "rows": 1, "columns": 0 }),
            "borders" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 0, 0),
                "preset": "all", "side": { "style": "thin", "color": "#000000" } }),
            "merge" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 1, 1), "mode": "all" }),
            "unmerge" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 1, 1) }),
            "object_insert" => json!({ "op": tag, "tab": "s1",
                "object": table_json("t1", "Orders", 0, 0, 2, 2) }),
            "object_move" => json!({ "op": tag, "tab": "s1", "id": "c1", "anchor": anchor(1, 1) }),
            "object_order" => json!({ "op": tag, "tab": "s1", "id": "c1", "index": 0 }),
            "object_resize" => {
                json!({ "op": tag, "tab": "s1", "id": "c1", "px": { "w": 640, "h": 360 } })
            }
            "object_update" => json!({ "op": tag, "tab": "s1",
                "object": table_json("t1", "Orders", 0, 0, 2, 2) }),
            "object_delete" => json!({ "op": tag, "tab": "s1", "id": "c1" }),
            "comment_attach" => json!({ "op": tag, "tab": "s1", "items": [] }),
            "pivot_toggle" => {
                json!({ "op": tag, "tab": "s1", "id": "p1", "key": "0123456789abcdef" })
            }
            "extract" => json!({ "op": tag, "object": "t1", "source_session": null,
                "review": "r", "at": addr(0, 0), "header": false, "link": false,
                "skip_columns": [], "accept_unknown": [] }),
            "extract_update" => json!({ "op": tag, "id": "l1", "source_session": null,
                "review": "r", "skip_columns": [], "accept_unknown": [] }),
            "extract_unlink" => json!({ "op": tag, "tab": "s1", "id": "l1" }),
            "extract_relink" => json!({ "op": tag, "tab": "s1", "seal": "seal" }),
            "explode" => json!({ "op": tag, "object": "t1", "source_session": null,
                "review": "r", "header": false, "skip_columns": [], "accept_unknown": [] }),
            "cond_insert" => json!({ "op": tag, "tab": "s1",
                "rule": rule_json("r1", rng(0, 0, 0, 0)), "at": 0 }),
            "cond_update" => json!({ "op": tag, "tab": "s1",
                "rule": rule_json("r1", rng(0, 0, 0, 0)) }),
            "cond_delete" => json!({ "op": tag, "tab": "s1", "id": "r1" }),
            "cond_move" => json!({ "op": tag, "tab": "s1", "id": "r1", "to": 0 }),
            "band_set" => json!({ "op": tag, "tab": "s1",
                "band": band_json("b1", rng(0, 0, 0, 0)) }),
            "band_delete" => json!({ "op": tag, "tab": "s1", "id": "b1" }),
            "tab_insert" => json!({ "op": tag, "key": "s3", "name": "Three", "index": 0 }),
            "tab_duplicate" => {
                json!({ "op": tag, "from": "s1", "key": "s3", "name": "Copy", "ids": {} })
            }
            "tab_rename" => json!({ "op": tag, "key": "s1", "name": "Renamed" }),
            "tab_move" => json!({ "op": tag, "key": "s1", "index": 1 }),
            "tab_delete" => json!({ "op": tag, "key": "s1" }),
            "tab_restore" => json!({ "op": tag, "key": "s1", "seq": 5 }),
            "chart_own_sheet" => json!({ "op": tag, "id": "c1", "key": "s3", "name": "Chart 1" }),
            "chart_move_back" => json!({ "op": tag, "id": "c1", "to_tab": "s1",
                "anchor": anchor(0, 0) }),
            _ => panic!("no test body for tag {tag}"),
        };
        let x = op(body);
        assert_eq!(op_tag_of(&x), *tag);
        let got = rebase(vec![x.clone()], &[], &default_names()).expect("a rule for every tag");
        assert_eq!(got.ops, vec![x], "{tag}");
        checked += 1;
    }
    assert_eq!(checked, CELL_OP_TAGS.len());
}

// ── property test against a slow, separate oracle ───────────────────────────

/// Fixed seed of the property test; printed on failure.
const PROP_SEED: u64 = 0x5EED_73C0_ED17_0001;
const PROP_ROUNDS: u32 = 5_000;

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn range(&mut self, lo: u32, hi: u32) -> u32 {
        if hi <= lo {
            return lo;
        }
        lo + (self.next() as u32) % (hi - lo + 1)
    }
    fn chance(&mut self, n: u32) -> bool {
        self.range(0, n.saturating_sub(1)) == 0
    }
}

fn prop_fail(seed: u64, round: u32, a: &CellOp, b: &CellOp, msg: &str) -> ! {
    panic!("property seed {seed:#x} round {round}\nA = {a:#?}\nB = {b:#?}\n{msg}");
}

fn run_ops_on(base: &Grid, ops: &[CellOp]) -> Result<(Grid, Vec<Step>), OpFailure> {
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.grids.insert("s1".into(), base.clone());
    let applied = w.apply(ops)?;
    let doc = WorkbookDoc {
        schema: 2,
        tabs: vec![tab("s1", "Sheet1")],
        active_tab: "s1".into(),
    };
    let steps = egret_sheets::coedit::steps::steps_of(ops, &applied, &doc, &doc);
    let grid = w.grids.remove("s1").expect("grid");
    Ok((grid, steps))
}

fn rand_range(g: &mut Rng, rows: u32, cols: u32) -> CellRange {
    let r0 = g.range(0, rows - 1);
    let r1 = g.range(r0, rows - 1);
    let c0 = g.range(0, cols - 1);
    let c1 = g.range(c0, cols - 1);
    rng(r0, c0, r1, c1)
}

fn rand_input(g: &mut Rng) -> String {
    [
        "1",
        "2",
        "x",
        "=A1+$B$2",
        "=SUM(A1:B2)",
        "=A1+B1",
        "=\"A1\"&B3",
        "=Other!A1",
        "=A:A+1:1",
    ][g.range(0, 8) as usize]
        .to_string()
}

fn rand_bool_input(g: &mut Rng) -> String {
    if g.chance(2) {
        "1".into()
    } else {
        "x".into()
    }
}

fn gen_op(g: &mut Rng, rows: u32, cols: u32) -> CellOp {
    let tag = g.range(0, 14);
    match tag {
        0 => set(
            "s1",
            g.range(0, rows - 1),
            g.range(0, cols - 1),
            &rand_input(g),
        ),
        1 => {
            let r = g.range(0, rows - 1);
            let c = g.range(0, cols - 1);
            let h = g.range(1, (rows - r).min(2));
            let wmax = (cols - c).min(3);
            let mut inputs = Vec::new();
            for i in 0..h {
                let w = if i == 0 { wmax } else { g.range(1, wmax) };
                let mut row = Vec::new();
                for _ in 0..w {
                    row.push(rand_input(g));
                }
                inputs.push(row);
            }
            op(json!({ "op": "set_range", "tab": "s1", "r": r, "c": c, "inputs": inputs }))
        }
        2 => {
            let range = rand_range(g, rows, cols);
            let input = rand_input(g);
            set_all("s1", range, &input)
        }
        3 => {
            let range = rand_range(g, rows, cols);
            let what = ["contents", "formats", "all"][g.range(0, 2) as usize];
            clear("s1", range, what)
        }
        4 => {
            let range = rand_range(g, rows, cols);
            format("s1", range, g.chance(2))
        }
        5 => {
            let range = rand_range(g, rows, cols);
            let preset = ["all", "outer", "top", "none"][g.range(0, 3) as usize];
            if preset == "none" {
                borders("s1", range, preset, None)
            } else {
                borders("s1", range, preset, Some(("thin", "#000000")))
            }
        }
        6 => insert_rows("s1", g.range(0, rows), g.range(1, 2)),
        7 => {
            let at = g.range(0, rows - 1);
            delete_rows("s1", at, g.range(1, (rows - at).min(2)))
        }
        8 => insert_cols("s1", g.range(0, cols), g.range(1, 2)),
        9 => {
            let at = g.range(0, cols - 1);
            delete_cols("s1", at, g.range(1, (cols - at).min(2)))
        }
        10 => {
            let mut rows_map = BTreeMap::new();
            let mut cols_map = BTreeMap::new();
            if g.chance(2) {
                let k = g.range(0, rows - 1);
                rows_map.insert(k.to_string(), g.range(20, 80));
            }
            if rows_map.is_empty() || g.chance(2) {
                let k = g.range(0, cols - 1);
                cols_map.insert(k.to_string(), g.range(40, 140));
            }
            op(json!({
                "op": "resize", "tab": "s1",
                "rows": rows_map, "cols": cols_map,
            }))
        }
        11 => freeze("s1", g.range(0, rows), g.range(0, cols)),
        12 => {
            let src = rand_range(g, rows, cols);
            let dst = rand_range(g, rows, cols);
            let mode = ["all", "formulas", "formats"][g.range(0, 2) as usize];
            copy("s1", "s1", src, dst, mode)
        }
        13 => {
            if g.chance(2) {
                let r = g.range(0, rows - 2);
                let c = g.range(0, cols - 1);
                let len = g.range(2, (rows - r).min(3));
                fill("s1", rng(r, c, r, c), rng(r, c, r + len - 1, c))
            } else {
                let r = g.range(0, rows - 1);
                let c = g.range(0, cols - 2);
                let len = g.range(2, (cols - c).min(3));
                fill("s1", rng(r, c, r, c), rng(r, c, r, c + len - 1))
            }
        }
        _ => {
            let src = rand_range(g, rows, cols);
            let h = src.r1 - src.r0;
            let w = src.c1 - src.c0;
            for _ in 0..20 {
                let dr = g.range(0, rows - 1 - h);
                let dc = g.range(0, cols - 1 - w);
                let dst = rng(dr, dc, dr + h, dc + w);
                if !oracle_intersects(&src, &dst) {
                    return cut("s1", "s1", src, addr(dr, dc));
                }
            }
            set("s1", 0, 0, "m")
        }
    }
}

fn rand_base(g: &mut Rng) -> (Grid, u32, u32) {
    let rows = g.range(3, 6);
    let cols = g.range(3, 5);
    let mut grid = Grid::default();
    for r in 0..rows {
        for c in 0..cols {
            if g.chance(5) {
                let input = if g.chance(3) {
                    rand_bool_input(g)
                } else {
                    rand_input(g)
                };
                let style = if g.chance(6) {
                    StyleAttrs {
                        b: true,
                        ..Default::default()
                    }
                } else {
                    Default::default()
                };
                grid.cells.insert((r, c), GridCell { input, style });
            }
        }
    }
    if g.chance(2) {
        grid.row_heights
            .insert(g.range(0, rows - 1), g.range(20, 60));
    }
    if g.chance(2) {
        grid.col_widths
            .insert(g.range(0, cols - 1), g.range(60, 160));
    }
    (grid, rows, cols)
}

fn oracle_intersects(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1
}

fn oracle_contains_rect(outer: &CellRange, inner: &CellRange) -> bool {
    inner.r0 >= outer.r0 && inner.c0 >= outer.c0 && inner.r1 <= outer.r1 && inner.c1 <= outer.c1
}

fn oracle_subtract_rect(rect: &CellRange, cut: &CellRange) -> Vec<CellRange> {
    if !oracle_intersects(rect, cut) {
        return vec![*rect];
    }
    let i = CellRange {
        r0: rect.r0.max(cut.r0),
        c0: rect.c0.max(cut.c0),
        r1: rect.r1.min(cut.r1),
        c1: rect.c1.min(cut.c1),
    };
    let mut out = Vec::new();
    if rect.r0 < i.r0 {
        out.push(CellRange {
            r0: rect.r0,
            r1: i.r0 - 1,
            ..*rect
        });
    }
    if i.r1 < rect.r1 {
        out.push(CellRange {
            r0: i.r1 + 1,
            r1: rect.r1,
            ..*rect
        });
    }
    if rect.c0 < i.c0 {
        out.push(CellRange {
            r0: i.r0,
            r1: i.r1,
            c0: rect.c0,
            c1: i.c0 - 1,
        });
    }
    if i.c1 < rect.c1 {
        out.push(CellRange {
            r0: i.r0,
            r1: i.r1,
            c0: i.c1 + 1,
            c1: rect.c1,
        });
    }
    out
}

fn oracle_map_rect(rect: &CellRange, src: &CellRange, dst: &CellAddr) -> CellRange {
    CellRange {
        r0: dst.r + (rect.r0 - src.r0),
        c0: dst.c + (rect.c0 - src.c0),
        r1: dst.r + (rect.r1 - src.r0),
        c1: dst.c + (rect.c1 - src.c0),
    }
}

#[derive(Debug, Clone, Copy)]
enum AEffect {
    None,
    Line {
        axis: SAxis,
        insert: bool,
        at: u32,
        count: u32,
    },
    Move {
        src: CellRange,
        dst: CellAddr,
    },
}

fn effect_of(a: &CellOp) -> AEffect {
    match a {
        CellOp::InsertRows { at, count, .. } => AEffect::Line {
            axis: SAxis::Rows,
            insert: true,
            at: *at,
            count: *count,
        },
        CellOp::DeleteRows { at, count, .. } => AEffect::Line {
            axis: SAxis::Rows,
            insert: false,
            at: *at,
            count: *count,
        },
        CellOp::InsertCols { at, count, .. } => AEffect::Line {
            axis: SAxis::Cols,
            insert: true,
            at: *at,
            count: *count,
        },
        CellOp::DeleteCols { at, count, .. } => AEffect::Line {
            axis: SAxis::Cols,
            insert: false,
            at: *at,
            count: *count,
        },
        CellOp::Move { src, dst, .. } => AEffect::Move {
            src: src.range,
            dst: *dst,
        },
        _ => AEffect::None,
    }
}

fn oracle_map(ae: AEffect, r: u32, c: u32) -> Option<(u32, u32)> {
    match ae {
        AEffect::None => Some((r, c)),
        AEffect::Line {
            axis,
            insert,
            at,
            count,
        } => match (axis, insert) {
            (SAxis::Rows, true) => Some((if r >= at { r + count } else { r }, c)),
            (SAxis::Rows, false) => {
                let end = at + count;
                if r >= at && r < end {
                    None
                } else {
                    Some((if r >= end { r - count } else { r }, c))
                }
            }
            (SAxis::Cols, true) => Some((r, if c >= at { c + count } else { c })),
            (SAxis::Cols, false) => {
                let end = at + count;
                if c >= at && c < end {
                    None
                } else {
                    Some((r, if c >= end { c - count } else { c }))
                }
            }
        },
        AEffect::Move { src, dst } => {
            if r >= src.r0 && r <= src.r1 && c >= src.c0 && c <= src.c1 {
                Some((dst.r + (r - src.r0), dst.c + (c - src.c0)))
            } else {
                Some((r, c))
            }
        }
    }
}

fn oracle_rewrite(input: &str, ae: AEffect) -> String {
    if !input.starts_with('=') {
        return input.to_string();
    }
    let edit = match ae {
        AEffect::Line {
            axis,
            insert,
            at,
            count,
        } => {
            if insert {
                SEdit::Insert {
                    tab: "Sheet1",
                    axis,
                    at,
                    count,
                }
            } else {
                SEdit::Delete {
                    tab: "Sheet1",
                    axis,
                    at,
                    count,
                }
            }
        }
        AEffect::Move { src, dst } => SEdit::Move {
            from: "Sheet1",
            src,
            to: "Sheet1",
            dr: i64::from(dst.r) - i64::from(src.r0),
            dc: i64::from(dst.c) - i64::from(src.c0),
        },
        AEffect::None => return input.to_string(),
    };
    egret_sheets::sheet::shift::rewrite(input, "Sheet1", &edit).unwrap_or_else(|| input.to_string())
}

enum OracleErr {
    Refused,
    Ambiguous,
}

struct OracleOut {
    ops: Vec<CellOp>,
    dropped: u64,
}

fn oracle_paste_range(range: &mut CellRange, ae: AEffect, _is_dst: bool) -> Result<(), OracleErr> {
    if let AEffect::Line {
        axis,
        insert,
        at,
        count,
    } = ae
    {
        let (l0, l1) = match axis {
            SAxis::Rows => (range.r0, range.r1),
            SAxis::Cols => (range.c0, range.c1),
        };
        let (nl0, nl1) = if insert {
            if at <= l0 {
                (l0 + count, l1 + count)
            } else if at <= l1 {
                return Err(OracleErr::Refused);
            } else {
                (l0, l1)
            }
        } else {
            let end = at + count;
            if end <= l0 {
                (l0 - count, l1 - count)
            } else if at <= l1 {
                return Err(OracleErr::Refused);
            } else {
                (l0, l1)
            }
        };
        match axis {
            SAxis::Rows => {
                range.r0 = nl0;
                range.r1 = nl1;
            }
            SAxis::Cols => {
                range.c0 = nl0;
                range.c1 = nl1;
            }
        }
    }
    Ok(())
}

fn oracle_after_range(
    range: &CellRange,
    axis: SAxis,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<CellRange> {
    let (l0, l1) = match axis {
        SAxis::Rows => (range.r0, range.r1),
        SAxis::Cols => (range.c0, range.c1),
    };
    let ae = AEffect::Line {
        axis,
        insert,
        at,
        count,
    };
    let mut lo = u32::MAX;
    let mut hi = 0u32;
    let mut any = false;
    for line in l0..=l1 {
        let (r, c) = match axis {
            SAxis::Rows => (line, 0),
            SAxis::Cols => (0, line),
        };
        if let Some((mr, mc)) = oracle_map(ae, r, c) {
            let ml = match axis {
                SAxis::Rows => mr,
                SAxis::Cols => mc,
            };
            lo = lo.min(ml);
            hi = hi.max(ml);
            any = true;
        }
    }
    if !any {
        return None;
    }
    Some(match axis {
        SAxis::Rows => CellRange {
            r0: lo,
            r1: hi,
            ..*range
        },
        SAxis::Cols => CellRange {
            c0: lo,
            c1: hi,
            ..*range
        },
    })
}

fn oracle_transform(b: &CellOp, ae: AEffect) -> Result<OracleOut, OracleErr> {
    let mut ops = Vec::new();
    let mut dropped = 0u64;
    match b {
        CellOp::Set { r, c, input, .. } => match oracle_map(ae, *r, *c) {
            None => dropped += 1,
            Some((nr, nc)) => ops.push(set("s1", nr, nc, &oracle_rewrite(input, ae))),
        },
        CellOp::SetRange { r, c, inputs, .. } => {
            let mut map: BTreeMap<(u32, u32), String> = BTreeMap::new();
            for (dr, row) in inputs.iter().enumerate() {
                for (dc, input) in row.iter().enumerate() {
                    let (rr, cc) = (*r + dr as u32, *c + dc as u32);
                    match oracle_map(ae, rr, cc) {
                        None => dropped += 1,
                        Some((nr, nc)) => {
                            let v = oracle_rewrite(input, ae);
                            if let Some(old) = map.get(&(nr, nc)) {
                                if *old != v {
                                    return Err(OracleErr::Ambiguous);
                                }
                            } else {
                                map.insert((nr, nc), v);
                            }
                        }
                    }
                }
            }
            for ((nr, nc), v) in map {
                ops.push(set("s1", nr, nc, &v));
            }
        }
        CellOp::SetAll { range, input, .. } => {
            let mut map: BTreeMap<(u32, u32), String> = BTreeMap::new();
            for r in range.r0..=range.r1 {
                for c in range.c0..=range.c1 {
                    let base = if input.starts_with('=') {
                        egret_sheets::sheet::shift::rewrite(
                            input,
                            "",
                            &SEdit::Offset {
                                dr: i64::from(r - range.r0),
                                dc: i64::from(c - range.c0),
                            },
                        )
                        .unwrap_or_else(|| input.clone())
                    } else {
                        input.clone()
                    };
                    match oracle_map(ae, r, c) {
                        None => dropped += 1,
                        Some((nr, nc)) => {
                            let v = oracle_rewrite(&base, ae);
                            if let Some(old) = map.get(&(nr, nc)) {
                                if *old != v {
                                    return Err(OracleErr::Ambiguous);
                                }
                            } else {
                                map.insert((nr, nc), v);
                            }
                        }
                    }
                }
            }
            for ((nr, nc), v) in map {
                ops.push(set("s1", nr, nc, &v));
            }
        }
        CellOp::Clear { range, what, .. } => {
            let mut seen: BTreeSet<(u32, u32)> = BTreeSet::new();
            for r in range.r0..=range.r1 {
                for c in range.c0..=range.c1 {
                    match oracle_map(ae, r, c) {
                        None => dropped += 1,
                        Some((nr, nc)) => {
                            seen.insert((nr, nc));
                        }
                    }
                }
            }
            let what = *what;
            for (nr, nc) in seen {
                ops.push(op(json!({
                    "op": "clear", "tab": "s1",
                    "range": rng(nr, nc, nr, nc), "what":
                        match what {
                            ClearWhat::Contents => "contents",
                            ClearWhat::Formats => "formats",
                            ClearWhat::All => "all",
                        }
                })));
            }
        }
        CellOp::Format { range, style, .. } => {
            let mut seen: BTreeSet<(u32, u32)> = BTreeSet::new();
            for r in range.r0..=range.r1 {
                for c in range.c0..=range.c1 {
                    match oracle_map(ae, r, c) {
                        None => dropped += 1,
                        Some((nr, nc)) => {
                            seen.insert((nr, nc));
                        }
                    }
                }
            }
            for (nr, nc) in seen {
                ops.push(op(json!({
                    "op": "format", "tab": "s1",
                    "range": rng(nr, nc, nr, nc),
                    "style": serde_json::to_value(style).unwrap(),
                })));
            }
        }
        CellOp::Borders {
            range,
            preset,
            side,
            ..
        } => {
            let mut dropped_b = 0u64;
            let ranges: Vec<CellRange> = if let AEffect::Line {
                axis,
                insert,
                at,
                count,
            } = ae
            {
                for r in range.r0..=range.r1 {
                    for c in range.c0..=range.c1 {
                        if oracle_map(ae, r, c).is_none() {
                            dropped_b += 1;
                        }
                    }
                }
                oracle_after_range(range, axis, at, count, insert)
                    .into_iter()
                    .collect()
            } else if let AEffect::Move { src, dst } = ae {
                if oracle_intersects(range, &src) {
                    let cut = CellRange {
                        r0: range.r0.max(src.r0),
                        c0: range.c0.max(src.c0),
                        r1: range.r1.min(src.r1),
                        c1: range.c1.min(src.c1),
                    };
                    let mut out = oracle_subtract_rect(range, &cut);
                    out.push(oracle_map_rect(&cut, &src, &dst));
                    out
                } else {
                    vec![*range]
                }
            } else {
                vec![*range]
            };
            dropped += dropped_b;
            for r in ranges {
                ops.push(CellOp::Borders {
                    tab: Some("s1".into()),
                    range: r,
                    preset: *preset,
                    side: side.clone(),
                });
            }
        }
        CellOp::InsertRows { at, count, .. } => {
            let ae_line = match ae {
                AEffect::Line {
                    axis: SAxis::Rows,
                    insert,
                    at: a,
                    count: c,
                } => (insert, a, c),
                _ => {
                    ops.push(b.clone());
                    return Ok(OracleOut { ops, dropped });
                }
            };
            let (ains, aat, acount) = ae_line;
            let nat = if ains {
                if aat <= *at {
                    *at + acount
                } else {
                    *at
                }
            } else {
                let end = aat + acount;
                if *at < aat {
                    *at
                } else if *at <= end {
                    aat
                } else {
                    *at - acount
                }
            };
            ops.push(insert_rows("s1", nat, *count));
        }
        CellOp::InsertCols { at, count, .. } => {
            let ae_line = match ae {
                AEffect::Line {
                    axis: SAxis::Cols,
                    insert,
                    at: a,
                    count: c,
                } => (insert, a, c),
                _ => {
                    ops.push(b.clone());
                    return Ok(OracleOut { ops, dropped });
                }
            };
            let (ains, aat, acount) = ae_line;
            let nat = if ains {
                if aat <= *at {
                    *at + acount
                } else {
                    *at
                }
            } else {
                let end = aat + acount;
                if *at < aat {
                    *at
                } else if *at <= end {
                    aat
                } else {
                    *at - acount
                }
            };
            ops.push(insert_cols("s1", nat, *count));
        }
        CellOp::DeleteRows { at, count, .. } | CellOp::DeleteCols { at, count, .. } => {
            let axis = if matches!(b, CellOp::DeleteRows { .. }) {
                SAxis::Rows
            } else {
                SAxis::Cols
            };
            let ae_line = match ae {
                AEffect::Line {
                    axis: x_axis,
                    insert,
                    at: a,
                    count: c,
                } if x_axis == axis => (insert, a, c),
                _ => {
                    ops.push(b.clone());
                    return Ok(OracleOut { ops, dropped });
                }
            };
            let (ains, aat, acount) = ae_line;
            let ranges = if ains {
                let end = *at + *count;
                if aat <= *at {
                    vec![(*at + acount, *count)]
                } else if aat >= end {
                    vec![(*at, *count)]
                } else {
                    // Applied one after the other on the sheet, the higher range first.
                    vec![(aat + acount, end - aat), (*at, aat - *at)]
                }
            } else {
                let end_a = aat + acount;
                let mut out = Vec::new();
                let (ai, ci, yi, ye) = (
                    i64::from(*at),
                    i64::from(*count),
                    i64::from(aat),
                    i64::from(end_a),
                );
                let before = if yi < ai { ai.min(ye) - yi } else { 0 };
                let lo = ai.max(yi);
                let hi = (ai + ci).min(ye);
                let overlap = (hi - lo).max(0);
                let surv = ci - overlap;
                if surv > 0 {
                    out.push(((ai - before) as u32, surv as u32));
                }
                out
            };
            for (a, c) in ranges {
                if axis == SAxis::Rows {
                    ops.push(delete_rows("s1", a, c));
                } else {
                    ops.push(delete_cols("s1", a, c));
                }
            }
        }
        CellOp::Resize { rows, cols, .. } => {
            let map_keys = |map: &Option<BTreeMap<String, u32>>, axis: SAxis| {
                let Some(m) = map else { return None };
                let mut next = BTreeMap::new();
                for (k, v) in m {
                    if let Ok(i) = k.parse::<u32>() {
                        let (r, c) = match axis {
                            SAxis::Rows => (i, 0),
                            SAxis::Cols => (0, i),
                        };
                        let ni = match ae {
                            AEffect::Line { axis: a_axis, .. } if a_axis == axis => {
                                match oracle_map(ae, r, c) {
                                    None => continue,
                                    Some((mr, mc)) => match axis {
                                        SAxis::Rows => mr,
                                        SAxis::Cols => mc,
                                    },
                                }
                            }
                            _ => i,
                        };
                        next.insert(ni.to_string(), *v);
                    }
                }
                if next.is_empty() {
                    None
                } else {
                    Some(next)
                }
            };
            let r = map_keys(rows, SAxis::Rows);
            let c = map_keys(cols, SAxis::Cols);
            if r.is_some() || c.is_some() {
                ops.push(CellOp::Resize {
                    tab: Some("s1".into()),
                    cols: c,
                    rows: r,
                });
            }
        }
        CellOp::Freeze { .. } => ops.push(b.clone()),
        CellOp::Copy {
            tab,
            src,
            dst,
            mode,
            ..
        } => {
            let mut s = src.range;
            let mut d = *dst;
            oracle_paste_range(&mut s, ae, false)?;
            oracle_paste_range(&mut d, ae, true)?;
            if let AEffect::Move {
                src: a_src,
                dst: a_dst,
            } = ae
            {
                if oracle_intersects(&s, &a_src) {
                    if !oracle_contains_rect(&a_src, &s) {
                        return Err(OracleErr::Refused);
                    }
                    s = oracle_map_rect(&s, &a_src, &a_dst);
                }
                if oracle_intersects(&d, &a_src) {
                    if !oracle_contains_rect(&a_src, &d) {
                        return Err(OracleErr::Refused);
                    }
                    d = oracle_map_rect(&d, &a_src, &a_dst);
                }
            }
            ops.push(CellOp::Copy {
                tab: tab.clone(),
                src: CellSource {
                    tab: src.tab.clone(),
                    range: s,
                },
                dst: d,
                mode: *mode,
            });
        }
        CellOp::Fill {
            tab,
            src,
            dst,
            series,
            ..
        } => {
            let mut s = *src;
            let mut d = *dst;
            oracle_paste_range(&mut s, ae, false)?;
            oracle_paste_range(&mut d, ae, true)?;
            if let AEffect::Move {
                src: a_src,
                dst: a_dst,
            } = ae
            {
                let source_moved = oracle_intersects(&s, &a_src);
                if source_moved {
                    if !oracle_contains_rect(&a_src, &s) {
                        return Err(OracleErr::Refused);
                    }
                    let dr = i64::from(a_dst.r) - i64::from(a_src.r0);
                    let dc = i64::from(a_dst.c) - i64::from(a_src.c0);
                    s = oracle_map_rect(&s, &a_src, &a_dst);
                    d = CellRange {
                        r0: (i64::from(d.r0) + dr) as u32,
                        c0: (i64::from(d.c0) + dc) as u32,
                        r1: (i64::from(d.r1) + dr) as u32,
                        c1: (i64::from(d.c1) + dc) as u32,
                    };
                }
                if !source_moved && oracle_intersects(&d, &a_src) {
                    if !oracle_contains_rect(&a_src, &d) {
                        return Err(OracleErr::Refused);
                    }
                    d = oracle_map_rect(&d, &a_src, &a_dst);
                }
            }
            ops.push(CellOp::Fill {
                tab: tab.clone(),
                src: s,
                dst: d,
                series: *series,
            });
        }
        CellOp::Move { tab, src, dst, .. } => {
            let mut s = src.range;
            let h = s.r1 - s.r0;
            let w = s.c1 - s.c0;
            let mut d = CellRange {
                r0: dst.r,
                c0: dst.c,
                r1: dst.r + h,
                c1: dst.c + w,
            };
            oracle_paste_range(&mut s, ae, false)?;
            oracle_paste_range(&mut d, ae, true)?;
            if let AEffect::Move {
                src: a_src,
                dst: a_dst,
            } = ae
            {
                if oracle_intersects(&s, &a_src) {
                    if !oracle_contains_rect(&a_src, &s) {
                        return Err(OracleErr::Refused);
                    }
                    if s == a_src {
                        return Err(OracleErr::Refused);
                    }
                    s = oracle_map_rect(&s, &a_src, &a_dst);
                }
                if oracle_intersects(&d, &a_src) {
                    if !oracle_contains_rect(&a_src, &d) {
                        return Err(OracleErr::Refused);
                    }
                    d = oracle_map_rect(&d, &a_src, &a_dst);
                }
            }
            ops.push(CellOp::Move {
                tab: tab.clone(),
                src: CellSource {
                    tab: src.tab.clone(),
                    range: s,
                },
                dst: addr(d.r0, d.c0),
            });
        }
        _ => {}
    }
    Ok(OracleOut { ops, dropped })
}

#[test]
fn property_against_the_slow_oracle() {
    let mut rng = Rng::new(PROP_SEED);
    let mut done = 0u32;
    let mut attempts = 0u32;
    while done < PROP_ROUNDS && attempts < PROP_ROUNDS * 50 {
        attempts += 1;
        let (base, rows, cols) = rand_base(&mut rng);
        let (a, b) = if rng.chance(3) {
            // Make splits frequent: an insert strictly inside the late delete's span.
            let axis = if rng.chance(2) {
                LineAxis::Rows
            } else {
                LineAxis::Cols
            };
            let len = if axis == LineAxis::Rows { rows } else { cols };
            let y_at = rng.range(1, len - 2);
            let a_at = rng.range(0, y_at - 1);
            let a_end = rng.range(y_at + 1, len);
            match axis {
                LineAxis::Rows => (
                    insert_rows("s1", y_at, 1),
                    delete_rows("s1", a_at, a_end - a_at),
                ),
                LineAxis::Cols => (
                    insert_cols("s1", y_at, 1),
                    delete_cols("s1", a_at, a_end - a_at),
                ),
            }
        } else {
            (gen_op(&mut rng, rows, cols), gen_op(&mut rng, rows, cols))
        };
        let (head, steps_a) = match run_ops_on(&base, std::slice::from_ref(&a)) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let entry = entry(10, Some(lan()), steps_a);
        let names = names_of(&[("s1", "Sheet1")], &[]);
        let ae = effect_of(&a);
        let oracle = oracle_transform(&b, ae);
        if matches!(&oracle, Err(OracleErr::Ambiguous)) {
            continue;
        }
        let got = rebase(vec![b.clone()], std::slice::from_ref(&entry), &names);
        match (oracle, got) {
            (Err(OracleErr::Refused), Ok(got)) => prop_fail(
                PROP_SEED,
                done,
                &a,
                &b,
                &format!("oracle refused, got {:?}", got),
            ),
            (Err(OracleErr::Refused), Err(Rejected::OpRejected(_))) => {}
            (Err(OracleErr::Refused), Err(e)) => prop_fail(
                PROP_SEED,
                done,
                &a,
                &b,
                &format!("oracle refused, got {e:?}"),
            ),
            (Err(OracleErr::Ambiguous), _) => unreachable!(),
            (Ok(_), Err(e)) => prop_fail(
                PROP_SEED,
                done,
                &a,
                &b,
                &format!("oracle accepted, got {e:?}"),
            ),
            (Ok(o), Ok(got)) => {
                let (head2, _) = match run_ops_on(&head, &got.ops) {
                    Ok(v) => v,
                    Err(f) => prop_fail(
                        PROP_SEED,
                        done,
                        &a,
                        &b,
                        &format!("got ops did not apply: {f:?} ops={:?}", got.ops),
                    ),
                };
                let (oracle_final, _) = match run_ops_on(&head, &o.ops) {
                    Ok(v) => v,
                    Err(f) => prop_fail(
                        PROP_SEED,
                        done,
                        &a,
                        &b,
                        &format!("oracle ops did not apply: {f:?} ops={:?}", o.ops),
                    ),
                };
                let got_dropped: u64 = got.dropped.iter().map(|d| u64::from(d.cells)).sum();
                if got_dropped != o.dropped {
                    prop_fail(
                        PROP_SEED,
                        done,
                        &a,
                        &b,
                        &format!(
                            "dropped cells: got {got_dropped} ({:?}), oracle {}",
                            got.dropped, o.dropped
                        ),
                    );
                }
                if head2.cells != oracle_final.cells {
                    prop_fail(
                        PROP_SEED,
                        done,
                        &a,
                        &b,
                        &format!(
                            "cells differ\n got ops: {:?}\n get grid: {:?}\n oracle ops: {:?}\n oracle grid: {:?}",
                            got.ops, head2.cells, o.ops, oracle_final.cells
                        ),
                    );
                }
                if head2.row_heights != oracle_final.row_heights
                    || head2.col_widths != oracle_final.col_widths
                    || head2.frozen != oracle_final.frozen
                    || head2.merges != oracle_final.merges
                    || head2.cond_formats != oracle_final.cond_formats
                    || head2.banding != oracle_final.banding
                {
                    prop_fail(
                        PROP_SEED,
                        done,
                        &a,
                        &b,
                        &format!(
                            "grid differs\n got {got:?}\n oracle {o:?}",
                            got = got.ops,
                            o = o.ops
                        ),
                    );
                }
                done += 1;
            }
        }
    }
    assert_eq!(done, PROP_ROUNDS, "attempts {attempts}");
}

#[test]
#[ignore]
fn measure_500_ops_against_5000_entries() {
    use std::time::Instant;
    let names = default_names();
    // 500 non-line ops against 5,000 entries that each carry one step.
    let log: Vec<Entry> = (1..=5000i64)
        .map(|seq| {
            entry(
                seq,
                Some(lan()),
                vec![cells(
                    "s1",
                    vec![rng(500, 0, 500, 0)],
                    Some(CellChange::Text),
                )],
            )
        })
        .collect();
    let batch: Vec<CellOp> = (0..500u32).map(|i| set("s1", i % 10, 0, "x")).collect();
    let t = Instant::now();
    let _ = rebase(batch, &log, &names).expect("rebased");
    println!("A 500 set ops x 5000 entries: {:?}", t.elapsed());

    // One delete spanning 5,000 rows split by 2,500 inserts inside it (2, 4, ..., 5000).
    let steps: Vec<Step> = (0..2500u32)
        .map(|i| ins("s1", LineAxis::Rows, 2 + 2 * i, 1))
        .collect();
    let log = vec![entry(1, Some(lan()), steps)];
    let t = Instant::now();
    let got = rebase(vec![delete_rows("s1", 1, 5002)], &log, &names).expect("rebased");
    println!(
        "B 1 delete x 2500 splitting inserts: {:?}, {} ops",
        t.elapsed(),
        got.ops.len()
    );

    // 500 deletes, each spanning rows split by the same 500-step log.
    let batch: Vec<CellOp> = (0..500u32).map(|_| delete_rows("s1", 1, 1000)).collect();
    let t = Instant::now();
    let got = rebase(batch, &log, &names).expect("rebased");
    println!(
        "C 500 splitting deletes x 2500 inserts: {:?}, {} ops",
        t.elapsed(),
        got.ops.len()
    );
}
