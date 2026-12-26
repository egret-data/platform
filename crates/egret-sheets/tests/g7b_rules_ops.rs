//! G7b B2 — ops on conditional formatting rules and alternating colours, what other ops do to
//! them, and exact undo (plan 2026-12-25-r5-sheets-g7b-format-plan.md, B2).

mod g3_common;

use std::collections::{BTreeMap, BTreeSet};

use axum::http::StatusCode;
use egret_sheets::sheet::content::{hash, Grid, GridCell, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::ops::{apply, Applied, OpFailure};
use egret_sheets::{Banding, CellOp, CellRange, CondRule, CondTarget, CondWhen};
use g3_common::*;
use serde_json::{json, Value};

// ── pure ops ─────────────────────────────────────────────────────────────────

/// Two sheet tabs, `s1` and `s2`, each named as its key.
struct Book {
    a: Grid,
    b: Grid,
}

type Hashes = ([u8; 32], [u8; 32]);

impl Book {
    fn new() -> Self {
        Self {
            a: Grid::default(),
            b: Grid::default(),
        }
    }

    fn run(&mut self, ops: &[CellOp]) -> Result<Applied, OpFailure> {
        let (mut a, mut b) = (self.a.clone(), self.b.clone());
        let mut grids = BTreeMap::from([("s1".to_string(), &mut a), ("s2".to_string(), &mut b)]);
        let done = apply(&mut grids, &BTreeSet::new(), "s1", ops)?;
        (self.a, self.b) = (a, b);
        Ok(done)
    }

    fn ok(&mut self, ops: Value) -> Applied {
        let ops: Vec<CellOp> = serde_json::from_value(ops).expect("ops parse");
        self.run(&ops).expect("the ops apply")
    }

    fn fails(&mut self, ops: Value) -> OpFailure {
        let ops: Vec<CellOp> = serde_json::from_value(ops).expect("ops parse");
        let before = self.hashes();
        let e = self.run(&ops).expect_err("the ops are refused");
        assert_eq!(self.hashes(), before);
        e
    }

    fn hashes(&self) -> Hashes {
        (hash(&self.a.to_content()), hash(&self.b.to_content()))
    }

    /// Apply `ops`, let `check` look, undo, and expect the exact content of before; then redo and
    /// undo once more.
    fn there_and_back(&mut self, ops: Value, check: impl Fn(&Book)) {
        let before = self.hashes();
        let done = self.ok(ops);
        check(self);
        let after = self.hashes();
        let undone = self.run(&done.inverse).expect("the undo applies");
        assert_eq!(self.hashes(), before, "undo: {:?}", done.inverse);
        let redone = self.run(&undone.inverse).expect("the redo applies");
        assert_eq!(self.hashes(), after, "redo");
        self.run(&redone.inverse).expect("the second undo applies");
        assert_eq!(self.hashes(), before, "second undo");
    }

    fn ids(&self) -> Vec<&str> {
        self.a.cond_formats.iter().map(|r| r.id.as_str()).collect()
    }
}

fn at(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn rule_on(id: &str, ranges: &[Value]) -> Value {
    json!({ "id": id, "target": { "kind": "cells", "ranges": ranges },
            "when": { "kind": "number", "op": "gt", "a": "5" }, "style": { "fill": "#fde2e1" } })
}

fn formula_on(id: &str, ranges: &[Value], formula: &str) -> Value {
    let mut r = rule_on(id, ranges);
    r["when"] = json!({ "kind": "formula", "formula": formula });
    r
}

fn insert(rule: Value, place: u32) -> Value {
    json!({ "op": "cond_insert", "rule": rule, "at": place })
}

fn band(id: &str, range: Value) -> Value {
    json!({ "id": id, "range": range, "first": "#ffffff", "second": "#f3f4f6" })
}

fn ranges(rule: &CondRule) -> &[CellRange] {
    match &rule.target {
        CondTarget::Cells { ranges } => ranges,
        CondTarget::Columns { .. } => panic!("a rule on cells"),
    }
}

fn formula(rule: &CondRule) -> &str {
    match &rule.when {
        CondWhen::Formula { formula } => formula,
        other => panic!("a formula rule: {other:?}"),
    }
}

/// `s1` with rules a, b, c on A1:A10, B1:B10, C1:C10.
fn three() -> Book {
    let mut b = Book::new();
    b.ok(json!([
        insert(rule_on("a", &[at(0, 0, 9, 0)]), 0),
        insert(rule_on("b", &[at(0, 1, 9, 1)]), 1),
        insert(rule_on("c", &[at(0, 2, 9, 2)]), 2),
    ]));
    b
}

/// One formula rule over `cells` on `s1`.
fn with_formula(cells: Value, f: &str) -> Book {
    let mut b = Book::new();
    b.ok(json!([insert(formula_on("f", &[cells], f), 0)]));
    b
}

fn after(cells: Value, f: &str, ops: Value) -> (Vec<CellRange>, String) {
    let mut b = with_formula(cells, f);
    let mut seen = None;
    b.there_and_back(ops.clone(), |_| {});
    b.ok(ops);
    if let Some(r) = b.a.cond_formats.first() {
        seen = Some((ranges(r).to_vec(), formula(r).to_string()));
    }
    seen.expect("the rule is still there")
}

#[test]
fn each_of_the_six_ops_undoes_to_the_exact_content() {
    let mut b = three();
    b.ok(json!([{ "op": "band_set", "band": band("x", at(0, 0, 9, 3)) }]));
    b.there_and_back(json!([insert(rule_on("n", &[at(0, 5, 1, 5)]), 1)]), |b| {
        assert_eq!(b.ids(), ["a", "n", "b", "c"]);
    });
    let mut changed = rule_on("b", &[at(20, 1, 29, 1)]);
    changed["stop"] = json!(true);
    b.there_and_back(json!([{ "op": "cond_update", "rule": changed }]), |b| {
        assert_eq!(b.ids(), ["a", "b", "c"], "an update keeps its place");
        assert!(b.a.cond_formats[1].stop);
    });
    for (id, left) in [("a", ["b", "c"]), ("b", ["a", "c"]), ("c", ["a", "b"])] {
        b.there_and_back(json!([{ "op": "cond_delete", "id": id }]), |b| {
            assert_eq!(b.ids(), left);
        });
    }
    for (id, to, order) in [
        ("a", 2, ["b", "c", "a"]),
        ("c", 0, ["c", "a", "b"]),
        ("a", 1, ["b", "a", "c"]),
        ("b", 1, ["a", "b", "c"]),
    ] {
        b.there_and_back(json!([{ "op": "cond_move", "id": id, "to": to }]), |b| {
            assert_eq!(b.ids(), order, "{id} to {to}");
        });
    }
    let mut wider = band("x", at(0, 0, 19, 3));
    wider["header"] = json!("#111827");
    b.there_and_back(json!([{ "op": "band_set", "band": wider }]), |b| {
        assert_eq!(b.a.banding.len(), 1);
        assert_eq!(b.a.banding[0].range, range(0, 0, 19, 3));
    });
    let more = json!([{ "op": "band_set", "band": band("a", at(20, 0, 29, 3)) }]);
    b.there_and_back(more, |b| assert_eq!(b.a.banding.len(), 2));
    b.there_and_back(json!([{ "op": "band_delete", "id": "x" }]), |b| {
        assert!(b.a.banding.is_empty());
    });
}

#[test]
fn a_batch_undoes_in_reverse() {
    let mut b = three();
    b.there_and_back(
        json!([
            { "op": "cond_delete", "id": "a" },
            { "op": "cond_move", "id": "c", "to": 0 },
            insert(rule_on("a", &[at(3, 3, 4, 4)]), 1),
            { "op": "insert_rows", "at": 4, "count": 2 },
            { "op": "cond_delete", "id": "b" },
        ]),
        |b| assert_eq!(b.ids(), ["c", "a"]),
    );
}

#[test]
fn the_answer_names_only_the_tabs_that_changed() {
    let mut b = three();
    let done = b.ok(json!([{ "op": "set", "r": 0, "c": 0, "input": "1" }]));
    assert!(done.cond.rule_tabs.is_empty() && done.cond.band_tabs.is_empty());
    let done = b.ok(json!([{ "op": "insert_rows", "at": 500, "count": 1 }]));
    assert!(done.cond.rule_tabs.is_empty(), "below every rule");
    let done = b.ok(json!([{ "op": "insert_rows", "at": 0, "count": 1 }]));
    assert_eq!(done.cond.rule_tabs, BTreeSet::from(["s1".to_string()]));
    assert_eq!(done.cond.rule_ops, 0, "moving a rule is not an edit of it");
    // A rule of another tab reads the moved cells: that tab is stored again too.
    b.ok(json!([{ "op": "cond_insert", "tab": "s2", "at": 0,
        "rule": formula_on("o", &[at(0, 0, 4, 0)], "=s1!$A$5>1") }]));
    let done = b.ok(json!([{ "op": "insert_rows", "tab": "s1", "at": 2, "count": 1 }]));
    assert!(done.cond.rule_tabs.contains("s2") && done.tabs.contains("s2"));
    assert_eq!(formula(&b.b.cond_formats[0]), "=s1!$A$6>1");
}

// ── lines ────────────────────────────────────────────────────────────────────

#[test]
fn insert_row_inside_a_rule_grows_it() {
    let mut b = three();
    b.there_and_back(json!([{ "op": "insert_rows", "at": 5, "count": 3 }]), |b| {
        for (c, r) in b.a.cond_formats.iter().enumerate() {
            assert_eq!(ranges(r), [range(0, c as u32, 12, c as u32)]);
        }
    });
    // Before it: it moves. Just after it: it stays.
    b.there_and_back(json!([{ "op": "insert_rows", "at": 0, "count": 1 }]), |b| {
        assert_eq!(ranges(&b.a.cond_formats[0]), [range(1, 0, 10, 0)]);
    });
    b.there_and_back(
        json!([{ "op": "insert_rows", "at": 10, "count": 1 }]),
        |b| {
            assert_eq!(ranges(&b.a.cond_formats[0]), [range(0, 0, 9, 0)]);
        },
    );
}

#[test]
fn every_range_of_a_rule_shifts() {
    let mut b = Book::new();
    let three = [at(0, 0, 9, 0), at(5, 2, 5, 2), at(20, 0, 29, 0)];
    b.ok(json!([insert(rule_on("a", &three), 0)]));
    b.there_and_back(json!([{ "op": "delete_rows", "at": 5, "count": 2 }]), |b| {
        assert_eq!(
            ranges(&b.a.cond_formats[0]),
            [range(0, 0, 7, 0), range(18, 0, 27, 0)],
            "one shrinks, one goes, one moves"
        );
    });
}

#[test]
fn a_rule_on_one_cell_is_kept_unlike_a_merge() {
    let mut b = Book::new();
    b.ok(json!([insert(rule_on("a", &[at(0, 0, 2, 0)]), 0)]));
    b.there_and_back(json!([{ "op": "delete_rows", "at": 1, "count": 2 }]), |b| {
        assert_eq!(ranges(&b.a.cond_formats[0]), [range(0, 0, 0, 0)]);
    });
}

#[test]
fn deleting_the_whole_range_removes_the_rule_and_undo_restores_it() {
    let mut b = three();
    b.ok(json!([
        { "op": "cond_update", "rule": rule_on("a", &[at(40, 0, 49, 0)]) },
        { "op": "cond_update", "rule": rule_on("c", &[at(41, 0, 42, 5)]) },
        { "op": "band_set", "band": band("x", at(39, 7, 50, 8)) },
        { "op": "band_set", "band": band("y", at(45, 0, 46, 1)) },
    ]));
    b.there_and_back(
        json!([{ "op": "delete_rows", "at": 40, "count": 10 }]),
        |b| {
            assert_eq!(b.ids(), ["b"], "the first and the last are gone");
            assert_eq!(b.a.banding.len(), 1);
            assert_eq!(b.a.banding[0].range, range(39, 7, 40, 8));
        },
    );
}

#[test]
fn a_whole_column_rule_never_blocks_an_insert_and_comes_back_whole() {
    let mut b = Book::new();
    b.ok(json!([
        insert(rule_on("a", &[at(0, 0, MAX_ROWS - 1, 0)]), 0),
        insert(rule_on("b", &[at(MAX_ROWS - 3, 1, MAX_ROWS - 1, 1)]), 1),
        insert(rule_on("c", &[at(0, 0, 0, MAX_COLS - 1)]), 2),
        { "op": "band_set", "band": band("x", at(0, 3, MAX_ROWS - 1, 4)) },
    ]));
    b.there_and_back(
        json!([{ "op": "insert_rows", "at": 10, "count": 5 }]),
        |b| {
            assert_eq!(b.ids(), ["a", "c"], "b was pushed off the sheet");
            assert_eq!(ranges(&b.a.cond_formats[0]), [range(0, 0, MAX_ROWS - 1, 0)]);
            assert_eq!(b.a.banding[0].range.r1, MAX_ROWS - 1);
        },
    );
    b.there_and_back(json!([{ "op": "insert_cols", "at": 0, "count": 2 }]), |b| {
        assert_eq!(ranges(&b.a.cond_formats[2]), [range(0, 2, 0, MAX_COLS - 1)]);
    });
}

#[test]
fn rules_follow_moved_columns() {
    let mut b = three();
    b.ok(json!([{ "op": "band_set", "band": band("x", at(0, 1, 9, 1)) }]));
    b.there_and_back(json!([{ "op": "insert_cols", "at": 1, "count": 2 }]), |b| {
        let cols: Vec<u32> = b.a.cond_formats.iter().map(|r| ranges(r)[0].c0).collect();
        assert_eq!(cols, [0, 3, 4]);
        assert_eq!(b.a.banding[0].range, range(0, 3, 9, 3));
    });
    b.there_and_back(json!([{ "op": "delete_cols", "at": 0, "count": 2 }]), |b| {
        assert_eq!(b.ids(), ["c"]);
        assert_eq!(ranges(&b.a.cond_formats[0]), [range(0, 0, 9, 0)]);
        assert!(b.a.banding.is_empty());
    });
    // Cut column B and paste it at F.
    let cut = json!([{ "op": "move", "src": { "tab": "s1", "range": at(0, 1, 9, 1) },
                       "dst": { "r": 0, "c": 5 } }]);
    b.there_and_back(cut, |b| {
        assert_eq!(ranges(&b.a.cond_formats[1]), [range(0, 5, 9, 5)]);
        assert_eq!(ranges(&b.a.cond_formats[0]), [range(0, 0, 9, 0)]);
        assert_eq!(b.a.banding[0].range, range(0, 5, 9, 5));
    });
}

// ── cut and paste ────────────────────────────────────────────────────────────

#[test]
fn only_a_range_wholly_inside_the_cut_moves() {
    let mut b = three();
    let part = json!([{ "op": "move", "src": { "tab": "s1", "range": at(0, 0, 4, 1) },
                        "dst": { "r": 0, "c": 5 } }]);
    b.there_and_back(part, |b| {
        assert_eq!(ranges(&b.a.cond_formats[0]), [range(0, 0, 9, 0)]);
    });
    let away = json!([{ "op": "move", "src": { "tab": "s1", "range": at(0, 0, 9, 1) },
                        "dst": { "r": 0, "c": 0 }, "tab": "s2" }]);
    b.there_and_back(away, |b| {
        assert_eq!(b.ids(), ["a", "b", "c"], "rules stay on their sheet");
        assert!(b.b.cond_formats.is_empty());
    });
}

#[test]
fn bands_never_overlap_after_a_cut() {
    let mut b = Book::new();
    b.ok(json!([
        { "op": "band_set", "band": band("x", at(0, 0, 1, 0)) },
        { "op": "band_set", "band": band("y", at(2, 0, 3, 0)) },
        { "op": "band_set", "band": band("z", at(4, 0, 5, 0)) },
    ]));
    // x would take y's place, y would take z's, and z stays: so nothing can move.
    let cut = json!([{ "op": "move", "src": { "tab": "s1", "range": at(0, 0, 3, 0) },
                       "dst": { "r": 2, "c": 0 } }]);
    b.there_and_back(cut, |b| {
        let at: Vec<u32> = b.a.banding.iter().map(|b| b.range.r0).collect();
        assert_eq!(at, [0, 2, 4]);
    });
    let free = json!([{ "op": "move", "src": { "tab": "s1", "range": at(2, 0, 5, 0) },
                        "dst": { "r": 4, "c": 0 } }]);
    b.there_and_back(free, |b| {
        let at: Vec<u32> = b.a.banding.iter().map(|b| b.range.r0).collect();
        assert_eq!(
            at,
            [0, 4, 6],
            "two that move together may take each other's place"
        );
    });
}

#[test]
fn copy_and_fill_do_not_copy_rules_and_clear_formats_keeps_them() {
    let mut b = three();
    b.ok(json!([{ "op": "band_set", "band": band("x", at(0, 0, 9, 2)) }]));
    let before = (b.a.cond_formats.clone(), b.a.banding.clone());
    b.ok(json!([
        { "op": "set", "r": 0, "c": 0, "input": "9" },
        { "op": "copy", "src": { "tab": "s1", "range": at(0, 0, 9, 2) }, "dst": at(20, 0, 29, 2), "mode": "all" },
        { "op": "fill", "src": at(0, 0, 0, 0), "dst": at(0, 0, 15, 0), "series": false },
        { "op": "clear", "range": at(0, 0, 9, 9), "what": "all" },
        { "op": "clear", "range": at(0, 0, 9, 9), "what": "formats" },
    ]));
    assert_eq!((b.a.cond_formats.clone(), b.a.banding.clone()), before);
}

// ── formulas of rules ────────────────────────────────────────────────────────

fn ins(at: u32, count: u32) -> Value {
    json!([{ "op": "insert_rows", "at": at, "count": count }])
}

fn del(at: u32, count: u32) -> Value {
    json!([{ "op": "delete_rows", "at": at, "count": count }])
}

#[test]
fn a_rules_formula_follows_lines() {
    let col = || at(0, 0, 99, 0);
    // Above the range: range and formula move together.
    assert_eq!(
        after(at(1, 0, 10, 0), "=$A2>B$1", ins(0, 2)),
        (vec![range(3, 0, 12, 0)], "=$A4>B$3".to_string())
    );
    // The first row goes: the formula is now written for the row that comes first.
    assert_eq!(
        after(col(), "=$A1>5", del(0, 1)),
        (vec![range(0, 0, 98, 0)], "=$A1>5".to_string())
    );
    // The absolute threshold follows its own cell.
    assert_eq!(after(col(), "=A1>$C$50", ins(20, 1)).1, "=A1>$C$51");
    assert_eq!(after(col(), "=A1>$C$50", del(20, 1)).1, "=A1>$C$49");
    assert_eq!(after(col(), "=A1>$C$50", del(49, 1)).1, "=A1>#REF!");
    // Columns the same.
    let cols = |f: &str, op: &str, at_: u32| {
        after(
            at(0, 0, 0, 20),
            f,
            json!([{ "op": op, "at": at_, "count": 1 }]),
        )
        .1
    };
    assert_eq!(cols("=A$1>5", "delete_cols", 0), "=A$1>5");
    assert_eq!(cols("=A1<>B1", "insert_cols", 1), "=A1<>B1");
    assert_eq!(cols("=A1>$M$9", "insert_cols", 3), "=A1>$N$9");
}

#[test]
fn a_rule_that_compares_neighbours_survives_an_edit_inside_it() {
    for f in ["=A1<>A2", "=A1=A3"] {
        for (what, op) in [
            ("insert", ins(1, 1)),
            ("delete", del(1, 1)),
            ("middle", ins(50, 3)),
        ] {
            assert_eq!(after(at(0, 0, 99, 0), f, op).1, f, "{what} {f}");
        }
    }
    // The same on a whole column, where the last row's neighbour is outside the sheet.
    assert_eq!(
        after(at(0, 0, MAX_ROWS - 1, 0), "=A1=A2", del(1, 1)).1,
        "=A1=A2"
    );
    // Most rows gone: those left decide.
    assert_eq!(after(at(0, 0, 99, 0), "=A1=A2", del(1, 96)).1, "=A1=A2");
}

#[test]
fn a_rule_that_loses_its_first_range_is_written_for_the_next() {
    let mut b = Book::new();
    let two = [at(0, 0, 4, 0), at(10, 2, 14, 2)];
    b.ok(json!([insert(formula_on("f", &two, "=A1>$F$20"), 0)]));
    b.there_and_back(del(0, 5), |b| {
        let r = &b.a.cond_formats[0];
        assert_eq!(ranges(r), [range(5, 2, 9, 2)]);
        assert_eq!(formula(r), "=C6>$F$15");
    });
}

#[test]
fn a_rules_formula_follows_a_cut() {
    let cut = |src: Value, r: u32, c: u32| json!([{ "op": "move", "src": { "tab": "s1", "range": src }, "dst": { "r": r, "c": c } }]);
    // The coloured cells move with what they read beside them left behind.
    assert_eq!(
        after(at(0, 1, 9, 1), "=B1>$A1", cut(at(0, 1, 9, 1), 20, 3)),
        (vec![range(20, 3, 29, 3)], "=D21>$A1".to_string())
    );
    // The threshold moves, the coloured cells stay.
    assert_eq!(
        after(at(0, 1, 9, 1), "=B1>$F$1", cut(at(0, 5, 0, 5), 3, 7)).1,
        "=B1>$H$4"
    );
    // A part of the coloured cells is cut out: the rule still reads its own cells.
    assert_eq!(
        after(at(0, 1, 9, 1), "=B1>5", cut(at(0, 1, 6, 1), 0, 5)),
        (vec![range(0, 1, 9, 1)], "=B1>5".to_string())
    );
    // Other cells are pasted over all of them: the same.
    assert_eq!(
        after(at(0, 1, 9, 1), "=B1>5", cut(at(0, 7, 9, 7), 0, 1)).1,
        "=B1>5"
    );
    // The cells go to another sheet and the rule stays: it does not read that sheet now.
    let away = json!([{ "op": "move", "tab": "s2", "src": { "tab": "s1", "range": at(0, 1, 9, 1) }, "dst": { "r": 0, "c": 0 } }]);
    assert_eq!(after(at(0, 1, 9, 1), "=B1>5", away).1, "=B1>5");
}

// ── refusals ─────────────────────────────────────────────────────────────────

fn field_of(e: OpFailure) -> (String, String) {
    match e {
        OpFailure::Input { field, reason } => (field, reason),
        other => panic!("not an input failure: {other:?}"),
    }
}

#[test]
fn places_and_ids_are_exact() {
    let mut b = three();
    for op in [
        insert(rule_on("n", &[at(0, 0, 0, 0)]), 4),
        json!({ "op": "cond_move", "id": "a", "to": 3 }),
        json!({ "op": "cond_move", "id": "zz", "to": 0 }),
        json!({ "op": "cond_delete", "id": "zz" }),
        json!({ "op": "cond_update", "rule": rule_on("zz", &[at(0, 0, 0, 0)]) }),
        json!({ "op": "band_delete", "id": "zz" }),
        json!({ "op": "cond_delete", "object": "t1", "id": "a" }),
    ] {
        let e = b.fails(json!([op.clone()]));
        assert!(
            matches!(e, OpFailure::Invalid { index: 0, .. }),
            "{op}: {e:?}"
        );
    }
    let twice = b.fails(json!([insert(rule_on("a", &[at(0, 0, 0, 0)]), 0)]));
    assert_eq!(field_of(twice).0, "ops[0].rule.id");
    // The last place is the number of rules.
    b.ok(json!([insert(rule_on("n", &[at(0, 0, 0, 0)]), 3)]));
    assert_eq!(b.ids(), ["a", "b", "c", "n"]);
}

#[test]
fn a_hundred_rules_with_one_wrong_write_nothing() {
    let ops = |bad: Option<usize>| -> Value {
        (0..100)
            .map(|i| {
                let mut r = rule_on(&format!("r{i}"), &[at(i, 0, i, 0)]);
                if bad == Some(i as usize) {
                    r["style"] = json!({});
                }
                insert(r, i)
            })
            .collect()
    };
    let mut b = Book::new();
    let (field, _) = field_of(b.fails(ops(Some(77))));
    assert_eq!(field, "ops[77].rule.style");
    assert!(b.a.cond_formats.is_empty());
    b.ok(ops(None));
    let (field, reason) = field_of(b.fails(json!([insert(rule_on("x", &[at(0, 0, 0, 0)]), 0)])));
    assert_eq!(field, "ops[0].rule");
    assert_eq!(reason, "A sheet can have up to 100 rules");
}

#[test]
fn ten_formula_rules_fit_and_an_update_cannot_add_the_eleventh() {
    let mut b = Book::new();
    for i in 0..10 {
        let r = formula_on(&format!("f{i}"), &[at(0, 0, 0, 0)], "=A1>1");
        b.ok(json!([insert(r, i)]));
    }
    b.ok(json!([insert(rule_on("n", &[at(0, 0, 0, 0)]), 0)]));
    let says = "A sheet can have up to 10 custom formula rules";
    let one = formula_on("f10", &[at(0, 0, 0, 0)], "=A1>1");
    assert_eq!(field_of(b.fails(json!([insert(one, 0)]))).1, says);
    let turned = formula_on("n", &[at(0, 0, 0, 0)], "=A1>1");
    let e = b.fails(json!([{ "op": "cond_update", "rule": turned }]));
    assert_eq!(field_of(e).1, says);
    // Another sheet has its own ten.
    let r = formula_on("f0", &[at(0, 0, 0, 0)], "=A1>1");
    b.ok(json!([{ "op": "cond_insert", "tab": "s2", "rule": r, "at": 0 }]));
}

#[test]
fn twenty_bands_fit_and_replacing_one_is_not_adding() {
    let mut b = Book::new();
    for i in 0..20 {
        let r = band(&format!("b{i}"), at(i, 0, i, 1));
        b.ok(json!([{ "op": "band_set", "band": r }]));
    }
    let e = b.fails(json!([{ "op": "band_set", "band": band("b20", at(20, 0, 20, 1)) }]));
    assert_eq!(field_of(e).0, "ops[0].band");
    b.ok(json!([{ "op": "band_set", "band": band("b7", at(30, 0, 40, 1)) }]));
    assert_eq!(b.a.banding.len(), 20);
}

#[test]
fn colours_are_stored_in_lower_case() {
    let mut b = Book::new();
    let mut r = rule_on("a", &[at(0, 0, 0, 0)]);
    r["style"] = json!({ "fill": "#FDE2E1", "color": "#ABCDEF" });
    let mut s = rule_on("s", &[at(0, 0, 0, 0)]);
    s["when"] = json!({ "kind": "scale", "min": { "kind": "min", "color": "#FF0000" },
                        "max": { "kind": "max", "color": "#00FF00" } });
    s.as_object_mut().unwrap().remove("style");
    let mut x = band("x", at(0, 0, 1, 1));
    x["header"] = json!("#AABBCC");
    b.ok(json!([insert(r, 0), insert(s, 1), { "op": "band_set", "band": x }]));
    let text = serde_json::to_string(&b.a.to_content()).unwrap();
    for c in ["#fde2e1", "#abcdef", "#ff0000", "#00ff00", "#aabbcc"] {
        assert!(text.contains(c), "{c}: {text}");
    }
}

/// A formula at the limit gets longer when rows move and a sheet is renamed; its undo must still
/// be accepted.
#[test]
fn a_formula_at_the_limit_still_undoes_after_it_grew() {
    let f = format!("=$A$9>1+LEN(\"{}\")", "x".repeat(255 - 14));
    let mut b = with_formula(at(0, 0, 9, 0), &f);
    b.ok(ins(0, 5));
    let grown = formula(&b.a.cond_formats[0]).to_string();
    assert_eq!(grown.len(), f.len() + 1);
    b.there_and_back(del(13, 1), |b| {
        assert!(formula(&b.a.cond_formats[0]).starts_with("=#REF!>1"));
    });
    b.there_and_back(json!([{ "op": "cond_delete", "id": "f" }]), |_| {});
}

/// Random edits over two sheets: each undoes to the exact content, in any order of kinds.
#[test]
fn random_edits_undo_exactly() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 33) as u32 % n
    };
    let formulas = [
        "=A1>5",
        "=$A1>B$1",
        "=A1<>A2",
        "=SUM(A1:B3)>$C$4",
        "=s2!A1=s1!$B$2",
        "=A5=A1",
    ];
    for round in 0..120 {
        let mut b = Book::new();
        for g in [&mut b.a, &mut b.b] {
            for i in 0..12 {
                let cell = GridCell {
                    input: format!("=A{}+{i}", i + 2),
                    ..GridCell::default()
                };
                g.cells.insert((i, i % 4), cell);
            }
        }
        let start = b.hashes();
        let mut undo = Vec::new();
        for step in 0..25 {
            let tab = ["s1", "s2"][next(2) as usize];
            let from = ["s1", "s2"][next(2) as usize];
            let (r, c, h, w) = (next(12), next(6), next(6), next(3));
            let cells = at(r, c, r + h, c + w);
            let op = match next(11) {
                0 => json!({ "op": "insert_rows", "tab": tab, "at": r, "count": 1 + h }),
                1 => json!({ "op": "delete_rows", "tab": tab, "at": r, "count": 1 + h }),
                2 => json!({ "op": "insert_cols", "tab": tab, "at": c, "count": 1 + w }),
                3 => json!({ "op": "delete_cols", "tab": tab, "at": c, "count": 1 + w }),
                4 | 5 => json!({ "op": "move", "tab": tab, "dst": { "r": next(12), "c": next(6) },
                    "src": { "tab": from, "range": cells } }),
                6 => {
                    json!({ "op": "band_set", "tab": tab, "band": band(&format!("b{}", next(5)), cells) })
                }
                7 => {
                    let rules = if tab == "s1" {
                        &b.a.cond_formats
                    } else {
                        &b.b.cond_formats
                    };
                    let Some(rule) = rules.first() else { continue };
                    let to = next(rules.len() as u32);
                    json!({ "op": "cond_move", "tab": tab, "id": rule.id, "to": to })
                }
                n => {
                    let two = [cells, at(next(20), next(6), 20, 6)];
                    let id = format!("r{step}");
                    let rule = if n == 8 {
                        rule_on(&id, &two)
                    } else {
                        formula_on(&id, &two, formulas[next(6) as usize])
                    };
                    json!({ "op": "cond_insert", "tab": tab, "rule": rule, "at": 0 })
                }
            };
            let before = b.hashes();
            let ops: Vec<CellOp> = serde_json::from_value(json!([op])).unwrap();
            // Refused ones (an overlap, the eleventh formula) change nothing.
            let Ok(done) = b.run(&ops) else { continue };
            let after = b.hashes();
            let back = b
                .run(&done.inverse)
                .unwrap_or_else(|e| panic!("{round}/{step} {op}: {e:?}"));
            assert_eq!(b.hashes(), before, "round {round} step {step}: {op}");
            b.run(&back.inverse).unwrap();
            assert_eq!(b.hashes(), after, "redo, round {round} step {step}: {op}");
            let clash = b.a.banding.iter().enumerate().any(|(i, x)| {
                b.a.banding[..i].iter().any(|y: &Banding| {
                    x.range.r0 <= y.range.r1
                        && y.range.r0 <= x.range.r1
                        && x.range.c0 <= y.range.c1
                        && y.range.c0 <= x.range.c1
                })
            });
            assert!(!clash, "round {round} step {step}: {op}");
            undo.push(done.inverse);
        }
        for inverse in undo.into_iter().rev() {
            b.run(&inverse).expect("the undo applies");
        }
        assert_eq!(b.hashes(), start, "round {round}");
    }
}

