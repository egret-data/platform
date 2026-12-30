//! Co-editing T4 — transform: merges, styles, rules, links, comments (plan
//! 2026-12-28-r5-sheets-coedit-plan.md, "T4" and the rows of "Transform rules: op against op").
//!
//! Pure: the log is a list of `Entry { seq, author, steps }`, the batch is `Vec<CellOp>`. Each
//! table row with X = merge, unmerge, cond_*, band_*, extract_unlink, extract_relink or
//! comment_attach has a test named as in the table.

use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use egret_sheets::coedit::dto::{DropReason, LineAxis, OpRejected, RejectReason};
use egret_sheets::coedit::steps::{
    BandAction, CellChange, LinkAction, ObjectAction, ObjectKind, RenameKind, RuleAction, Step,
};
use egret_sheets::coedit::transform::{op_tag_of, rebase, Entry, Names, Rebased, Rejected};
use egret_sheets::collab::dto::Person;
use egret_sheets::collab::places::{self, Place};
use egret_sheets::dto::*;
use egret_sheets::extract::links as links_mod;
use egret_sheets::session::SessionSigner;
use egret_sheets::sheet::cond::{Banding, CondTarget};
use egret_sheets::sheet::content::{Grid, GridCell, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Applied, Env, ObjectMap, OpFailure};
use egret_sheets::sheet::pivot_ops::Pivots;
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

fn merge(tab: &str, range: CellRange, mode: &str) -> CellOp {
    op(json!({ "op": "merge", "tab": tab, "range": range, "mode": mode }))
}

fn unmerge(tab: &str, range: CellRange) -> CellOp {
    op(json!({ "op": "unmerge", "tab": tab, "range": range }))
}

fn cond_insert(tab: &str, object: Option<&str>, rule: Value, at: u32) -> CellOp {
    let mut v = json!({ "op": "cond_insert", "tab": tab, "rule": rule, "at": at });
    if let Some(o) = object {
        v["object"] = json!(o);
    }
    op(v)
}

fn cond_update(tab: &str, object: Option<&str>, rule: Value) -> CellOp {
    let mut v = json!({ "op": "cond_update", "tab": tab, "rule": rule });
    if let Some(o) = object {
        v["object"] = json!(o);
    }
    op(v)
}

fn cond_delete(tab: &str, object: Option<&str>, id: &str) -> CellOp {
    let mut v = json!({ "op": "cond_delete", "tab": tab, "id": id });
    if let Some(o) = object {
        v["object"] = json!(o);
    }
    op(v)
}

fn cond_move(tab: &str, object: Option<&str>, id: &str, to: u32) -> CellOp {
    let mut v = json!({ "op": "cond_move", "tab": tab, "id": id, "to": to });
    if let Some(o) = object {
        v["object"] = json!(o);
    }
    op(v)
}

fn band_set(tab: &str, id: &str, range: CellRange) -> CellOp {
    op(json!({ "op": "band_set", "tab": tab,
        "band": { "id": id, "range": range, "first": "#ffffff", "second": "#eeeeee" } }))
}

fn band_delete(tab: &str, id: &str) -> CellOp {
    op(json!({ "op": "band_delete", "tab": tab, "id": id }))
}

fn unlink(tab: &str, id: &str) -> CellOp {
    op(json!({ "op": "extract_unlink", "tab": tab, "id": id }))
}

