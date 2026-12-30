//! Co-editing T9 — fuzz: two people write one sheet, then one of them takes back every write of
//! theirs, newest first. What the other one wrote last stays as it was.
//!
//! Who wrote a cell last is kept apart from the code under test: a cell-by-cell map built from the
//! steps of each write. `SHEETS_FUZZ_SEED` replays one seed.

// Only the generator of the shared helpers is used here.
#[allow(dead_code)]
mod ce_common;

use std::collections::{BTreeMap, BTreeSet};

use ce_common::{rng, Rng};
use egret_sheets::coedit::dto::LineAxis;
use egret_sheets::coedit::steps::{steps_of, BandAction, CellChange, RuleAction, Step};
use egret_sheets::coedit::transform::{rebase_in, Entry, Names};
use egret_sheets::coedit::undo::{self, Undoer};
use egret_sheets::collab::dto::Person;
use egret_sheets::dto::*;
use egret_sheets::sheet::content::{Grid, GridCell, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Env, ObjectMap};
use egret_sheets::sheet::pivot_ops::Pivots;
use serde_json::{json, Value};
use uuid::Uuid;

const ROUNDS: u64 = 20_000;
const ROWS: u32 = 6;
const COLS: u32 = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Who {
    Me,
    Other,
}

fn person(who: Who) -> Person {
    Person {
        id: Uuid::from_u128(who as u128 + 1),
        name: format!("{who:?}"),
    }
}

fn undoer() -> Undoer {
    Undoer {
        author: person(Who::Me).id,
        client: Uuid::from_u128(77),
    }
}

fn op(v: Value) -> CellOp {
    serde_json::from_value(v).expect("a valid op")
}

/// One op of `who`. Every typed text is new, so a text names one write.
fn random(g: &mut Rng, who: Who, typed: &mut u32) -> CellOp {
    let r0 = g.range(0, ROWS - 1);
    let c0 = g.range(0, COLS - 1);
    let area = rng(r0, c0, g.range(r0, ROWS - 1), g.range(c0, COLS - 1));
    let mut text = || {
        *typed += 1;
        format!("{who:?}-{typed}")
    };
    let line = |g: &mut Rng, of: u32| (g.range(0, of - 1), g.range(1, 2));
    let rid = |g: &mut Rng| format!("r{}", g.below(2));
    let bid = |g: &mut Rng| format!("b{}", g.below(2));
    op(match g.below(21) {
        0 | 1 => json!({ "op": "set", "r": r0, "c": c0, "input": text() }),
        2 => json!({ "op": "set_range", "r": r0, "c": c0,
                     "inputs": [[text(), text()], [text()]] }),
        3 => json!({ "op": "set_all", "range": area, "input": text() }),
        4 => json!({ "op": "clear", "range": area, "what": "contents" }),
        5 => json!({ "op": "format", "range": area, "style": { "b": g.chance(2) } }),
        6 => {
            let (at, count) = line(g, ROWS);
            json!({ "op": "insert_rows", "at": at, "count": count })
        }
        7 => {
            let (at, count) = line(g, ROWS);
            json!({ "op": "delete_rows", "at": at, "count": count })
        }
        8 => {
            let (at, count) = line(g, COLS);
            json!({ "op": "insert_cols", "at": at, "count": count })
        }
        9 => {
            let (at, count) = line(g, COLS);
            json!({ "op": "delete_cols", "at": at, "count": count })
        }
        10 => json!({ "op": "move",
                      "src": { "tab": "s1", "range": rng(r0, c0, r0, area.c1) },
                      "dst": { "r": g.range(0, ROWS - 1), "c": g.range(0, COLS - 1) } }),
        11 => json!({ "op": "set", "r": r0, "c": c0, "input": "" }),
        12 => json!({ "op": "merge", "range": area, "mode": "all" }),
        13 => json!({ "op": "unmerge", "range": area }),
        14 => json!({ "op": "cond_insert", "at": 0, "rule": {
            "id": rid(g), "target": { "kind": "cells", "ranges": [area] },
            "when": { "kind": "number", "op": "gt", "a": "5" },
            "style": { "fill": "#ff0000" } } }),
        15 => json!({ "op": "cond_update", "rule": {
            "id": rid(g), "target": { "kind": "cells", "ranges": [area] },
            "when": { "kind": "number", "op": "gt", "a": "5" },
            "style": { "fill": "#00ff00" } } }),
        16 => json!({ "op": "cond_delete", "id": rid(g) }),
        17 => json!({ "op": "band_set", "band": {
            "id": bid(g), "range": area,
            "first": "#ffffff", "second": "#eeeeee" } }),
        18 => json!({ "op": "band_delete", "id": bid(g) }),
        19 => {
            let row = g.range(0, ROWS - 1);
            let h = if g.chance(3) { 0 } else { 20 + g.range(0, 40) };
            json!({ "op": "resize", "rows": { row.to_string(): h } })
        }
        _ => json!({ "op": "freeze", "rows": g.range(0, 2),
                     "columns": g.range(0, 1) }),
    })
}