// ── at the route ─────────────────────────────────────────────────────────────

async fn open_as(f: &Fixture, token: &str, id: uuid::Uuid) -> Value {
    let uri = format!("/v1/ws/{}/sheets/{id}/tabs/s1/open", f.slug);
    let (s, _, b) = send(&f.app, "POST", &uri, Some(token), &[], Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

#[tokio::test]
async fn rules_are_stored_answered_opened_and_audited_as_counts() {
    let f = fixture(2).await;
    let (id, rev) = make(&f).await;
    drain_audit(&f).await;
    let secret = json!({ "id": "cf_1", "target": { "kind": "cells", "ranges": [at(0, 3, 9, 3)] },
        "when": { "kind": "number", "op": "gt", "a": "48151623" }, "style": { "fill": "#fde2e1" } });
    let x = band("b1", at(0, 0, 9, 2));
    let list = json!([insert(secret.clone(), 0), { "op": "band_set", "band": x }]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, list).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["cond_formats"],
        json!([{ "tab": "s1", "rules": [secret] }])
    );
    assert_eq!(b["banding"], json!([{ "tab": "s1", "bands": [x] }]));
    assert_eq!(b["changed"], json!([]));

    let detail = sheet_mutation(&drain_audit(&f).await, "sheet.update", id).expect("audited");
    assert_eq!(
        (&detail["cond_rules"], &detail["bandings"]),
        (&json!(1), &json!(1))
    );
    let text = detail.to_string();
    assert!(
        !text.contains("48151623") && !text.contains("fde2e1"),
        "{text}"
    );

    // A viewer sees the same list as the author.
    let sheet = &open_as(&f, &f.viewer_tok, id).await["sheet"];
    assert_eq!(sheet["cond_formats"], json!([secret]));
    assert_eq!(sheet["banding"], json!([x]));

    // An edit elsewhere names neither list; the undo of the first removes both.
    let rev = b["rev"].as_i64().unwrap();
    let set = json!([{ "op": "set", "r": 50, "c": 0, "input": "1" }]);
    let (_, plain) = post_ops(&f, &f.owner_tok, id, rev, set).await;
    assert!(plain.get("cond_formats").is_none() && plain.get("banding").is_none());
    let rev = plain["rev"].as_i64().unwrap();
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, b["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["cond_formats"], json!([{ "tab": "s1", "rules": [] }]));
    let sheet = &open_as(&f, &f.owner_tok, id).await["sheet"];
    assert!(sheet.get("cond_formats").is_none() && sheet.get("banding").is_none());
}

#[tokio::test]
async fn viewer_cannot_change_rules() {
    let f = fixture(2).await;
    let (id, rev) = make(&f).await;
    let r = rule_on("a", &[at(0, 0, 9, 0)]);
    let list =
        json!([insert(r.clone(), 0), { "op": "band_set", "band": band("x", at(0, 0, 1, 1)) }]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, list).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let rev = b["rev"].as_i64().unwrap();
    for op in [
        insert(rule_on("n", &[at(0, 0, 0, 0)]), 0),
        json!({ "op": "cond_update", "rule": r }),
        json!({ "op": "cond_delete", "id": "a" }),
        json!({ "op": "cond_move", "id": "a", "to": 0 }),
        json!({ "op": "band_set", "band": band("y", at(5, 5, 6, 6)) }),
        json!({ "op": "band_delete", "id": "x" }),
    ] {
        let (s, b) = post_ops(&f, &f.viewer_tok, id, rev, json!([op])).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{op}: {b}");
        let (s, _) = post_ops(&f, &f.outsider_tok, id, rev, json!([op])).await;
        assert_ne!(s, StatusCode::OK, "{op}");
    }
    assert_eq!(current_rev(&f, id).await, rev, "nothing was written");
}

#[tokio::test]
async fn banding_overlap_is_409() {
    let f = fixture(2).await;
    let (id, rev) = make(&f).await;
    let list = json!([
        { "op": "band_set", "band": band("x", at(0, 0, 9, 3)) },
        { "op": "band_set", "band": band("y", at(9, 3, 12, 5)) },
    ]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, list).await;
    assert_eq!(
        (s, &b["code"]),
        (StatusCode::CONFLICT, &json!("object_overlap"))
    );
    assert_eq!(
        (&b["details"]["index"], &b["details"]["object"]),
        (&json!(1), &Value::Null)
    );
    let says =
        "Cells in A1:D10 already have alternating colours. Change those or pick other cells.";
    assert_eq!(b["details"]["reason"], says);
    assert_eq!(current_rev(&f, id).await, rev, "nothing was written");
}

#[tokio::test]
async fn a_refused_rule_names_its_field() {
    let f = fixture(2).await;
    let (id, rev) = make(&f).await;
    let mut bad = rule_on("a", &[at(0, 0, 9, 0)]);
    bad["when"]["a"] = json!("lots");
    let ok = insert(rule_on("b", &[at(0, 0, 0, 0)]), 0);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, json!([ok, insert(bad, 0)])).await;
    assert_eq!(
        (s, &b["code"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_input"))
    );
    assert_eq!(b["details"]["field"], "ops[1].rule.when.a");
    assert_eq!(current_rev(&f, id).await, rev, "nothing was written");
}

fn two_sheets() -> Value {
    json!({ "schema": 1, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Plan", "kind": "sheet" },
        { "key": "s2", "name": "Rates", "kind": "sheet" }] })
}

#[tokio::test]
async fn a_renamed_sheet_updates_rule_formulas() {
    let f = fixture(2).await;
    let (s, b) = create_workbook(&f, &f.owner_tok, "Book", two_sheets()).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id: uuid::Uuid = b["id"].as_str().unwrap().parse().unwrap();
    let rev = current_rev(&f, id).await;
    let list = json!([
        insert(formula_on("f", &[at(0, 0, 9, 0)], "=A1>Rates!$B$2"), 0),
        insert(formula_on("g", &[at(0, 0, 9, 0)], "=A1=\"Rates!A1\""), 1),
    ]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, list).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    doc["tabs"][1]["name"] = json!("Tax rates");
    let rev = current_rev(&f, id).await.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let sheet = &open_as(&f, &f.owner_tok, id).await["sheet"];
    assert_eq!(
        sheet["cond_formats"][0]["when"]["formula"],
        "=A1>'Tax rates'!$B$2"
    );
    assert_eq!(
        sheet["cond_formats"][1]["when"]["formula"],
        "=A1=\"Rates!A1\""
    );
}

// ── tables ───────────────────────────────────────────────────────────────────

fn on_columns(id: &str, columns: Value) -> Value {
    json!({ "id": id, "target": { "kind": "columns", "columns": columns },
            "when": { "kind": "number", "op": "gt", "a": "5" }, "style": { "b": true } })
}

fn on_table(op: Value) -> Value {
    let mut op = op;
    op["object"] = json!("t1");
    op
}

/// A sheet with the table `t1`; its source is refused by the default engine port, which is what a
/// failed describe looks like.
async fn with_table(f: &Fixture) -> (uuid::Uuid, i64) {
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [{ "key": "s1", "name": "Sheet 1",
        "kind": "sheet", "objects": [{ "type": "table", "id": "t1", "name": "Orders",
            "anchor": { "r": 0, "c": 0 }, "size": { "rows": 15, "cols": 6 },
            "source": table_source() }] }] });
    let (s, b) = create_workbook(f, &f.owner_tok, "Book", doc).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().parse().unwrap();
    (id, current_rev(f, id).await)
}