fn comment(tab: &str, items: Vec<(Uuid, u32, Option<u32>)>) -> CellOp {
    op(
        json!({ "op": "comment_attach", "tab": tab, "items": items.into_iter().map(
        |(thread, r, c)| json!({ "thread": thread, "r": r, "c": c })
    ).collect::<Vec<_>>() }),
    )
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

fn rule_step(
    tab: &str,
    object: Option<&str>,
    id: &str,
    action: RuleAction,
    at: u32,
    len: u32,
) -> Step {
    Step::Rule {
        tab: tab.into(),
        object: object.map(str::to_string),
        id: id.into(),
        action,
        at,
        len,
        ranges: Vec::new(),
    }
}

fn band_step(tab: &str, id: &str, action: BandAction, range: CellRange) -> Step {
    Step::Band {
        tab: tab.into(),
        id: id.into(),
        action,
        range,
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

fn deleted_tab(key: &str, name: &str) -> Step {
    Step::Tab {
        deleted: Some(egret_sheets::sheet::tab_ops::DeletedTabRecord {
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

fn rejected(op: CellOp, log: &[Entry]) -> OpRejected {
    match rebase(vec![op], log, &default_names()).expect_err("refused") {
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

fn rule_json(id: &str, range: CellRange) -> Value {
    json!({ "id": id, "target": { "kind": "cells", "ranges": [range] },
            "when": { "kind": "number", "op": "gt", "a": "5" },
            "style": { "fill": "#ff0000" } })
}

fn formula_rule_json(id: &str, range: CellRange, formula: &str) -> Value {
    json!({ "id": id, "target": { "kind": "cells", "ranges": [range] },
            "when": { "kind": "formula", "formula": formula },
            "style": { "fill": "#ff0000" } })
}

fn table_rule_json(id: &str, column: &str) -> Value {
    json!({ "id": id, "target": { "kind": "columns", "columns": [column] },
            "when": { "kind": "number", "op": "gt", "a": "5" },
            "style": { "fill": "#ff0000" } })
}

const DB: &str = "00000000-0000-0000-0000-000000000001";

fn table_json(id: &str, name: &str, r: u32, c: u32, rows: u32, cols: u32) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } })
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
}

fn link(range: CellRange) -> ExtractLink {
    ExtractLink {
        id: "x1".into(),
        object: "t1".into(),
        range,
        header: false,
        columns: vec!["amount".into()],
        at: Utc::now(),
    }
}

fn relink_op(tab_key: &str, link: ExtractLink, cells: String, seal: &str) -> CellOp {
    CellOp::ExtractRelink {
        tab: Some(tab_key.into()),
        seal: seal.into(),
        step: Some(Box::new(Relink { link, cells })),
    }
}

// ── merge and unmerge ───────────────────────────────────────────────────────

#[test]
fn a_merge_follows_lines() {
    // Insert before: the whole range moves.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    assert_eq!(
        rebase1(merge("s1", rng(2, 0, 2, 1), "all"), &log).ops,
        vec![merge("s1", rng(4, 0, 4, 1), "all")]
    );
    // Insert inside: the range grows (a horizontal merge merges the new row too).
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 1)])];
    assert_eq!(
        rebase1(merge("s1", rng(0, 0, 1, 1), "horizontal"), &log).ops,
        vec![merge("s1", rng(0, 0, 2, 1), "horizontal")]
    );
    // Delete part: it shrinks.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 1, 1)])];
    assert_eq!(
        rebase1(merge("s1", rng(0, 0, 2, 1), "all"), &log).ops,
        vec![merge("s1", rng(0, 0, 1, 1), "all")]
    );
    // One cell left: dropped.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 1, 1)])];
    let got = rebase1(merge("s1", rng(0, 0, 1, 0), "all"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    assert_eq!(got.dropped[0].by, Some(lan()));
    // Unmerge follows lines too.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    assert_eq!(
        rebase1(unmerge("s1", rng(2, 0, 2, 1)), &log).ops,
        vec![unmerge("s1", rng(4, 0, 4, 1))]
    );
    // All lines deleted: unmerge dropped.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 0, 3)])];
    let got = rebase1(unmerge("s1", rng(0, 0, 1, 1)), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
}

#[test]
fn a_merge_follows_a_cut_block() {
    // Whole range moved on the same sheet: follows.
    // Whole range moved on the same sheet: unmerge follows; the moved cells are new text, so a
    // merge that would hide them is refused.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 1, 2, 2), "s1", addr(5, 3))],
    )];
    let r = rejected(merge("s1", rng(1, 1, 2, 2), "all"), &log);
    assert_eq!(r.reason, RejectReason::TextWouldBeHidden);
    assert_eq!(r.by, Some(lan()));
    assert_eq!(
        rebase1(unmerge("s1", rng(1, 1, 2, 2)), &log).ops,
        vec![unmerge("s1", rng(5, 3, 6, 4))]
    );
    // Moved to another sheet: the op names the new sheet; a merge there is refused too.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 1, 2, 2), "s2", addr(4, 0))],
    )];
    let r = rejected(merge("s1", rng(1, 1, 2, 2), "all"), &log);
    assert_eq!(r.reason, RejectReason::TextWouldBeHidden);
    assert_eq!(
        rebase1(unmerge("s1", rng(1, 1, 2, 2)), &log).ops,
        vec![unmerge("s2", rng(4, 0, 5, 1))]
    );
    // Part of the range cut: merge refused, unmerge unchanged.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(2, 0, 3, 0), "s2", addr(0, 0))],
    )];
    let r = rejected(merge("s1", rng(1, 0, 3, 1), "all"), &log);
    assert_eq!(r.index, 0);
    assert_eq!(r.by, Some(lan()));
    assert_eq!(r.reason, RejectReason::Changed);
    let x = unmerge("s1", rng(1, 0, 3, 1));
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn two_merges_make_one() {
    // Equal merge: dropped, reported as merged.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![merged("s1", vec![rng(0, 0, 1, 1)])],
    )];
    let got = rebase1(merge("s1", rng(0, 0, 1, 1), "all"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Merged);
    assert_eq!(got.dropped[0].by, Some(lan()));
    // Overlapping (not equal): refused.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![merged("s1", vec![rng(0, 0, 0, 1)])],
    )];
    let r = rejected(merge("s1", rng(0, 0, 0, 2), "all"), &log);
    assert_eq!(r.reason, RejectReason::Changed);
    assert_eq!(r.by, Some(lan()));
}

#[test]
fn a_merge_across_a_new_table() {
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
    let x = merge("s1", rng(0, 0, 1, 1), "all");
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.put_object("s1", table_json("t1", "Orders", 0, 0, 3, 2));
    let err = w.apply(&got.ops).expect_err("overlap");
    assert!(matches!(err, OpFailure::ObjectOverlap { .. }), "{err:?}");
}

