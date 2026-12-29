//! Co-editing T6 — fuzz against a slow oracle (plan 2026-12-28-r5-sheets-coedit-plan.md).
//!
//! A model server commits clients' batches (1–5 ops each) made on one base revision in random
//! order, so a batch is rebased against 0–6 committed entries. Every commit is checked against a
//! slow, separate oracle: the sheet's cells are tagged with identities, the oracle moves those
//! tags through the committed steps and reads the expected state off them, never rewriting an op's
//! coordinates with a copy of `transform.rs`'s rules. After the commits the same ops replayed on
//! the base must give the same content.
//!
//! Objects, footprints, "no text under a table", extracts, rules, bands, comments, links and sheet
//! ops all take part, and the "every tag at least 50 times" assertion counts only ops that were
//! really committed or answered.

mod ce_common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use ce_common::{random_op, rng, Rng};
use egret_sheets::coedit::dto::{LineAxis, RejectReason};
use egret_sheets::coedit::steps::{
    steps_of, BandAction, CellChange, ObjectAction, RuleAction, Step,
};
use egret_sheets::coedit::transform::{rebase_in, Entry, Names, Rejected};
use egret_sheets::collab::dto::Person;
use egret_sheets::dto::*;
use egret_sheets::extract::plan::Extracted;
use egret_sheets::extract::values::{Conversion, Input};
use egret_sheets::extract::write::{self, How};
use egret_sheets::sheet::content::{Grid, GridCell, MAX_COLS, MAX_ROWS};
use egret_sheets::sheet::merges;
use egret_sheets::sheet::ops::{apply_in, op_tab as op_tab_of, Applied, Env, ObjectMap, OpFailure};
use egret_sheets::sheet::pivot_ops::Pivots;
use egret_sheets::sheet::shift::Axis;
use egret_sheets::sheet::tab_ops::{self, DeletedTabRecord};
use uuid::Uuid;

const SEEDS: [u64; 3] = [
    0x00F0_0000_0000_0001,
    0x00F0_0000_0000_0002,
    0x00F0_0000_0000_0003,
];
const ROUNDS: u32 = 2_000;
const BASE_ROWS: u32 = 18;
const BASE_COLS: u32 = 16;

fn rounds() -> u32 {
    std::env::var("SHEETS_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(ROUNDS)
}

fn person(i: u8) -> Person {
    Person {
        id: Uuid::from_u128(u128::from(i) + 10),
        name: format!("P{i}"),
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

fn chart_object(id: &str, r: u32, c: u32, tab: &str, range: CellRange) -> SheetObject {
    serde_json::from_value(serde_json::json!({
        "type": "chart", "id": id, "name": "Chart",
        "anchor": { "r": r, "c": c },
        "px": { "w": 640, "h": 360 },
        "viz": {
            "source": { "range": { "tab": tab, "range": range, "headers": true } },
            "viz_type": "bar", "filters": [],
            "params": { "version": 2,
                "spec": { "metrics": ["sum:a"], "dimensions": ["b"], "columns": [],
                    "filters": [], "orderby": [], "row_limit": 10000,
                    "rollup_groups": [["b"], []], "temporal_units": {} },
                "settings": {} }
        }
    }))
    .expect("a chart")
}

// ── the model server ────────────────────────────────────────────────────────

#[derive(Clone, PartialEq)]
struct Model {
    grids: BTreeMap<String, Grid>,
    objects: ObjectMap,
    doc: WorkbookDoc,
    comments: BTreeMap<Uuid, (String, u32, Option<u32>)>,
    restores: BTreeMap<i64, Vec<DeletedTabRecord>>,
}

impl Model {
    fn new(g: &mut Rng) -> Self {
        let doc = WorkbookDoc {
            schema: 2,
            tabs: vec![tab("s1", "Sheet1"), tab("s2", "Sheet 2")],
            active_tab: "s1".into(),
        };
        let mut grids = BTreeMap::new();
        let mut objects = ObjectMap::new();
        for key in ["s1", "s2"] {
            let mut grid = Grid::default();
            for r in 0..6u32 {
                for c in 0..4u32 {
                    if g.chance(2) {
                        continue;
                    }
                    let tag = format!("{key}-{r}-{c}-{}", g.below(1000));
                    grid.cells.insert(
                        (r, c),
                        GridCell {
                            input: tag,
                            style: Default::default(),
                        },
                    );
                }
            }
            grids.insert(key.to_string(), grid);
            objects.insert(key.to_string(), Vec::new());
        }
        let chart = chart_object("c1", 8, 2, "s1", rng(0, 0, 1, 1));
        objects.get_mut("s1").expect("s1").push(chart);
        let mut doc = doc;
        for t in &mut doc.tabs {
            if let Some(list) = objects.get(&t.key) {
                t.objects = list.clone();
            }
        }
        grids.get_mut("s1").expect("s1").extracts.push(ExtractLink {
            id: "x1".into(),
            object: "t1".into(),
            range: rng(8, 3, 8, 3),
            header: false,
            columns: Vec::new(),
            at: chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0).expect("epoch"),
        });
        Self {
            grids,
            objects,
            doc,
            comments: BTreeMap::new(),
            restores: BTreeMap::new(),
        }
    }

    fn names(&self) -> BTreeMap<String, String> {
        self.doc
            .tabs
            .iter()
            .map(|t| (t.key.clone(), t.name.clone()))
            .collect()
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

    fn sync_objects_from_doc(&mut self) {
        for t in &self.doc.tabs {
            self.objects.insert(t.key.clone(), t.objects.clone());
        }
    }

    fn sync_doc_from_objects(&mut self) {
        for t in &mut self.doc.tabs {
            if let Some(list) = self.objects.get(&t.key) {
                t.objects = list.clone();
            }
        }
    }

    fn state(&self) -> String {
        let mut out = String::new();
        for t in &self.doc.tabs {
            out.push_str(&format!("{}:{};", t.key, t.name));
        }
        for (k, grid) in &self.grids {
            out.push_str(k);
            out.push_str(&format!("{grid:?}"));
        }
        out.push_str(&format!("{:?}", self.doc_with_objects()));
        out.push_str(&format!("{:?}", self.comments));
        out
    }

    fn apply_ops(
        &self,
        ops: &[CellOp],
        seq: i64,
    ) -> Result<(Model, Applied, Vec<Step>), OpFailure> {
        let mut next = self.clone();
        let before = next.doc_with_objects();
        if ops.iter().any(CellOp::is_sheet_op) {
            if let Some(index) = ops.iter().position(|op| !op.is_sheet_op()) {
                return Err(OpFailure::Invalid {
                    index,
                    reason: "A sheet op must be sent alone".into(),
                });
            }
            let known = BTreeSet::new();
            let old_keys: BTreeSet<String> = next.grids.keys().cloned().collect();
            let applied = tab_ops::apply(&next.doc, ops, &next.restores, &known)?;
            next.doc = applied.doc;
            let keys: BTreeSet<String> = next.doc.tabs.iter().map(|t| t.key.clone()).collect();
            for k in old_keys.difference(&keys) {
                next.grids.remove(k);
                next.objects.remove(k);
            }
            for k in keys.difference(&old_keys) {
                next.grids.entry(k.clone()).or_default();
            }
            for op in ops {
                if let CellOp::TabDuplicate { from, key, .. } = op {
                    if let Some(g) = next.grids.get(from).cloned() {
                        next.grids.insert(key.clone(), g);
                    }
                }
            }
            next.sync_objects_from_doc();
            for rec in &applied.deleted {
                next.restores.entry(seq).or_default().push(rec.clone());
            }
            let after = next.doc_with_objects();
            let steps = steps_of(ops, &Applied::default(), &before, &after);
            return Ok((next, Applied::default(), steps));
        }
        if ops.len() > 1 && ops.iter().any(CellOp::reads_source) {
            return Err(OpFailure::Invalid {
                index: ops.iter().position(CellOp::reads_source).unwrap_or(0),
                reason: "Extract must be the only change".into(),
            });
        }
        if let Some(op) = ops.first().filter(|op| op.reads_source()) {
            let names = next.names();
            let data_tabs = BTreeSet::new();
            let values = BTreeMap::new();
            let footprints = BTreeMap::new();
            let pivots = Pivots::default();
            let env = Env {
                data_tabs: &data_tabs,
                names: &names,
                values: &values,
                max_rows: MAX_ROWS,
                footprints: &footprints,
                pivots: &pivots,
            };
            let mut objects = next.objects.clone();
            let mut grids: BTreeMap<String, &mut Grid> =
                next.grids.iter_mut().map(|(k, g)| (k.clone(), g)).collect();
            let path_tab = "s1".to_string();
            let input = Input {
                text: "e".into(),
                num_fmt: None,
                how: Conversion::Exact,
            };
            let find_table = |objects: &ObjectMap, id: &str| -> Option<(String, SheetObject)> {
                for (tab, list) in objects {
                    for o in list {
                        if o.id() == id {
                            return Some((tab.clone(), o.clone()));
                        }
                    }
                }
                None
            };
            let report = ExtractReport {
                rows: 1,
                columns: 1,
                skipped: Vec::new(),
                long_numbers: 0,
                truncated: 0,
            };
            let (extracted, how) = match op {
                CellOp::Extract {
                    object,
                    at,
                    header,
                    link,
                    ..
                } => {
                    if find_table(&objects, object).is_none() {
                        return Err(OpFailure::Invalid {
                            index: 0,
                            reason: "no such table".into(),
                        });
                    }
                    let range = rng(at.r, at.c, at.r, at.c);
                    let x = Extracted::from_cells(
                        vec![(0, 0, input.clone())],
                        range,
                        vec!["a".into()],
                        report,
                        0,
                    );
                    let link = link.then(|| ExtractLink {
                        id: "x1".into(),
                        object: object.clone(),
                        range,
                        header: *header,
                        columns: vec![],
                        at: chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0).unwrap(),
                    });
                    (
                        x,
                        How {
                            link,
                            ..How::default()
                        },
                    )
                }
                CellOp::ExtractUpdate { id, .. } => {
                    let old = grids
                        .values()
                        .flat_map(|g| g.extracts.iter())
                        .find(|l| l.id == *id)
                        .cloned()
                        .ok_or_else(|| OpFailure::Invalid {
                            index: 0,
                            reason: "no such link".into(),
                        })?;
                    let x = Extracted::from_cells(
                        vec![(0, 0, input.clone())],
                        rng(old.range.r0, old.range.c0, old.range.r0, old.range.c0),
                        vec!["a".into()],
                        report,
                        0,
                    );
                    let new_link = ExtractLink {
                        id: old.id.clone(),
                        object: old.object.clone(),
                        range: x.range,
                        header: old.header,
                        columns: vec![],
                        at: chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0).unwrap(),
                    };
                    (
                        x,
                        How {
                            replaces: Some(old),
                            link: Some(new_link),
                            explode: None,
                        },
                    )
                }
                CellOp::Explode { object, .. } => {
                    let (_, obj) =
                        find_table(&objects, object).ok_or_else(|| OpFailure::Invalid {
                            index: 0,
                            reason: "no such table".into(),
                        })?;
                    let anchor = match &obj {
                        SheetObject::Table { anchor, .. } => *anchor,
                        _ => {
                            return Err(OpFailure::Invalid {
                                index: 0,
                                reason: "not a table".into(),
                            })
                        }
                    };
                    let range = rng(anchor.r, anchor.c, anchor.r, anchor.c);
                    let x = Extracted::from_cells(
                        vec![(0, 0, input.clone())],
                        range,
                        vec!["a".into()],
                        report,
                        0,
                    );
                    (
                        x,
                        How {
                            explode: Some(object.clone()),
                            ..How::default()
                        },
                    )
                }
                _ => unreachable!(),
            };
            match write::apply(&mut grids, &env, &path_tab, &extracted, &how, &mut objects) {
                Ok(applied) => {
                    drop(grids);
                    next.objects = objects;
                    next.sync_doc_from_objects();
                    let after = next.doc_with_objects();
                    let steps = steps_of(ops, &applied, &before, &after);
                    return Ok((next, applied, steps));
                }
                Err(write::Refused::Op(f)) => return Err(f),
                Err(write::Refused::Blocked(_)) => {
                    return Err(OpFailure::Invalid {
                        index: 0,
                        reason: "extract blocked".into(),
                    })
                }
            }
        }
        let names = next.names();
        let data_tabs = BTreeSet::new();
        let values = BTreeMap::new();
        let footprints = BTreeMap::new();
        let pivots = Pivots::default();
        let env = Env {
            data_tabs: &data_tabs,
            names: &names,
            values: &values,
            max_rows: MAX_ROWS,
            footprints: &footprints,
            pivots: &pivots,
        };
        let applied = {
            let mut objects = next.objects.clone();
            let mut grids: BTreeMap<String, &mut Grid> =
                next.grids.iter_mut().map(|(k, g)| (k.clone(), g)).collect();
            let applied = apply_in(&mut grids, &env, "s1", ops, &mut objects)?;
            drop(grids);
            next.objects = objects;
            applied
        };
        for op in ops {
            if let CellOp::CommentAttach { tab, items } = op {
                let t = tab.clone().unwrap_or_else(|| "s1".into());
                for it in items {
                    next.comments.insert(it.thread, (t.clone(), it.r, it.c));
                }
            }
        }
        next.sync_doc_from_objects();
        let after = next.doc_with_objects();
        let steps = steps_of(ops, &applied, &before, &after);
        Ok((next, applied, steps))
    }
}

// ── the tagged identity sheet the oracle moves ──────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LineId {
    Base(u32),
    Fresh(u64),
}