#[tokio::test]
async fn a_tables_rules_live_in_the_table_and_undo_exactly() {
    let f = fixture(2).await;
    let (id, rev) = with_table(&f).await;
    let start = get_workbook(&f, id).await["doc"].clone();
    drain_audit(&f).await;
    let list = json!([
        on_table(insert(on_columns("a", json!(["amount"])), 0)),
        on_table(insert(on_columns("b", json!(["region", "amount"])), 1)),
        on_table(json!({ "op": "cond_move", "id": "b", "to": 0 })),
    ]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, list).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        b.get("cond_formats").is_none(),
        "the sheet's own list did not change"
    );
    let rules = &b["objects"][0]["objects"][0]["cond_formats"];
    assert_eq!(
        (&rules[0]["id"], &rules[1]["id"]),
        (&json!("b"), &json!("a"))
    );
    let detail = sheet_mutation(&drain_audit(&f).await, "sheet.update", id).expect("audited");
    assert_eq!(detail["cond_rules"], 3);
    assert!(!detail.to_string().contains("amount"), "{detail}");

    let rev = b["rev"].as_i64().unwrap();
    let (s, undone) = post_ops(&f, &f.owner_tok, id, rev, b["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{undone}");
    assert_eq!(get_workbook(&f, id).await["doc"], start);
}