#[test]
fn two_unmerges_are_one() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![unmerged("s1", vec![rng(1, 0, 2, 1)])],
    )];
    let got = rebase1(unmerge("s1", rng(1, 0, 2, 1)), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Merged);
    // A range that reaches outside the one already unmerged may still remove others.
    let x = unmerge("s1", rng(0, 0, 3, 1));
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    // A new merge inside it since means it is not redundant.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            unmerged("s1", vec![rng(1, 0, 2, 1)]),
            merged("s1", vec![rng(1, 1, 2, 1)]),
        ],
    )];
    let x = unmerge("s1", rng(1, 0, 2, 1));
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn a_merge_never_hides_new_text() {
    let hidden = rng(0, 1, 0, 1);
    // Text typed into a cell the merge would hide: refused.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![hidden], Some(CellChange::Text))],
    )];
    let r = rejected(merge("s1", rng(0, 0, 0, 1), "all"), &log);
    assert_eq!(r.reason, RejectReason::TextWouldBeHidden);
    assert_eq!(r.by, Some(lan()));
    // Text came by a copy, a fill or an extract (what = both or text): still refused.
    for what in [None, Some(CellChange::Text)] {
        let log = vec![entry(5, Some(lan()), vec![cells("s1", vec![hidden], what)])];
        assert_eq!(
            rejected(merge("s1", rng(0, 0, 0, 1), "all"), &log).reason,
            RejectReason::TextWouldBeHidden
        );
    }
    // Cleared again: the merge applies.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            cells("s1", vec![hidden], Some(CellChange::Text)),
            cleared_cells("s1", vec![hidden]),
        ],
    )];
    let x = merge("s1", rng(0, 0, 0, 1), "all");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    // Text in the top-left cell is not hidden; a style change hides nothing.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Text)),
            cells("s1", vec![hidden], Some(CellChange::Style)),
        ],
    )];
    let x = merge("s1", rng(0, 0, 0, 1), "all");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
    // Text typed then the lines it sat on were deleted: it does not block the merge.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            cells("s1", vec![rng(1, 1, 1, 1)], Some(CellChange::Text)),
            del("s1", LineAxis::Rows, 1, 1),
        ],
    )];
    let got = rebase1(merge("s1", rng(0, 0, 1, 1), "all"), &log);
    assert_eq!(got.ops, vec![merge("s1", rng(0, 0, 0, 1), "all")]);
}

#[test]
fn ops_on_a_deleted_sheet_are_dropped_extended() {
    let log = vec![entry(5, Some(lan()), vec![deleted_tab("s2", "Sheet 2")])];
    let thread = Uuid::from_u128(5);
    let ops = vec![
        merge("s2", rng(0, 0, 1, 1), "all"),
        unmerge("s2", rng(0, 0, 1, 1)),
        cond_insert("s2", None, rule_json("r1", rng(0, 0, 0, 0)), 0),
        cond_update("s2", None, rule_json("r1", rng(0, 0, 0, 0))),
        cond_delete("s2", None, "r1"),
        cond_move("s2", None, "r1", 0),
        band_set("s2", "b1", rng(0, 0, 0, 0)),
        band_delete("s2", "b1"),
        unlink("s2", "x1"),
        comment("s2", vec![(thread, 0, Some(0))]),
        relink_op("s2", link(rng(0, 0, 1, 0)), "h".into(), ""),
    ];
    for x in ops {
        let got = rebase1(x.clone(), &log);
        assert!(got.ops.is_empty(), "{x:?}");
        assert_eq!(got.dropped.len(), 1, "{x:?}");
        assert_eq!(got.dropped[0].reason, DropReason::Deleted);
        assert_eq!(got.dropped[0].by, Some(lan()));
    }
}

// ── conditional formatting rules and bands ──────────────────────────────────

#[test]
fn a_late_rule_follows_lines() {
    // Target ranges grow with an insert; the formula follows the same edit as a stored one.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 1)])];
    let x = cond_insert(
        "s1",
        None,
        formula_rule_json("cf_1", rng(1, 1, 1, 1), "=A1>5"),
        0,
    );
    let got = rebase1(x, &log);
    let CellOp::CondInsert { tab, rule, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(tab.as_deref(), Some("s1"));
    assert_eq!(
        serde_json::to_value(&rule.target).unwrap(),
        json!({ "kind": "cells", "ranges": [rng(2, 1, 2, 1)] })
    );
    let CondWhen::Formula { formula } = &rule.when else {
        panic!("{:?}", rule.when);
    };
    assert_eq!(formula, "=A2>5");
    // A move of the whole range carries it.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(2, 0, 3, 1), "s2", addr(4, 2))],
    )];
    let x = cond_update("s1", None, rule_json("cf_1", rng(2, 0, 3, 1)));
    let got = rebase1(x, &log);
    let CellOp::CondUpdate { tab, rule, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(tab.as_deref(), Some("s1"));
    assert_eq!(
        serde_json::to_value(&rule.target).unwrap(),
        json!({ "kind": "cells", "ranges": [rng(2, 0, 3, 1)] })
    );
    // A tab rename rewrites the rule's formula.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![renamed(
            RenameKind::Tab,
            "Sheet1",
            "Costs",
            Some("s1"),
            None,
        )],
    )];
    let x = cond_insert(
        "s1",
        None,
        formula_rule_json("cf_1", rng(0, 0, 1, 1), "=Sheet1!A1+1"),
        0,
    );
    let got = rebase1(x, &log);
    let CellOp::CondInsert { rule, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    let CondWhen::Formula { formula } = &rule.when else {
        panic!("{:?}", rule.when);
    };
    assert_eq!(formula, "=Costs!A1+1");
    // A table's rule follows a renamed column.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![renamed(
            RenameKind::Column,
            "amount",
            "total",
            Some("s1"),
            Some("t1"),
        )],
    )];
    let x = cond_insert("s1", Some("t1"), table_rule_json("cf_1", "amount"), 0);
    let got = rebase1(x, &log);
    let CellOp::CondInsert { rule, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(
        serde_json::to_value(&rule.target).unwrap(),
        json!({ "kind": "columns", "columns": ["total"] })
    );
    // A band's range follows lines and moves.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 1)])];
    let x = band_set("s1", "b1", rng(0, 0, 2, 1));
    let got = rebase1(x, &log);
    let CellOp::BandSet { band, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(band.range, rng(0, 0, 3, 1));
}

#[test]
fn a_rule_over_several_ranges_with_one_deleted() {
    // Two ranges; a delete removes all of the second.
    let two = json!({ "id": "cf_1",
        "target": { "kind": "cells", "ranges": [rng(0, 0, 0, 1), rng(2, 0, 3, 1)] },
        "when": { "kind": "number", "op": "gt", "a": "5" },
        "style": { "fill": "#ff0000" } });
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 2, 2)])];
    let got = rebase1(cond_insert("s1", None, two, 0), &log);
    let CellOp::CondInsert { rule, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(
        serde_json::to_value(&rule.target).unwrap(),
        json!({ "kind": "cells", "ranges": [rng(0, 0, 0, 1)] })
    );
}

