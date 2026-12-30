//! Co-editing T2: the steps of every op (plan 2026-12-28-r5-sheets-coedit-plan.md).
//!
//! A write's log holds *steps*, not the ops: what moved, what changed and what was removed,
//! never a typed value, an object definition, a rule or a sealed link. T3 to T5 transform a
//! late op against these steps; `wire` turns them into the `WireStep`s every receiver gets.
//!
//! `sheet::ops::apply_in` (and `cond_ops`, `extract::write`) record one [`OpChange`] per op
//! that did something; [`steps_of`] turns those, plus the tab ops the document before and after
//! show, into [`Step`]s. The cell sets become rectangles only there, so a normal write pays no
//! more than a small record per op.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::coedit::dto::{LineAxis, WireStep};
use crate::collab::dto::Person;
use crate::dto::{Anchor, CellAddr, CellOp, CellRange, SheetObject, TabKind, WorkbookDoc};
use crate::sheet::ops::Applied;
use crate::sheet::tab_ops::DeletedTabRecord;

/// Most rectangles a `Cells` step carries; more are given as the box around them.
pub const MAX_RANGES: usize = 200;

/// What one write did, in the order it did it. A place in a step counts after the steps before.
// The `tab` variant carries the deleted sheet's record, as the log stores it for `tab_restore`.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// `count` lines went in before `at`, or were taken out from `at` on.
    Insert {
        tab: String,
        axis: LineAxis,
        at: u32,
        count: u32,
    },
    Delete {
        tab: String,
        axis: LineAxis,
        at: u32,
        count: u32,
    },
    /// Cells were cut from `src` of `from` and pasted at `dst` of `to`.
    Move {
        from: String,
        src: CellRange,
        to: String,
        dst: CellAddr,
    },
    /// Cells changed; `what` is `text` or `style` when only one of the two did. `cleared` says the
    /// op left those cells empty (a clear, or typing nothing), never a value.
    Cells {
        tab: String,
        ranges: Vec<CellRange>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        what: Option<CellChange>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cleared: bool,
    },
    /// Areas were merged; `removed` were unmerged or replaced by the same op.
    Merged {
        tab: String,
        added: Vec<CellRange>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed: Vec<CellRange>,
    },
    Unmerged {
        tab: String,
        ranges: Vec<CellRange>,
    },
    /// Row or column sizes changed, or the frozen panes.
    Layout {
        tab: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rows: Vec<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cols: Vec<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frozen: Option<FrozenStep>,
    },
    Object {
        tab: String,
        id: String,
        kind: ObjectKind,
        action: ObjectAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<Anchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<Anchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        /// The pivot group key a `pivot_toggle` changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        /// The new size of a table an `object_resize` changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<crate::dto::TableSize>,
    },
    Rule {
        tab: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        id: String,
        action: RuleAction,
        at: u32,
        len: u32,
        /// The cells a sheet rule covers; empty for a table rule (its columns) and old logs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ranges: Vec<CellRange>,
    },
    Band {
        tab: String,
        id: String,
        action: BandAction,
        range: CellRange,
    },
    Link {
        tab: String,
        id: String,
        object: String,
        range: CellRange,
        header: bool,
        action: LinkAction,
    },
    /// A sheet tab came, went or moved. `deleted` is the record `tab_restore` reads.
    Tab {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deleted: Option<DeletedTabRecord>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inserted: Option<TabInserted>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restored: Option<TabPlace>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        moved: Option<TabMoved>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chart_own: Option<ChartOwn>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chart_back: Option<ChartBack>,
    },
    /// A sheet, table or table column got another name.
    Renamed {
        kind: RenameKind,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
    },
    /// Cells an undo left as they were, because what is there, `by`'s, could not be put back
    /// where it came from. A later undo must not write over them either. Nothing changed, so
    /// nothing is told to the other writers.
    Kept {
        tab: String,
        ranges: Vec<CellRange>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<Person>,
    },
    /// A version was restored: read the whole workbook again.
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellChange {
    Text,
    Style,
    /// A formula followed lines or a block that moved: its text reads differently, but nobody
    /// typed it, so an undo still takes back what its writer typed.
    Rewrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Table,
    Pivot,
    Chart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectAction {
    Inserted,
    Moved,
    Resized,
    Ordered,
    Updated,
    Deleted,
    Toggled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Inserted,
    Updated,
    Deleted,
    Moved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BandAction {
    Set,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkAction {
    Added,
    Updated,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameKind {
    Tab,
    Table,
    Column,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrozenStep {
    pub rows: u32,
    pub columns: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInserted {
    pub key: String,
    pub name: String,
    pub index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabPlace {
    pub key: String,
    pub name: String,
    pub index: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabMoved {
    pub key: String,
    pub from: u32,
    pub to: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartOwn {
    pub id: String,
    pub tab: String,
    pub name: String,
    pub from_tab: String,
    pub anchor: Anchor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChartBack {
    pub id: String,
    pub from_tab: String,
    pub tab: String,
    pub anchor: Anchor,
}

/// What one op changed, as `apply_in` saw it. Cheap to record; [`steps_of`] turns it into
/// [`Step`]s (merging cells into rectangles, dropping empties).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpChange {
    pub index: usize,
    /// Steps that come before the op's `Cells` step (lines, moves, merges, layout).
    pub head: Vec<Step>,
    /// Cells whose text or style changed, by tab.
    pub cells: BTreeMap<String, BTreeSet<(u32, u32)>>,
    /// Cells whose formula text changed by a line or move op (already in final places).
    pub rewrote: BTreeMap<String, BTreeSet<(u32, u32)>>,
    pub what: CellWhat,
    /// The op left every cell it wrote empty.
    pub cleared: bool,
    /// Steps that come after the op's `Cells` step (objects, rules, bands, links, renames).
    pub tail: Vec<Step>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CellWhat {
    #[default]
    Both,
    Text,
    Style,
    Rewrite,
}

impl OpChange {
    pub fn new(index: usize) -> Self {
        Self {
            index,
            what: CellWhat::Both,
            ..Self::default()
        }
    }

    pub fn cell(&mut self, tab: &str, pos: (u32, u32)) {
        self.cells.entry(tab.to_string()).or_default().insert(pos);
    }

    pub fn rewrote(&mut self, tab: &str, pos: (u32, u32)) {
        self.rewrote.entry(tab.to_string()).or_default().insert(pos);
    }

    /// Whether the op did anything a step would say.
    pub fn is_empty(&self) -> bool {
        self.head.is_empty()
            && self.tail.is_empty()
            && self.cells.values().all(BTreeSet::is_empty)
            && self.rewrote.values().all(BTreeSet::is_empty)
    }
}

/// The kind of a sheet object, as a step names it.
pub fn kind_of(object: &SheetObject) -> ObjectKind {
    match object {
        SheetObject::Table { .. } => ObjectKind::Table,
        SheetObject::Pivot { .. } => ObjectKind::Pivot,
        SheetObject::Chart { .. } => ObjectKind::Chart,
    }
}

/// The steps of `ops`, in the order they applied. Tab ops (`is_sheet_op`) are read from `before`
/// and `after`; the others from the changes `Applied` recorded as they ran.
pub fn steps_of(
    ops: &[CellOp],
    applied: &Applied,
    before: &WorkbookDoc,
    after: &WorkbookDoc,
) -> Vec<Step> {
    if ops.iter().any(CellOp::is_sheet_op) {
        return tab_steps(ops, before, after);
    }
    let mut out = Vec::new();
    let mut next = 0usize;
    for (index, _) in ops.iter().enumerate() {
        while next < applied.changes.len() && applied.changes[next].index < index {
            next += 1;
        }
        while next < applied.changes.len() && applied.changes[next].index == index {
            push_change(&mut out, &applied.changes[next]);
            next += 1;
        }
    }
    out
}

fn push_change(out: &mut Vec<Step>, change: &OpChange) {
    out.extend(change.head.iter().cloned());
    for (tab, cells) in &change.cells {
        if cells.is_empty() {
            continue;
        }
        let what = match change.what {
            CellWhat::Both => None,
            CellWhat::Text => Some(CellChange::Text),
            CellWhat::Style => Some(CellChange::Style),
            CellWhat::Rewrite => Some(CellChange::Rewrite),
        };
        out.push(Step::Cells {
            tab: tab.clone(),
            ranges: rectangles(cells),
            what,
            cleared: change.cleared,
        });
    }
    out.extend(change.tail.iter().cloned());
}

/// How the steps of one write travel on the stream: the same for every receiver. The positional
/// steps keep their order; the `sheet` and `doc` hints follow, once each.
pub fn wire(steps: &[Step]) -> Vec<WireStep> {
    let mut out = Vec::new();
    let mut sheets: Vec<String> = Vec::new();
    let mut doc = false;
    let sheet = |tab: &str, sheets: &mut Vec<String>| {
        if !sheets.iter().any(|t| t == tab) {
            sheets.push(tab.to_string());
        }
    };
    for step in steps {
        match step {
            Step::Insert {
                tab,
                axis,
                at,
                count,
            } => out.push(WireStep::Lines {
                tab: tab.clone(),
                axis: *axis,
                at: *at,
                count: *count,
                insert: true,
            }),
            Step::Delete {
                tab,
                axis,
                at,
                count,
            } => out.push(WireStep::Lines {
                tab: tab.clone(),
                axis: *axis,
                at: *at,
                count: *count,
                insert: false,
            }),
            Step::Move { from, src, to, dst } => out.push(WireStep::Moved {
                from: from.clone(),
                src: *src,
                to: to.clone(),
                dst: *dst,
            }),
            Step::Cells { tab, ranges, .. } => out.push(WireStep::Cells {
                tab: tab.clone(),
                ranges: ranges.clone(),
            }),
            Step::Merged { tab, .. } | Step::Unmerged { tab, .. } | Step::Layout { tab, .. } => {
                sheet(tab, &mut sheets)
            }
            Step::Rule { tab, object, .. } => {
                // A table's rule tells nobody who cannot read the table (T10).
                if object.is_none() {
                    sheet(tab, &mut sheets);
                }
            }
            Step::Band { tab, .. } | Step::Link { tab, .. } => sheet(tab, &mut sheets),
            Step::Object { .. } | Step::Tab { .. } | Step::Renamed { .. } | Step::Reset => {
                doc = true
            }
            Step::Kept { .. } => {}
        }
    }
    out.extend(sheets.into_iter().map(|tab| WireStep::Sheet { tab }));
    if doc {
        out.push(WireStep::Doc);
    }
    out
}

/// The fewest rectangles (by row runs merged down equal columns) covering `cells`; more than
/// [`MAX_RANGES`] collapse to the box around them all.
pub fn rectangles(cells: &BTreeSet<(u32, u32)>) -> Vec<CellRange> {
    if cells.is_empty() {
        return Vec::new();
    }
    let mut rows: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(r, c) in cells {
        rows.entry(r).or_default().push(c);
    }
    let mut rects: Vec<CellRange> = Vec::new();
    let mut open: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    let mut prev: Option<u32> = None;
    for (r, mut cols) in rows {
        cols.sort_unstable();
        cols.dedup();
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for c in cols {
            match runs.last_mut() {
                Some(last) if last.1 + 1 == c => last.1 = c,
                _ => runs.push((c, c)),
            }
        }
        let extends = prev.is_some_and(|p| p.checked_add(1) == Some(r));
        let mut next_open = BTreeMap::new();
        for run in runs {
            if extends {
                if let Some(&idx) = open.get(&run) {
                    rects[idx].r1 = r;
                    next_open.insert(run, idx);
                    continue;
                }
            }
            let idx = rects.len();
            rects.push(CellRange {
                r0: r,
                c0: run.0,
                r1: r,
                c1: run.1,
            });
            next_open.insert(run, idx);
        }
        open = next_open;
        prev = Some(r);
    }
    if rects.len() > MAX_RANGES {
        let mut b = rects[0];
        for x in &rects[1..] {
            b.r0 = b.r0.min(x.r0);
            b.c0 = b.c0.min(x.c0);
            b.r1 = b.r1.max(x.r1);
            b.c1 = b.c1.max(x.c1);
        }
        return vec![b];
    }
    rects
}

/// A tab's place in `doc`, by key.
fn tab_at<'d>(doc: &'d WorkbookDoc, key: &str) -> Option<(usize, &'d crate::dto::SheetTab)> {
    doc.tabs.iter().enumerate().find(|(_, t)| t.key == key)
}

fn empty_tab() -> Option<DeletedTabRecord> {
    None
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

/// Steps of the tab ops of a request: each one read from the op and the tab list it changed.
fn tab_steps(ops: &[CellOp], before: &WorkbookDoc, after: &WorkbookDoc) -> Vec<Step> {
    let mut cur = before.clone();
    let mut out = Vec::new();
    for op in ops {
        match op {
            CellOp::TabInsert { key, .. } => {
                let Some((i, t)) = after.tabs.iter().enumerate().find(|(_, t)| t.key == *key)
                else {
                    continue;
                };
                let at = i.min(cur.tabs.len());
                out.push(tab_step(
                    empty_tab(),
                    Some(TabInserted {
                        key: t.key.clone(),
                        name: t.name.clone(),
                        index: at as u32,
                        from: None,
                    }),
                    None,
                    None,
                    None,
                    None,
                ));
                cur.tabs.insert(at, t.clone());
            }
            CellOp::TabDuplicate { from, key, .. } => {
                let Some(t) = after.tabs.iter().find(|t| t.key == *key) else {
                    continue;
                };
                let at = cur
                    .tabs
                    .iter()
                    .position(|x| x.key == *from)
                    .map_or(cur.tabs.len(), |p| p + 1);
                out.push(tab_step(
                    empty_tab(),
                    Some(TabInserted {
                        key: t.key.clone(),
                        name: t.name.clone(),
                        index: at as u32,
                        from: Some(from.clone()),
                    }),
                    None,
                    None,
                    None,
                    None,
                ));
                cur.tabs.insert(at.min(cur.tabs.len()), t.clone());
            }
            CellOp::TabRename { key, name } => {
                let Some((at, t)) = tab_at(&cur, key) else {
                    continue;
                };
                if t.name == *name {
                    continue;
                }
                let from = t.name.clone();
                out.push(Step::Renamed {
                    kind: RenameKind::Tab,
                    from,
                    to: name.clone(),
                    tab: Some(key.clone()),
                    object: None,
                });
                cur.tabs[at].name = name.clone();
            }
            CellOp::TabMove { key, index } => {
                let Some(from) = cur.tabs.iter().position(|t| t.key == *key) else {
                    continue;
                };
                let tab = cur.tabs.remove(from);
                let to = (*index as usize).min(cur.tabs.len());
                if from != to {
                    out.push(tab_step(
                        None,
                        None,
                        None,
                        Some(TabMoved {
                            key: key.clone(),
                            from: from as u32,
                            to: to as u32,
                        }),
                        None,
                        None,
                    ));
                }
                cur.tabs.insert(to, tab);
            }
            CellOp::TabDelete { key, .. } => {
                let Some((at, t)) = tab_at(&cur, key) else {
                    continue;
                };
                let record = DeletedTabRecord {
                    tab: t.clone(),
                    index: at as u32,
                    active: cur.active_tab == *key,
                };
                out.push(tab_step(Some(record), None, None, None, None, None));
                cur.tabs.remove(at);
                if cur.active_tab == *key && !cur.tabs.is_empty() {
                    cur.active_tab = cur.tabs[at.min(cur.tabs.len() - 1)].key.clone();
                }
            }
            CellOp::TabRestore { key, .. } => {
                let Some((i, t)) = after.tabs.iter().enumerate().find(|(_, t)| t.key == *key)
                else {
                    continue;
                };
                let at = i.min(cur.tabs.len());
                out.push(tab_step(
                    None,
                    None,
                    Some(TabPlace {
                        key: t.key.clone(),
                        name: t.name.clone(),
                        index: at as u32,
                    }),
                    None,
                    None,
                    None,
                ));
                cur.tabs.insert(at, t.clone());
            }
            CellOp::ChartOwnSheet { id, key, name, .. } => {
                let Some((host, anchor)) = find_chart(&cur, id) else {
                    continue;
                };
                out.push(tab_step(
                    None,
                    None,
                    None,
                    None,
                    Some(ChartOwn {
                        id: id.clone(),
                        tab: key.clone(),
                        name: name.clone(),
                        from_tab: host.clone(),
                        anchor,
                    }),
                    None,
                ));
                out.push(Step::Object {
                    tab: key.clone(),
                    id: id.clone(),
                    kind: ObjectKind::Chart,
                    action: ObjectAction::Moved,
                    from_tab: Some(host.clone()),
                    from: Some(anchor),
                    to: Some(Anchor { r: 0, c: 0 }),
                    index: None,
                    key: None,
                    size: None,
                });
                let chart = take_object(&mut cur, &host, id);
                if cur.tabs.iter().any(|t| t.key == *key) {
                    if let (Some(tab), Some(chart)) = (tab_for(&mut cur, key), chart) {
                        tab.objects.push(chart);
                    }
                } else {
                    let mut t = crate::dto::SheetTab {
                        key: key.clone(),
                        name: name.clone(),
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
                    };
                    if let Some(chart) = chart {
                        t.objects.push(chart);
                    }
                    cur.tabs.push(t);
                }
            }
            CellOp::ChartMoveBack {
                id, to_tab, anchor, ..
            } => {
                let Some((host, from)) = find_chart(&cur, id) else {
                    continue;
                };
                out.push(tab_step(
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(ChartBack {
                        id: id.clone(),
                        from_tab: host.clone(),
                        tab: to_tab.clone(),
                        anchor: *anchor,
                    }),
                ));
                out.push(Step::Object {
                    tab: to_tab.clone(),
                    id: id.clone(),
                    kind: ObjectKind::Chart,
                    action: ObjectAction::Moved,
                    from_tab: Some(host.clone()),
                    from: Some(from),
                    to: Some(*anchor),
                    index: None,
                    key: None,
                    size: None,
                });
                let chart = take_object(&mut cur, &host, id);
                if let Some(tab) = tab_for(&mut cur, to_tab) {
                    if let Some(chart) = chart {
                        tab.objects.push(chart);
                    }
                }
                if let Some(at) = cur.tabs.iter().position(|t| t.key == host) {
                    cur.tabs.remove(at);
                }
            }
            _ => {}
        }
    }
    out
}

fn tab_for<'d>(doc: &'d mut WorkbookDoc, key: &str) -> Option<&'d mut crate::dto::SheetTab> {
    doc.tabs.iter_mut().find(|t| t.key == key)
}

fn find_chart(doc: &WorkbookDoc, id: &str) -> Option<(String, Anchor)> {
    for tab in &doc.tabs {
        for object in &tab.objects {
            if object.id() == id {
                let anchor = match object {
                    SheetObject::Table { anchor, .. }
                    | SheetObject::Pivot { anchor, .. }
                    | SheetObject::Chart { anchor, .. } => *anchor,
                };
                return Some((tab.key.clone(), anchor));
            }
        }
    }
    None
}

fn take_object(doc: &mut WorkbookDoc, tab: &str, id: &str) -> Option<SheetObject> {
    let t = doc.tabs.iter_mut().find(|t| t.key == tab)?;
    let at = t.objects.iter().position(|o| o.id() == id)?;
    Some(t.objects.remove(at))
}