fn tab() -> SheetTab {
    serde_json::from_value(json!({ "key": "s1", "name": "Sheet1", "kind": "sheet" }))
        .expect("a sheet")
}

/// Applies `ops`, or nothing when one of them is refused.
fn apply(grid: &mut Grid, ops: &[CellOp]) -> Option<(Vec<CellOp>, Vec<Step>)> {
    let doc = WorkbookDoc {
        schema: 2,
        tabs: vec![tab()],
        active_tab: "s1".into(),
    };
    let names = BTreeMap::from([("s1".to_string(), "Sheet1".to_string())]);
    let (data_tabs, values, footprints) = (BTreeSet::new(), BTreeMap::new(), BTreeMap::new());
    let pivots = Pivots::default();
    let env = Env {
        data_tabs: &data_tabs,
        names: &names,
        values: &values,
        max_rows: MAX_ROWS,
        footprints: &footprints,
        pivots: &pivots,
    };
    let mut objects = ObjectMap::new();
    objects.insert("s1".to_string(), Vec::new());
    let mut next = grid.clone();
    let mut grids = BTreeMap::from([("s1".to_string(), &mut next)]);
    let applied = apply_in(&mut grids, &env, "s1", ops, &mut objects).ok()?;
    let steps = steps_of(ops, &applied, &doc, &doc);
    *grid = next;
    Some((applied.inverse, steps))
}

// ── who wrote each cell last ────────────────────────────────────────────────

type Owners = BTreeMap<(u32, u32), Who>;

/// Where line `l` is after the step; `None` when it went.
fn shifted(l: u32, insert: bool, at: u32, count: u32) -> Option<u32> {
    match (insert, l) {
        (true, l) if l >= at => Some(l + count),
        (false, l) if l >= at + count => Some(l - count),
        (false, l) if l >= at => None,
        _ => Some(l),
    }
}

fn place(step: &Step, (r, c): (u32, u32)) -> Option<(u32, u32)> {
    match step {
        Step::Insert {
            axis, at, count, ..
        }
        | Step::Delete {
            axis, at, count, ..
        } => {
            let insert = matches!(step, Step::Insert { .. });
            match axis {
                LineAxis::Rows => Some((shifted(r, insert, *at, *count)?, c)),
                LineAxis::Cols => Some((r, shifted(c, insert, *at, *count)?)),
            }
        }
        _ => Some((r, c)),
    }
}