#[test]
fn a_rule_without_cells_is_dropped() {
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 0, 3)])];
    for x in [
        cond_insert("s1", None, rule_json("cf_1", rng(1, 0, 2, 1)), 0),
        cond_update("s1", None, rule_json("cf_1", rng(1, 0, 2, 1))),
        band_set("s1", "b1", rng(1, 0, 2, 1)),
    ] {
        let got = rebase1(x.clone(), &log);
        assert!(got.ops.is_empty(), "{x:?}");
        assert_eq!(got.dropped.len(), 1);
        assert_eq!(got.dropped[0].reason, DropReason::Deleted);
        assert_eq!(got.dropped[0].by, Some(lan()));
    }
}

#[test]
fn rule_order_is_clamped() {
    // An insert at or before the place puts X after it.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![rule_step("s1", None, "cf_2", RuleAction::Inserted, 0, 1)],
    )];
    let x = cond_insert("s1", None, rule_json("cf_1", rng(0, 0, 0, 0)), 0);
    let got = rebase1(x, &log);
    let CellOp::CondInsert { at, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*at, 1);
    // A delete before it moves it back; past the end it stops at the end.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            rule_step("s1", None, "cf_2", RuleAction::Inserted, 0, 1),
            rule_step("s1", None, "cf_3", RuleAction::Inserted, 1, 2),
            rule_step("s1", None, "cf_3", RuleAction::Deleted, 1, 1),
        ],
    )];
    let x = cond_move("s1", None, "cf_9", 9);
    let got = rebase1(x, &log);
    let CellOp::CondMove { to, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*to, 0, "clamped to the last place of 1 rule");
    let x = cond_insert("s1", None, rule_json("cf_9", rng(0, 0, 0, 0)), 9);
    let got = rebase1(x, &log);
    let CellOp::CondInsert { at, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*at, 1, "clamped to the end");
    // A table's rules are a list of their own.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![rule_step(
            "s1",
            Some("t1"),
            "cf_2",
            RuleAction::Inserted,
            0,
            1,
        )],
    )];
    let x = cond_insert("s1", Some("t1"), table_rule_json("cf_1", "amount"), 0);
    let got = rebase1(x, &log);
    let CellOp::CondInsert { at, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(*at, 1);
}

#[test]
fn the_second_rule_change_is_refused() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![rule_step("s1", None, "cf_1", RuleAction::Updated, 0, 1)],
    )];
    let r = rejected(
        cond_update("s1", None, rule_json("cf_1", rng(0, 0, 0, 0))),
        &log,
    );
    assert_eq!(r.reason, RejectReason::Changed);
    assert_eq!(r.by, Some(lan()));
    // Deleted in between: the update is dropped.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![rule_step("s1", None, "cf_1", RuleAction::Deleted, 0, 0)],
    )];
    let got = rebase1(
        cond_update("s1", None, rule_json("cf_1", rng(0, 0, 0, 0))),
        &log,
    );
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    // A rule on a table whose rule changed: same.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![rule_step(
            "s1",
            Some("t1"),
            "cf_1",
            RuleAction::Updated,
            0,
            1,
        )],
    )];
    let r = rejected(
        cond_update("s1", Some("t1"), table_rule_json("cf_1", "amount")),
        &log,
    );
    assert_eq!(r.reason, RejectReason::Changed);
}

#[test]
fn a_rule_is_deleted_once() {
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            rule_step("s1", None, "cf_1", RuleAction::Deleted, 0, 0),
            band_step("s1", "b1", BandAction::Delete, rng(0, 0, 1, 1)),
        ],
    )];
    for x in [
        cond_delete("s1", None, "cf_1"),
        band_delete("s1", "b1"),
        cond_move("s1", None, "cf_1", 0),
    ] {
        let got = rebase1(x.clone(), &log);
        assert!(got.ops.is_empty(), "{x:?}");
        assert_eq!(got.dropped.len(), 1);
        assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    }
    // Deleting a rule that was updated still applies.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![rule_step("s1", None, "cf_1", RuleAction::Updated, 0, 1)],
    )];
    let x = cond_delete("s1", None, "cf_1");
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn two_bands_never_share_a_cell() {
    // Another band in the way: apply answers 409 object_overlap.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![band_step("s1", "b2", BandAction::Set, rng(0, 0, 2, 1))],
    )];
    let x = band_set("s1", "b1", rng(1, 0, 3, 1));
    let got = rebase1(x.clone(), &log);
    assert_eq!(got.ops, vec![x]);
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.grids.get_mut("s1").unwrap().banding.push(
        serde_json::from_value(json!({ "id": "b2", "range": rng(0, 0, 2, 1),
            "first": "#ffffff", "second": "#eeeeee" }))
        .unwrap(),
    );
    let err = w.apply(&got.ops).expect_err("overlap");
    assert!(matches!(err, OpFailure::ObjectOverlap { .. }), "{err:?}");
    // The same id: refused.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![band_step("s1", "b1", BandAction::Set, rng(0, 0, 1, 1))],
    )];
    let r = rejected(band_set("s1", "b1", rng(0, 0, 1, 1)), &log);
    assert_eq!(r.reason, RejectReason::Changed);
    assert_eq!(r.by, Some(lan()));
}