#[derive(Clone, Debug)]
struct AxisTags {
    lines: Vec<LineId>,
    gaps: Vec<u32>,
    dead: BTreeSet<u32>,
}

impl AxisTags {
    fn new(n: u32) -> Self {
        Self {
            lines: (0..n).map(LineId::Base).collect(),
            gaps: (0..=n).collect(),
            dead: BTreeSet::new(),
        }
    }

    fn pos_line(&self, id: LineId) -> Option<u32> {
        self.lines.iter().position(|l| *l == id).map(|p| p as u32)
    }

    fn gap(&self, g: u32) -> u32 {
        self.gaps.get(g as usize).copied().unwrap_or(g)
    }

    fn insert(&mut self, at: u32, count: u32, fresh: &[LineId]) {
        let at = (at as usize).min(self.lines.len());
        for (i, id) in fresh.iter().enumerate() {
            self.lines.insert((at + i).min(self.lines.len()), *id);
        }
        for g in self.gaps.iter_mut() {
            if *g >= at as u32 {
                *g += count;
            }
        }
    }

    fn delete(&mut self, at: u32, count: u32) {
        let at_u = at as usize;
        for _ in 0..count {
            if at_u < self.lines.len() {
                if let LineId::Base(r) = self.lines.remove(at_u) {
                    self.dead.insert(r);
                }
            }
        }
        for g in self.gaps.iter_mut() {
            if *g > at && *g <= at + count {
                *g = at;
            } else if *g > at + count {
                *g -= count;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CellPlace {
    tab: String,
    r: u32,
    c: u32,
}

#[derive(Clone, Debug)]
struct CellTag {
    place: Option<CellPlace>,
    text_new: bool,
}

#[derive(Clone, Debug)]
struct TabTags {
    rows: AxisTags,
    cols: AxisTags,
}

type RuleEvents = BTreeMap<(String, Option<String>), Vec<(RuleAction, u32)>>;

#[derive(Clone, Debug, Default)]
struct TagState {
    tabs: BTreeMap<String, TabTags>,
    cells: BTreeMap<(String, u32, u32), CellTag>,
    extra_cells: BTreeMap<u64, CellTag>,
    next_extra: u64,
    deleted_tabs: BTreeMap<String, bool>,
    touched: BTreeMap<String, bool>,
    moves: Vec<(String, CellRange, String, CellAddr)>,
    deleted_objects: BTreeMap<String, bool>,
    updated_objects: BTreeMap<String, bool>,
    toggled_objects: BTreeMap<String, bool>,
    toggled_keys: BTreeMap<(String, String), bool>,
    added_objects: BTreeMap<String, String>,
    own_objects: BTreeMap<String, bool>,
    rule_lens: BTreeMap<(String, Option<String>), u32>,
    rule_events: RuleEvents,
    last_rule_action: BTreeMap<(String, Option<String>, String), RuleAction>,
    last_band_action: BTreeMap<(String, String), BandAction>,
    links: BTreeMap<String, (String, bool)>,
    base_tabs: Vec<String>,
    fresh: u64,
}

impl TagState {
    fn new(model: &Model) -> Self {
        let mut tabs = BTreeMap::new();
        let mut cells = BTreeMap::new();
        let mut base_tabs = Vec::new();
        for t in &model.doc.tabs {
            if t.kind != TabKind::Sheet {
                continue;
            }
            base_tabs.push(t.key.clone());
            tabs.insert(
                t.key.clone(),
                TabTags {
                    rows: AxisTags::new(BASE_ROWS),
                    cols: AxisTags::new(BASE_COLS),
                },
            );
            for r in 0..BASE_ROWS {
                for c in 0..BASE_COLS {
                    cells.insert(
                        (t.key.clone(), r, c),
                        CellTag {
                            place: Some(CellPlace {
                                tab: t.key.clone(),
                                r,
                                c,
                            }),
                            text_new: false,
                        },
                    );
                }
            }
        }
        Self {
            tabs,
            cells,
            extra_cells: BTreeMap::new(),
            next_extra: 0,
            deleted_tabs: BTreeMap::new(),
            touched: BTreeMap::new(),
            moves: Vec::new(),
            deleted_objects: BTreeMap::new(),
            updated_objects: BTreeMap::new(),
            toggled_objects: BTreeMap::new(),
            toggled_keys: BTreeMap::new(),
            added_objects: BTreeMap::new(),
            own_objects: BTreeMap::new(),
            rule_lens: BTreeMap::new(),
            rule_events: BTreeMap::new(),
            last_rule_action: BTreeMap::new(),
            last_band_action: BTreeMap::new(),
            links: BTreeMap::new(),
            base_tabs,
            fresh: 0,
        }
    }

    fn next_fresh(&mut self) -> LineId {
        self.fresh += 1;
        LineId::Fresh(self.fresh)
    }

    fn live_tab(&self, tab: &str) -> bool {
        self.tabs.contains_key(tab)
    }

    fn is_deleted_tab(&self, tab: &str) -> bool {
        self.deleted_tabs.get(tab).copied().unwrap_or(false)
    }

    fn move_cells_line(&mut self, tab: &str, axis: Axis, at: u32, count: u32, insert: bool) {
        fn shift(tag: &mut CellTag, tab: &str, axis: Axis, at: u32, count: u32, insert: bool) {
            let mut kill = false;
            if let Some(p) = tag.place.as_mut() {
                if p.tab != tab {
                    return;
                }
                let line = match axis {
                    Axis::Rows => &mut p.r,
                    Axis::Cols => &mut p.c,
                };
                if insert {
                    if *line >= at {
                        *line += count;
                    }
                } else if *line >= at && *line < at + count {
                    kill = true;
                } else if *line >= at + count {
                    *line -= count;
                }
            }
            if kill {
                tag.place = None;
            }
        }
        for tag in self.cells.values_mut() {
            shift(tag, tab, axis, at, count, insert);
        }
        for tag in self.extra_cells.values_mut() {
            shift(tag, tab, axis, at, count, insert);
        }
    }

    fn apply_step(&mut self, step: &Step) {
        for t in step_tabs_local(step) {
            self.touched.insert(t, true);
        }
        match step {
            Step::Insert {
                tab,
                axis,
                at,
                count,
            } => {
                let axis = axis_of(*axis);
                let fresh: Vec<LineId> = (0..*count).map(|_| self.next_fresh()).collect();
                if let Some(tt) = self.tabs.get_mut(tab) {
                    match axis {
                        Axis::Rows => tt.rows.insert(*at, *count, &fresh),
                        Axis::Cols => tt.cols.insert(*at, *count, &fresh),
                    }
                }
                self.move_cells_line(tab, axis, *at, *count, true);
            }
            Step::Delete {
                tab,
                axis,
                at,
                count,
            } => {
                let axis = axis_of(*axis);
                if let Some(tt) = self.tabs.get_mut(tab) {
                    match axis {
                        Axis::Rows => tt.rows.delete(*at, *count),
                        Axis::Cols => tt.cols.delete(*at, *count),
                    }
                }
                self.move_cells_line(tab, axis, *at, *count, false);
            }
            Step::Move { from, src, to, dst } => {
                self.moves.push((from.clone(), *src, to.clone(), *dst));
                for tag in self.cells.values_mut().chain(self.extra_cells.values_mut()) {
                    if let Some(p) = &tag.place {
                        if p.tab == *from
                            && p.r >= src.r0
                            && p.r <= src.r1
                            && p.c >= src.c0
                            && p.c <= src.c1
                        {
                            let mut np = p.clone();
                            np.tab = to.clone();
                            np.r = dst.r + (p.r - src.r0);
                            np.c = dst.c + (p.c - src.c0);
                            tag.place = Some(np);
                        }
                    }
                }
                for tag in self.cells.values_mut().chain(self.extra_cells.values_mut()) {
                    if let Some(p) = &tag.place {
                        if p.tab == *to
                            && p.r >= dst.r
                            && p.r <= dst.r + (src.r1 - src.r0)
                            && p.c >= dst.c
                            && p.c <= dst.c + (src.c1 - src.c0)
                        {
                            tag.text_new = true;
                        }
                    }
                }
            }
            Step::Cells {
                tab,
                ranges,
                what,
                cleared,
            } => {
                if *what == Some(CellChange::Style) {
                    return;
                }
                let in_ranges = |p: &CellPlace| {
                    p.tab == *tab
                        && ranges
                            .iter()
                            .any(|r| p.r >= r.r0 && p.r <= r.r1 && p.c >= r.c0 && p.c <= r.c1)
                };
                for tag in self.cells.values_mut() {
                    if let Some(p) = &tag.place {
                        if in_ranges(p) {
                            tag.text_new = !*cleared;
                        }
                    }
                }
                if *cleared {
                    self.extra_cells
                        .retain(|_, tag| tag.place.as_ref().is_none_or(|p| !in_ranges(p)));
                } else {
                    for tag in self.extra_cells.values_mut() {
                        if let Some(p) = &tag.place {
                            if in_ranges(p) {
                                tag.text_new = true;
                            }
                        }
                    }
                    for r in ranges {
                        for rr in r.r0..=r.r1 {
                            for cc in r.c0..=r.c1 {
                                let has_tag = self.cells.values().any(|tag| {
                                    tag.place
                                        .as_ref()
                                        .is_some_and(|p| p.tab == *tab && p.r == rr && p.c == cc)
                                }) || self.extra_cells.values().any(|tag| {
                                    tag.place
                                        .as_ref()
                                        .is_some_and(|p| p.tab == *tab && p.r == rr && p.c == cc)
                                });
                                if !has_tag {
                                    self.next_extra += 1;
                                    let id = self.next_extra;
                                    self.extra_cells.insert(
                                        id,
                                        CellTag {
                                            place: Some(CellPlace {
                                                tab: tab.clone(),
                                                r: rr,
                                                c: cc,
                                            }),
                                            text_new: true,
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
            }
            Step::Merged { .. } | Step::Unmerged { .. } | Step::Layout { .. } => {}
            Step::Object {
                tab,
                id,
                action,
                from_tab,
                key,
                ..
            } => {
                self.touched.insert(tab.clone(), true);
                match action {
                    ObjectAction::Deleted => {
                        self.deleted_objects.insert(id.clone(), true);
                        self.added_objects.remove(id);
                    }
                    ObjectAction::Inserted => {
                        self.deleted_objects.remove(id);
                        self.updated_objects.remove(id);
                        self.toggled_objects.remove(id);
                        self.added_objects.insert(id.clone(), tab.clone());
                    }
                    ObjectAction::Updated => {
                        self.updated_objects.insert(id.clone(), true);
                        self.added_objects.insert(id.clone(), tab.clone());
                    }
                    ObjectAction::Toggled => {
                        self.toggled_objects.insert(id.clone(), true);
                        if let Some(k) = key {
                            self.toggled_keys.insert((id.clone(), k.clone()), true);
                        }
                    }
                    ObjectAction::Moved if from_tab.is_some() => {
                        self.added_objects.insert(id.clone(), tab.clone());
                    }
                    _ => {}
                }
            }
            Step::Rule {
                tab,
                object,
                id,
                action,
                at,
                len,
            } => {
                self.rule_lens.insert((tab.clone(), object.clone()), *len);
                self.rule_events
                    .entry((tab.clone(), object.clone()))
                    .or_default()
                    .push((*action, *at));
                self.last_rule_action
                    .insert((tab.clone(), object.clone(), id.clone()), *action);
            }
            Step::Band {
                tab, id, action, ..
            } => {
                self.last_band_action
                    .insert((tab.clone(), id.clone()), *action);
            }
            Step::Link {
                tab, id, action, ..
            } => match action {
                egret_sheets::coedit::steps::LinkAction::Removed => {
                    let prev_tab = self
                        .links
                        .get(id)
                        .map(|(t, _)| t.clone())
                        .unwrap_or_else(|| tab.clone());
                    self.links.insert(id.clone(), (prev_tab, false));
                }
                _ => {
                    self.links.insert(id.clone(), (tab.clone(), true));
                }
            },
            Step::Tab {
                deleted,
                restored,
                chart_own,
                chart_back,
                ..
            } => {
                if let Some(d) = deleted {
                    self.deleted_tabs.insert(d.tab.key.clone(), true);
                    for (id, t) in self.added_objects.clone() {
                        if t == d.tab.key {
                            self.added_objects.remove(&id);
                        }
                    }
                    for (id, (t, _)) in self.links.clone() {
                        if t == d.tab.key {
                            self.links.insert(id, (t, false));
                        }
                    }
                }
                if let Some(c) = chart_back {
                    self.deleted_tabs.insert(c.from_tab.clone(), true);
                }
                if let Some(r) = restored {
                    self.deleted_tabs.remove(&r.key);
                }
                if let Some(c) = chart_own {
                    self.own_objects.insert(c.id.clone(), true);
                    self.added_objects.insert(c.id.clone(), c.tab.clone());
                }
                if let Some(c) = chart_back {
                    self.own_objects.insert(c.id.clone(), false);
                    self.added_objects.insert(c.id.clone(), c.tab.clone());
                }
            }
            Step::Renamed { .. } => {}
            Step::Reset => {}
        }
    }
}

fn step_tabs_local(step: &Step) -> Vec<String> {
    let mut out = Vec::new();
    match step {
        Step::Insert { tab, .. }
        | Step::Delete { tab, .. }
        | Step::Cells { tab, .. }
        | Step::Merged { tab, .. }
        | Step::Unmerged { tab, .. }
        | Step::Layout { tab, .. }
        | Step::Rule { tab, .. }
        | Step::Band { tab, .. }
        | Step::Link { tab, .. } => out.push(tab.clone()),
        Step::Move { from, to, .. } => {
            out.push(from.clone());
            out.push(to.clone());
        }
        Step::Object { tab, from_tab, .. } => {
            out.push(tab.clone());
            if let Some(t) = from_tab {
                out.push(t.clone());
            }
        }
        Step::Tab {
            deleted,
            inserted,
            restored,
            moved,
            chart_own,
            chart_back,
        } => {
            if let Some(d) = deleted {
                out.push(d.tab.key.clone());
            }
            if let Some(t) = inserted {
                out.push(t.key.clone());
            }
            if let Some(t) = restored {
                out.push(t.key.clone());
            }
            if let Some(t) = moved {
                out.push(t.key.clone());
            }
            if let Some(c) = chart_own {
                out.push(c.from_tab.clone());
                out.push(c.tab.clone());
            }
            if let Some(c) = chart_back {
                out.push(c.from_tab.clone());
                out.push(c.tab.clone());
            }
        }
        Step::Renamed { tab, .. } => {
            if let Some(t) = tab {
                out.push(t.clone());
            }
        }
        Step::Reset => {}
    }
    out.sort();
    out.dedup();
    out
}

fn axis_of(axis: LineAxis) -> Axis {
    match axis {
        LineAxis::Rows => Axis::Rows,
        LineAxis::Cols => Axis::Cols,
    }
}

// ── the oracle: resolve base-view coordinates through moved tags ────────────

#[derive(Clone, Debug)]
struct ViewTab {
    rows: Vec<LineId>,
    cols: Vec<LineId>,
}

#[derive(Clone, Debug)]
enum Refusal {
    Op(Option<RejectReason>),
    ExtractReviewChanged,
    ExtractSourceGone,
}

struct Oracle {
    tags: TagState,
    view: BTreeMap<String, ViewTab>,
    oracle_model: Model,
    work_merges: BTreeMap<String, Vec<CellRange>>,
    batch_merges: BTreeMap<String, Vec<CellRange>>,
    ops: Vec<CellOp>,
}

impl Oracle {
    fn new(tags: &TagState, model: &Model) -> Self {
        let mut view = BTreeMap::new();
        for t in &tags.base_tabs {
            view.insert(
                t.clone(),
                ViewTab {
                    rows: (0..BASE_ROWS).map(LineId::Base).collect(),
                    cols: (0..BASE_COLS).map(LineId::Base).collect(),
                },
            );
        }
        let mut work_merges = BTreeMap::new();
        for (k, g) in &model.grids {
            work_merges.insert(k.clone(), g.merges.clone());
        }
        Self {
            tags: tags.clone(),
            view,
            oracle_model: model.clone(),
            batch_merges: work_merges.clone(),
            work_merges,
            ops: Vec::new(),
        }
    }

    fn view_tab(&self, tab: &str) -> Option<&ViewTab> {
        self.view.get(tab)
    }

    fn work_tab(&self, tab: &str) -> Option<&TabTags> {
        self.tags.tabs.get(tab)
    }

    fn map_ids(&self, tab: &str, rid: LineId, cid: LineId) -> Option<(String, u32, u32)> {
        match (rid, cid) {
            (LineId::Base(r0), LineId::Base(c0)) => self
                .tags
                .cells
                .get(&(tab.to_string(), r0, c0))
                .and_then(|t| t.place.clone())
                .map(|p| (p.tab, p.r, p.c)),
            _ => {
                let tt = self.work_tab(tab)?;
                let rp = tt.rows.pos_line(rid)?;
                let cp = tt.cols.pos_line(cid)?;
                Some((tab.to_string(), rp, cp))
            }
        }
    }

    fn map_view_cell(&self, tab: &str, r: u32, c: u32) -> Option<(String, u32, u32)> {
        let vt = self.view_tab(tab)?;
        let rid = *vt.rows.get(r as usize)?;
        let cid = *vt.cols.get(c as usize)?;
        self.map_ids(tab, rid, cid)
    }

    fn line_pos(&self, tab: &str, axis: Axis, id: LineId) -> Option<u32> {
        let tt = self.work_tab(tab)?;
        match axis {
            Axis::Rows => tt.rows.pos_line(id),
            Axis::Cols => tt.cols.pos_line(id),
        }
    }

    fn line_gap_or_pos(&self, tab: &str, axis: Axis, r: u32) -> Option<u32> {
        let vt = self.view_tab(tab)?;
        let id = *match axis {
            Axis::Rows => vt.rows.get(r as usize)?,
            Axis::Cols => vt.cols.get(r as usize)?,
        };
        match id {
            LineId::Fresh(_) => self.line_pos(tab, axis, id),
            LineId::Base(line) => {
                let tt = self.work_tab(tab)?;
                if let Some(p) = self.line_pos(tab, axis, id) {
                    Some(p)
                } else {
                    Some(match axis {
                        Axis::Rows => tt.rows.gap(line),
                        Axis::Cols => tt.cols.gap(line),
                    })
                }
            }
        }
    }

    fn hidden_in_merges(&self, tab: &str, r: u32, c: u32) -> bool {
        self.work_merges
            .get(tab)
            .is_some_and(|ms| merges::hidden_owner(ms, r, c).is_some())
    }

    fn map_rect_follow(
        &self,
        tab: &str,
        range: CellRange,
    ) -> Result<Option<(String, CellRange)>, ()> {
        let vt = self.view_tab(tab).ok_or(())?;
        let tt = self.work_tab(tab).ok_or(())?;
        let mut row_positions: Vec<u32> = Vec::new();
        for r in range.r0..=range.r1 {
            let Some(id) = vt.rows.get(r as usize) else {
                return Ok(None);
            };
            if let Some(p) = tt.rows.pos_line(*id) {
                row_positions.push(p);
            }
        }
        let mut col_positions: Vec<u32> = Vec::new();
        for c in range.c0..=range.c1 {
            let Some(id) = vt.cols.get(c as usize) else {
                return Ok(None);
            };
            if let Some(p) = tt.cols.pos_line(*id) {
                col_positions.push(p);
            }
        }
        if row_positions.is_empty() || col_positions.is_empty() {
            return Ok(None);
        }
        let line_rect = CellRange {
            r0: *row_positions.iter().min().unwrap(),
            r1: *row_positions.iter().max().unwrap(),
            c0: *col_positions.iter().min().unwrap(),
            c1: *col_positions.iter().max().unwrap(),
        };
        let mut placed: Vec<(String, u32, u32, u32, u32)> = Vec::new();
        let mut holes = false;
        for r in range.r0..=range.r1 {
            for c in range.c0..=range.c1 {
                let Some((t, nr, nc)) = self.map_view_cell(tab, r, c) else {
                    holes = true;
                    continue;
                };
                let Some(rp) = self.line_gap_or_pos(tab, Axis::Rows, r) else {
                    holes = true;
                    continue;
                };
                let Some(cp) = self.line_gap_or_pos(tab, Axis::Cols, c) else {
                    holes = true;
                    continue;
                };
                placed.push((t, nr, nc, rp, cp));
            }
        }
        if placed.is_empty() {
            return Ok(None);
        }
        let dest_tab = placed[0].0.clone();
        let (br, bc) = (placed[0].3, placed[0].4);
        let dr = i64::from(placed[0].1) - i64::from(br);
        let dc = i64::from(placed[0].2) - i64::from(bc);
        let all_same = placed.iter().all(|(t, nr, nc, rp, cp)| {
            *t == dest_tab
                && i64::from(*nr) == i64::from(*rp) + dr
                && i64::from(*nc) == i64::from(*cp) + dc
        });
        if all_same {
            let dest = CellRange {
                r0: (i64::from(line_rect.r0) + dr).max(0) as u32,
                c0: (i64::from(line_rect.c0) + dc).max(0) as u32,
                r1: (i64::from(line_rect.r1) + dr).max(0) as u32,
                c1: (i64::from(line_rect.c1) + dc).max(0) as u32,
            };
            return Ok(Some((dest_tab, dest)));
        }
        let any_moved = placed
            .iter()
            .any(|(t, nr, nc, rp, cp)| *t != tab || *nr != *rp || *nc != *cp);
        if any_moved {
            return Err(());
        }
        let unique: BTreeSet<(String, u32, u32)> = placed
            .iter()
            .map(|(t, r, c, _, _)| (t.clone(), *r, *c))
            .collect();
        let first_tab = placed[0].0.clone();
        let rs: Vec<u32> = unique
            .iter()
            .filter(|(t, _, _)| *t == first_tab)
            .map(|(_, r, _)| *r)
            .collect();
        let cs: Vec<u32> = unique
            .iter()
            .filter(|(t, _, _)| *t == first_tab)
            .map(|(_, _, c)| *c)
            .collect();
        if !rs.is_empty() && !cs.is_empty() {
            let rect = CellRange {
                r0: *rs.iter().min().unwrap(),
                r1: *rs.iter().max().unwrap(),
                c0: *cs.iter().min().unwrap(),
                c1: *cs.iter().max().unwrap(),
            };
            let area = (rect.r1 - rect.r0 + 1) as u64 * (rect.c1 - rect.c0 + 1) as u64;
            if unique.len() as u64 == area {
                return Ok(Some((first_tab, rect)));
            }
        }
        if holes {
            return Ok(Some((tab.to_string(), line_rect)));
        }
        Err(())
    }

    fn mark_move_text(&mut self, st: &str, src: CellRange, dt: &str, dst: CellRange) {
        let in_src = |p: &CellPlace| {
            p.tab == st && p.r >= src.r0 && p.r <= src.r1 && p.c >= src.c0 && p.c <= src.c1
        };
        let mut moved: BTreeSet<(u32, u32)> = BTreeSet::new();
        for tag in self.tags.cells.values_mut() {
            if let Some(p) = &tag.place {
                if in_src(p) && tag.text_new {
                    moved.insert((p.r - src.r0, p.c - src.c0));
                    tag.text_new = false;
                }
            }
        }
        let mut gone_extras = Vec::new();
        for (id, tag) in &self.tags.extra_cells {
            if let Some(p) = &tag.place {
                if in_src(p) {
                    if tag.text_new {
                        moved.insert((p.r - src.r0, p.c - src.c0));
                    }
                    gone_extras.push(*id);
                }
            }
        }
        for id in gone_extras {
            self.tags.extra_cells.remove(&id);
        }
        let in_dst = |p: &CellPlace| {
            p.tab == dt && p.r >= dst.r0 && p.r <= dst.r1 && p.c >= dst.c0 && p.c <= dst.c1
        };
        for tag in self.tags.cells.values_mut() {
            if tag.place.as_ref().is_some_and(in_dst) {
                tag.text_new = false;
            }
        }
        let gone_extras: Vec<u64> = self
            .tags
            .extra_cells
            .iter()
            .filter(|(_, tag)| tag.place.as_ref().is_some_and(in_dst))
            .map(|(id, _)| *id)
            .collect();
        for id in gone_extras {
            self.tags.extra_cells.remove(&id);
        }
        for (dr, dc) in moved {
            let (r, c) = (dst.r0 + dr, dst.c0 + dc);
            let mut found = false;
            for tag in self
                .tags
                .cells
                .values_mut()
                .chain(self.tags.extra_cells.values_mut())
            {
                if tag
                    .place
                    .as_ref()
                    .is_some_and(|p| p.tab == dt && p.r == r && p.c == c)
                {
                    tag.text_new = true;
                    found = true;
                }
            }
            if !found {
                self.tags.next_extra += 1;
                let id = self.tags.next_extra;
                self.tags.extra_cells.insert(
                    id,
                    CellTag {
                        place: Some(CellPlace {
                            tab: dt.to_string(),
                            r,
                            c,
                        }),
                        text_new: true,
                    },
                );
            }
        }
    }

    fn line_only_rect(&self, tab: &str, range: CellRange) -> Option<(String, CellRange)> {
        let vt = self.view_tab(tab)?;
        let tt = self.work_tab(tab)?;
        let mut rows = Vec::new();
        for r in range.r0..=range.r1 {
            if let Some(id) = vt.rows.get(r as usize) {
                if let Some(p) = tt.rows.pos_line(*id) {
                    rows.push(p);
                }
            }
        }
        let mut cols = Vec::new();
        for c in range.c0..=range.c1 {
            if let Some(id) = vt.cols.get(c as usize) {
                if let Some(p) = tt.cols.pos_line(*id) {
                    cols.push(p);
                }
            }
        }
        if rows.is_empty() || cols.is_empty() {
            return None;
        }
        Some((
            tab.to_string(),
            CellRange {
                r0: *rows.iter().min().unwrap(),
                r1: *rows.iter().max().unwrap(),
                c0: *cols.iter().min().unwrap(),
                c1: *cols.iter().max().unwrap(),
            },
        ))
    }

    /// A paste range (`copy`/`fill`/`move` src or dst): every base cell stays together in one
    /// rectangle of the same size; an inserted or deleted line inside refuses, a whole block move
    /// follows.
    fn map_paste_rect(&self, tab: &str, range: CellRange) -> Result<(String, CellRange), ()> {
        let vt = self.view_tab(tab).ok_or(())?;
        let h = range.r1 - range.r0 + 1;
        let w = range.c1 - range.c0 + 1;
        let mut dest_tab: Option<String> = None;
        let mut min_r = u32::MAX;
        let mut min_c = u32::MAX;
        let mut seen: BTreeSet<(String, u32, u32)> = BTreeSet::new();
        for r in range.r0..=range.r1 {
            let Some(rid) = vt.rows.get(r as usize).copied() else {
                return Err(());
            };
            if self.line_pos(tab, Axis::Rows, rid).is_none() {
                return Err(());
            }
            for c in range.c0..=range.c1 {
                let Some(cid) = vt.cols.get(c as usize).copied() else {
                    return Err(());
                };
                if self.line_pos(tab, Axis::Cols, cid).is_none() {
                    return Err(());
                }
                let Some((t, nr, nc)) = self.map_view_cell(tab, r, c) else {
                    return Err(());
                };
                match &dest_tab {
                    Some(dt) if *dt != t => return Err(()),
                    None => dest_tab = Some(t.clone()),
                    _ => {}
                }
                min_r = min_r.min(nr);
                min_c = min_c.min(nc);
                seen.insert((t, nr, nc));
            }
        }
        if dest_tab.is_none() || seen.len() != (h * w) as usize {
            return Err(());
        }
        let dtab = dest_tab.expect("set above");
        for (r, c) in (range.r0..=range.r1).flat_map(|r| (range.c0..=range.c1).map(move |c| (r, c)))
        {
            let Some((_, nr, nc)) = self.map_view_cell(tab, r, c) else {
                return Err(());
            };
            if nr != min_r + (r - range.r0) || nc != min_c + (c - range.c0) {
                return Err(());
            }
        }
        Ok((
            dtab,
            CellRange {
                r0: min_r,
                r1: min_r + h - 1,
                c0: min_c,
                c1: min_c + w - 1,
            },
        ))
    }

    fn shifted_merges(&mut self, tab: &str, axis: Axis, at: u32, count: u32, insert: bool) {
        if let Some(list) = self.work_merges.get_mut(tab) {
            let ms: Vec<CellRange> = list
                .iter()
                .filter_map(|r| merges::shift_range(r, axis, at, count, insert))
                .collect();
            *list = ms;
        }
    }

    fn do_line(&mut self, tab: &str, axis: Axis, insert: bool, at: u32, count: u32) {
        let Some(vt) = self.view.get(tab).cloned() else {
            return;
        };
        let Some(tt) = self.tags.tabs.get(tab).cloned() else {
            return;
        };
        let view_axis = match axis {
            Axis::Rows => vt.rows,
            Axis::Cols => vt.cols,
        };
        if insert {
            let head_pos = if (at as usize) < view_axis.len() {
                let id = view_axis[at as usize];
                match id {
                    LineId::Fresh(_) => self.line_pos(tab, axis, id).unwrap_or(at),
                    LineId::Base(line) => {
                        if let Some(p) = self.line_pos(tab, axis, id) {
                            p
                        } else {
                            match axis {
                                Axis::Rows => tt.rows.gap(line),
                                Axis::Cols => tt.cols.gap(line),
                            }
                        }
                    }
                }
            } else {
                match axis {
                    Axis::Rows => tt.rows.lines.len() as u32,
                    Axis::Cols => tt.cols.lines.len() as u32,
                }
            };
            let fresh: Vec<LineId> = (0..count).map(|_| self.tags.next_fresh()).collect();
            let tt = self.tags.tabs.get_mut(tab).expect("live tab");
            match axis {
                Axis::Rows => tt.rows.insert(head_pos, count, &fresh),
                Axis::Cols => tt.cols.insert(head_pos, count, &fresh),
            }
            self.tags.move_cells_line(tab, axis, head_pos, count, true);
            self.shifted_merges(tab, axis, head_pos, count, true);
            if let Some(v) = self.view.get_mut(tab) {
                let list = match axis {
                    Axis::Rows => &mut v.rows,
                    Axis::Cols => &mut v.cols,
                };
                for (i, id) in fresh.iter().enumerate() {
                    let p = (at as usize + i).min(list.len());
                    list.insert(p, *id);
                }
            }
            let op = match axis {
                Axis::Rows => CellOp::InsertRows {
                    tab: Some(tab.to_string()),
                    at: head_pos,
                    count,
                },
                Axis::Cols => CellOp::InsertCols {
                    tab: Some(tab.to_string()),
                    at: head_pos,
                    count,
                },
            };
            self.ops.push(op);
        } else {
            let mut head_positions = Vec::new();
            for i in 0..count {
                if let Some(id) = view_axis.get((at + i) as usize) {
                    if let Some(p) = self.line_pos(tab, axis, *id) {
                        head_positions.push(p);
                    }
                }
            }
            head_positions.sort_unstable();
            head_positions.dedup();
            let mut runs: Vec<(u32, u32)> = Vec::new();
            for p in head_positions {
                if let Some(last) = runs.last_mut() {
                    if last.0 + last.1 == p {
                        last.1 += 1;
                        continue;
                    }
                }
                runs.push((p, 1));
            }
            runs.sort_by_key(|r| std::cmp::Reverse(r.0));
            for (start, len) in &runs {
                let op = match axis {
                    Axis::Rows => CellOp::DeleteRows {
                        tab: Some(tab.to_string()),
                        at: *start,
                        count: *len,
                    },
                    Axis::Cols => CellOp::DeleteCols {
                        tab: Some(tab.to_string()),
                        at: *start,
                        count: *len,
                    },
                };
                self.ops.push(op);
                if let Some(tt) = self.tags.tabs.get_mut(tab) {
                    match axis {
                        Axis::Rows => tt.rows.delete(*start, *len),
                        Axis::Cols => tt.cols.delete(*start, *len),
                    }
                }
                self.tags.move_cells_line(tab, axis, *start, *len, false);
                self.shifted_merges(tab, axis, *start, *len, false);
            }
            if let Some(v) = self.view.get_mut(tab) {
                let list = match axis {
                    Axis::Rows => &mut v.rows,
                    Axis::Cols => &mut v.cols,
                };
                let lo = (at as usize).min(list.len());
                let hi = ((at + count) as usize).min(list.len());
                list.drain(lo..hi);
            }
        }
    }

    fn dead_tab_or_dropped(&self, tab: &str) -> bool {
        self.tags.is_deleted_tab(tab) || !self.tags.live_tab(tab)
    }

    fn rule_position(&self, tab: &str, object: &Option<String>, mut pos: u32) -> u32 {
        if let Some(events) = self
            .tags
            .rule_events
            .get(&(tab.to_string(), object.clone()))
        {
            for (action, at) in events {
                match action {
                    RuleAction::Inserted if *at <= pos => pos = pos.saturating_add(1),
                    RuleAction::Deleted if *at < pos => pos = pos.saturating_sub(1),
                    _ => {}
                }
            }
        }
        pos
    }

    fn dead_rule_target(&self, tab: &str, object: &Option<String>) -> bool {
        if let Some(obj) = object {
            if self.tags.deleted_objects.get(obj).copied().unwrap_or(false) {
                return true;
            }
            if let Some(t) = self.object_tab(obj) {
                return self.dead_tab_or_dropped(&t);
            }
        }
        self.dead_tab_or_dropped(tab)
    }

    fn apply_op(&mut self, op: &CellOp, index: usize) -> Result<(), Refusal> {
        let _ = index;
        match op {
            CellOp::Set { tab, r, c, input } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                if let Some((t, nr, nc)) = self.map_view_cell(&tab, *r, *c) {
                    if !(!input.is_empty() && self.hidden_in_merges(&t, nr, nc)) {
                        self.ops.push(CellOp::Set {
                            tab: Some(t),
                            r: nr,
                            c: nc,
                            input: input.clone(),
                        });
                    }
                }
                Ok(())
            }
            CellOp::SetRange {
                tab, r, c, inputs, ..
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                for (dr, row) in inputs.iter().enumerate() {
                    for (dc, input) in row.iter().enumerate() {
                        if let Some((t, nr, nc)) =
                            self.map_view_cell(&tab, *r + dr as u32, *c + dc as u32)
                        {
                            if !(!input.is_empty() && self.hidden_in_merges(&t, nr, nc)) {
                                self.ops.push(CellOp::Set {
                                    tab: Some(t),
                                    r: nr,
                                    c: nc,
                                    input: input.clone(),
                                });
                            }
                        }
                    }
                }
                Ok(())
            }
            CellOp::SetAll { tab, range, input } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                for r in range.r0..=range.r1 {
                    for c in range.c0..=range.c1 {
                        if let Some((t, nr, nc)) = self.map_view_cell(&tab, r, c) {
                            let committed_hidden = self.hidden_in_merges(&t, nr, nc);
                            let batch_hidden = self
                                .batch_merges
                                .get(&t)
                                .is_some_and(|ms| merges::hidden_owner(ms, nr, nc).is_some());
                            if !(!input.is_empty() && (committed_hidden || batch_hidden)) {
                                self.ops.push(CellOp::Set {
                                    tab: Some(t),
                                    r: nr,
                                    c: nc,
                                    input: input.clone(),
                                });
                            }
                        }
                    }
                }
                Ok(())
            }
            CellOp::Clear { tab, range, what } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                for r in range.r0..=range.r1 {
                    for c in range.c0..=range.c1 {
                        if let Some((t, nr, nc)) = self.map_view_cell(&tab, r, c) {
                            self.ops.push(CellOp::Clear {
                                tab: Some(t),
                                range: rng(nr, nc, nr, nc),
                                what: *what,
                            });
                        }
                    }
                }
                Ok(())
            }
            CellOp::Format { tab, range, style } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                for r in range.r0..=range.r1 {
                    for c in range.c0..=range.c1 {
                        if let Some((t, nr, nc)) = self.map_view_cell(&tab, r, c) {
                            self.ops.push(CellOp::Format {
                                tab: Some(t),
                                range: rng(nr, nc, nr, nc),
                                style: style.clone(),
                            });
                        }
                    }
                }
                Ok(())
            }
            CellOp::Borders {
                tab,
                range,
                preset,
                side,
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                let Some(vt) = self.view_tab(&tab).cloned() else {
                    return Ok(());
                };
                let Some(tt) = self.work_tab(&tab).cloned() else {
                    return Ok(());
                };
                let mut row_positions = Vec::new();
                for r in range.r0..=range.r1 {
                    if let Some(id) = vt.rows.get(r as usize) {
                        if let Some(p) = tt.rows.pos_line(*id) {
                            row_positions.push(p);
                        }
                    }
                }
                let mut col_positions = Vec::new();
                for c in range.c0..=range.c1 {
                    if let Some(id) = vt.cols.get(c as usize) {
                        if let Some(p) = tt.cols.pos_line(*id) {
                            col_positions.push(p);
                        }
                    }
                }
                if row_positions.is_empty() || col_positions.is_empty() {
                    return Ok(());
                }
                let mut pieces = vec![CellRange {
                    r0: *row_positions.iter().min().unwrap(),
                    r1: *row_positions.iter().max().unwrap(),
                    c0: *col_positions.iter().min().unwrap(),
                    c1: *col_positions.iter().max().unwrap(),
                }];
                let mut moved_cells: Vec<(String, u32, u32)> = Vec::new();
                for r in range.r0..=range.r1 {
                    for c in range.c0..=range.c1 {
                        let Some(rid) = vt.rows.get(r as usize).copied() else {
                            continue;
                        };
                        let Some(cid) = vt.cols.get(c as usize).copied() else {
                            continue;
                        };
                        let Some(er) = tt.rows.pos_line(rid) else {
                            continue;
                        };
                        let Some(ec) = tt.cols.pos_line(cid) else {
                            continue;
                        };
                        let Some((t, ar, ac)) = self.map_view_cell(&tab, r, c) else {
                            continue;
                        };
                        if t != tab || ar != er || ac != ec {
                            if t == tab {
                                let mut next = Vec::new();
                                for p in pieces {
                                    next.extend(rect_minus_cell(p, er, ec));
                                }
                                pieces = next;
                            }
                            moved_cells.push((t, ar, ac));
                        }
                    }
                }
                for p in pieces {
                    self.ops.push(CellOp::Borders {
                        tab: Some(tab.clone()),
                        range: p,
                        preset: *preset,
                        side: side.clone(),
                    });
                }
                let mut seen = BTreeSet::new();
                for (t, r, c) in moved_cells {
                    if seen.insert((t.clone(), r, c)) {
                        self.ops.push(CellOp::Borders {
                            tab: Some(t),
                            range: rng(r, c, r, c),
                            preset: *preset,
                            side: side.clone(),
                        });
                    }
                }
                Ok(())
            }
            CellOp::InsertRows { tab, at, count } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if !self.dead_tab_or_dropped(&tab) {
                    self.do_line(&tab, Axis::Rows, true, *at, *count);
                }
                Ok(())
            }
            CellOp::DeleteRows { tab, at, count } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if !self.dead_tab_or_dropped(&tab) {
                    self.do_line(&tab, Axis::Rows, false, *at, *count);
                }
                Ok(())
            }
            CellOp::InsertCols { tab, at, count } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if !self.dead_tab_or_dropped(&tab) {
                    self.do_line(&tab, Axis::Cols, true, *at, *count);
                }
                Ok(())
            }
            CellOp::DeleteCols { tab, at, count } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if !self.dead_tab_or_dropped(&tab) {
                    self.do_line(&tab, Axis::Cols, false, *at, *count);
                }
                Ok(())
            }
            CellOp::Copy {
                tab,
                src,
                dst,
                mode,
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) || self.tags.is_deleted_tab(&src.tab) {
                    return Err(Refusal::Op(None));
                }
                let Ok((st, srange)) = self.map_paste_rect(&src.tab, src.range) else {
                    return Err(Refusal::Op(None));
                };
                let Ok((dt, drange)) = self.map_paste_rect(&tab, *dst) else {
                    return Err(Refusal::Op(None));
                };
                self.ops.push(CellOp::Copy {
                    tab: Some(dt),
                    src: CellSource {
                        tab: st,
                        range: srange,
                    },
                    dst: drange,
                    mode: *mode,
                });
                Ok(())
            }
            CellOp::Fill {
                tab,
                src,
                dst,
                series,
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                let Ok((st, srange)) = self.map_paste_rect(&tab, *src) else {
                    return Err(Refusal::Op(None));
                };
                if st != tab {
                    return Err(Refusal::Op(None));
                }
                let Some((_, line_src)) = self.line_only_rect(&tab, *src) else {
                    return Err(Refusal::Op(None));
                };
                let Some((_, line_dst)) = self.line_only_rect(&tab, *dst) else {
                    return Err(Refusal::Op(None));
                };
                let (dr_off, dc_off) = (
                    i64::from(srange.r0) - i64::from(line_src.r0),
                    i64::from(srange.c0) - i64::from(line_src.c0),
                );
                let (h, w) = (dst.r1 - dst.r0 + 1, dst.c1 - dst.c0 + 1);
                let lines_ok =
                    line_dst.r1 - line_dst.r0 + 1 == h && line_dst.c1 - line_dst.c0 + 1 == w;
                if !lines_ok {
                    return Err(Refusal::Op(None));
                }
                let drange = match self.map_paste_rect(&tab, *dst) {
                    Ok((dt, dr)) if dt == tab => {
                        if dr_off == 0 && dc_off == 0 {
                            dr
                        } else {
                            let d_off = (
                                i64::from(dr.r0) - i64::from(line_dst.r0),
                                i64::from(dr.c0) - i64::from(line_dst.c0),
                            );
                            if d_off == (dr_off, dc_off) {
                                dr
                            } else {
                                shift_rect(dr, dr_off, dc_off)
                            }
                        }
                    }
                    _ => {
                        if dr_off == 0 && dc_off == 0 {
                            return Err(Refusal::Op(None));
                        }
                        shift_rect(line_dst, dr_off, dc_off)
                    }
                };
                self.ops.push(CellOp::Fill {
                    tab: Some(tab.clone()),
                    src: srange,
                    dst: drange,
                    series: *series,
                });
                Ok(())
            }
            CellOp::Move { tab, src, dst } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) || self.tags.is_deleted_tab(&src.tab) {
                    return Err(Refusal::Op(None));
                }
                let Ok((st, srange)) = self.map_paste_rect(&src.tab, src.range) else {
                    return Err(Refusal::Op(None));
                };
                let Some((dt, nr, nc)) = self.map_view_cell(&tab, dst.r, dst.c) else {
                    return Err(Refusal::Op(None));
                };
                self.ops.push(CellOp::Move {
                    tab: Some(dt.clone()),
                    src: CellSource {
                        tab: st.clone(),
                        range: srange,
                    },
                    dst: CellAddr { r: nr, c: nc },
                });
                let h = srange.r1 - srange.r0 + 1;
                let w = srange.c1 - srange.c0 + 1;
                self.mark_move_text(&st, srange, &dt, rng(nr, nc, nr + h - 1, nc + w - 1));
                Ok(())
            }
            CellOp::Resize { tab, rows, cols } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                let map = |m: &Option<BTreeMap<String, u32>>,
                           axis: Axis|
                 -> Option<BTreeMap<String, u32>> {
                    let m = m.as_ref()?;
                    let vt = self.view_tab(&tab)?;
                    let mut out = BTreeMap::new();
                    for (k, v) in m {
                        if let Ok(i) = k.parse::<u32>() {
                            let id = *match axis {
                                Axis::Rows => vt.rows.get(i as usize)?,
                                Axis::Cols => vt.cols.get(i as usize)?,
                            };
                            if let Some(p) = self.line_pos(&tab, axis, id) {
                                out.insert(p.to_string(), *v);
                            }
                        }
                    }
                    if out.is_empty() {
                        None
                    } else {
                        Some(out)
                    }
                };
                let r = map(rows, Axis::Rows);
                let c = map(cols, Axis::Cols);
                if r.is_some() || c.is_some() {
                    self.ops.push(CellOp::Resize {
                        tab: Some(tab),
                        cols: c,
                        rows: r,
                    });
                }
                Ok(())
            }
            CellOp::Freeze { tab, rows, columns } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                self.ops.push(CellOp::Freeze {
                    tab: Some(tab),
                    rows: *rows,
                    columns: *columns,
                });
                Ok(())
            }
            CellOp::Merge { tab, range, mode } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                let (new_tab, new_range) = match self.map_rect_follow(&tab, *range) {
                    Ok(Some(v)) => v,
                    Ok(None) => return Ok(()),
                    Err(()) => return Err(Refusal::Op(None)),
                };
                let areas = merges::areas(&new_range, *mode);
                if areas.is_empty() {
                    return Ok(());
                }
                let known = self.work_merges.get(&new_tab).cloned().unwrap_or_default();
                if areas.iter().all(|a| known.iter().any(|k| k == a)) {
                    return Ok(());
                }
                if areas
                    .iter()
                    .any(|a| known.iter().any(|k| merges::intersects(k, a) && k != a))
                {
                    return Err(Refusal::Op(None));
                }
                let mut hidden = Vec::new();
                for a in &areas {
                    if a.r1 > a.r0 {
                        hidden.push(CellRange {
                            r0: a.r0 + 1,
                            r1: a.r1,
                            c0: a.c0,
                            c1: a.c1,
                        });
                    }
                    if a.c1 > a.c0 {
                        hidden.push(CellRange {
                            r0: a.r0,
                            r1: a.r0,
                            c0: a.c0 + 1,
                            c1: a.c1,
                        });
                    }
                }
                let text_hidden = self
                    .tags
                    .cells
                    .values()
                    .chain(self.tags.extra_cells.values())
                    .any(|tag| {
                        tag.text_new
                            && tag.place.as_ref().is_some_and(|p| {
                                p.tab == new_tab
                                    && hidden.iter().any(|h| {
                                        p.r >= h.r0 && p.r <= h.r1 && p.c >= h.c0 && p.c <= h.c1
                                    })
                            })
                    });
                if text_hidden {
                    return Err(Refusal::Op(Some(RejectReason::TextWouldBeHidden)));
                }
                self.ops.push(CellOp::Merge {
                    tab: Some(new_tab.clone()),
                    range: new_range,
                    mode: *mode,
                });
                self.batch_merges.entry(new_tab).or_default().extend(areas);
                Ok(())
            }
            CellOp::Unmerge { tab, range } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                let (new_tab, new_range) = match self.map_rect_follow(&tab, *range) {
                    Ok(Some(v)) => v,
                    Ok(None) => return Ok(()),
                    Err(()) => match self.line_only_rect(&tab, *range) {
                        Some(v) => v,
                        None => return Ok(()),
                    },
                };
                self.ops.push(CellOp::Unmerge {
                    tab: Some(new_tab.clone()),
                    range: new_range,
                });
                if let Some(ms) = self.batch_merges.get_mut(&new_tab) {
                    ms.retain(|m| !merges::intersects(m, &new_range));
                }
                Ok(())
            }
            CellOp::CommentAttach { tab, items } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                let mut out = Vec::new();
                for it in items {
                    let mapped = if let Some(c) = it.c {
                        self.map_view_cell(&tab, it.r, c)
                    } else {
                        self.line_gap_or_pos(&tab, Axis::Rows, it.r)
                            .map(|r| (tab.clone(), r, 0))
                    };
                    if let Some((t, mut r, mut c)) = mapped {
                        if let Some(ms) = self.work_merges.get(&t) {
                            if let Some(owner) = merges::hidden_owner(ms, r, c) {
                                r = owner.r0;
                                c = owner.c0;
                            }
                        }
                        out.push(CommentAttachItem {
                            thread: it.thread,
                            r,
                            c: it.c.map(|_| c),
                        });
                    }
                }
                if !out.is_empty() {
                    self.ops.push(CellOp::CommentAttach {
                        tab: Some(tab),
                        items: out,
                    });
                }
                Ok(())
            }
            CellOp::ObjectInsert {
                tab,
                object,
                auto_cols,
                blocked,
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                let at = object_anchor(object).unwrap_or(Anchor { r: 0, c: 0 });
                let kind = object_kind(object);
                let Some((nt, nr, nc)) = self.map_anchor(&tab, at, kind)? else {
                    return Ok(());
                };
                let mut object = object.clone();
                set_anchor(&mut object, Anchor { r: nr, c: nc });
                self.ops.push(CellOp::ObjectInsert {
                    tab: Some(nt),
                    object,
                    auto_cols: *auto_cols,
                    blocked: *blocked,
                });
                Ok(())
            }
            CellOp::ObjectMove {
                tab,
                id,
                anchor,
                to_tab,
                blocked,
                index: place,
                home,
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                let cur_tab = self.object_tab(id).unwrap_or(tab);
                if self.tags.deleted_objects.get(id).copied().unwrap_or(false)
                    || self.dead_tab_or_dropped(&cur_tab)
                {
                    return Ok(());
                }
                let target = to_tab.clone().unwrap_or_else(|| cur_tab.clone());
                if self.dead_tab_or_dropped(&target) {
                    return Ok(());
                }
                let kind = self.object_kind(id).unwrap_or(ObjKind::Table);
                let Some((nt, nr, nc)) = self.map_anchor(&target, *anchor, kind)? else {
                    return Ok(());
                };
                let mut new_home = home.clone();
                if let Some(h) = new_home.as_mut() {
                    if self.dead_tab_or_dropped(&h.tab) {
                        return Err(Refusal::Op(None));
                    }
                    match self.map_anchor(&h.tab, h.anchor, ObjKind::Chart)? {
                        Some((_, r, c)) => h.anchor = Anchor { r, c },
                        None => return Err(Refusal::Op(None)),
                    }
                }
                self.ops.push(CellOp::ObjectMove {
                    tab: Some(nt),
                    id: id.clone(),
                    anchor: Anchor { r: nr, c: nc },
                    to_tab: to_tab.clone(),
                    blocked: *blocked,
                    index: *place,
                    home: new_home,
                });
                Ok(())
            }
            CellOp::ObjectResize { tab, id, size, px } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                let cur_tab = self.object_tab(id).unwrap_or(tab);
                if self.tags.deleted_objects.get(id).copied().unwrap_or(false)
                    || self.dead_tab_or_dropped(&cur_tab)
                {
                    return Ok(());
                }
                self.ops.push(CellOp::ObjectResize {
                    tab: Some(cur_tab),
                    id: id.clone(),
                    size: *size,
                    px: *px,
                });
                Ok(())
            }
            CellOp::ObjectOrder { tab, id, index } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                let cur_tab = self.object_tab(id).unwrap_or(tab);
                if self.tags.deleted_objects.get(id).copied().unwrap_or(false)
                    || self.dead_tab_or_dropped(&cur_tab)
                {
                    return Ok(());
                }
                self.ops.push(CellOp::ObjectOrder {
                    tab: Some(cur_tab),
                    id: id.clone(),
                    index: *index,
                });
                Ok(())
            }
            CellOp::ObjectDelete { tab, id } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                let cur_tab = self.object_tab(id).unwrap_or(tab);
                if self.tags.deleted_objects.get(id).copied().unwrap_or(false)
                    || self.dead_tab_or_dropped(&cur_tab)
                {
                    return Ok(());
                }
                self.ops.push(CellOp::ObjectDelete {
                    tab: Some(cur_tab),
                    id: id.clone(),
                });
                Ok(())
            }
            CellOp::ObjectUpdate { tab, object } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                let id = object.id().to_string();
                if self.tags.deleted_objects.get(&id).copied().unwrap_or(false) {
                    return Ok(());
                }
                if self.tags.updated_objects.get(&id).copied().unwrap_or(false)
                    || self.tags.toggled_objects.get(&id).copied().unwrap_or(false)
                {
                    return Err(Refusal::Op(None));
                }
                let cur_tab = self.object_tab(&id).unwrap_or(tab);
                if self.dead_tab_or_dropped(&cur_tab) {
                    return Ok(());
                }
                let mut new_object = object.clone();
                if let Some(at) = self.object_anchor(&id) {
                    set_anchor(&mut new_object, at);
                }
                if let (SheetObject::Table { size, .. }, Some(s)) =
                    (&mut new_object, self.object_size(&id))
                {
                    *size = s;
                }
                self.ops.push(CellOp::ObjectUpdate {
                    tab: Some(cur_tab),
                    object: new_object,
                });
                Ok(())
            }
            CellOp::PivotToggle { tab, id, at, key } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                let cur_tab = self.object_tab(id).unwrap_or(tab);
                if self.tags.deleted_objects.get(id).copied().unwrap_or(false)
                    || self.dead_tab_or_dropped(&cur_tab)
                {
                    return Ok(());
                }
                if let Some(k) = key {
                    if self
                        .tags
                        .toggled_keys
                        .get(&(id.clone(), k.clone()))
                        .copied()
                        .unwrap_or(false)
                    {
                        return Ok(());
                    }
                }
                if key.is_none()
                    && (self.tags.updated_objects.get(id).copied().unwrap_or(false)
                        || self.tags.toggled_objects.get(id).copied().unwrap_or(false))
                {
                    return Ok(());
                }
                self.ops.push(CellOp::PivotToggle {
                    tab: Some(cur_tab),
                    id: id.clone(),
                    at: *at,
                    key: key.clone(),
                });
                Ok(())
            }
            CellOp::CondInsert {
                tab,
                object,
                rule,
                at,
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_rule_target(&tab, object) {
                    return Ok(());
                }
                let Some((cur_tab, rule)) = self.map_rule(tab, object.clone(), rule)? else {
                    return Ok(());
                };
                let len = self
                    .tags
                    .rule_lens
                    .get(&(cur_tab.clone(), object.clone()))
                    .copied();
                let place = self.rule_position(&cur_tab, object, *at);
                let place = len.map_or(place, |l| place.min(l));
                self.ops.push(CellOp::CondInsert {
                    tab: Some(cur_tab),
                    object: object.clone(),
                    rule,
                    at: place,
                });
                Ok(())
            }
            CellOp::CondUpdate { tab, object, rule } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_rule_target(&tab, object) {
                    return Ok(());
                }
                if self
                    .tags
                    .last_rule_action
                    .get(&(tab.clone(), object.clone(), rule.id.clone()))
                    .is_some_and(|a| *a == RuleAction::Deleted)
                {
                    return Ok(());
                }
                if self
                    .tags
                    .last_rule_action
                    .get(&(tab.clone(), object.clone(), rule.id.clone()))
                    .is_some_and(|a| *a == RuleAction::Updated)
                {
                    return Err(Refusal::Op(None));
                }
                let Some((cur_tab, rule)) = self.map_rule(tab, object.clone(), rule)? else {
                    return Ok(());
                };
                self.ops.push(CellOp::CondUpdate {
                    tab: Some(cur_tab),
                    object: object.clone(),
                    rule,
                });
                Ok(())
            }
            CellOp::CondDelete { tab, object, id } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_rule_target(&tab, object) {
                    return Ok(());
                }
                if self
                    .tags
                    .last_rule_action
                    .get(&(tab.clone(), object.clone(), id.clone()))
                    .is_some_and(|a| *a == RuleAction::Deleted)
                {
                    return Ok(());
                }
                let cur_tab = self.rule_tab(&tab, object.as_deref());
                self.ops.push(CellOp::CondDelete {
                    tab: Some(cur_tab),
                    object: object.clone(),
                    id: id.clone(),
                });
                Ok(())
            }
            CellOp::CondMove {
                tab,
                object,
                id,
                to,
            } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_rule_target(&tab, object) {
                    return Ok(());
                }
                if self
                    .tags
                    .last_rule_action
                    .get(&(tab.clone(), object.clone(), id.clone()))
                    .is_some_and(|a| *a == RuleAction::Deleted)
                {
                    return Ok(());
                }
                let len = self
                    .tags
                    .rule_lens
                    .get(&(tab.clone(), object.clone()))
                    .copied();
                let place = self.rule_position(&tab, object, *to);
                let place = match len {
                    Some(0) => return Ok(()),
                    Some(l) => place.min(l.saturating_sub(1)),
                    None => place,
                };
                let cur_tab = self.rule_tab(&tab, object.as_deref());
                self.ops.push(CellOp::CondMove {
                    tab: Some(cur_tab),
                    object: object.clone(),
                    id: id.clone(),
                    to: place,
                });
                Ok(())
            }
            CellOp::BandSet { tab, band } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                if self
                    .tags
                    .last_band_action
                    .get(&(tab.clone(), band.id.clone()))
                    .is_some_and(|a| *a == BandAction::Set)
                {
                    return Err(Refusal::Op(None));
                }
                let Some(range) = self.map_range_tagged(&tab, band.range).map(|(_, r)| r) else {
                    return Ok(());
                };
                let mut band = band.clone();
                band.range = range;
                self.ops.push(CellOp::BandSet {
                    tab: Some(tab),
                    band,
                });
                Ok(())
            }
            CellOp::BandDelete { tab, id } => {
                let tab = tab.clone().unwrap_or_else(|| "s1".into());
                if self.dead_tab_or_dropped(&tab) {
                    return Ok(());
                }
                if self
                    .tags
                    .last_band_action
                    .get(&(tab.clone(), id.clone()))
                    .is_some_and(|a| *a == BandAction::Delete)
                {
                    return Ok(());
                }
                self.ops.push(CellOp::BandDelete {
                    tab: Some(tab),
                    id: id.clone(),
                });
                Ok(())
            }
            CellOp::Extract { object, .. } => {
                if self.tags.is_deleted_tab("s1") {
                    return Ok(());
                }
                if self
                    .tags
                    .deleted_objects
                    .get(object)
                    .copied()
                    .unwrap_or(false)
                {
                    return Err(Refusal::ExtractSourceGone);
                }
                if self.object_tab(object).is_some_and(|t| t != "s1") {
                    return Err(Refusal::ExtractReviewChanged);
                }
                if self.tags.touched.get("s1").copied().unwrap_or(false) {
                    return Err(Refusal::ExtractReviewChanged);
                }
                self.ops.push(op.clone());
                Ok(())
            }
            CellOp::ExtractUpdate { id, .. } => {
                if self.tags.is_deleted_tab("s1") {
                    return Ok(());
                }
                if self
                    .tags
                    .deleted_objects
                    .get("t1")
                    .copied()
                    .unwrap_or(false)
                {
                    return Err(Refusal::ExtractSourceGone);
                }
                if let Some((t, alive)) = self.tags.links.get(id) {
                    if !*alive || t != "s1" {
                        return Err(Refusal::ExtractReviewChanged);
                    }
                }
                if self.tags.touched.get("s1").copied().unwrap_or(false) {
                    return Err(Refusal::ExtractReviewChanged);
                }
                self.ops.push(op.clone());
                Ok(())
            }
            CellOp::ExtractUnlink { tab, id } => {
                let input_tab = tab.clone().unwrap_or_else(|| "s1".into());
                let (cur_tab, alive) = match self.tags.links.get(id) {
                    Some((t, alive)) => (t.clone(), *alive),
                    None => (input_tab.clone(), !self.tags.is_deleted_tab(&input_tab)),
                };
                if alive {
                    self.ops.push(CellOp::ExtractUnlink {
                        tab: Some(cur_tab),
                        id: id.clone(),
                    });
                }
                Ok(())
            }
            CellOp::ExtractRelink { .. } => {
                self.ops.push(op.clone());
                Ok(())
            }
            CellOp::Explode { object, .. } => {
                if self.tags.is_deleted_tab("s1") {
                    return Ok(());
                }
                if self
                    .tags
                    .deleted_objects
                    .get(object)
                    .copied()
                    .unwrap_or(false)
                {
                    return Err(Refusal::ExtractSourceGone);
                }
                if self.object_tab(object).is_some_and(|t| t != "s1") {
                    return Err(Refusal::ExtractReviewChanged);
                }
                if self.tags.touched.get("s1").copied().unwrap_or(false) {
                    return Err(Refusal::ExtractReviewChanged);
                }
                self.ops.push(op.clone());
                Ok(())
            }
            CellOp::TabInsert {
                key,
                name,
                index,
                content,
            } => {
                if self.name_clash(name, None) {
                    return Err(Refusal::Op(Some(RejectReason::NameTaken)));
                }
                let len = self.oracle_model.doc.tabs.len() as u32;
                self.ops.push(CellOp::TabInsert {
                    key: key.clone(),
                    name: name.clone(),
                    index: (*index).min(len),
                    content: content.clone(),
                });
                Ok(())
            }
            CellOp::TabDuplicate {
                from,
                key,
                name,
                ids,
            } => {
                if self.tags.is_deleted_tab(from) {
                    return Ok(());
                }
                if self.name_clash(name, None) {
                    return Err(Refusal::Op(Some(RejectReason::NameTaken)));
                }
                self.ops.push(CellOp::TabDuplicate {
                    from: from.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    ids: ids.clone(),
                });
                Ok(())
            }
            CellOp::TabRename { key, name } => {
                if self.tags.is_deleted_tab(key) || !self.tags.live_tab(key) {
                    return Ok(());
                }
                if self.name_clash(name, Some(key.as_str())) {
                    return Err(Refusal::Op(Some(RejectReason::NameTaken)));
                }
                self.ops.push(op.clone());
                Ok(())
            }
            CellOp::TabMove { key, index } => {
                if self.tags.is_deleted_tab(key) || !self.tags.live_tab(key) {
                    return Ok(());
                }
                let max = (self.oracle_model.doc.tabs.len() as u32).saturating_sub(1);
                self.ops.push(CellOp::TabMove {
                    key: key.clone(),
                    index: (*index).min(max),
                });
                Ok(())
            }
            CellOp::TabDelete { key, active } => {
                if self.tags.is_deleted_tab(key) || !self.tags.live_tab(key) {
                    return Ok(());
                }
                let text_on_tab = self
                    .tags
                    .cells
                    .values()
                    .chain(self.tags.extra_cells.values())
                    .any(|tag| tag.text_new && tag.place.as_ref().is_some_and(|p| p.tab == *key));
                let added_obj = self.tags.added_objects.iter().any(|(_, tab)| tab == key);
                if text_on_tab || added_obj {
                    return Err(Refusal::Op(Some(RejectReason::SheetInUse)));
                }
                self.ops.push(CellOp::TabDelete {
                    key: key.clone(),
                    active: active.clone(),
                });
                Ok(())
            }
            CellOp::TabRestore { key, seq } => {
                self.ops.push(CellOp::TabRestore {
                    key: key.clone(),
                    seq: *seq,
                });
                Ok(())
            }
            CellOp::ChartOwnSheet {
                id,
                key,
                name,
                restore,
            } => {
                if self.tags.deleted_objects.get(id).copied().unwrap_or(false) {
                    return Ok(());
                }
                if self.tags.own_objects.get(id).copied().unwrap_or(false) {
                    return Ok(());
                }
                if self.name_clash(name, None) {
                    return Err(Refusal::Op(Some(RejectReason::NameTaken)));
                }
                self.ops.push(CellOp::ChartOwnSheet {
                    id: id.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    restore: restore.clone(),
                });
                Ok(())
            }
            CellOp::ChartMoveBack {
                id,
                to_tab,
                anchor,
                restore,
            } => {
                if self.tags.deleted_objects.get(id).copied().unwrap_or(false) {
                    return Ok(());
                }
                if matches!(self.tags.own_objects.get(id), Some(false)) {
                    return Ok(());
                }
                if self.dead_tab_or_dropped(to_tab) {
                    return Err(Refusal::Op(None));
                }
                let Some((nt, nr, nc)) = self.map_anchor(to_tab, *anchor, ObjKind::Chart)? else {
                    return Err(Refusal::Op(None));
                };
                self.ops.push(CellOp::ChartMoveBack {
                    id: id.clone(),
                    to_tab: nt,
                    anchor: Anchor { r: nr, c: nc },
                    restore: restore.clone(),
                });
                Ok(())
            }
        }
    }

    fn name_clash(&self, name: &str, exclude: Option<&str>) -> bool {
        let fold = egret_sheets::sheet::model::fold_tab_name(name);
        for t in &self.oracle_model.doc.tabs {
            if Some(t.key.as_str()) == exclude {
                continue;
            }
            if egret_sheets::sheet::model::fold_tab_name(&t.name) == fold {
                return true;
            }
        }
        for list in self.oracle_model.objects.values() {
            for o in list {
                if let SheetObject::Table { name, .. } = o {
                    if egret_sheets::sheet::model::fold_tab_name(name) == fold {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn object_tab(&self, id: &str) -> Option<String> {
        for (tab, list) in &self.oracle_model.objects {
            if list.iter().any(|o| o.id() == id) {
                return Some(tab.clone());
            }
        }
        None
    }

    fn object_kind(&self, id: &str) -> Option<ObjKind> {
        for list in self.oracle_model.objects.values() {
            for o in list {
                if o.id() == id {
                    return Some(object_kind(o));
                }
            }
        }
        None
    }

    fn object_anchor(&self, id: &str) -> Option<Anchor> {
        for list in self.oracle_model.objects.values() {
            for o in list {
                if o.id() == id {
                    return object_anchor(o);
                }
            }
        }
        None
    }

    fn object_size(&self, id: &str) -> Option<TableSize> {
        for list in self.oracle_model.objects.values() {
            for o in list {
                if let SheetObject::Table { id: oid, size, .. } = o {
                    if oid == id {
                        return Some(*size);
                    }
                }
            }
        }
        None
    }

    fn map_anchor(
        &self,
        tab: &str,
        at: Anchor,
        kind: ObjKind,
    ) -> Result<Option<(String, u32, u32)>, Refusal> {
        if self.dead_tab_or_dropped(tab) {
            return Ok(None);
        }
        let Some(vt) = self.view_tab(tab) else {
            return Ok(Some((tab.to_string(), at.r, at.c)));
        };
        let Some(tt) = self.work_tab(tab) else {
            return Ok(Some((tab.to_string(), at.r, at.c)));
        };
        let row_pos = match vt.rows.get(at.r as usize).copied() {
            Some(LineId::Base(line)) => {
                if let Some(p) = tt.rows.pos_line(LineId::Base(line)) {
                    p
                } else if kind == ObjKind::Chart {
                    tt.rows.gap(line)
                } else {
                    return Err(Refusal::Op(None));
                }
            }
            Some(LineId::Fresh(_)) => {
                let id = vt.rows[at.r as usize];
                match tt.rows.pos_line(id) {
                    Some(p) => p,
                    None => return Err(Refusal::Op(None)),
                }
            }
            None => at.r,
        };
        let col_pos = match vt.cols.get(at.c as usize).copied() {
            Some(LineId::Base(line)) => {
                if let Some(p) = tt.cols.pos_line(LineId::Base(line)) {
                    p
                } else if kind == ObjKind::Chart {
                    tt.cols.gap(line)
                } else {
                    return Err(Refusal::Op(None));
                }
            }
            Some(LineId::Fresh(_)) => {
                let id = vt.cols[at.c as usize];
                match tt.cols.pos_line(id) {
                    Some(p) => p,
                    None => return Err(Refusal::Op(None)),
                }
            }
            None => at.c,
        };
        Ok(Some((tab.to_string(), row_pos, col_pos)))
    }

    fn rule_tab(&self, tab: &str, object: Option<&str>) -> String {
        if let Some(obj) = object {
            if let Some(t) = self.object_tab(obj) {
                return t;
            }
        }
        tab.to_string()
    }

    fn map_rule(
        &self,
        tab: String,
        object: Option<String>,
        rule: &CondRule,
    ) -> Result<Option<(String, CondRule)>, Refusal> {
        if self.dead_tab_or_dropped(&tab) {
            return Ok(None);
        }
        if let Some(obj) = &object {
            if self.tags.deleted_objects.get(obj).copied().unwrap_or(false) {
                return Ok(None);
            }
        }
        let cur_tab = self.rule_tab(&tab, object.as_deref());
        let mut new_rule = rule.clone();
        if let CondTarget::Cells { ranges } = &mut new_rule.target {
            let mut mapped = Vec::new();
            for r in ranges.iter() {
                if let Some((_, nr)) = self.map_range_tagged(&cur_tab, *r) {
                    mapped.push(nr);
                }
            }
            if mapped.is_empty() {
                return Ok(None);
            }
            *ranges = mapped;
        }
        Ok(Some((cur_tab, new_rule)))
    }

    fn map_range_tagged(&self, tab: &str, range: CellRange) -> Option<(String, CellRange)> {
        match self.map_rect_follow(tab, range) {
            Ok(v) => v,
            Err(()) => self.line_only_rect(tab, range),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObjKind {
    Table,
    Pivot,
    Chart,
}

fn object_kind(o: &SheetObject) -> ObjKind {
    match o {
        SheetObject::Table { .. } => ObjKind::Table,
        SheetObject::Pivot { .. } => ObjKind::Pivot,
        SheetObject::Chart { .. } => ObjKind::Chart,
    }
}

fn object_anchor(o: &SheetObject) -> Option<Anchor> {
    match o {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => Some(*anchor),
    }
}

fn set_anchor(o: &mut SheetObject, at: Anchor) {
    match o {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => *anchor = at,
    }
}

fn shift_rect(rect: CellRange, dr: i64, dc: i64) -> CellRange {
    let s = |v: u32, d: i64| (i64::from(v) + d).max(0) as u32;
    CellRange {
        r0: s(rect.r0, dr),
        c0: s(rect.c0, dc),
        r1: s(rect.r1, dr),
        c1: s(rect.c1, dc),
    }
}

fn rect_minus_cell(rect: CellRange, r: u32, c: u32) -> Vec<CellRange> {
    if r < rect.r0 || r > rect.r1 || c < rect.c0 || c > rect.c1 {
        return vec![rect];
    }
    let mut out = Vec::new();
    if rect.r0 < r {
        out.push(CellRange {
            r0: rect.r0,
            r1: r - 1,
            ..rect
        });
    }
    if r < rect.r1 {
        out.push(CellRange {
            r0: r + 1,
            r1: rect.r1,
            ..rect
        });
    }
    if rect.c0 < c {
        out.push(CellRange {
            r0: r,
            r1: r,
            c0: rect.c0,
            c1: c - 1,
        });
    }
    if c < rect.c1 {
        out.push(CellRange {
            r0: r,
            r1: r,
            c0: c + 1,
            c1: rect.c1,
        });
    }
    out
}

// ── commits and invariants ──────────────────────────────────────────────────

fn same_state(a: &Model, b: &Model) -> bool {
    a.grids == b.grids && a.objects == b.objects && a.doc == b.doc && a.comments == b.comments
}

fn check_invariants(model: &Model) -> Result<(), String> {
    for (key, grid) in &model.grids {
        for (i, a) in grid.merges.iter().enumerate() {
            for b in grid.merges.iter().skip(i + 1) {
                if a == b || merges::intersects(a, b) {
                    return Err(format!("{key}: overlapping merges {a:?} {b:?}"));
                }
            }
        }
        for (i, a) in grid.banding.iter().enumerate() {
            for b in grid.banding.iter().skip(i + 1) {
                if merges::intersects(&a.range, &b.range) {
                    return Err(format!("{key}: overlapping bands"));
                }
            }
        }
    }
    for (key, list) in &model.objects {
        let mut fps: Vec<(String, CellRange)> = Vec::new();
        for o in list {
            let name = o.name().to_string();
            let fp = match o {
                SheetObject::Table {
                    anchor,
                    size,
                    fill_sheet,
                    ..
                } => {
                    if *fill_sheet {
                        Some(CellRange {
                            r0: 0,
                            c0: 0,
                            r1: MAX_ROWS - 1,
                            c1: MAX_COLS - 1,
                        })
                    } else {
                        Some(CellRange {
                            r0: anchor.r,
                            c0: anchor.c,
                            r1: anchor.r + size.rows + 1,
                            c1: anchor.c + size.cols.saturating_sub(1),
                        })
                    }
                }
                SheetObject::Pivot { anchor, .. } => Some(CellRange {
                    r0: anchor.r,
                    c0: anchor.c,
                    r1: anchor.r,
                    c1: anchor.c,
                }),
                SheetObject::Chart { fill_sheet, .. } => fill_sheet.then(|| CellRange {
                    r0: 0,
                    c0: 0,
                    r1: MAX_ROWS - 1,
                    c1: MAX_COLS - 1,
                }),
            };
            if let Some(fp) = fp {
                fps.push((name, fp));
            }
        }
        for (i, (an, a)) in fps.iter().enumerate() {
            for (bn, b) in fps.iter().skip(i + 1) {
                if merges::intersects(a, b) {
                    return Err(format!("{key}: footprints overlap {an} {bn}"));
                }
            }
        }
        if let Some(grid) = model.grids.get(key) {
            for o in list {
                if let SheetObject::Table {
                    anchor, size, name, ..
                } = o
                {
                    let r1 = anchor.r + size.rows + 1;
                    let c1 = anchor.c + size.cols.saturating_sub(1);
                    for ((r, c), cell) in &grid.cells {
                        if !cell.input.is_empty()
                            && *r >= anchor.r
                            && *r <= r1
                            && *c >= anchor.c
                            && *c <= c1
                        {
                            return Err(format!("{key}: text at ({r},{c}) under table {name}"));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

struct Ctx {
    seen: BTreeMap<&'static str, u32>,
}

fn op_tag(op: &CellOp) -> &'static str {
    egret_sheets::coedit::transform::op_tag_of(op)
}

fn batch_carry_refusal(batch: &[CellOp], tags: &TagState) -> Option<Refusal> {
    if batch.len() <= 1 {
        return None;
    }
    for op in &batch[..batch.len() - 1] {
        let line = matches!(
            op,
            CellOp::InsertRows { .. }
                | CellOp::DeleteRows { .. }
                | CellOp::InsertCols { .. }
                | CellOp::DeleteCols { .. }
        );
        let is_move = matches!(op, CellOp::Move { .. });
        if !line && !is_move {
            continue;
        }
        let mut tabs = Vec::new();
        if let CellOp::Move { tab, src, .. } = op {
            tabs.push(tab.clone().unwrap_or_else(|| "s1".into()));
            tabs.push(src.tab.clone());
        } else {
            tabs.push(op_tab_of(op, "s1").to_string());
        }
        tabs.sort();
        tabs.dedup();
        if tags
            .moves
            .iter()
            .any(|(from, _, to, _)| tabs.iter().any(|t| t == from || t == to))
        {
            return Some(Refusal::Op(None));
        }
    }
    None
}

fn commit(
    model: &mut Model,
    tags: &mut TagState,
    batch: &[CellOp],
    log: &mut Vec<Entry>,
    rev: &mut i64,
    author: &Person,
    ctx: &mut Ctx,
) -> Result<Option<Vec<CellOp>>, String> {
    let names = Names::from_doc(&model.doc);
    let got = rebase_in(batch.to_vec(), "s1", log, &names);
    let mut oracle = Oracle::new(tags, model);
    let oracle_res: Result<(), Refusal> = match batch_carry_refusal(batch, tags) {
        Some(r) => Err(r),
        None => (|| {
            for (i, op) in batch.iter().enumerate() {
                oracle.apply_op(op, i)?;
            }
            Ok(())
        })(),
    };
    for op in batch {
        *ctx.seen.entry(op_tag(op)).or_default() += 1;
    }
    if let Err(r) = oracle_res {
        let matched = match (&r, &got) {
            (Refusal::ExtractReviewChanged, Err(Rejected::ExtractReviewChanged { .. })) => true,
            (Refusal::ExtractSourceGone, Err(Rejected::ExtractSourceGone { .. })) => true,
            (Refusal::Op(pinned), Err(Rejected::OpRejected(rr))) => match pinned {
                Some(want) => rr.reason == *want,
                None => true,
            },
            _ => false,
        };
        if matched {
            return Ok(None);
        }
        return Err(format!(
            "oracle refused {r:?}; transform gave {got:?} batch {} log {}",
            serde_json::to_string(batch).unwrap(),
            log_json(log)
        ));
    }
    let oracle_ops = oracle.ops.clone();
    match got {
        Err(e) => Err(format!(
            "oracle accepted ({} ops), transform refused {e:?} batch {} log {}",
            oracle_ops.len(),
            serde_json::to_string(batch).unwrap(),
            log_json(log)
        )),
        Ok(rebased) => {
            let got_res = model.apply_ops(&rebased.ops, *rev);
            let oracle_res = oracle.oracle_model.apply_ops(&oracle_ops, *rev);
            match (got_res, oracle_res) {
                (Ok((got_model, _, got_steps)), Ok((oracle_model, _, _))) => {
                    if !same_state(&got_model, &oracle_model) {
                        return Err(format!(
                            "sheets differ: oracle {:?} vs got {:?}\nops got {:?}\noracle {:?}\nbatch {}\nlog {}",
                            oracle_model.state(),
                            got_model.state(),
                            rebased.ops,
                            oracle_ops,
                            serde_json::to_string(batch).unwrap(),
                            log_json(log)
                        ));
                    }
                    check_invariants(&got_model)?;
                    let seq = *rev;
                    *rev += 1;
                    *model = got_model;
                    for step in &got_steps {
                        tags.apply_step(step);
                    }
                    log.push(Entry {
                        seq,
                        author: Some(author.clone()),
                        client: None,
                        steps: got_steps,
                        undoes: Vec::new(),
                    });
                    Ok(Some(rebased.ops))
                }
                (Err(g), Err(o)) => {
                    if std::mem::discriminant(&g) == std::mem::discriminant(&o) {
                        Ok(None)
                    } else {
                        Err(format!(
                            "both refused to apply but differently: got {g:?} oracle {o:?} batch {} log {}",
                            serde_json::to_string(batch).unwrap(),
                            log_json(log)
                        ))
                    }
                }
                (Ok((_, _, _)), Err(o)) => Err(format!(
                    "oracle ops failed to apply {o:?}: {:?} batch {} log {}",
                    oracle_ops,
                    serde_json::to_string(batch).unwrap(),
                    log_json(log)
                )),
                (Err(g), Ok((_, _, _))) => Err(format!(
                    "got ops failed to apply {g:?}: {:?} batch {} log {}",
                    rebased.ops,
                    serde_json::to_string(batch).unwrap(),
                    log_json(log)
                )),
            }
        }
    }
}

fn log_json(log: &[Entry]) -> String {
    let mut out = String::from("[");
    for (i, e) in log.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"seq\":{},\"steps\":{}}}",
            e.seq,
            serde_json::to_string(&e.steps).unwrap()
        ));
    }
    out.push(']');
    out
}

fn batchable_tag(tag: &str) -> bool {
    !matches!(
        tag,
        "tab_insert"
            | "tab_duplicate"
            | "tab_rename"
            | "tab_move"
            | "tab_delete"
            | "tab_restore"
            | "chart_own_sheet"
            | "chart_move_back"
            | "extract"
            | "extract_update"
            | "explode"
    )
}

fn random_batch(g: &mut Rng) -> Vec<CellOp> {
    if g.chance(2) {
        return vec![random_op(g)];
    }
    let n = 1 + g.below(5);
    let tags: Vec<&'static str> = CELL_OP_TAGS
        .iter()
        .copied()
        .filter(|t| batchable_tag(t))
        .collect();
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let tag = tags[g.below(tags.len() as u64) as usize];
        out.push(ce_common::gen_tag_op(g, tag));
    }
    out
}

// ── tests ───────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn commit_and_push(
    model: &mut Model,
    tags: &mut TagState,
    batch: Vec<CellOp>,
    log: &mut Vec<Entry>,
    rev: &mut i64,
    author: &Person,
    ctx: &mut Ctx,
    committed: &mut Vec<Vec<CellOp>>,
) -> Result<(), String> {
    if let Some(ops) = commit(model, tags, &batch, log, rev, author, ctx)? {
        committed.push(ops);
    }
    Ok(())
}

fn row_identity_model() -> Model {
    let doc = WorkbookDoc {
        schema: 2,
        tabs: vec![tab("s1", "Sheet1")],
        active_tab: "s1".into(),
    };
    let mut grid = Grid::default();
    for id in 0..12u32 {
        grid.cells.insert(
            (id, 0),
            GridCell {
                input: format!("id{id}"),
                style: Default::default(),
            },
        );
    }
    let mut grids = BTreeMap::new();
    grids.insert("s1".to_string(), grid);
    let mut objects = ObjectMap::new();
    objects.insert("s1".to_string(), Vec::new());
    Model {
        grids,
        objects,
        doc,
        comments: BTreeMap::new(),
        restores: BTreeMap::new(),
    }
}

fn row_op(v: serde_json::Value) -> CellOp {
    serde_json::from_value(v).expect("a valid op")
}

/// QA's S1 repro: a batch of two ops against two committed line steps. The carried log must
/// move the set/delete through the batch's earlier insert, so id6 is written (or deleted)
/// where it now stands, not dropped.
#[test]
fn multi_op_batches_carry_the_log_through_the_earlier_ops() {
    for late in [
        serde_json::json!([
            {"op":"insert_rows","tab":"s1","at":8,"count":1},
            {"op":"set","tab":"s1","r":6,"c":0,"input":"C"}
        ]),
        serde_json::json!([
            {"op":"insert_rows","tab":"s1","at":8,"count":1},
            {"op":"delete_rows","tab":"s1","at":6,"count":1}
        ]),
    ] {
        let base = row_identity_model();
        let mut model = base.clone();
        let mut tags = TagState::new(&base);
        let mut log = Vec::new();
        let mut rev = 1i64;
        let mut ctx = Ctx {
            seen: BTreeMap::new(),
        };
        commit(
            &mut model,
            &mut tags,
            &[row_op(serde_json::json!({
                "op": "insert_rows", "tab": "s1", "at": 0, "count": 5
            }))],
            &mut log,
            &mut rev,
            &person(1),
            &mut ctx,
        )
        .expect("insert rows");
        commit(
            &mut model,
            &mut tags,
            &[row_op(serde_json::json!({
                "op": "delete_rows", "tab": "s1", "at": 10, "count": 1
            }))],
            &mut log,
            &mut rev,
            &person(2),
            &mut ctx,
        )
        .expect("delete rows");
        let late_batch: Vec<CellOp> = serde_json::from_value(late.clone()).expect("late batch");
        commit(
            &mut model,
            &mut tags,
            &late_batch,
            &mut log,
            &mut rev,
            &person(3),
            &mut ctx,
        )
        .expect("late multi-op batch");
        let grid = model.grids.get("s1").expect("s1");
        let vals: Vec<String> = (0..18)
            .map(|r| {
                grid.cells
                    .get(&(r, 0))
                    .map(|c| c.input.clone())
                    .unwrap_or_default()
            })
            .collect();
        if serde_json::to_string(&late).unwrap().contains("\"set\"") {
            assert_eq!(vals[11], "C", "{vals:?}");
            assert!(!vals.iter().any(|v| v == "id6"), "{vals:?}");
            assert_eq!(vals[12], "id7", "{vals:?}");
            assert_eq!(vals[13], "", "{vals:?}");
            assert_eq!(vals[14], "id8", "{vals:?}");
        } else {
            assert_eq!(vals[11], "id7", "{vals:?}");
            assert_eq!(vals[12], "", "{vals:?}");
            assert_eq!(vals[13], "id8", "{vals:?}");
            assert!(!vals.iter().any(|v| v == "id6"), "{vals:?}");
        }
    }
}

#[test]
fn every_op_tag_is_reached_at_least_50_times() {
    let mut g = Rng::new(SEEDS[0]);
    let mut seen: BTreeMap<&'static str, u32> = BTreeMap::new();
    for _ in 0..200_000u32 {
        let op = random_op(&mut g);
        *seen.entry(op_tag(&op)).or_default() += 1;
    }
    for tag in CELL_OP_TAGS {
        let n = seen.get(tag).copied().unwrap_or(0);
        assert!(n >= 50, "tag {tag} generated only {n} times");
    }
}

#[test]
fn fuzz_replay_equals_sequential() {
    let started = Instant::now();
    let env_seed = std::env::var("SHEETS_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let seeds: Vec<u64> = match env_seed {
        Some(s) => vec![s],
        None => SEEDS.to_vec(),
    };
    let mut ctx = Ctx {
        seen: BTreeMap::new(),
    };
    for seed in seeds {
        let mut g = Rng::new(seed);
        for round in 0..rounds() {
            let fail = |msg: String| -> ! {
                panic!("SHEETS_FUZZ_SEED={seed:#x} round {round}: {msg}");
            };
            let base = Model::new(&mut g);
            let mut model = base.clone();
            let mut tags = TagState::new(&base);
            let mut log = Vec::new();
            let mut rev = 1i64;
            let mut committed: Vec<Vec<CellOp>> = Vec::new();
            let clients = 1 + g.below(7) as usize; // 1..=7, logs of 0..=6 entries
            let batches: Vec<Vec<CellOp>> = (0..clients).map(|_| random_batch(&mut g)).collect();
            let mut order: Vec<usize> = (0..clients).collect();
            for i in (1..clients).rev() {
                let j = g.below((i + 1) as u64) as usize;
                order.swap(i, j);
            }
            for (k, i) in order.into_iter().enumerate() {
                if let Err(e) = commit_and_push(
                    &mut model,
                    &mut tags,
                    batches[i].clone(),
                    &mut log,
                    &mut rev,
                    &person((k + 1) as u8),
                    &mut ctx,
                    &mut committed,
                ) {
                    fail(e);
                }
            }
            let mut replay = base.clone();
            replay.restores = model.restores.clone();
            for ops in &committed {
                let Ok((next, _, _)) = replay.apply_ops(ops, 0) else {
                    fail(format!("replay failed for {ops:?}"));
                };
                replay = next;
            }
            if !same_state(&replay, &model) {
                fail(format!(
                    "replay differs: {:?} vs {:?}",
                    replay.state(),
                    model.state()
                ));
            }
        }
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed.as_secs_f64() < 60.0,
        "fuzz took {elapsed:?}, over 60s"
    );
    for tag in CELL_OP_TAGS {
        let n = ctx.seen.get(tag).copied().unwrap_or(0);
        assert!(n >= 50, "tag {tag} reached only {n} times in the fuzz");
    }
}

#[test]
fn both_orders_of_two_single_op_batches_are_equal() {
    let mut g = Rng::new(0x00F0_0000_0000_00A1);
    for round in 0..300u32 {
        let base = Model::new(&mut g);
        let ta = batchable_pick(&mut g);
        let a = ce_common::gen_tag_op(&mut g, ta);
        let tb = batchable_pick(&mut g);
        let b = ce_common::gen_tag_op(&mut g, tb);
        if !independent(&a, &b) {
            continue;
        }
        let run = |first: &CellOp, second: &CellOp| -> Option<Model> {
            let mut model = base.clone();
            let mut tags = TagState::new(&base);
            let mut log = Vec::new();
            let mut rev = 1i64;
            for (k, op) in [first, second].into_iter().enumerate() {
                let mut ctx = Ctx {
                    seen: BTreeMap::new(),
                };
                let _ = commit(
                    &mut model,
                    &mut tags,
                    std::slice::from_ref(op),
                    &mut log,
                    &mut rev,
                    &person(k as u8 + 1),
                    &mut ctx,
                )
                .ok()?;
            }
            Some(model)
        };
        let ab = run(&a, &b);
        let ba = run(&b, &a);
        if let (Some(ab), Some(ba)) = (ab, ba) {
            assert!(
                ab == ba,
                "round {round}: orders differ\na={a:?}\nb={b:?}\nab={:?}\nba={:?}",
                ab.state(),
                ba.state()
            );
        }
    }
}

fn batchable_pick(g: &mut Rng) -> &'static str {
    let tags: Vec<&'static str> = CELL_OP_TAGS
        .iter()
        .copied()
        .filter(|t| batchable_tag(t))
        .collect();
    tags[g.below(tags.len() as u64) as usize]
}

fn independent(a: &CellOp, b: &CellOp) -> bool {
    fn rect(op: &CellOp) -> Option<CellRange> {
        match op {
            CellOp::Set { r, c, .. } => Some(rng(*r, *c, *r, *c)),
            CellOp::SetRange { r, c, inputs, .. } => {
                let w = inputs.iter().map(Vec::len).max().unwrap_or(0) as u32;
                Some(CellRange {
                    r0: *r,
                    c0: *c,
                    r1: *r + inputs.len() as u32 - 1,
                    c1: *c + w - 1,
                })
            }
            CellOp::SetAll { range, .. }
            | CellOp::Clear { range, .. }
            | CellOp::Format { range, .. }
            | CellOp::Borders { range, .. }
            | CellOp::Merge { range, .. }
            | CellOp::Unmerge { range, .. }
            | CellOp::BandSet {
                band: Banding { range, .. },
                ..
            } => Some(*range),
            CellOp::Copy { dst, .. } | CellOp::Fill { dst, .. } => Some(*dst),
            CellOp::Move { src, dst, .. } => Some(CellRange {
                r0: dst.r,
                c0: dst.c,
                r1: dst.r + (src.range.r1 - src.range.r0),
                c1: dst.c + (src.range.c1 - src.range.c0),
            }),
            _ => None,
        }
    }
    let line = |op: &CellOp| -> bool {
        matches!(
            op,
            CellOp::InsertRows { .. }
                | CellOp::DeleteRows { .. }
                | CellOp::InsertCols { .. }
                | CellOp::DeleteCols { .. }
                | CellOp::Resize { .. }
                | CellOp::Freeze { .. }
        )
    };
    if let (CellOp::BandSet { band: ba, .. }, CellOp::BandSet { band: bb, .. }) = (a, b) {
        if ba.id == bb.id {
            return false;
        }
    }
    match (a, b) {
        (
            CellOp::Resize {
                rows: ra, cols: ca, ..
            },
            CellOp::Resize {
                rows: rb, cols: cb, ..
            },
        ) => {
            let share =
                |a: &Option<BTreeMap<String, u32>>, b: &Option<BTreeMap<String, u32>>| -> bool {
                    match (a, b) {
                        (Some(a), Some(b)) => a.keys().any(|k| b.contains_key(k)),
                        _ => false,
                    }
                };
            if share(ra, rb) || share(ca, cb) {
                return false;
            }
        }
        (CellOp::Freeze { .. }, CellOp::Freeze { .. }) => return false,
        _ => {}
    }
    fn single_cell(op: &CellOp) -> bool {
        match op {
            CellOp::Set { .. } => true,
            CellOp::SetRange { inputs, .. } => {
                inputs.len() == 1 && inputs.iter().all(|r| r.len() <= 1)
            }
            CellOp::SetAll { range, .. }
            | CellOp::Clear { range, .. }
            | CellOp::Format { range, .. }
            | CellOp::Borders { range, .. } => range.r0 == range.r1 && range.c0 == range.c1,
            _ => false,
        }
    }
    if line(a) || line(b) {
        return (line(a) && line(b)) || single_cell(a) || single_cell(b);
    }
    match (rect(a), rect(b)) {
        (Some(ra), Some(rb)) => !merges::intersects(&ra, &rb),
        // Id-bearing ops (objects, rules, bands, comments, ...) can touch the same id even
        // without sharing a rectangle; they are not claimed independent here.
        _ => false,
    }
}