fn own(owners: &mut Owners, steps: &[Step], who: Who) {
    for step in steps {
        match step {
            Step::Insert { .. } | Step::Delete { .. } => {
                *owners = owners
                    .iter()
                    .filter_map(|(at, w)| Some((place(step, *at)?, *w)))
                    .collect();
            }
            Step::Move { src, dst, .. } => {
                let mut block = Vec::new();
                for r in src.r0..=src.r1 {
                    for c in src.c0..=src.c1 {
                        let to = (dst.r + r - src.r0, dst.c + c - src.c0);
                        block.push((to, owners.remove(&(r, c))));
                        // The place I cut from is empty by my own doing.
                        if who == Who::Me {
                            owners.insert((r, c), Who::Me);
                        }
                    }
                }
                for (to, was) in block {
                    // What was nobody's was put here by the one who cut it. A cell I carried off
                    // is mine to carry back, so nothing is claimed for it where it landed.
                    let was = if who == Who::Me {
                        Who::Me
                    } else {
                        was.unwrap_or(who)
                    };
                    owners.insert(to, was);
                }
            }
            Step::Cells { ranges, what, .. } => {
                if matches!(what, Some(CellChange::Style | CellChange::Rewrite)) {
                    continue;
                }
                for x in ranges {
                    for r in x.r0..=x.r1 {
                        for c in x.c0..=x.c1 {
                            owners.insert((r, c), who);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

// ── the oracle for non-text work ────────────────────────────────────────────

fn axis_coord((r, c): (u32, u32), axis: LineAxis) -> u32 {
    match axis {
        LineAxis::Rows => r,
        LineAxis::Cols => c,
    }
}

fn shift_cell(
    (r, c): (u32, u32),
    axis: LineAxis,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<(u32, u32)> {
    match axis {
        LineAxis::Rows => Some((shifted(r, insert, at, count)?, c)),
        LineAxis::Cols => Some((r, shifted(c, insert, at, count)?)),
    }
}

fn shift_rect_insert(r: CellRange, axis: LineAxis, at: u32, count: u32) -> Vec<CellRange> {
    let (l0, l1) = match axis {
        LineAxis::Rows => (r.r0, r.r1),
        LineAxis::Cols => (r.c0, r.c1),
    };
    let span = |a, b| match axis {
        LineAxis::Rows => CellRange { r0: a, r1: b, ..r },
        LineAxis::Cols => CellRange { c0: a, c1: b, ..r },
    };
    if at > l1 {
        vec![r]
    } else if at <= l0 {
        vec![span(l0 + count, l1 + count)]
    } else {
        vec![span(l0, at - 1), span(at + count, l1 + count)]
    }
}

fn shift_rect_delete(r: CellRange, axis: LineAxis, at: u32, count: u32) -> Option<CellRange> {
    let (l0, l1) = match axis {
        LineAxis::Rows => (r.r0, r.r1),
        LineAxis::Cols => (r.c0, r.c1),
    };
    let end = at + count;
    let n0 = if l0 >= end { l0 - count } else { l0.min(at) };
    let after = if l1 >= end {
        l1 + 1 - count
    } else {
        (l1 + 1).min(at)
    };
    (after > n0).then(|| match axis {
        LineAxis::Rows => CellRange {
            r0: n0,
            r1: after - 1,
            ..r
        },
        LineAxis::Cols => CellRange {
            c0: n0,
            c1: after - 1,
            ..r
        },
    })
}

fn shift_merge(
    r: CellRange,
    axis: LineAxis,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<CellRange> {
    let (l0, l1) = match axis {
        LineAxis::Rows => (r.r0, r.r1),
        LineAxis::Cols => (r.c0, r.c1),
    };
    let span = |a, b| match axis {
        LineAxis::Rows => CellRange { r0: a, r1: b, ..r },
        LineAxis::Cols => CellRange { c0: a, c1: b, ..r },
    };
    if insert {
        if at <= l0 {
            Some(span(l0 + count, l1 + count))
        } else if at <= l1 {
            Some(span(l0, l1 + count))
        } else {
            Some(r)
        }
    } else {
        shift_rect_delete(r, axis, at, count)
    }
}

fn band_intersects(r: &CellRange, axis: LineAxis, at: u32, count: u32) -> bool {
    let (l0, l1) = match axis {
        LineAxis::Rows => (r.r0, r.r1),
        LineAxis::Cols => (r.c0, r.c1),
    };
    l0 < at + count && l1 >= at
}

fn contains_point(r: &CellRange, (row, col): (u32, u32)) -> bool {
    row >= r.r0 && row <= r.r1 && col >= r.c0 && col <= r.c1
}

fn rects_intersect(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && a.r1 >= b.r0 && a.c0 <= b.c1 && a.c1 >= b.c0
}

type RuleRec = (Vec<CellRange>, Who, bool, i64);

#[derive(Default)]
struct NonText {
    styles: BTreeMap<(u32, u32), (Who, bool)>,
    merges: Vec<(CellRange, Who, i64)>,
    bands: BTreeMap<String, (CellRange, Who, bool, i64)>,
    rules: BTreeMap<(Option<String>, String), RuleRec>,
    sizes: BTreeMap<(LineAxis, u32), (Who, i64)>,
    frozen: Option<(Who, u32, u32, i64)>,
}

impl NonText {
    fn line(&mut self, axis: LineAxis, at: u32, count: u32, insert: bool) {
        self.styles = self
            .styles
            .iter()
            .filter_map(|(pos, v)| Some((shift_cell(*pos, axis, at, count, insert)?, *v)))
            .collect();
        let merges = std::mem::take(&mut self.merges);
        for (r, w, seq) in merges {
            if let Some(n) = shift_merge(r, axis, at, count, insert) {
                let cells = (n.r1 - n.r0 + 1) * (n.c1 - n.c0 + 1);
                if cells >= 2 {
                    self.merges.push((n, w, seq));
                }
            }
        }
        for (ranges, _, alive, _) in self.rules.values_mut() {
            *ranges = ranges
                .iter()
                .flat_map(|r| {
                    if insert {
                        shift_rect_insert(*r, axis, at, count)
                    } else {
                        shift_rect_delete(*r, axis, at, count).into_iter().collect()
                    }
                })
                .collect();
            if ranges.is_empty() {
                *alive = false;
            }
        }
        for (range, _, alive, _) in self.bands.values_mut() {
            let next = if insert {
                shift_rect_insert(*range, axis, at, count)
                    .into_iter()
                    .next()
            } else {
                shift_rect_delete(*range, axis, at, count)
            };
            match next {
                Some(n) => *range = n,
                None => *alive = false,
            }
        }
        let keys: Vec<_> = self.sizes.keys().copied().collect();
        for key in keys {
            if key.0 != axis {
                continue;
            }
            let Some(w) = self.sizes.remove(&key) else {
                continue;
            };
            if let Some(next) = shifted(key.1, insert, at, count) {
                self.sizes.insert((axis, next), w);
            }
        }
    }

    fn check_step(&self, step: &Step, base_seq: i64) -> Result<(), String> {
        match step {
            Step::Delete {
                axis, at, count, ..
            } => {
                let on_band = |pos: (u32, u32)| {
                    let l = axis_coord(pos, *axis);
                    l >= *at && l < *at + *count
                };
                if self
                    .styles
                    .iter()
                    .any(|(pos, (w, on))| *w == Who::Other && *on && on_band(*pos))
                {
                    return Err("a line with another person's style was deleted".into());
                }
                if self.merges.iter().any(|(r, w, seq)| {
                    *w == Who::Other && *seq > base_seq && band_intersects(r, *axis, *at, *count)
                }) {
                    return Err("a line through another person's merge was deleted".into());
                }
                for (ranges, w, alive, seq) in self.rules.values() {
                    if *w == Who::Other
                        && *alive
                        && *seq > base_seq
                        && ranges
                            .iter()
                            .any(|r| band_intersects(r, *axis, *at, *count))
                    {
                        return Err("a line with another person's rule was deleted".into());
                    }
                }
                for (range, w, alive, seq) in self.bands.values() {
                    if *w == Who::Other
                        && *alive
                        && *seq > base_seq
                        && band_intersects(range, *axis, *at, *count)
                    {
                        return Err("a line with another person's band was deleted".into());
                    }
                }
                for ((a, line), (w, seq)) in &self.sizes {
                    if *w == Who::Other
                        && *seq > base_seq
                        && *a == *axis
                        && *line >= *at
                        && *line < *at + *count
                    {
                        return Err("a line another person sized was deleted".into());
                    }
                }
                Ok(())
            }
            Step::Cells { ranges, what, .. } => {
                let style = matches!(what, None | Some(CellChange::Style));
                if !style {
                    return Ok(());
                }
                for r in ranges {
                    for rr in r.r0..=r.r1.min(ROWS - 1) {
                        for cc in r.c0..=r.c1.min(COLS - 1) {
                            if let Some((Who::Other, true)) = self.styles.get(&(rr, cc)) {
                                return Err(format!(
                                    "another person's style at ({rr},{cc}) was changed"
                                ));
                            }
                        }
                    }
                }
                Ok(())
            }
            Step::Unmerged { ranges, .. } => {
                for (m, w, seq) in &self.merges {
                    if *w == Who::Other
                        && *seq > base_seq
                        && ranges.iter().any(|r| rects_intersect(m, r))
                    {
                        return Err("another person's merge was unmerged".into());
                    }
                }
                Ok(())
            }
            Step::Move { src, dst, .. } => {
                let landing = CellRange {
                    r0: dst.r,
                    c0: dst.c,
                    r1: dst.r + (src.r1 - src.r0),
                    c1: dst.c + (src.c1 - src.c0),
                };
                for (pos, (w, on)) in &self.styles {
                    if *w != Who::Other || !*on {
                        continue;
                    }
                    if contains_point(&landing, *pos) && !contains_point(src, *pos) {
                        return Err(format!("another person's style at {pos:?} was moved over"));
                    }
                }
                if let Some((m, _, _)) = self.merges.iter().find(|(m, w, seq)| {
                    *w == Who::Other && *seq > base_seq && rects_intersect(m, &landing)
                }) {
                    return Err(format!("another person's merge {m:?} was moved over"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn observe(&mut self, steps: &[Step], who: Who, seq: i64) {
        for step in steps {
            match step {
                Step::Insert {
                    axis, at, count, ..
                } => self.line(*axis, *at, *count, true),
                Step::Delete {
                    axis, at, count, ..
                } => self.line(*axis, *at, *count, false),
                Step::Move { src, dst, .. } => {
                    let landing = CellRange {
                        r0: dst.r,
                        c0: dst.c,
                        r1: dst.r + (src.r1 - src.r0),
                        c1: dst.c + (src.c1 - src.c0),
                    };
                    let mut moved = Vec::new();
                    for ((r, c), v) in self.styles.iter() {
                        if contains_point(src, (*r, *c)) {
                            moved.push(((dst.r + (*r - src.r0), dst.c + (*c - src.c0)), *v));
                        }
                    }
                    self.styles.retain(|pos, _| !contains_point(src, *pos));
                    self.styles.retain(|pos, _| !contains_point(&landing, *pos));
                    for (pos, v) in moved {
                        let v = if who == Who::Me { (who, v.1) } else { v };
                        self.styles.insert(pos, v);
                    }
                    let mapped = |r: CellRange| -> CellRange {
                        CellRange {
                            r0: landing.r0 + (r.r0 - src.r0),
                            c0: landing.c0 + (r.c0 - src.c0),
                            r1: landing.r0 + (r.r1 - src.r0),
                            c1: landing.c0 + (r.c1 - src.c0),
                        }
                    };
                    let contains = |outer: &CellRange, inner: &CellRange| {
                        inner.r0 >= outer.r0
                            && inner.r1 <= outer.r1
                            && inner.c0 >= outer.c0
                            && inner.c1 <= outer.c1
                    };
                    let merges = std::mem::take(&mut self.merges);
                    for (r, w, s) in merges {
                        if contains(src, &r) {
                            self.merges.push((mapped(r), w, s));
                        } else if !rects_intersect(&r, &landing) {
                            self.merges.push((r, w, s));
                        }
                    }
                    for (range, _, alive, _) in self.bands.values_mut() {
                        if *alive && contains(src, range) {
                            *range = mapped(*range);
                        }
                    }
                    for (ranges, _, alive, _) in self.rules.values_mut() {
                        if *alive {
                            *ranges = ranges
                                .iter()
                                .map(|r| if contains(src, r) { mapped(*r) } else { *r })
                                .collect();
                        }
                    }
                }
                Step::Cells { ranges, what, .. } => {
                    if matches!(what, Some(CellChange::Text | CellChange::Rewrite)) {
                        continue;
                    }
                    for r in ranges {
                        for rr in r.r0..=r.r1.min(ROWS - 1) {
                            for cc in r.c0..=r.c1.min(COLS - 1) {
                                self.styles.insert((rr, cc), (who, true));
                            }
                        }
                    }
                }
                Step::Merged { added, removed, .. } => {
                    self.merges
                        .retain(|(m, _, _)| !removed.iter().any(|r| r == m));
                    for r in added {
                        match self.merges.iter_mut().find(|(m, _, _)| m == r) {
                            Some(existing) => {
                                // Whoever else merged it stays until the merge goes.
                                if existing.1 != Who::Other {
                                    existing.1 = who;
                                    existing.2 = seq;
                                }
                            }
                            None => self.merges.push((*r, who, seq)),
                        }
                    }
                }
                Step::Unmerged { ranges, .. } => {
                    self.merges
                        .retain(|(m, _, _)| !ranges.iter().any(|r| rects_intersect(m, r)));
                }
                Step::Band {
                    id, action, range, ..
                } => {
                    let set = *action == BandAction::Set;
                    match self.bands.get(id).copied() {
                        // Another person's band stays theirs through the writer's own steps,
                        // until it is deleted and set again.
                        Some((_, Who::Other, true, s)) if set => {
                            self.bands.insert(id.clone(), (*range, Who::Other, true, s));
                        }
                        _ => {
                            self.bands.insert(id.clone(), (*range, who, set, seq));
                        }
                    }
                }
                Step::Rule {
                    object,
                    id,
                    action,
                    ranges,
                    ..
                } => {
                    let key = (object.clone(), id.clone());
                    let alive_before = self.rules.get(&key).is_some_and(|e| e.2);
                    let kept = self.rules.get(&key).is_some_and(|e| e.1 == Who::Other);
                    let deleted = *action == RuleAction::Deleted;
                    let (w, s) = if !deleted && alive_before && kept {
                        (Who::Other, self.rules[&key].3)
                    } else {
                        (who, seq)
                    };
                    let e = self
                        .rules
                        .entry(key)
                        .or_insert_with(|| (Vec::new(), w, !deleted, s));
                    e.1 = w;
                    e.2 = !deleted;
                    e.3 = s;
                    if !ranges.is_empty() {
                        e.0 = ranges.clone();
                    }
                }
                Step::Layout {
                    rows, cols, frozen, ..
                } => {
                    for r in rows {
                        let key = (LineAxis::Rows, *r);
                        match self.sizes.get(&key).copied() {
                            Some((Who::Other, s)) => {
                                self.sizes.insert(key, (Who::Other, s));
                            }
                            _ => {
                                self.sizes.insert(key, (who, seq));
                            }
                        }
                    }
                    for c in cols {
                        let key = (LineAxis::Cols, *c);
                        match self.sizes.get(&key).copied() {
                            Some((Who::Other, s)) => {
                                self.sizes.insert(key, (Who::Other, s));
                            }
                            _ => {
                                self.sizes.insert(key, (who, seq));
                            }
                        }
                    }
                    if let Some(f) = frozen {
                        let kept = self.frozen.is_some_and(|(w, _, _, _)| w == Who::Other);
                        if !kept {
                            self.frozen = Some((who, f.rows, f.columns, seq));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn check_final(&self, grid: &Grid) -> Result<(), String> {
        for (m, w, _) in &self.merges {
            if *w == Who::Other && !grid.merges.contains(m) {
                return Err(format!("another person's merge {m:?} is gone"));
            }
        }
        for (id, (_, w, alive, _)) in &self.bands {
            if *w == Who::Other && *alive && !grid.banding.iter().any(|b| b.id == *id) {
                return Err(format!("another person's band {id} is gone"));
            }
        }
        for ((obj, id), (_, w, alive, _)) in &self.rules {
            if *w == Who::Other
                && *alive
                && obj.is_none()
                && !grid.cond_formats.iter().any(|r| r.id == *id)
            {
                return Err(format!("another person's rule {id} is gone"));
            }
        }
        Ok(())
    }
}

fn input(grid: &Grid, at: (u32, u32)) -> String {
    grid.cells
        .get(&at)
        .map(|c| c.input.clone())
        .unwrap_or_default()
}

// ── one round ───────────────────────────────────────────────────────────────

#[derive(Default)]
struct Seen {
    undone: u64,
    refused: u64,
    theirs: u64,
    late: u64,
}

struct Sheet {
    grid: Grid,
    log: Vec<Entry>,
    owners: Owners,
    non: NonText,
}

impl Sheet {
    fn push(&mut self, who: Who, steps: Vec<Step>, undoes: Vec<i64>) -> i64 {
        let seq = self.log.len() as i64 + 1;
        own(&mut self.owners, &steps, who);
        self.log.push(Entry {
            seq,
            author: Some(person(who)),
            client: Some(match who {
                Who::Me => undoer().client,
                Who::Other => Uuid::from_u128(88),
            }),
            steps,
            undoes,
        });
        seq
    }
}

fn round(seed: u64, both: bool, seen: &mut Seen) -> Result<(), String> {
    let mut g = Rng::new(seed);
    let mut sheet = Sheet {
        grid: Grid::default(),
        log: Vec::new(),
        owners: Owners::new(),
        non: NonText::default(),
    };
    for r in 0..ROWS {
        for c in 0..COLS {
            if !g.chance(3) {
                let input = format!("start-{r}-{c}");
                let cell = GridCell {
                    input,
                    style: Default::default(),
                };
                sheet.grid.cells.insert((r, c), cell);
            }
        }
    }
    let start = sheet.grid.clone();
    let names = Names::default();
    let mut typed = 0;
    let mut mine: Vec<(i64, Vec<CellOp>)> = Vec::new();
    let mut story = Vec::new();

    for _ in 0..g.range(2, 8) {
        let who = if both && g.chance(2) {
            Who::Other
        } else {
            Who::Me
        };
        let mut ops = vec![random(&mut g, who, &mut typed)];
        // Some writes were made on an older rev, so a delete splits around the other's lines.
        if both && !sheet.log.is_empty() && g.chance(4) {
            let back = g.range(1, sheet.log.len().min(3) as u32) as usize;
            let tail = &sheet.log[sheet.log.len() - back..];
            match rebase_in(ops, "s1", tail, &names) {
                Ok(moved) => ops = moved.ops,
                Err(_) => continue,
            }
            seen.late += 1;
        }
        let Some((inverse, steps)) = apply(&mut sheet.grid, &ops) else {
            continue;
        };
        story.push(format!("{who:?} {ops:?} => steps {steps:?}"));
        let next_seq = sheet.log.len() as i64 + 1;
        sheet.non.observe(&steps, who, next_seq);
        let seq = sheet.push(who, steps, Vec::new());
        if who == Who::Me {
            mine.push((seq, inverse));
        }
    }

    // What the other one wrote last, and where it is.
    let mut theirs: Vec<((u32, u32), String)> = sheet
        .owners
        .iter()
        .filter(|(_, w)| **w == Who::Other)
        .map(|(at, _)| (*at, input(&sheet.grid, *at)))
        .collect();
    seen.theirs += theirs.len() as u64;

    for (seq, inverse) in mine.into_iter().rev() {
        let tail = sheet.log[seq as usize - 1..].to_vec();
        let earlier = &sheet.log[..seq as usize - 1];
        let Ok(done) = undo::rebase(inverse, "s1", tail, earlier, &names, undoer()) else {
            seen.refused += 1;
            continue;
        };
        if done.ops.is_empty() {
            continue;
        }
        let Some((_, steps)) = apply(&mut sheet.grid, &done.ops) else {
            seen.refused += 1;
            continue;
        };
        seen.undone += 1;
        story.push(format!(
            "undo of {seq}: {:?} dropped {:?}",
            done.ops, done.dropped
        ));
        let undo_seq = sheet.log.len() as i64 + 1;
        for step in &steps {
            if let Err(e) = sheet.non.check_step(step, seq) {
                return Err(format!("{e}\n{}", story.join("\n")));
            }
            sheet
                .non
                .observe(std::slice::from_ref(step), Who::Me, undo_seq);
            let mut next = Vec::new();
            for (at, text) in theirs {
                match place(step, at) {
                    Some(at) => next.push((at, text)),
                    None if text.is_empty() => {}
                    None => return Err(format!("{text} was deleted\n{}", story.join("\n"))),
                }
            }
            theirs = next;
        }
        sheet.push(Who::Me, steps, vec![seq]);
    }

    for (at, text) in &theirs {
        let now = input(&sheet.grid, *at);
        if now != *text {
            let story = story.join("\n");
            return Err(format!("{at:?} was {text:?}, is {now:?}\n{story}"));
        }
    }
    if let Err(e) = sheet.non.check_final(&sheet.grid) {
        return Err(format!("{e}\n{}", story.join("\n")));
    }
    if !both {
        let text = |g: &Grid| -> BTreeMap<(u32, u32), String> {
            g.cells
                .iter()
                .filter(|(_, c)| !c.input.is_empty())
                .map(|(at, c)| (*at, c.input.clone()))
                .collect()
        };
        if text(&sheet.grid) != text(&start) {
            return Err(format!("not as at the start\n{}", story.join("\n")));
        }
    }
    Ok(())
}

fn run(both: bool) -> Seen {
    let one = std::env::var("SHEETS_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let seeds = one.map_or(0..ROUNDS, |s| s..s + 1);
    let mut seen = Seen::default();
    for seed in seeds {
        if let Err(e) = round(seed, both, &mut seen) {
            panic!("SHEETS_FUZZ_SEED={seed}: {e}");
        }
    }
    if one.is_none() {
        println!(
            "undone {} refused {} others' cells {} late writes {}",
            seen.undone, seen.refused, seen.theirs, seen.late
        );
    }
    seen
}

#[test]
fn undo_of_everything_by_one_person_leaves_the_others_cells() {
    let seen = run(true);
    // The run means something: most undos happen, over many cells of the other person.
    assert!(seen.undone > 10 * seen.refused);
    assert!(seen.theirs > ROUNDS && seen.late > ROUNDS / 10);
}

#[test]
fn undo_of_everything_alone_brings_the_sheet_back() {
    run(false);
}

/// The requested run: seeds 100 to 400, every step kind in play, no loss of another person's
/// non-text work.
#[test]
fn fuzz_seeds_100_to_400_leave_no_work_of_another_person_lost() {
    let mut seen = Seen::default();
    for seed in 100..=400 {
        if let Err(e) = round(seed, true, &mut seen) {
            panic!("SHEETS_FUZZ_SEED={seed}: {e}");
        }
    }
    println!(
        "seeds 100..=400: undone {} refused {} others' cells {} late {}",
        seen.undone, seen.refused, seen.theirs, seen.late
    );
}