// ── links ───────────────────────────────────────────────────────────────────

#[test]
fn an_unlink_finds_its_link() {
    // The link moved to another sheet: the op follows it by id.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            link_step("s1", "x1", "t1", rng(1, 0, 2, 0), LinkAction::Removed),
            link_step("s2", "x1", "t1", rng(4, 0, 5, 0), LinkAction::Added),
        ],
    )];
    let got = rebase1(unlink("s1", "x1"), &log);
    assert_eq!(got.ops, vec![unlink("s2", "x1")]);
    // The link is gone: dropped.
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
    let got = rebase1(unlink("s1", "x1"), &log);
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    assert_eq!(got.dropped[0].by, Some(lan()));
    // Moved back to the same sheet: the op stays on its tab.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![link_step(
            "s1",
            "x1",
            "t1",
            rng(3, 0, 4, 0),
            LinkAction::Updated,
        )],
    )];
    let got = rebase1(unlink("s1", "x1"), &log);
    assert_eq!(got.ops, vec![unlink("s1", "x1")]);
}

#[test]
fn a_relink_follows_its_block() {
    // Lines inserted before the block: the range in the seal follows.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 2)])];
    let x = relink_op("s1", link(rng(2, 1, 3, 1)), "hash".into(), "seal");
    let got = rebase1(x, &log);
    let CellOp::ExtractRelink {
        tab,
        step: Some(step),
        ..
    } = &got.ops[0]
    else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(tab.as_deref(), Some("s1"));
    assert_eq!(step.link.range, rng(4, 1, 5, 1));
    assert_eq!(step.cells, "hash");
    // A whole block moved to another sheet: follows there.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(2, 1, 3, 1), "s2", addr(4, 2))],
    )];
    let x = relink_op("s1", link(rng(2, 1, 3, 1)), "hash".into(), "seal");
    let got = rebase1(x, &log);
    let CellOp::ExtractRelink {
        tab,
        step: Some(step),
        ..
    } = &got.ops[0]
    else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(tab.as_deref(), Some("s2"));
    assert_eq!(step.link.range, rng(4, 2, 5, 2));
    // A column inserted inside the block shifts its column ids.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Cols, 1, 1)])];
    let mut l = link(rng(2, 0, 3, 2));
    l.columns = vec!["a".into(), "b".into(), "c".into()];
    let x = relink_op("s1", l, "hash".into(), "seal");
    let got = rebase1(x, &log);
    let CellOp::ExtractRelink {
        step: Some(step), ..
    } = &got.ops[0]
    else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(step.link.range, rng(2, 0, 3, 3));
    assert_eq!(
        step.link.columns,
        vec![
            "a".to_string(),
            "".to_string(),
            "b".to_string(),
            "c".to_string()
        ]
    );
    // All lines deleted: dropped.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 0, 4)])];
    let got = rebase1(
        relink_op("s1", link(rng(2, 1, 3, 1)), "hash".into(), "seal"),
        &log,
    );
    assert!(got.ops.is_empty());
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
}

#[test]
fn a_relink_is_opened_moved_and_sealed_again_for_the_same_person() {
    let wb = Uuid::from_u128(77);
    let signer = SessionSigner::new(b"test-secret");
    let mut w = World::new(&[("s1", "Sheet1")]);
    w.set_cell("s1", 2, 1, "10");
    w.set_cell("s1", 3, 1, "20");
    let old = link(rng(2, 1, 3, 1));
    let cells = links_mod::cells_hash(&w.grids["s1"], &old.range);
    let step = Some(Box::new(Relink {
        link: old.clone(),
        cells,
    }));
    let text = serde_json::to_string(&step).unwrap();
    let seal = signer.seal_undo(wb, lan().id, "s1", &text);
    let mut ops = vec![CellOp::ExtractRelink {
        tab: Some("s1".into()),
        seal: seal.clone(),
        step: None,
    }];
    links_mod::unseal(&mut ops, "s1", &signer, wb, lan().id).expect("opened for Lan");
    // Another person cannot open it.
    let mut wrong = vec![CellOp::ExtractRelink {
        tab: Some("s1".into()),
        seal,
        step: None,
    }];
    assert_eq!(
        links_mod::unseal(&mut wrong, "s1", &signer, wb, first_name().id),
        Err(0)
    );
    // A line inserted before moved the cells; the transform moves the seal's range with it.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 2)])];
    let got = rebase(vec![ops[0].clone()], &log, &default_names()).expect("rebased");
    // The head has the cells at their new place.
    let mut head = World::new(&[("s1", "Sheet1")]);
    head.set_cell("s1", 4, 1, "10");
    head.set_cell("s1", 5, 1, "20");
    // Put the table the seal names in place so apply accepts the link.
    head.put_object("s1", table_json("t1", "Orders", 10, 0, 2, 1));
    let CellOp::ExtractRelink {
        tab,
        step: Some(step),
        ..
    } = &got.ops[0]
    else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(tab.as_deref(), Some("s1"));
    assert_eq!(step.link.range, rng(4, 1, 5, 1));
    assert_eq!(
        links_mod::cells_hash(&head.grids["s1"], &step.link.range),
        step.cells
    );
    // Sealed again with the moved range: it opens for the same person only.
    let mut sealed_again = vec![got.ops[0].clone()];
    links_mod::seal(&mut sealed_again, &signer, wb, lan().id);
    let mut opened2 = sealed_again.clone();
    assert!(links_mod::unseal(&mut opened2, "s1", &signer, wb, lan().id).is_ok());
    let CellOp::ExtractRelink {
        step: Some(again), ..
    } = &opened2[0]
    else {
        panic!("{:?}", opened2);
    };
    assert_eq!(again.link.range, rng(4, 1, 5, 1));
    let mut wrong_person = sealed_again;
    assert_eq!(
        links_mod::unseal(&mut wrong_person, "s1", &signer, wb, first_name().id),
        Err(0)
    );
}