#[tokio::test]
async fn rules_on_a_removed_table_go_with_it() {
    let f = fixture(2).await;
    let (id, rev) = with_table(&f).await;
    let list = json!([on_table(insert(on_columns("a", json!(["amount"])), 0))]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, list).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let with = get_workbook(&f, id).await["doc"].clone();
    assert_eq!(with["tabs"][0]["objects"][0]["cond_formats"][0]["id"], "a");
    let rev = b["rev"].as_i64().unwrap();
    let gone = json!([{ "op": "object_delete", "id": "t1" }]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, gone).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(!get_workbook(&f, id).await["doc"]
        .to_string()
        .contains("amount"));
    let rev = b["rev"].as_i64().unwrap();
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, b["inverse"].clone()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(get_workbook(&f, id).await["doc"], with);
}

/// The other two ways a table's rules come in go through the same checks.
#[tokio::test]
async fn a_table_written_as_a_whole_has_its_rules_checked() {
    let f = fixture(2).await;
    let (id, rev) = with_table(&f).await;
    let mut doc = get_workbook(&f, id).await["doc"].clone();
    let mut wrong = on_columns("a", json!(["amount"]));
    wrong["when"] = json!({ "kind": "formula", "formula": "=A1>1" });
    doc["tabs"][0]["objects"][0]["cond_formats"] = json!([on_columns("z", json!(["x"])), wrong]);
    let object = doc["tabs"][0]["objects"][0].clone();
    let (s, _, b) = put_workbook(
        &f,
        &f.owner_tok,
        id,
        Some(&rev.to_string()),
        None,
        doc.clone(),
    )
    .await;
    assert_eq!(
        (s, &b["code"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_input"))
    );
    assert_eq!(
        b["details"]["field"],
        "tabs[0].objects[0].cond_formats[1].when.kind"
    );
    let says = "Use a calculated column, then colour that column";
    assert!(b["error"].as_str().unwrap().ends_with(says), "{b}");
    let list = json!([{ "op": "object_update", "object": object }]);
    let (s, b) = post_ops(&f, &f.owner_tok, id, rev, list).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    // Two rules with one id.
    let twice = json!([on_columns("z", json!(["x"])), on_columns("z", json!(["y"]))]);
    doc["tabs"][0]["objects"][0]["cond_formats"] = twice;
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev.to_string()), None, doc).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(
        b["details"]["field"],
        "tabs[0].objects[0].cond_formats[1].id"
    );
}