// ── comments ────────────────────────────────────────────────────────────────

#[test]
fn a_comment_goes_back_to_the_moved_row() {
    let t1 = Uuid::from_u128(11);
    let t2 = Uuid::from_u128(12);
    let t3 = Uuid::from_u128(13);
    // Lines inserted before: the places move.
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    let x = comment("s1", vec![(t1, 2, Some(1)), (t2, 0, Some(3))]);
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![comment("s1", vec![(t1, 4, Some(1)), (t2, 0, Some(3))])]
    );
    // A move of the block: the place follows to the other sheet.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![moved("s1", rng(1, 0, 2, 2), "s2", addr(4, 0))],
    )];
    let x = comment("s1", vec![(t1, 1, Some(1)), (t2, 0, Some(0))]);
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![
            comment("s1", vec![(t2, 0, Some(0))]),
            comment("s2", vec![(t1, 4, Some(1))]),
        ]
    );
    // A merge of its cell: the place goes to the top-left cell.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![merged("s1", vec![rng(2, 0, 2, 2)])],
    )];
    let x = comment("s1", vec![(t1, 2, Some(2))]);
    let got = rebase1(x, &log);
    assert_eq!(got.ops, vec![comment("s1", vec![(t1, 2, Some(0))])]);
    // A deleted line: that item is dropped; the rest stay.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 2, 1)])];
    let x = comment(
        "s1",
        vec![(t1, 2, Some(1)), (t2, 3, Some(1)), (t3, 0, Some(0))],
    );
    let got = rebase1(x, &log);
    assert_eq!(
        got.ops,
        vec![comment("s1", vec![(t2, 2, Some(1)), (t3, 0, Some(0))])]
    );
    assert_eq!(got.dropped.len(), 1);
    assert_eq!(got.dropped[0].reason, DropReason::Deleted);
    assert_eq!(got.dropped[0].by, Some(lan()));
    // All deleted: no op.
    let log = vec![entry(5, Some(lan()), vec![del("s1", LineAxis::Rows, 0, 5)])];
    let got = rebase1(comment("s1", vec![(t1, 2, Some(1))]), &log);
    assert!(got.ops.is_empty());
    // The comment places of a save move with the transformed ops, not with the sent ones. The
    // thread is already at its head row (4); the sent op still names row 2, the transformed one
    // names the row Lan clicked at the head.
    let sent = vec![comment("s1", vec![(t1, 2, Some(1))])];
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 1, 2)])];
    let got = rebase(sent.clone(), &log, &default_names()).expect("rebased");
    let places = vec![Place {
        thread: t1,
        tab: "s1".into(),
        r: Some(4),
        c: Some(1),
        detached: None,
    }];
    let with_sent = places::shift_places(&places, &sent, "s1", (MAX_ROWS, MAX_COLS));
    let with_transformed = places::shift_places(&places, &got.ops, "s1", (MAX_ROWS, MAX_COLS));
    assert_eq!(with_sent[0].r, Some(2), "the sent op is stale");
    assert_eq!(
        with_transformed[0].r,
        Some(4),
        "the transformed op keeps the place"
    );
}

#[test]
fn a_deleted_thread_stays_deleted() {
    // A thread deleted before the attach: the op passes through unchanged; the store ignores it.
    let log = vec![entry(
        5,
        Some(lan()),
        vec![cells("s1", vec![rng(0, 0, 0, 0)], Some(CellChange::Text))],
    )];
    let x = comment("s1", vec![(Uuid::from_u128(20), 0, Some(0))]);
    assert_eq!(rebase1(x.clone(), &log).ops, vec![x]);
}

#[test]
fn a_thousand_comment_items_move() {
    let log = vec![entry(5, Some(lan()), vec![ins("s1", LineAxis::Rows, 0, 1)])];
    let items: Vec<(Uuid, u32, Option<u32>)> = (0..1000u32)
        .map(|i| (Uuid::from_u128(1000 + u128::from(i)), i % 500, Some(i % 7)))
        .collect();
    let x = comment("s1", items);
    let got = rebase1(x, &log);
    let CellOp::CommentAttach { items: out, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(out.len(), 1000);
    assert_eq!(out[0].r, 1);
    assert_eq!(out[999].r, (999 % 500) + 1);
}

// ── a rule op on a refused table ────────────────────────────────────────────

#[test]
fn a_refused_source_answers_before_the_transform_keeps_the_rule_a_table_rule() {
    // Pure transform: a table's rule stays a table rule through lines and renames; the 403 for
    // a writer who cannot read the source is the route's check before the transform (T7).
    let log = vec![entry(
        5,
        Some(lan()),
        vec![
            ins("s1", LineAxis::Rows, 1, 1),
            renamed(
                RenameKind::Column,
                "amount",
                "total",
                Some("s1"),
                Some("t1"),
            ),
        ],
    )];
    let x = cond_insert("s1", Some("t1"), table_rule_json("cf_1", "amount"), 0);
    let got = rebase1(x, &log);
    let CellOp::CondInsert { object, rule, .. } = &got.ops[0] else {
        panic!("{:?}", got.ops);
    };
    assert_eq!(object.as_deref(), Some("t1"));
    assert_eq!(
        serde_json::to_value(&rule.target).unwrap(),
        json!({ "kind": "columns", "columns": ["total"] })
    );
}

#[test]
fn every_op_tag_is_transformed_now() {
    // At the end of T5 no op tag answers NotImplemented; every tag is refused or rebased by its
    // own rule. T4 owns these tags:
    for tag in [
        "merge",
        "unmerge",
        "cond_insert",
        "cond_update",
        "cond_delete",
        "cond_move",
        "band_set",
        "band_delete",
        "extract_unlink",
        "extract_relink",
        "comment_attach",
    ] {
        let body = match tag {
            "merge" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 1, 1), "mode": "all" }),
            "unmerge" => json!({ "op": tag, "tab": "s1", "range": rng(0, 0, 1, 1) }),
            "cond_insert" => json!({ "op": tag, "tab": "s1",
                "rule": rule_json("r1", rng(0, 0, 0, 0)), "at": 0 }),
            "cond_update" => json!({ "op": tag, "tab": "s1",
                "rule": rule_json("r1", rng(0, 0, 0, 0)) }),
            "cond_delete" => json!({ "op": tag, "tab": "s1", "id": "r1" }),
            "cond_move" => json!({ "op": tag, "tab": "s1", "id": "r1", "to": 0 }),
            "band_set" => json!({ "op": tag, "tab": "s1",
                "band": { "id": "b1", "range": rng(0, 0, 0, 0),
                          "first": "#ffffff", "second": "#eeeeee" } }),
            "band_delete" => json!({ "op": tag, "tab": "s1", "id": "b1" }),
            "extract_unlink" => json!({ "op": tag, "tab": "s1", "id": "l1" }),
            "extract_relink" => json!({ "op": tag, "tab": "s1", "seal": "seal" }),
            "comment_attach" => json!({ "op": tag, "tab": "s1", "items": [] }),
            _ => unreachable!(),
        };
        let x = op(body);
        assert_eq!(op_tag_of(&x), tag);
        let got = rebase(vec![x.clone()], &[], &default_names()).expect("rebased");
        assert_eq!(got.ops, vec![x], "{tag}");
    }
}

// ── property test of style ops against a slow, separate oracle ──────────────

#[derive(Clone, Debug)]
enum OStep {
    Lines {
        axis: LineAxis,
        insert: bool,
        at: u32,
        count: u32,
    },
    Move {
        src: CellRange,
        dst: CellAddr,
    },
}

fn oracle_line_lines(
    range: CellRange,
    axis: LineAxis,
    insert: bool,
    at: u32,
    count: u32,
) -> Option<CellRange> {
    let (lo, hi, pick) = match axis {
        LineAxis::Rows => (range.r0, range.r1, true),
        LineAxis::Cols => (range.c0, range.c1, false),
    };
    let mut kept = Vec::new();
    for l in lo..=hi {
        let m = if insert {
            Some(if l >= at { l + count } else { l })
        } else if l >= at && l < at + count {
            None
        } else if l >= at + count {
            Some(l - count)
        } else {
            Some(l)
        };
        if let Some(m) = m {
            kept.push(m);
        }
    }
    let (Some(first), Some(last)) = (kept.first(), kept.last()) else {
        return None;
    };
    Some(if pick {
        CellRange {
            r0: *first,
            r1: *last,
            ..range
        }
    } else {
        CellRange {
            c0: *first,
            c1: *last,
            ..range
        }
    })
}

enum OExpect {
    Refused,
    Dropped,
    Ops(CellRange),
}

fn oracle_subtract(rect: &CellRange, cut: &CellRange) -> Vec<CellRange> {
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

fn oracle_hidden_of(area: &CellRange) -> Vec<CellRange> {
    let mut out = Vec::new();
    if area.c1 > area.c0 {
        out.push(CellRange {
            r0: area.r0,
            r1: area.r0,
            c0: area.c0 + 1,
            c1: area.c1,
        });
    }
    if area.r1 > area.r0 {
        out.push(CellRange {
            r0: area.r0 + 1,
            r1: area.r1,
            c0: area.c0,
            c1: area.c1,
        });
    }
    out
}

fn oracle_style(range: CellRange, steps: &[OStep], is_merge: bool) -> OExpect {
    let mut r = range;
    // Text moved into place since the base: a Move's destination is new text.
    let mut texts: Vec<CellRange> = Vec::new();
    for s in steps {
        match s {
            OStep::Lines {
                axis,
                insert,
                at,
                count,
            } => {
                match oracle_line_lines(r, *axis, *insert, *at, *count) {
                    Some(next) => r = next,
                    None => return OExpect::Dropped,
                }
                texts = texts
                    .iter()
                    .filter_map(|t| oracle_line_lines(*t, *axis, *insert, *at, *count))
                    .collect();
            }
            OStep::Move { src, dst } => {
                let h = src.r1 - src.r0;
                let w = src.c1 - src.c0;
                let dst_rect = CellRange {
                    r0: dst.r,
                    c0: dst.c,
                    r1: dst.r + h,
                    c1: dst.c + w,
                };
                texts = texts
                    .iter()
                    .flat_map(|t| oracle_subtract(t, src))
                    .flat_map(|t| oracle_subtract(&t, &dst_rect))
                    .collect();
                texts.push(dst_rect);
                if oracle_intersects(&r, src) {
                    if oracle_contains_rect(src, &r) {
                        let dr = i64::from(dst.r) - i64::from(src.r0);
                        let dc = i64::from(dst.c) - i64::from(src.c0);
                        r = CellRange {
                            r0: (i64::from(r.r0) + dr) as u32,
                            c0: (i64::from(r.c0) + dc) as u32,
                            r1: (i64::from(r.r1) + dr) as u32,
                            c1: (i64::from(r.c1) + dc) as u32,
                        };
                    } else if is_merge {
                        return OExpect::Refused;
                    }
                }
            }
        }
    }
    if is_merge && r.r0 == r.r1 && r.c0 == r.c1 {
        return OExpect::Dropped;
    }
    if is_merge {
        let hidden = oracle_hidden_of(&r);
        if texts
            .iter()
            .any(|t| hidden.iter().any(|h| oracle_intersects(h, t)))
        {
            return OExpect::Refused;
        }
    }
    OExpect::Ops(r)
}

fn oracle_intersects(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1
}

fn oracle_contains_rect(outer: &CellRange, inner: &CellRange) -> bool {
    inner.r0 >= outer.r0 && inner.c0 >= outer.c0 && inner.r1 <= outer.r1 && inner.c1 <= outer.c1
}

#[test]
fn property_style_ops_against_the_slow_oracle() {
    let mut seed: u64 = 0x5EED_7311_0000_0002;
    let mut next = |m: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % m
    };
    let names = names_of(&[("s1", "Sheet1")], &[]);
    for round in 0..250u32 {
        let r0 = next(4) as u32;
        let r1 = r0 + next(3) as u32;
        let c0 = next(4) as u32;
        let mut c1 = c0 + next(3) as u32;
        if r1 == r0 && c1 == c0 {
            c1 = c0 + 1;
        }
        let range = CellRange { r0, c0, r1, c1 };
        let mut o_steps = Vec::new();
        let mut steps = Vec::new();
        for _ in 0..1 + next(3) {
            match next(3) {
                0 => {
                    let axis = if next(2) == 0 {
                        LineAxis::Rows
                    } else {
                        LineAxis::Cols
                    };
                    let insert = next(2) == 0;
                    let at = next(6) as u32;
                    let count = 1 + next(2) as u32;
                    steps.push(if insert {
                        ins("s1", axis, at, count)
                    } else {
                        del("s1", axis, at, count)
                    });
                    o_steps.push(OStep::Lines {
                        axis,
                        insert,
                        at,
                        count,
                    });
                }
                _ => {
                    let sr0 = next(4) as u32;
                    let sr1 = sr0 + next(2) as u32;
                    let sc0 = next(4) as u32;
                    let sc1 = sc0 + next(2) as u32;
                    let src = CellRange {
                        r0: sr0,
                        c0: sc0,
                        r1: sr1,
                        c1: sc1,
                    };
                    let dr = next(8 - (src.r1 - src.r0) as u64) as u32;
                    let dc = next(8 - (src.c1 - src.c0) as u64) as u32;
                    let dst = addr(dr, dc);
                    o_steps.push(OStep::Move { src, dst });
                    steps.push(moved("s1", src, "s1", dst));
                }
            }
        }
        let log = vec![entry(5, Some(lan()), steps)];
        // Four ops: merge (all), unmerge, band_set and cond_insert.
        for kind in 0..4 {
            let (x, is_merge) = match kind {
                0 => (merge("s1", range, "all"), true),
                1 => (unmerge("s1", range), false),
                2 => (band_set("s1", "b1", range), false),
                _ => (cond_insert("s1", None, rule_json("cf_1", range), 0), false),
            };
            let expected = oracle_style(range, &o_steps, is_merge);
            let got = rebase(vec![x.clone()], &log, &names);
            match expected {
                OExpect::Refused => match got {
                    Err(Rejected::OpRejected(_)) => {}
                    Err(other) => panic!("round {round} kind {kind}: {other:?}"),
                    Ok(got) => panic!("round {round} kind {kind}: expected refuse, got {got:?}"),
                },
                OExpect::Dropped => match got {
                    Ok(got) => {
                        assert!(got.ops.is_empty(), "round {round} kind {kind}: {got:?}");
                        assert!(!got.dropped.is_empty(), "round {round} kind {kind}");
                    }
                    Err(e) => panic!("round {round} kind {kind}: {e:?}"),
                },
                OExpect::Ops(exp) => {
                    let got = got.unwrap_or_else(|e| panic!("round {round} kind {kind}: {e:?}"));
                    assert_eq!(got.ops.len(), 1, "round {round} kind {kind}");
                    let got_range = match &got.ops[0] {
                        CellOp::Merge { range, .. }
                        | CellOp::Unmerge { range, .. }
                        | CellOp::BandSet {
                            band: Banding { range, .. },
                            ..
                        } => *range,
                        CellOp::CondInsert { rule, .. } => match &rule.target {
                            CondTarget::Cells { ranges } => ranges[0],
                            _ => panic!("cells"),
                        },
                        other => panic!("{other:?}"),
                    };
                    assert_eq!(
                        got_range, exp,
                        "round {round} kind {kind} steps {o_steps:?}"
                    );
                }
            }
        }
    }
}
