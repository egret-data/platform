//! Co-editing T3: transform a late batch through the steps of the writes committed since its
//! base rev (plan 2026-12-28-r5-sheets-coedit-plan.md, "T3" and "Transform rules: op against op").
//!
//! X is the late op, Y is a step committed after X's base. X's result is what gets applied to
//! the head: positions move, ranges split or shrink, formulas are rewritten with the same
//! rewriter stored formulas use, and cells that lost their place are reported in `dropped`.
//! Refusals that today's checks in `apply_in` make on the head as the writer (a table or pivot
//! in the way, a merge a paste crosses) are left to `apply_in` (C2); the transform only moves
//! positions and rewrites formulas, and drops cells a new merge hides.
//!
//! Inside a batch, later ops see the earlier ones (C3): after each op the log is carried through
//! that op, so the next op's positions are read in the same coordinate system. For line
//! ops this is a two-way transform: the op moves through a committed step, and the step
//! moves through the op as it was before that step, so each side stays in its own space. The pair
//! (line or move op, `Move` on that sheet) is not carried; a batch needing it is refused.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::coedit::dto::{DropReason, Dropped, LineAxis, OpRejected, RejectReason};
use crate::coedit::steps::{BandAction, CellChange, LinkAction, RenameKind, Step};
use crate::collab::dto::Person;
use crate::collab::places::{self, Place};
use crate::dto::{
    Anchor, BorderPreset, BorderSide, CellAddr, CellOp, CellRange, CellSource, ChartHome,
    ClearWhat, CommentAttachItem, CopyMode, MergeMode, Relink, SheetObject, StylePatch, TableSize,
    VizSource, WorkbookDoc,
};
use crate::extract::links as elinks;
use crate::sheet::cond::{Banding, CondRule, CondTarget};
use crate::sheet::cond_rules;
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::merges;
use crate::sheet::ops::op_tab;
use crate::sheet::shift::{self, Axis, Edit};
use crate::sheet::MAX_CELLS_PER_REQUEST;

/// One committed write after the batch's base rev, as the log keeps it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub seq: i64,
    pub author: Option<Person>,
    pub client: Option<Uuid>,
    pub steps: Vec<Step>,
    pub undoes: Vec<i64>,
}

impl Entry {
    pub fn new(seq: i64, author: Option<Person>, steps: Vec<Step>) -> Self {
        Self {
            seq,
            author,
            client: None,
            steps,
            undoes: Vec::new(),
        }
    }
}

/// Names a formula uses at the batch's base rev: sheet tab names (`Name!A1`), table names
/// (`Name[Col]`) by object id. It follows `Renamed` steps while walking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    pub tabs: BTreeMap<String, String>,
    pub tables: BTreeMap<String, String>,
    /// The kind of each object of the document at the base rev, by id.
    pub kinds: BTreeMap<String, crate::coedit::steps::ObjectKind>,
}

impl Names {
    pub fn from_doc(doc: &WorkbookDoc) -> Self {
        let mut names = Names::default();
        for tab in &doc.tabs {
            names.tabs.insert(tab.key.clone(), tab.name.clone());
            for object in &tab.objects {
                if let SheetObject::Table { id, name, .. } = object {
                    names.tables.insert(id.clone(), name.clone());
                }
                names.kinds.insert(
                    object.id().to_string(),
                    crate::coedit::steps::kind_of(object),
                );
            }
        }
        names
    }

    pub fn tab(&self, key: &str) -> String {
        self.tabs
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    fn follow_rename(&mut self, step: &Step) {
        if let Step::Renamed {
            kind,
            from,
            to,
            tab,
            object,
            ..
        } = step
        {
            match kind {
                RenameKind::Tab => {
                    if let Some(key) = tab {
                        self.tabs.insert(key.clone(), to.clone());
                    } else if let Some((key, _)) = self
                        .tabs
                        .iter()
                        .find(|(_, name)| name.as_str() == from.as_str())
                    {
                        let key = key.clone();
                        self.tabs.insert(key, to.clone());
                    }
                }
                RenameKind::Table => {
                    if let Some(id) = object {
                        self.tables.insert(id.clone(), to.clone());
                    }
                }
                RenameKind::Column => {}
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rebased {
    pub ops: Vec<CellOp>,
    pub dropped: Vec<Dropped>,
}

/// Why a batch cannot be rebased: a refusal from a rule, a log too old, or an extract whose
/// review no longer holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejected {
    OpRejected(OpRejected),
    VersionTooOld {
        current_rev: i64,
    },
    /// 409 `extract_review_changed`: what the extract's preview showed is no longer true.
    ExtractReviewChanged {
        index: usize,
        by: Option<Person>,
    },
    /// 409 `extract_source_gone`: the linked table is no longer in the workbook.
    ExtractSourceGone {
        index: usize,
        by: Option<Person>,
    },
    /// 400 `invalid_op`: a position or size no sheet has, or a set_all too large to write out.
    InvalidOp {
        index: usize,
        reason: String,
    },
}

/// The pivot groups the writer saw at its base rev, by pivot id and the cell relative to its
/// anchor. A late `pivot_toggle` with `at` names its group by this key before the transform.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PivotGroups {
    pub at: BTreeMap<(String, u32, u32), String>,
}

impl PivotGroups {
    pub fn new() -> Self {
        Self::default()
    }

    /// `at` (relative to the pivot's anchor) is the group `key` on the writer's base.
    pub fn with(mut self, pivot: &str, r: u32, c: u32, key: &str) -> Self {
        self.at.insert((pivot.to_string(), r, c), key.to_string());
        self
    }
}

/// Bound every op of the batch before any transform computes with its positions, using checked
/// arithmetic, so a huge range is refused before it is written out cell by cell.
fn check_bounds(index: usize, op: &CellOp) -> Result<(), Rejected> {
    let bad = |reason: &str| {
        Err(Rejected::InvalidOp {
            index,
            reason: reason.to_string(),
        })
    };
    let cell = |r: u32, c: u32| -> Result<(), Rejected> {
        if r >= MAX_ROWS || c >= MAX_COLS {
            return bad(&format!(
                "outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"
            ));
        }
        Ok(())
    };
    let range = |r: &CellRange| -> Result<(), Rejected> {
        if r.r0 > r.r1 || r.c0 > r.c1 {
            return bad("range ends before it starts");
        }
        if r.r1 >= MAX_ROWS || r.c1 >= MAX_COLS {
            return bad(&format!(
                "outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"
            ));
        }
        Ok(())
    };
    let end_in = |start: u32, len: u64, max: u32| -> Result<(), Rejected> {
        if len == 0 {
            return Ok(());
        }
        let end = u64::from(start)
            .checked_add(len - 1)
            .ok_or(Rejected::InvalidOp {
                index,
                reason: "range size overflows".into(),
            })?;
        if end >= u64::from(max) {
            return bad(&format!(
                "outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"
            ));
        }
        Ok(())
    };
    match op {
        CellOp::Set { r, c, .. } => cell(*r, *c),
        CellOp::SetRange { r, c, inputs, .. } => {
            cell(*r, *c)?;
            let rows = inputs.len() as u64;
            let width = inputs.iter().map(|row| row.len()).max().unwrap_or(0) as u64;
            end_in(*r, rows, MAX_ROWS)?;
            end_in(*c, width, MAX_COLS)?;
            Ok(())
        }
        CellOp::SetAll { range: r, .. } => {
            range(r)?;
            let rows = u64::from(r.r1 - r.r0) + 1;
            let cols = u64::from(r.c1 - r.c0) + 1;
            let cells = rows.checked_mul(cols).ok_or(Rejected::InvalidOp {
                index,
                reason: "range size overflows".into(),
            })?;
            if cells > MAX_CELLS_PER_REQUEST {
                return bad(&format!(
                    "set_all covers {cells} cells; at most {MAX_CELLS_PER_REQUEST} are allowed"
                ));
            }
            Ok(())
        }
        CellOp::Copy { src, dst, .. } => {
            range(&src.range)?;
            range(dst)
        }
        CellOp::Move { src, dst, .. } => {
            range(&src.range)?;
            cell(dst.r, dst.c)?;
            let height = u64::from(src.range.r1 - src.range.r0) + 1;
            let width = u64::from(src.range.c1 - src.range.c0) + 1;
            end_in(dst.r, height, MAX_ROWS)?;
            end_in(dst.c, width, MAX_COLS)
        }
        CellOp::Fill { src, dst, .. } => {
            range(src)?;
            range(dst)
        }
        CellOp::Clear { range: r, .. }
        | CellOp::Format { range: r, .. }
        | CellOp::Borders { range: r, .. }
        | CellOp::Merge { range: r, .. }
        | CellOp::Unmerge { range: r, .. } => range(r),
        CellOp::InsertRows { at, count, .. } | CellOp::DeleteRows { at, count, .. } => {
            if *at >= MAX_ROWS {
                return bad("outside the sheet (100000 rows)");
            }
            if *count == 0 || at.checked_add(*count).is_none_or(|e| e > MAX_ROWS) {
                return bad("line count is outside the sheet");
            }
            Ok(())
        }
        CellOp::InsertCols { at, count, .. } | CellOp::DeleteCols { at, count, .. } => {
            if *at >= MAX_COLS {
                return bad("outside the sheet (702 columns)");
            }
            if *count == 0 || at.checked_add(*count).is_none_or(|e| e > MAX_COLS) {
                return bad("line count is outside the sheet");
            }
            Ok(())
        }
        CellOp::Resize { tab: _, rows, cols } => {
            for (map, max) in [(rows, MAX_ROWS), (cols, MAX_COLS)] {
                if let Some(map) = map {
                    for key in map.keys() {
                        if let Ok(k) = key.parse::<u32>() {
                            if k >= max {
                                return bad("outside the sheet");
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        CellOp::Freeze { rows, columns, .. } => {
            if *rows >= MAX_ROWS || *columns >= MAX_COLS {
                return bad(&format!(
                    "outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"
                ));
            }
            Ok(())
        }
        CellOp::CondInsert { rule, .. } | CellOp::CondUpdate { rule, .. } => match &rule.target {
            CondTarget::Cells { ranges } => {
                for r in ranges {
                    range(r)?;
                }
                Ok(())
            }
            CondTarget::Columns { .. } => Ok(()),
        },
        CellOp::CondDelete { .. } | CellOp::CondMove { .. } | CellOp::BandDelete { .. } => Ok(()),
        CellOp::BandSet { band, .. } => range(&band.range),
        CellOp::CommentAttach { items, .. } => {
            for it in items {
                if it.r >= MAX_ROWS || it.c.is_some_and(|c| c >= MAX_COLS) {
                    return bad(&format!(
                        "outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"
                    ));
                }
            }
            Ok(())
        }
        CellOp::Extract { at, .. } => cell(at.r, at.c),
        CellOp::ExtractUpdate { .. }
        | CellOp::ExtractUnlink { .. }
        | CellOp::ExtractRelink { .. }
        | CellOp::Explode { .. } => Ok(()),
        CellOp::ObjectInsert { object, .. } => {
            let anchor = match object {
                SheetObject::Table { anchor, .. }
                | SheetObject::Pivot { anchor, .. }
                | SheetObject::Chart { anchor, .. } => *anchor,
            };
            cell(anchor.r, anchor.c)
        }
        CellOp::ObjectMove { anchor, home, .. } => {
            cell(anchor.r, anchor.c)?;
            if let Some(h) = home {
                cell(h.anchor.r, h.anchor.c)?;
            }
            Ok(())
        }
        CellOp::ObjectUpdate { object, .. } => {
            let anchor = match object {
                SheetObject::Table { anchor, .. }
                | SheetObject::Pivot { anchor, .. }
                | SheetObject::Chart { anchor, .. } => *anchor,
            };
            cell(anchor.r, anchor.c)
        }
        CellOp::ObjectOrder { .. }
        | CellOp::ObjectResize { .. }
        | CellOp::ObjectDelete { .. }
        | CellOp::PivotToggle { .. }
        | CellOp::TabInsert { .. }
        | CellOp::TabDuplicate { .. }
        | CellOp::TabRename { .. }
        | CellOp::TabMove { .. }
        | CellOp::TabDelete { .. }
        | CellOp::TabRestore { .. }
        | CellOp::ChartOwnSheet { .. } => Ok(()),
        CellOp::ChartMoveBack { anchor, .. } => cell(anchor.r, anchor.c),
    }
}

/// The op tags T3 transforms.
pub fn is_t3_op(op: &CellOp) -> bool {
    matches!(
        op,
        CellOp::Set { .. }
            | CellOp::SetRange { .. }
            | CellOp::SetAll { .. }
            | CellOp::Copy { .. }
            | CellOp::Move { .. }
            | CellOp::Fill { .. }
            | CellOp::Clear { .. }
            | CellOp::Format { .. }
            | CellOp::InsertRows { .. }
            | CellOp::DeleteRows { .. }
            | CellOp::InsertCols { .. }
            | CellOp::DeleteCols { .. }
            | CellOp::Resize { .. }
            | CellOp::Freeze { .. }
            | CellOp::Borders { .. }
    )
}

pub fn rebase(batch: Vec<CellOp>, log: &[Entry], names: &Names) -> Result<Rebased, Rejected> {
    rebase_with_pivots(batch, log, names, &PivotGroups::new())
}

/// [`rebase`] with the writer's base pivot groups, for a late `pivot_toggle` that names its group
/// by a cell.
pub fn rebase_with_pivots(
    batch: Vec<CellOp>,
    log: &[Entry],
    names: &Names,
    pivots: &PivotGroups,
) -> Result<Rebased, Rejected> {
    rebase_in_with_pivots(batch, "", log, names, pivots)
}

/// [`rebase`] with the request path's tab for ops that leave `tab` out. T7 resolves the path tab
/// before calling (or passes it here).
pub fn rebase_in(
    batch: Vec<CellOp>,
    default_tab: &str,
    log: &[Entry],
    names: &Names,
) -> Result<Rebased, Rejected> {
    rebase_in_with_pivots(batch, default_tab, log, names, &PivotGroups::new())
}

/// [`rebase_in`] for an op that reads a source, alone in its batch. `target` is what its write
/// covers, as far as it is known: only input or a line change that meets it asks for another
/// review, not anything on the sheet.
pub fn rebase_extract(
    batch: Vec<CellOp>,
    default_tab: &str,
    log: &[Entry],
    names: &Names,
    target: &[CellRange],
) -> Result<Rebased, Rejected> {
    walkable(log)?;
    for (index, op) in batch.iter().enumerate() {
        check_bounds(index, op)?;
    }
    affordable(&batch, log)?;
    match batch.first() {
        Some(op) if !log.is_empty() => {
            transform_extract_op(0, op, log, names, default_tab, Some(target))
        }
        _ => Ok(Rebased {
            ops: batch,
            dropped: Vec::new(),
        }),
    }
}

/// A log with no hole, no restored version and no more entries than are walked.
fn walkable(log: &[Entry]) -> Result<(), Rejected> {
    let current_rev = log.last().map_or(0, |e| e.seq);
    let hole = log.windows(2).any(|pair| pair[1].seq != pair[0].seq + 1);
    let reset = |e: &Entry| e.steps.iter().any(|s| matches!(s, Step::Reset));
    if hole || log.len() > 5000 || log.iter().any(reset) {
        return Err(Rejected::VersionTooOld { current_rev });
    }
    Ok(())
}

/// How much walking a write may ask of the lane: a line, move or sheet step passed once by one op,
/// or by one row of a pasted grid, is one unit: 500 ops past 1,500 steps. Up to this the walk stays
/// near 100 ms (release build, loaded machine).
const MOST_WALK: u64 = 750_000;

/// Blocks of written cells passed for one unit: there is nothing to move at them.
const CELLS_A_UNIT: u64 = 20;

/// `version_too_old` for a write whose walk would take too long, before it starts.
pub(crate) fn affordable(batch: &[CellOp], log: &[Entry]) -> Result<(), Rejected> {
    // Steps but cell writes, blocks of those, steps a formula is read again at, lines inserted or
    // deleted, areas written or moved.
    let (mut steps, mut written) = (0u64, 0u64);
    let (mut rereads, mut lines, mut areas) = (0u64, 0u64, 0u64);
    for step in log.iter().flat_map(|e| &e.steps) {
        if let Step::Cells { ranges, .. } = step {
            written += (ranges.len() as u64).max(1);
            areas += ranges.len() as u64;
            continue;
        }
        steps += 1;
        match step {
            Step::Insert { .. } | Step::Delete { .. } => {
                lines += 1;
                rereads += 1;
            }
            Step::Move { .. } => {
                areas += 1;
                rereads += 1;
            }
            Step::Renamed { .. } => rereads += 1,
            _ => {}
        }
    }
    let steps = steps + written / CELLS_A_UNIT;
    let formula = |input: &str| u64::from(input.starts_with('='));
    let mut cost = 0u64;
    for op in batch {
        // `cells`: the inputs of a grid, each looked at again where a formula would be.
        let (walks, cells, formulas) = match op {
            CellOp::Set { input, .. } => (1, 0, formula(input)),
            CellOp::SetAll { input, .. } => (1, 0, formula(input)),
            CellOp::SetRange { inputs, .. } => (
                inputs.len() as u64,
                inputs.iter().map(|row| row.len() as u64).sum(),
                inputs.iter().flatten().map(|i| formula(i)).sum(),
            ),
            CellOp::CondInsert { .. } | CellOp::CondUpdate { .. } => (1, 0, 1),
            _ => (1, 0, 0),
        };
        cost = cost
            .saturating_add(walks.max(1).saturating_mul(steps))
            // Reading a formula again costs about twenty plain units, a cell an eighth of one.
            .saturating_add(formulas.saturating_mul(20 * rereads))
            .saturating_add((cells / 8).saturating_mul(rereads));
        if keeps_areas(op) {
            // Every line step moves every area kept so far: a 32nd of a unit each.
            cost = cost.saturating_add(lines.saturating_mul(areas) / 32);
        }
    }
    if cost > MOST_WALK {
        let current_rev = log.last().map_or(0, |e| e.seq);
        return Err(Rejected::VersionTooOld { current_rev });
    }
    Ok(())
}

/// Ops whose walk holds on to the areas written since the base rev.
fn keeps_areas(op: &CellOp) -> bool {
    !matches!(
        op,
        CellOp::Set { .. }
            | CellOp::SetRange { .. }
            | CellOp::SetAll { .. }
            | CellOp::Clear { .. }
            | CellOp::Format { .. }
            | CellOp::Borders { .. }
            | CellOp::InsertRows { .. }
            | CellOp::DeleteRows { .. }
            | CellOp::InsertCols { .. }
            | CellOp::DeleteCols { .. }
            | CellOp::Resize { .. }
            | CellOp::Freeze { .. }
            | CellOp::Copy { .. }
            | CellOp::Fill { .. }
            | CellOp::Move { .. }
    )
}

/// Who first changed a cell of `target` or moved the lines or a block under it.
fn meets(log: &[Entry], tab: &str, target: &[CellRange]) -> Option<Option<Person>> {
    let hit = |range: &CellRange| target.iter().any(|t| intersects(t, range));
    log.iter()
        .find(|entry| {
            entry.steps.iter().any(|step| match step {
                // Lines at or before the last of the target shift some of it.
                Step::Insert {
                    tab: on, axis, at, ..
                }
                | Step::Delete {
                    tab: on, axis, at, ..
                } => {
                    on == tab
                        && target.iter().any(|t| match axis {
                            LineAxis::Rows => *at <= t.r1,
                            LineAxis::Cols => *at <= t.c1,
                        })
                }
                Step::Cells {
                    tab: on,
                    ranges,
                    what,
                    ..
                } => on == tab && *what != Some(CellChange::Style) && ranges.iter().any(hit),
                Step::Move { from, src, to, dst } => {
                    let landing = CellRange {
                        r0: dst.r,
                        c0: dst.c,
                        r1: dst.r + (src.r1 - src.r0),
                        c1: dst.c + (src.c1 - src.c0),
                    };
                    (from == tab && hit(src)) || (to == tab && hit(&landing))
                }
                Step::Tab { .. } => step_tabs(step).iter().any(|t| t == tab),
                _ => false,
            })
        })
        .map(|entry| entry.author.clone())
}

/// [`rebase_in`] with the writer's base pivot groups.
pub fn rebase_in_with_pivots(
    batch: Vec<CellOp>,
    default_tab: &str,
    log: &[Entry],
    names: &Names,
    pivots: &PivotGroups,
) -> Result<Rebased, Rejected> {
    let head = log.last().map_or(0, |e| e.seq);
    walkable(log)?;
    for (index, op) in batch.iter().enumerate() {
        check_bounds(index, op)?;
    }
    affordable(&batch, log)?;
    if log.is_empty() {
        return Ok(Rebased {
            ops: batch,
            dropped: Vec::new(),
        });
    }

    let mut out: Vec<CellOp> = Vec::new();
    let mut dropped: Vec<Dropped> = Vec::new();
    // The carried log is cloned only when a line or move op before another op changes it.
    let mut current_log: Option<Vec<Entry>> = None;
    let total = batch.len();
    for (index, op) in batch.into_iter().enumerate() {
        let resolved = resolve_tabs(&op, default_tab);
        let got = transform_op(
            index,
            &resolved,
            current_log.as_deref().unwrap_or(log),
            names,
            default_tab,
            pivots,
        )?;
        out.extend(got.ops);
        dropped.extend(got.dropped);
        if out.len() > 5000 {
            return Err(Rejected::VersionTooOld { current_rev: head });
        }
        if index + 1 < total
            && (line_op_tab(&resolved).is_some() || matches!(resolved, CellOp::Move { .. }))
        {
            if current_log.is_none() {
                current_log = Some(log.to_vec());
            }
            carry_log_in_place(
                current_log.as_mut().expect("cloned above"),
                index,
                &resolved,
                default_tab,
            )?;
        }
    }
    if out.len() > 5000 {
        return Err(Rejected::VersionTooOld { current_rev: head });
    }
    Ok(Rebased { ops: out, dropped })
}

fn resolve_tabs(op: &CellOp, default_tab: &str) -> CellOp {
    let mut op = op.clone();
    let fill = |tab: &mut Option<String>| {
        if tab.is_none() && !default_tab.is_empty() {
            *tab = Some(default_tab.to_string());
        }
    };
    match &mut op {
        CellOp::Set { tab, .. }
        | CellOp::SetRange { tab, .. }
        | CellOp::SetAll { tab, .. }
        | CellOp::Copy { tab, .. }
        | CellOp::Move { tab, .. }
        | CellOp::Fill { tab, .. }
        | CellOp::Clear { tab, .. }
        | CellOp::Format { tab, .. }
        | CellOp::InsertRows { tab, .. }
        | CellOp::DeleteRows { tab, .. }
        | CellOp::InsertCols { tab, .. }
        | CellOp::DeleteCols { tab, .. }
        | CellOp::Resize { tab, .. }
        | CellOp::Freeze { tab, .. }
        | CellOp::Borders { tab, .. }
        | CellOp::Merge { tab, .. }
        | CellOp::Unmerge { tab, .. }
        | CellOp::ObjectInsert { tab, .. }
        | CellOp::ObjectMove { tab, .. }
        | CellOp::ObjectOrder { tab, .. }
        | CellOp::ObjectResize { tab, .. }
        | CellOp::ObjectUpdate { tab, .. }
        | CellOp::ObjectDelete { tab, .. }
        | CellOp::CommentAttach { tab, .. }
        | CellOp::PivotToggle { tab, .. }
        | CellOp::ExtractUnlink { tab, .. }
        | CellOp::ExtractRelink { tab, .. }
        | CellOp::CondInsert { tab, .. }
        | CellOp::CondUpdate { tab, .. }
        | CellOp::CondDelete { tab, .. }
        | CellOp::CondMove { tab, .. }
        | CellOp::BandSet { tab, .. }
        | CellOp::BandDelete { tab, .. } => fill(tab),
        _ => {}
    }
    op
}

pub fn op_tag_of(op: &CellOp) -> &'static str {
    match op {
        CellOp::Set { .. } => "set",
        CellOp::SetRange { .. } => "set_range",
        CellOp::SetAll { .. } => "set_all",
        CellOp::Copy { .. } => "copy",
        CellOp::Move { .. } => "move",
        CellOp::Fill { .. } => "fill",
        CellOp::Clear { .. } => "clear",
        CellOp::Format { .. } => "format",
        CellOp::InsertRows { .. } => "insert_rows",
        CellOp::DeleteRows { .. } => "delete_rows",
        CellOp::InsertCols { .. } => "insert_cols",
        CellOp::DeleteCols { .. } => "delete_cols",
        CellOp::Resize { .. } => "resize",
        CellOp::Freeze { .. } => "freeze",
        CellOp::Borders { .. } => "borders",
        CellOp::Merge { .. } => "merge",
        CellOp::Unmerge { .. } => "unmerge",
        CellOp::ObjectInsert { .. } => "object_insert",
        CellOp::ObjectMove { .. } => "object_move",
        CellOp::ObjectOrder { .. } => "object_order",
        CellOp::ObjectResize { .. } => "object_resize",
        CellOp::ObjectUpdate { .. } => "object_update",
        CellOp::ObjectDelete { .. } => "object_delete",
        CellOp::CommentAttach { .. } => "comment_attach",
        CellOp::PivotToggle { .. } => "pivot_toggle",
        CellOp::Extract { .. } => "extract",
        CellOp::ExtractUpdate { .. } => "extract_update",
        CellOp::ExtractUnlink { .. } => "extract_unlink",
        CellOp::ExtractRelink { .. } => "extract_relink",
        CellOp::Explode { .. } => "explode",
        CellOp::CondInsert { .. } => "cond_insert",
        CellOp::CondUpdate { .. } => "cond_update",
        CellOp::CondDelete { .. } => "cond_delete",
        CellOp::CondMove { .. } => "cond_move",
        CellOp::BandSet { .. } => "band_set",
        CellOp::BandDelete { .. } => "band_delete",
        CellOp::TabInsert { .. } => "tab_insert",
        CellOp::TabDuplicate { .. } => "tab_duplicate",
        CellOp::TabRename { .. } => "tab_rename",
        CellOp::TabMove { .. } => "tab_move",
        CellOp::TabDelete { .. } => "tab_delete",
        CellOp::TabRestore { .. } => "tab_restore",
        CellOp::ChartOwnSheet { .. } => "chart_own_sheet",
        CellOp::ChartMoveBack { .. } => "chart_move_back",
    }
}

fn axis_of(axis: LineAxis) -> Axis {
    match axis {
        LineAxis::Rows => Axis::Rows,
        LineAxis::Cols => Axis::Cols,
    }
}

fn axis_max(axis: Axis) -> u32 {
    match axis {
        Axis::Rows => MAX_ROWS,
        Axis::Cols => MAX_COLS,
    }
}

fn line_of(axis: Axis, (r, c): (u32, u32)) -> u32 {
    match axis {
        Axis::Rows => r,
        Axis::Cols => c,
    }
}

fn axis_span(axis: Axis, rect: &CellRange) -> (u32, u32) {
    match axis {
        Axis::Rows => (rect.r0, rect.r1),
        Axis::Cols => (rect.c0, rect.c1),
    }
}

fn other_span(axis: Axis, rect: &CellRange) -> u32 {
    match axis {
        Axis::Rows => rect.c1 - rect.c0 + 1,
        Axis::Cols => rect.r1 - rect.r0 + 1,
    }
}

fn with_span(axis: Axis, rect: CellRange, l0: u32, l1: u32) -> CellRange {
    match axis {
        Axis::Rows => CellRange {
            r0: l0,
            r1: l1,
            ..rect
        },
        Axis::Cols => CellRange {
            c0: l0,
            c1: l1,
            ..rect
        },
    }
}

fn area_of(rect: &CellRange) -> u64 {
    let rows = u64::from(rect.r1)
        .saturating_sub(u64::from(rect.r0))
        .saturating_add(1);
    let cols = u64::from(rect.c1)
        .saturating_sub(u64::from(rect.c0))
        .saturating_add(1);
    rows.saturating_mul(cols)
}

fn contains(rect: &CellRange, r: u32, c: u32) -> bool {
    r >= rect.r0 && r <= rect.r1 && c >= rect.c0 && c <= rect.c1
}

fn contains_rect(outer: &CellRange, inner: &CellRange) -> bool {
    inner.r0 >= outer.r0 && inner.c0 >= outer.c0 && inner.r1 <= outer.r1 && inner.c1 <= outer.c1
}

fn intersects(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1
}

fn intersect(a: &CellRange, b: &CellRange) -> Option<CellRange> {
    if !intersects(a, b) {
        return None;
    }
    Some(CellRange {
        r0: a.r0.max(b.r0),
        c0: a.c0.max(b.c0),
        r1: a.r1.min(b.r1),
        c1: a.c1.min(b.c1),
    })
}

fn subtract_rect(rect: CellRange, cut: &CellRange) -> Vec<CellRange> {
    let Some(i) = intersect(&rect, cut) else {
        return vec![rect];
    };
    let mut out = Vec::with_capacity(4);
    if i.r0 > rect.r0 {
        out.push(CellRange {
            r1: i.r0 - 1,
            ..rect
        });
    }
    if i.r1 < rect.r1 {
        out.push(CellRange {
            r0: i.r1 + 1,
            ..rect
        });
    }
    if i.c0 > rect.c0 {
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

/// A rectangle's lines after a write's line insert: lines at or after `at` move by `count`, lines
/// before stay. A rectangle spanning the insert point splits; the inserted lines stay untouched.
/// Returns the pieces and how many cells were pushed past the last line (dropped).
fn ins_rect(rect: CellRange, axis: Axis, at: u32, count: u32, max: u32) -> (Vec<CellRange>, u64) {
    let (l0, l1) = axis_span(axis, &rect);
    let (l0, l1, at, n, max) = (
        i64::from(l0),
        i64::from(l1),
        i64::from(at),
        i64::from(count),
        i64::from(max),
    );
    if at > l1 {
        return (vec![rect], 0);
    }
    let wide = u64::from(other_span(axis, &rect));
    if at <= l0 {
        let (nl0, nl1) = (l0 + n, l1 + n);
        if nl0 >= max {
            return (Vec::new(), (l1 - l0 + 1) as u64 * wide);
        }
        let surv = nl1.min(max - 1);
        let dropped = (nl1 - surv) as u64 * wide;
        return (
            vec![with_span(axis, rect, nl0 as u32, surv as u32)],
            dropped,
        );
    }
    let mut out = vec![with_span(axis, rect, l0 as u32, (at - 1) as u32)];
    let nl0 = at + n;
    let nl1 = l1 + n;
    if nl0 >= max {
        return (out, (l1 - at + 1) as u64 * wide);
    }
    let surv = nl1.min(max - 1);
    let dropped = (nl1 - surv) as u64 * wide;
    out.push(with_span(axis, rect, nl0 as u32, surv as u32));
    (out, dropped)
}

/// A rectangle after a delete of lines `at .. at + count`: cells in those lines are dropped,
/// later lines close up. Returns the surviving rectangle and the cells dropped.
fn del_rect(rect: CellRange, axis: Axis, at: u32, count: u32) -> (Option<CellRange>, u64) {
    let (l0, l1) = axis_span(axis, &rect);
    let (l0i, l1i, ati, end) = (
        i64::from(l0),
        i64::from(l1),
        i64::from(at),
        i64::from(at) + i64::from(count),
    );
    let wide = u64::from(other_span(axis, &rect));
    if end <= l0i {
        return (
            Some(with_span(
                axis,
                rect,
                (l0i - i64::from(count)) as u32,
                (l1i - i64::from(count)) as u32,
            )),
            0,
        );
    }
    if ati > l1i {
        return (Some(rect), 0);
    }
    let lo = ati.max(l0i);
    let hi = end.min(l1i + 1);
    let overlap = (hi - lo).max(0);
    let surviving = (l1i - l0i + 1) - overlap;
    if surviving <= 0 {
        return (None, area_of(&rect));
    }
    let before = if ati < l0i { l0i.min(end) - ati } else { 0 };
    let nl0 = l0i - before;
    let nl1 = nl0 + surviving - 1;
    (
        Some(with_span(axis, rect, nl0 as u32, nl1 as u32)),
        overlap as u64 * wide,
    )
}

/// A rectangle after a line insert where the inserted lines are inside the range (borders and
/// merges follow the lines): at or before moves the range, strictly inside grows it.
fn grow_rect_insert(rect: CellRange, axis: Axis, at: u32, count: u32) -> CellRange {
    let (l0, l1) = axis_span(axis, &rect);
    if at <= l0 {
        with_span(axis, rect, l0 + count, l1 + count)
    } else if at <= l1 {
        with_span(axis, rect, l0, l1 + count)
    } else {
        rect
    }
}

/// One row of a grid write: contiguous inputs from column `c`.
#[derive(Debug, Clone, PartialEq)]
struct GridRow {
    r: u32,
    c: u32,
    inputs: Vec<String>,
}

fn ins_run(
    c: u32,
    inputs: Vec<String>,
    at: u32,
    count: u32,
    max: u32,
) -> (Vec<(u32, Vec<String>)>, u64) {
    let len = inputs.len();
    if len == 0 {
        return (Vec::new(), 0);
    }
    let l1 = c + len as u32 - 1;
    if at > l1 {
        return (vec![(c, inputs)], 0);
    }
    if at <= c {
        let nc = c + count;
        if nc >= max {
            return (Vec::new(), len as u64);
        }
        let allowed = (max - nc) as usize;
        let keep = allowed.min(len);
        let dropped = (len - keep) as u64;
        let mut out_inputs = inputs;
        out_inputs.truncate(keep);
        return (vec![(nc, out_inputs)], dropped);
    }
    let left = (at - c) as usize;
    let mut out = Vec::new();
    let left_inputs: Vec<String> = inputs[..left].to_vec();
    if !left_inputs.is_empty() {
        out.push((c, left_inputs));
    }
    let right_orig = &inputs[left..];
    let nc = at + count;
    if nc >= max {
        return (out, right_orig.len() as u64);
    }
    let allowed = (max - nc) as usize;
    let keep = allowed.min(right_orig.len());
    let dropped = (right_orig.len() - keep) as u64;
    if keep > 0 {
        out.push((nc, right_orig[..keep].to_vec()));
    }
    (out, dropped)
}

fn del_run(c: u32, inputs: Vec<String>, at: u32, count: u32) -> (Option<(u32, Vec<String>)>, u64) {
    let len = inputs.len();
    if len == 0 {
        return (None, 0);
    }
    let (c, len, at, end) = (
        i64::from(c),
        len as i64,
        i64::from(at),
        i64::from(at) + i64::from(count),
    );
    let l0 = c;
    let l1 = c + len - 1;
    if end <= l0 {
        return (Some(((c - i64::from(count)) as u32, inputs)), 0);
    }
    if at > l1 {
        return (Some((c as u32, inputs)), 0);
    }
    let lo = at.max(l0);
    let hi = end.min(l1 + 1);
    let overlap = (hi - lo).max(0);
    let keep = len - overlap;
    if keep == 0 {
        return (None, len as u64);
    }
    let before = if at < l0 { l0.min(end) - at } else { 0 };
    let from = (lo - l0) as usize;
    let overlap_n = overlap as usize;
    let mut out_inputs = inputs;
    out_inputs.drain(from..from + overlap_n);
    let nc = (c - before) as u32;
    (Some((nc, out_inputs)), overlap as u64)
}

/// The areas of `Merged` steps, by entry, step and place in it, that a later step takes apart.
fn merges_taken_apart(log: &[Entry]) -> BTreeSet<(usize, usize, usize)> {
    let mut gone = BTreeSet::new();
    let mut merged: Vec<((usize, usize, usize), &str, CellRange)> = Vec::new();
    for (e, entry) in log.iter().enumerate() {
        for (s, step) in entry.steps.iter().enumerate() {
            match step {
                Step::Merged {
                    tab,
                    added,
                    removed,
                } => {
                    merged.retain(|(id, t, m)| {
                        let apart = t == tab && removed.contains(m);
                        if apart {
                            gone.insert(*id);
                        }
                        !apart
                    });
                    merged.extend(
                        added
                            .iter()
                            .enumerate()
                            .map(|(i, m)| ((e, s, i), tab.as_str(), *m)),
                    );
                }
                Step::Unmerged { tab, ranges } => merged.retain(|(id, t, m)| {
                    let apart = t == tab && ranges.contains(m);
                    if apart {
                        gone.insert(*id);
                    }
                    !apart
                }),
                // Lines move a merge and can leave one cell of it, which is no merge.
                Step::Insert {
                    tab,
                    axis,
                    at,
                    count,
                }
                | Step::Delete {
                    tab,
                    axis,
                    at,
                    count,
                } => {
                    let insert = matches!(step, Step::Insert { .. });
                    merged.retain_mut(|(id, t, m)| {
                        if t != tab {
                            return true;
                        }
                        let axis = axis_of(*axis);
                        let now = if insert {
                            Some(grow_rect_insert(*m, axis, *at, *count))
                        } else {
                            del_rect(*m, axis, *at, *count).0.filter(|n| area_of(n) > 1)
                        };
                        match now {
                            Some(now) => *m = now,
                            None => {
                                gone.insert(*id);
                            }
                        }
                        now.is_some()
                    });
                }
                _ => {}
            }
        }
    }
    gone
}

fn hidden_rects(step_ranges: &[CellRange]) -> Vec<CellRange> {
    let mut out = Vec::new();
    for m in step_ranges {
        if m.c1 > m.c0 {
            out.push(CellRange {
                r0: m.r0,
                r1: m.r0,
                c0: m.c0 + 1,
                c1: m.c1,
            });
        }
        if m.r1 > m.r0 {
            out.push(CellRange {
                r0: m.r0 + 1,
                r1: m.r1,
                c0: m.c0,
                c1: m.c1,
            });
        }
    }
    out
}

/// The tab keys a `Tab` step took away (`tab_delete` or the sheet a chart left for its own).
fn deleted_tabs(step: &Step) -> Vec<String> {
    let mut out = Vec::new();
    if let Step::Tab {
        deleted,
        chart_back,
        ..
    } = step
    {
        if let Some(rec) = deleted {
            out.push(rec.tab.key.clone());
        }
        if let Some(cb) = chart_back {
            out.push(cb.from_tab.clone());
        }
    }
    out
}

fn rewrite_formula(input: &mut String, here: &str, edit: &Edit<'_>) {
    if !input.starts_with('=') {
        return;
    }
    if let Some(v) = shift::rewrite(input, here, edit) {
        *input = v;
    }
}

fn rewrite_column_rename(input: &mut String, table: &str, from: &str, to: &str) {
    if !input.starts_with('=') {
        return;
    }
    let new = crate::calc::rewrite_refs(input, |tab_ref, col| {
        let t = tab_ref?;
        if t.eq_ignore_ascii_case(table) && col.eq_ignore_ascii_case(from) {
            Some((Some(t.to_string()), to.to_string()))
        } else {
            None
        }
    });
    if new != *input {
        *input = new;
    }
}

fn rewrite_formulas_cell(input: &mut String, here: &str, step: &Step, names: &Names) {
    match step {
        Step::Insert {
            tab,
            axis,
            at,
            count,
        } => {
            let tab = names.tab(tab);
            let edit = Edit::Insert {
                tab: &tab,
                axis: axis_of(*axis),
                at: *at,
                count: *count,
            };
            rewrite_formula(input, here, &edit);
        }
        Step::Delete {
            tab,
            axis,
            at,
            count,
        } => {
            let tab = names.tab(tab);
            let edit = Edit::Delete {
                tab: &tab,
                axis: axis_of(*axis),
                at: *at,
                count: *count,
            };
            rewrite_formula(input, here, &edit);
        }
        Step::Move { from, src, to, dst } => {
            let from_name = names.tab(from);
            let to_name = names.tab(to);
            let edit = Edit::Move {
                from: &from_name,
                src: *src,
                to: &to_name,
                dr: i64::from(dst.r) - i64::from(src.r0),
                dc: i64::from(dst.c) - i64::from(src.c0),
            };
            rewrite_formula(input, here, &edit);
        }
        Step::Renamed {
            kind,
            from,
            to,
            object,
            ..
        } => match kind {
            RenameKind::Tab => {
                let sheets = [(from.clone(), to.clone())];
                let edit = Edit::Rename {
                    sheets: &sheets,
                    tables: &[],
                };
                rewrite_formula(input, here, &edit);
            }
            RenameKind::Table => {
                let tables = [(from.clone(), to.clone())];
                let edit = Edit::Rename {
                    sheets: &[],
                    tables: &tables,
                };
                rewrite_formula(input, here, &edit);
            }
            RenameKind::Column => {
                if let Some(id) = object {
                    if let Some(table) = names.tables.get(id) {
                        rewrite_column_rename(input, table, from, to);
                    }
                }
            }
        },
        _ => {}
    }
}

fn appeared_dropped(by: Option<&Person>, index: usize, cells: u64, reason: DropReason) -> Dropped {
    Dropped {
        index: index as u32,
        cells: u32::try_from(cells).unwrap_or(u32::MAX),
        reason,
        by: by.cloned(),
    }
}

fn reject_op(index: usize, reason: RejectReason, by: Option<&Person>) -> Rejected {
    Rejected::OpRejected(OpRejected {
        index: index as u32,
        reason,
        by: by.cloned(),
    })
}

// ── write pieces ────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct CellPiece {
    tab: String,
    r: u32,
    c: u32,
    input: String,
}

#[derive(Debug, Clone)]
struct GridPiece {
    tab: String,
    rows: Vec<GridRow>,
    from_data_tab: Option<String>,
}

#[derive(Debug, Clone)]
struct SamePiece {
    tab: String,
    rects: Vec<CellRange>,
    input: String,
}

#[derive(Debug, Clone)]
enum RangePayload {
    Clear(ClearWhat),
    Format(Box<StylePatch>),
}

#[derive(Debug, Clone)]
struct RangePiece {
    tab: String,
    rects: Vec<CellRange>,
    payload: RangePayload,
}

#[derive(Debug, Clone)]
struct BordersPiece {
    tab: String,
    range: CellRange,
    preset: BorderPreset,
    side: Option<BorderSide>,
}

#[derive(Debug, Clone)]
enum WritePiece {
    Cell(CellPiece),
    Grid(GridPiece),
    Same(SamePiece),
    Range(RangePiece),
    Borders(BordersPiece),
}

impl WritePiece {
    fn tab(&self) -> &str {
        match self {
            WritePiece::Cell(p) => &p.tab,
            WritePiece::Grid(p) => &p.tab,
            WritePiece::Same(p) => &p.tab,
            WritePiece::Range(p) => &p.tab,
            WritePiece::Borders(p) => &p.tab,
        }
    }

    fn cells(&self) -> u64 {
        match self {
            WritePiece::Cell(_) => 1,
            WritePiece::Grid(p) => p.rows.iter().map(|r| r.inputs.len() as u64).sum(),
            WritePiece::Same(p) => p.rects.iter().map(area_of).sum(),
            WritePiece::Range(p) => p.rects.iter().map(area_of).sum(),
            WritePiece::Borders(p) => area_of(&p.range),
        }
    }

    fn rewrite_formulas(&mut self, here: &str, step: &Step, names: &Names) {
        match self {
            WritePiece::Cell(p) => rewrite_formulas_cell(&mut p.input, here, step, names),
            WritePiece::Grid(p) => {
                for row in &mut p.rows {
                    for input in &mut row.inputs {
                        rewrite_formulas_cell(input, here, step, names);
                    }
                }
            }
            WritePiece::Same(p) => rewrite_formulas_cell(&mut p.input, here, step, names),
            WritePiece::Range(_) | WritePiece::Borders(_) => {}
        }
    }
}

fn write_pieces(op: &CellOp, log: &[Entry]) -> Vec<WritePiece> {
    let tab = |t: &Option<String>| -> String { t.clone().unwrap_or_default() };
    match op {
        CellOp::Set {
            tab: t,
            r,
            c,
            input,
            ..
        } => vec![WritePiece::Cell(CellPiece {
            tab: tab(t),
            r: *r,
            c: *c,
            input: input.clone(),
        })],
        CellOp::SetRange {
            tab: t,
            r,
            c,
            inputs,
            from_data_tab,
            ..
        } => {
            let rows = inputs
                .iter()
                .enumerate()
                .filter(|(_, row)| !row.is_empty())
                .map(|(i, row)| GridRow {
                    r: r + i as u32,
                    c: *c,
                    inputs: row.clone(),
                })
                .collect();
            vec![WritePiece::Grid(GridPiece {
                tab: tab(t),
                rows,
                from_data_tab: from_data_tab.clone(),
            })]
        }
        CellOp::SetAll {
            tab: t,
            range,
            input,
            ..
        } => {
            let formula = input.starts_with('=');
            let layout_or_merge = log.iter().any(|e| {
                e.steps.iter().any(|s| {
                    matches!(
                        s,
                        Step::Insert { .. }
                            | Step::Delete { .. }
                            | Step::Move { .. }
                            | Step::Merged { .. }
                    )
                })
            });
            if formula && layout_or_merge {
                let mut rows = Vec::new();
                for r in range.r0..=range.r1 {
                    let mut row = Vec::new();
                    for c in range.c0..=range.c1 {
                        let dr = i64::from(r - range.r0);
                        let dc = i64::from(c - range.c0);
                        let v = shift::rewrite(input, "", &Edit::Offset { dr, dc })
                            .unwrap_or_else(|| input.clone());
                        row.push(v);
                    }
                    rows.push(GridRow {
                        r,
                        c: range.c0,
                        inputs: row,
                    });
                }
                vec![WritePiece::Grid(GridPiece {
                    tab: tab(t),
                    rows,
                    from_data_tab: None,
                })]
            } else {
                vec![WritePiece::Same(SamePiece {
                    tab: tab(t),
                    rects: vec![*range],
                    input: input.clone(),
                })]
            }
        }
        CellOp::Clear {
            tab: t,
            range,
            what,
            ..
        } => vec![WritePiece::Range(RangePiece {
            tab: tab(t),
            rects: vec![*range],
            payload: RangePayload::Clear(*what),
        })],
        CellOp::Format {
            tab: t,
            range,
            style,
            ..
        } => vec![WritePiece::Range(RangePiece {
            tab: tab(t),
            rects: vec![*range],
            payload: RangePayload::Format(Box::new(style.clone())),
        })],
        CellOp::Borders {
            tab: t,
            range,
            preset,
            side,
            ..
        } => vec![WritePiece::Borders(BordersPiece {
            tab: tab(t),
            range: *range,
            preset: *preset,
            side: side.clone(),
        })],
        _ => Vec::new(),
    }
}

fn transform_write_pieces(
    index: usize,
    op: &CellOp,
    log: &[Entry],
    base_names: &Names,
) -> Result<Rebased, Rejected> {
    let mut pieces = write_pieces(op, log);
    let mut dropped: Vec<Dropped> = Vec::new();
    let mut names = base_names.clone();
    let has_formulas = pieces.iter().any(|p| {
        matches!(
            p,
            WritePiece::Cell(_) | WritePiece::Grid(_) | WritePiece::Same(_)
        )
    });

    let gone = merges_taken_apart(log);
    for (at_entry, entry) in log.iter().enumerate() {
        for (at_step, step) in entry.steps.iter().enumerate() {
            let author = entry.author.as_ref();
            match step {
                Step::Insert {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    let axis = axis_of(*axis);
                    let max = axis_max(axis);
                    if has_formulas {
                        for piece in &mut pieces {
                            let here = names.tab(piece.tab());
                            piece.rewrite_formulas(&here, step, &names);
                        }
                    }
                    let mut lost = 0u64;
                    let mut next = Vec::new();
                    for piece in pieces {
                        match piece {
                            WritePiece::Cell(mut p) if p.tab.as_str() == st.as_str() => {
                                let line = line_of(axis, (p.r, p.c));
                                if line >= *at {
                                    let nl = i64::from(line) + i64::from(*count);
                                    if nl >= i64::from(max) {
                                        lost += 1;
                                    } else {
                                        if axis == Axis::Rows {
                                            p.r = nl as u32;
                                        } else {
                                            p.c = nl as u32;
                                        }
                                        next.push(WritePiece::Cell(p));
                                    }
                                } else {
                                    next.push(WritePiece::Cell(p));
                                }
                            }
                            WritePiece::Grid(mut p) if p.tab.as_str() == st.as_str() => {
                                let mut rows = Vec::new();
                                for row in p.rows {
                                    if axis == Axis::Rows {
                                        if row.r >= *at {
                                            let nr = i64::from(row.r) + i64::from(*count);
                                            if nr >= i64::from(max) {
                                                lost += row.inputs.len() as u64;
                                            } else {
                                                rows.push(GridRow {
                                                    r: nr as u32,
                                                    ..row
                                                });
                                            }
                                        } else {
                                            rows.push(row);
                                        }
                                    } else {
                                        let (runs, d) =
                                            ins_run(row.c, row.inputs, *at, *count, max);
                                        lost += d;
                                        for (c, inputs) in runs {
                                            rows.push(GridRow {
                                                r: row.r,
                                                c,
                                                inputs,
                                            });
                                        }
                                    }
                                }
                                if !rows.is_empty() {
                                    p.rows = rows;
                                    next.push(WritePiece::Grid(p));
                                }
                            }
                            WritePiece::Same(mut p) if p.tab.as_str() == st.as_str() => {
                                let mut rects = Vec::new();
                                for rect in p.rects {
                                    let (rs, d) = ins_rect(rect, axis, *at, *count, max);
                                    lost += d;
                                    rects.extend(rs);
                                }
                                if !rects.is_empty() {
                                    p.rects = rects;
                                    next.push(WritePiece::Same(p));
                                }
                            }
                            WritePiece::Range(mut p) if p.tab.as_str() == st.as_str() => {
                                let mut rects = Vec::new();
                                for rect in p.rects {
                                    let (rs, d) = ins_rect(rect, axis, *at, *count, max);
                                    lost += d;
                                    rects.extend(rs);
                                }
                                if !rects.is_empty() {
                                    p.rects = rects;
                                    next.push(WritePiece::Range(p));
                                }
                            }
                            WritePiece::Borders(mut p) if p.tab.as_str() == st.as_str() => {
                                let name = names.tab(&p.tab);
                                let step_tab = names.tab(st);
                                let edit = Edit::Insert {
                                    tab: &step_tab,
                                    axis,
                                    at: *at,
                                    count: *count,
                                };
                                let before = area_of(&p.range);
                                match shift::follow(&name, &p.range, &edit) {
                                    Some((_, range)) => {
                                        p.range = range;
                                        next.push(WritePiece::Borders(p));
                                    }
                                    None => lost += before,
                                }
                            }
                            other => next.push(other),
                        }
                    }
                    pieces = next;
                    if lost > 0 {
                        dropped.push(appeared_dropped(author, index, lost, DropReason::Deleted));
                    }
                }
                Step::Delete {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    let axis = axis_of(*axis);
                    if has_formulas {
                        for piece in &mut pieces {
                            let here = names.tab(piece.tab());
                            piece.rewrite_formulas(&here, step, &names);
                        }
                    }
                    let mut lost = 0u64;
                    let mut next = Vec::new();
                    for piece in pieces {
                        match piece {
                            WritePiece::Cell(mut p) if p.tab.as_str() == st.as_str() => {
                                let line = line_of(axis, (p.r, p.c));
                                if line >= *at && line < *at + *count {
                                    lost += 1;
                                } else {
                                    if line >= *at + *count {
                                        if axis == Axis::Rows {
                                            p.r -= *count;
                                        } else {
                                            p.c -= *count;
                                        }
                                    }
                                    next.push(WritePiece::Cell(p));
                                }
                            }
                            WritePiece::Grid(mut p) if p.tab.as_str() == st.as_str() => {
                                let mut rows = Vec::new();
                                for mut row in p.rows {
                                    if axis == Axis::Rows {
                                        if row.r >= *at && row.r < *at + *count {
                                            lost += row.inputs.len() as u64;
                                        } else {
                                            if row.r >= *at + *count {
                                                row.r -= *count;
                                            }
                                            rows.push(row);
                                        }
                                    } else {
                                        let (r, d) = del_run(row.c, row.inputs, *at, *count);
                                        lost += d;
                                        if let Some((c, inputs)) = r {
                                            rows.push(GridRow {
                                                r: row.r,
                                                c,
                                                inputs,
                                            });
                                        }
                                    }
                                }
                                if !rows.is_empty() {
                                    p.rows = rows;
                                    next.push(WritePiece::Grid(p));
                                }
                            }
                            WritePiece::Same(mut p) if p.tab.as_str() == st.as_str() => {
                                let mut rects = Vec::new();
                                for rect in p.rects {
                                    let (r, d) = del_rect(rect, axis, *at, *count);
                                    lost += d;
                                    rects.extend(r);
                                }
                                if !rects.is_empty() {
                                    p.rects = rects;
                                    next.push(WritePiece::Same(p));
                                }
                            }
                            WritePiece::Range(mut p) if p.tab.as_str() == st.as_str() => {
                                let mut rects = Vec::new();
                                for rect in p.rects {
                                    let (r, d) = del_rect(rect, axis, *at, *count);
                                    lost += d;
                                    rects.extend(r);
                                }
                                if !rects.is_empty() {
                                    p.rects = rects;
                                    next.push(WritePiece::Range(p));
                                }
                            }
                            WritePiece::Borders(mut p) if p.tab.as_str() == st.as_str() => {
                                let (r, d) = del_rect(p.range, axis, *at, *count);
                                lost += d;
                                if let Some(range) = r {
                                    p.range = range;
                                    next.push(WritePiece::Borders(p));
                                }
                            }
                            other => next.push(other),
                        }
                    }
                    pieces = next;
                    if lost > 0 {
                        dropped.push(appeared_dropped(author, index, lost, DropReason::Deleted));
                    }
                }
                Step::Move { from, src, to, dst } => {
                    if has_formulas {
                        for piece in &mut pieces {
                            let here = names.tab(piece.tab());
                            piece.rewrite_formulas(&here, step, &names);
                        }
                    }
                    let mut next = Vec::new();
                    let mut moved_pieces = Vec::new();
                    for piece in pieces {
                        match piece {
                            WritePiece::Grid(p) if p.tab.as_str() == from.as_str() => {
                                let mut stay = Vec::new();
                                let mut go = Vec::new();
                                let from_name = names.tab(from);
                                let cross = p.tab.as_str() != to.as_str();
                                for row in p.rows.clone() {
                                    if row.r < src.r0 || row.r > src.r1 {
                                        stay.push(row);
                                        continue;
                                    }
                                    let c0 = row.c;
                                    let len = row.inputs.len() as u32;
                                    let c1 = c0 + len - 1;
                                    let mut mi = 0usize;
                                    if c0 < src.c0 {
                                        let left_len = (src.c0 - c0).min(len) as usize;
                                        stay.push(GridRow {
                                            r: row.r,
                                            c: c0,
                                            inputs: row.inputs[..left_len].to_vec(),
                                        });
                                        mi = left_len;
                                    }
                                    let block_start = src.c0.max(c0);
                                    let block_end = src.c1.min(c1);
                                    if block_start <= block_end {
                                        let s = (block_start - c0) as usize;
                                        let e = (block_end - c0) as usize + 1;
                                        let mut inputs = row.inputs[s..e].to_vec();
                                        if cross {
                                            for input in &mut inputs {
                                                let edit = Edit::Qualify { tab: &from_name };
                                                rewrite_formula(input, &from_name, &edit);
                                            }
                                        }
                                        go.push(GridRow {
                                            r: dst.r + (row.r - src.r0),
                                            c: dst.c + (block_start - src.c0),
                                            inputs,
                                        });
                                        mi = e;
                                    }
                                    if (mi as u32) < len {
                                        let start = c0 + mi as u32;
                                        stay.push(GridRow {
                                            r: row.r,
                                            c: start,
                                            inputs: row.inputs[mi..].to_vec(),
                                        });
                                    }
                                }
                                if !stay.is_empty() {
                                    next.push(WritePiece::Grid(GridPiece {
                                        rows: stay,
                                        ..p.clone()
                                    }));
                                }
                                if !go.is_empty() {
                                    if !cross {
                                        next.push(WritePiece::Grid(GridPiece { rows: go, ..p }));
                                    } else {
                                        moved_pieces.push(WritePiece::Grid(GridPiece {
                                            tab: to.clone(),
                                            rows: go,
                                            from_data_tab: p.from_data_tab.clone(),
                                        }));
                                    }
                                }
                            }
                            WritePiece::Same(p) if p.tab.as_str() == from.as_str() => {
                                let mut stay = Vec::new();
                                let mut go = Vec::new();
                                for rect in p.rects.clone() {
                                    if let Some(i) = intersect(&rect, src) {
                                        stay.extend(subtract_rect(rect, &i));
                                        go.push(mapped_rect(&i, src, dst));
                                    } else {
                                        stay.push(rect);
                                    }
                                }
                                if !stay.is_empty() {
                                    next.push(WritePiece::Same(SamePiece {
                                        rects: stay,
                                        ..p.clone()
                                    }));
                                }
                                if !go.is_empty() {
                                    if p.tab.as_str() == to.as_str() {
                                        next.push(WritePiece::Same(SamePiece { rects: go, ..p }));
                                    } else {
                                        moved_pieces.push(WritePiece::Same(SamePiece {
                                            tab: to.clone(),
                                            rects: go,
                                            input: p.input.clone(),
                                        }));
                                    }
                                }
                            }
                            WritePiece::Range(p) if p.tab.as_str() == from.as_str() => {
                                let mut stay = Vec::new();
                                let mut go = Vec::new();
                                for rect in p.rects.clone() {
                                    if let Some(i) = intersect(&rect, src) {
                                        stay.extend(subtract_rect(rect, &i));
                                        go.push(mapped_rect(&i, src, dst));
                                    } else {
                                        stay.push(rect);
                                    }
                                }
                                if !stay.is_empty() {
                                    next.push(WritePiece::Range(RangePiece {
                                        rects: stay,
                                        ..p.clone()
                                    }));
                                }
                                if !go.is_empty() {
                                    if p.tab.as_str() == to.as_str() {
                                        next.push(WritePiece::Range(RangePiece { rects: go, ..p }));
                                    } else {
                                        moved_pieces.push(WritePiece::Range(RangePiece {
                                            tab: to.clone(),
                                            rects: go,
                                            payload: p.payload.clone(),
                                        }));
                                    }
                                }
                            }
                            WritePiece::Cell(mut p) if p.tab.as_str() == from.as_str() => {
                                if contains(src, p.r, p.c) {
                                    if p.tab.as_str() != to.as_str() {
                                        let from_name = names.tab(from);
                                        let edit = Edit::Qualify { tab: &from_name };
                                        rewrite_formula(&mut p.input, &from_name, &edit);
                                        p.tab = to.clone();
                                    }
                                    p.r = dst.r + (p.r - src.r0);
                                    p.c = dst.c + (p.c - src.c0);
                                }
                                next.push(WritePiece::Cell(p));
                            }
                            WritePiece::Borders(p) if p.tab.as_str() == from.as_str() => {
                                let mut stay = Vec::new();
                                let mut go = Vec::new();
                                if let Some(i) = intersect(&p.range, src) {
                                    stay.extend(subtract_rect(p.range, &i));
                                    go.push(mapped_rect(&i, src, dst));
                                } else {
                                    stay.push(p.range);
                                }
                                for range in stay {
                                    next.push(WritePiece::Borders(BordersPiece {
                                        range,
                                        ..p.clone()
                                    }));
                                }
                                for range in go {
                                    let tab = if p.tab.as_str() == to.as_str() {
                                        p.tab.clone()
                                    } else {
                                        to.clone()
                                    };
                                    moved_pieces.push(WritePiece::Borders(BordersPiece {
                                        tab,
                                        range,
                                        preset: p.preset,
                                        side: p.side.clone(),
                                    }));
                                }
                            }
                            other => next.push(other),
                        }
                    }
                    next.extend(moved_pieces);
                    pieces = next;
                }
                Step::Merged { tab: mt, added, .. } => {
                    // A merge that is gone again hides nothing.
                    let stayed: Vec<CellRange> = added
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| !gone.contains(&(at_entry, at_step, *i)))
                        .map(|(_, m)| *m)
                        .collect();
                    let hidden = hidden_rects(&stayed);
                    if hidden.is_empty() {
                        continue;
                    }
                    let mut lost = 0u64;
                    let mut next = Vec::new();
                    for piece in pieces {
                        if piece.tab() != mt.as_str() {
                            next.push(piece);
                            continue;
                        }
                        match piece {
                            WritePiece::Cell(p) => {
                                if !p.input.is_empty()
                                    && hidden.iter().any(|h| contains(h, p.r, p.c))
                                {
                                    lost += 1;
                                } else {
                                    next.push(WritePiece::Cell(p));
                                }
                            }
                            WritePiece::Grid(p) => {
                                let mut rows = Vec::new();
                                for row in p.rows {
                                    if row.inputs.is_empty() {
                                        continue;
                                    }
                                    let mut cur_c = row.c;
                                    let mut cur: Vec<String> = Vec::new();
                                    for (i, inp) in row.inputs.iter().enumerate() {
                                        let cc = row.c + i as u32;
                                        let drop = !inp.is_empty()
                                            && hidden.iter().any(|h| contains(h, row.r, cc));
                                        if drop {
                                            if !cur.is_empty() {
                                                rows.push(GridRow {
                                                    r: row.r,
                                                    c: cur_c,
                                                    inputs: std::mem::take(&mut cur),
                                                });
                                            }
                                            cur_c = cc + 1;
                                            lost += 1;
                                        } else {
                                            cur.push(inp.clone());
                                        }
                                    }
                                    if !cur.is_empty() {
                                        rows.push(GridRow {
                                            r: row.r,
                                            c: cur_c,
                                            inputs: cur,
                                        });
                                    }
                                }
                                if !rows.is_empty() {
                                    next.push(WritePiece::Grid(GridPiece { rows, ..p }));
                                }
                            }
                            WritePiece::Same(p) => {
                                if p.input.is_empty() {
                                    next.push(WritePiece::Same(p));
                                    continue;
                                }
                                let mut rects = Vec::new();
                                for rect in p.rects {
                                    let mut cur = vec![rect];
                                    let before = area_of(&rect);
                                    for h in &hidden {
                                        let mut after = Vec::new();
                                        for r in cur {
                                            after.extend(subtract_rect(r, h));
                                        }
                                        cur = after;
                                    }
                                    let after_area: u64 = cur.iter().map(area_of).sum();
                                    lost += before - after_area;
                                    rects.extend(cur);
                                }
                                if !rects.is_empty() {
                                    next.push(WritePiece::Same(SamePiece { rects, ..p }));
                                }
                            }
                            other => next.push(other),
                        }
                    }
                    pieces = next;
                    if lost > 0 {
                        dropped.push(appeared_dropped(author, index, lost, DropReason::Merged));
                    }
                }
                Step::Renamed { .. } => {
                    if has_formulas {
                        for piece in &mut pieces {
                            let here = names.tab(piece.tab());
                            piece.rewrite_formulas(&here, step, &names);
                        }
                    }
                    names.follow_rename(step);
                }
                Step::Tab { .. } => {
                    let gone = deleted_tabs(step);
                    if gone.is_empty() {
                        continue;
                    }
                    let mut lost = 0u64;
                    let mut next = Vec::new();
                    for piece in pieces {
                        if gone.iter().any(|k| k.as_str() == piece.tab()) {
                            lost += piece.cells();
                        } else {
                            next.push(piece);
                        }
                    }
                    pieces = next;
                    if lost > 0 {
                        dropped.push(appeared_dropped(author, index, lost, DropReason::Deleted));
                    }
                }
                _ => {}
            }
        }
    }

    let ops = pieces_to_ops(pieces);
    Ok(Rebased { ops, dropped })
}

fn mapped_rect(rect: &CellRange, src: &CellRange, dst: &CellAddr) -> CellRange {
    CellRange {
        r0: dst.r + (rect.r0 - src.r0),
        c0: dst.c + (rect.c0 - src.c0),
        r1: dst.r + (rect.r1 - src.r0),
        c1: dst.c + (rect.c1 - src.c0),
    }
}

fn pieces_to_ops(pieces: Vec<WritePiece>) -> Vec<CellOp> {
    let mut out = Vec::new();
    for piece in pieces {
        match piece {
            WritePiece::Cell(p) => out.push(CellOp::Set {
                tab: Some(p.tab),
                r: p.r,
                c: p.c,
                input: p.input,
            }),
            WritePiece::Grid(p) => {
                let mut rows = p.rows;
                rows.sort_by_key(|r| (r.c, r.r));
                let mut i = 0;
                while i < rows.len() {
                    let c0 = rows[i].c;
                    let mut block = vec![rows[i].clone()];
                    let mut j = i + 1;
                    while j < rows.len()
                        && rows[j].c == c0
                        && rows[j].r == block.last().unwrap().r + 1
                    {
                        block.push(rows[j].clone());
                        j += 1;
                    }
                    let r0 = block[0].r;
                    let inputs: Vec<Vec<String>> = block.into_iter().map(|r| r.inputs).collect();
                    out.push(CellOp::SetRange {
                        tab: Some(p.tab.clone()),
                        r: r0,
                        c: c0,
                        inputs,
                        from_data_tab: p.from_data_tab.clone(),
                    });
                    i = j;
                }
            }
            WritePiece::Same(p) => {
                for rect in p.rects {
                    out.push(CellOp::SetAll {
                        tab: Some(p.tab.clone()),
                        range: rect,
                        input: p.input.clone(),
                    });
                }
            }
            WritePiece::Range(p) => {
                for rect in p.rects {
                    match &p.payload {
                        RangePayload::Clear(what) => out.push(CellOp::Clear {
                            tab: Some(p.tab.clone()),
                            range: rect,
                            what: *what,
                        }),
                        RangePayload::Format(style) => out.push(CellOp::Format {
                            tab: Some(p.tab.clone()),
                            range: rect,
                            style: (**style).clone(),
                        }),
                    }
                }
            }
            WritePiece::Borders(p) => out.push(CellOp::Borders {
                tab: Some(p.tab),
                range: p.range,
                preset: p.preset,
                side: p.side,
            }),
        }
    }
    out
}

// ── lines ───────────────────────────────────────────────────────────────────

fn transform_insert_at(at: u32, step: &Step, tab: &str, axis: Axis) -> Option<u32> {
    match step {
        Step::Insert {
            tab: st,
            axis: sa,
            at: y_at,
            count: y_n,
        } if st.as_str() == tab && axis_of(*sa) == axis => {
            if *y_at <= at {
                Some(at.saturating_add(*y_n))
            } else {
                Some(at)
            }
        }
        Step::Delete {
            tab: st,
            axis: sa,
            at: y_at,
            count: y_n,
        } if st.as_str() == tab && axis_of(*sa) == axis => {
            let end = *y_at + *y_n;
            if at < *y_at {
                Some(at)
            } else if at <= end {
                Some(*y_at)
            } else {
                Some(at - *y_n)
            }
        }
        _ => Some(at),
    }
}

/// Transform the delete `ranges` through one step, in place. Steps that do not insert or delete
/// lines on this tab leave them untouched (no copy).
fn transform_delete_ranges(ranges: &mut Vec<(u32, u32)>, step: &Step, tab: &str, axis: Axis) {
    match step {
        Step::Insert {
            tab: st,
            axis: sa,
            at: y_at,
            count: y_n,
        } if st.as_str() == tab && axis_of(*sa) == axis => {
            if ranges.is_empty() {
                return;
            }
            let y_at = *y_at;
            let y_n = *y_n;
            if let Some(&(la, lc)) = ranges.last() {
                if y_at > la.saturating_add(lc) {
                    return;
                }
                if y_at == la.saturating_add(lc) {
                    return;
                }
            }
            // Ranges whose start is before y_at; the last one may straddle y_at.
            let pos = ranges.partition_point(|&(a, _)| a < y_at);
            if pos > 0 {
                let (a, c) = ranges[pos - 1];
                let end = a.saturating_add(c);
                if end > y_at {
                    // Split the one range that holds the insertion point.
                    ranges[pos - 1] = (a, y_at - a);
                    let right = (y_at.saturating_add(y_n), end - y_at);
                    for (ra, _) in ranges.iter_mut().skip(pos) {
                        *ra = ra.saturating_add(y_n);
                    }
                    ranges.insert(pos, right);
                    return;
                }
            }
            for (ra, _) in ranges.iter_mut().skip(pos) {
                *ra = ra.saturating_add(y_n);
            }
        }
        Step::Delete {
            tab: st,
            axis: sa,
            at: y_at,
            count: y_n,
        } if st.as_str() == tab && axis_of(*sa) == axis => {
            let end = *y_at + *y_n;
            let mut out = Vec::with_capacity(ranges.len());
            for &(a, c) in ranges.iter() {
                let (ai, ci, yi, ye) =
                    (i64::from(a), i64::from(c), i64::from(*y_at), i64::from(end));
                let before = if yi < ai { ai.min(ye) - yi } else { 0 };
                let lo = ai.max(yi);
                let hi = (ai + ci).min(ye);
                let overlap = (hi - lo).max(0);
                let surv = ci - overlap;
                if surv > 0 {
                    out.push(((ai - before) as u32, surv as u32));
                }
            }
            *ranges = out;
        }
        _ => {}
    }
}

fn line_op_tab(op: &CellOp) -> Option<(&str, Axis, bool)> {
    match op {
        CellOp::InsertRows { tab, .. } => Some((tab.as_deref().unwrap_or(""), Axis::Rows, true)),
        CellOp::DeleteRows { tab, .. } => Some((tab.as_deref().unwrap_or(""), Axis::Rows, false)),
        CellOp::InsertCols { tab, .. } => Some((tab.as_deref().unwrap_or(""), Axis::Cols, true)),
        CellOp::DeleteCols { tab, .. } => Some((tab.as_deref().unwrap_or(""), Axis::Cols, false)),
        _ => None,
    }
}

fn line_op(tab: &str, axis: Axis, insert: bool, at: u32, count: u32) -> CellOp {
    let tab = Some(tab.to_string());
    match (axis, insert) {
        (Axis::Rows, true) => CellOp::InsertRows { tab, at, count },
        (Axis::Rows, false) => CellOp::DeleteRows { tab, at, count },
        (Axis::Cols, true) => CellOp::InsertCols { tab, at, count },
        (Axis::Cols, false) => CellOp::DeleteCols { tab, at, count },
    }
}

fn transform_line_op(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let Some((tab, axis, insert)) = line_op_tab(op) else {
        unreachable!("only line ops reach transform_line_op: {}", op_tag_of(op));
    };
    let tab = tab.to_string();
    let (mut at, count) = match op {
        CellOp::InsertRows { at, count, .. }
        | CellOp::DeleteRows { at, count, .. }
        | CellOp::InsertCols { at, count, .. }
        | CellOp::DeleteCols { at, count, .. } => (*at, *count),
        _ => unreachable!(),
    };
    let mut ranges: Vec<(u32, u32)> = if insert {
        Vec::new()
    } else {
        vec![(at, count)]
    };
    let mut dropped: Vec<Dropped> = Vec::new();
    let mut dropped_op = false;
    for entry in log {
        let author = entry.author.as_ref();
        for step in &entry.steps {
            if dropped_op {
                break;
            }
            if deleted_tabs(step)
                .iter()
                .any(|k| k.as_str() == tab.as_str())
            {
                dropped.push(appeared_dropped(author, index, 0, DropReason::Deleted));
                dropped_op = true;
                continue;
            }
            if insert {
                if let Some(next) = transform_insert_at(at, step, &tab, axis) {
                    at = next;
                }
            } else {
                transform_delete_ranges(&mut ranges, step, &tab, axis);
                if ranges.is_empty() {
                    dropped.push(appeared_dropped(author, index, 0, DropReason::Deleted));
                    dropped_op = true;
                }
            }
        }
    }
    let mut ops = Vec::new();
    if !dropped_op {
        if insert {
            ops.push(line_op(&tab, axis, true, at, count));
        } else {
            // Applied one after the other on the sheet, the higher range first, so the lower
            // one does not shift the place the higher one names.
            ranges.sort_by_key(|r| std::cmp::Reverse(r.0));
            for (a, c) in ranges {
                ops.push(line_op(&tab, axis, false, a, c));
            }
        }
    }
    Ok(Rebased { ops, dropped })
}

// ── copy, fill, move ────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Paste {
    Copy {
        tab: String,
        src_tab: String,
        src: CellRange,
        dst: CellRange,
        mode: CopyMode,
    },
    Fill {
        tab: String,
        src: CellRange,
        dst: CellRange,
        series: bool,
    },
    Move {
        tab: String,
        src_tab: String,
        src: CellRange,
        dst: CellRange,
    },
}

impl Paste {
    fn tab(&self) -> &str {
        match self {
            Paste::Copy { tab, .. } | Paste::Fill { tab, .. } | Paste::Move { tab, .. } => tab,
        }
    }

    fn dst_area(&self) -> u64 {
        match self {
            Paste::Copy { dst, .. } => area_of(dst),
            Paste::Fill { dst, .. } => area_of(dst),
            Paste::Move { src, .. } => area_of(src),
        }
    }

    fn to_op(&self) -> CellOp {
        match self {
            Paste::Copy {
                tab,
                src_tab,
                src,
                dst,
                mode,
            } => CellOp::Copy {
                tab: Some(tab.clone()),
                src: CellSource {
                    tab: src_tab.clone(),
                    range: *src,
                },
                dst: *dst,
                mode: *mode,
            },
            Paste::Fill {
                tab,
                src,
                dst,
                series,
            } => CellOp::Fill {
                tab: Some(tab.clone()),
                src: *src,
                dst: *dst,
                series: *series,
            },
            Paste::Move {
                tab,
                src_tab,
                src,
                dst,
            } => CellOp::Move {
                tab: Some(tab.clone()),
                src: CellSource {
                    tab: src_tab.clone(),
                    range: *src,
                },
                dst: CellAddr {
                    r: dst.r0,
                    c: dst.c0,
                },
            },
        }
    }
}

/// Shift a paste range by a line insert or delete; an error when a line inside it changed.
fn line_on_paste_range(
    range: &mut CellRange,
    tab: &str,
    axis: Axis,
    step: &Step,
    is_dst: bool,
    index: usize,
    author: Option<&Person>,
) -> Result<(), Rejected> {
    let (l0, l1) = axis_span(axis, range);
    match step {
        Step::Insert {
            tab: st,
            axis: sa,
            at,
            count,
        } if st.as_str() == tab && axis_of(*sa) == axis => {
            if *at <= l0 {
                *range = with_span(axis, *range, l0 + *count, l1 + *count);
            } else if *at <= l1 {
                return Err(reject_op(
                    index,
                    if is_dst {
                        RejectReason::Changed
                    } else {
                        RejectReason::SourceGone
                    },
                    author,
                ));
            }
        }
        Step::Delete {
            tab: st,
            axis: sa,
            at,
            count,
        } if st.as_str() == tab && axis_of(*sa) == axis => {
            let end = *at + *count;
            if end <= l0 {
                *range = with_span(axis, *range, l0 - *count, l1 - *count);
            } else if *at <= l1 {
                return Err(reject_op(
                    index,
                    if is_dst {
                        RejectReason::Changed
                    } else {
                        RejectReason::SourceGone
                    },
                    author,
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

fn paste_state(op: &CellOp) -> Paste {
    match op {
        CellOp::Copy {
            tab,
            src,
            dst,
            mode,
            ..
        } => Paste::Copy {
            tab: tab.clone().unwrap_or_default(),
            src_tab: src.tab.clone(),
            src: src.range,
            dst: *dst,
            mode: *mode,
        },
        CellOp::Fill {
            tab,
            src,
            dst,
            series,
            ..
        } => Paste::Fill {
            tab: tab.clone().unwrap_or_default(),
            src: *src,
            dst: *dst,
            series: *series,
        },
        CellOp::Move { tab, src, dst, .. } => {
            let h = src.range.r1 - src.range.r0;
            let w = src.range.c1 - src.range.c0;
            Paste::Move {
                tab: tab.clone().unwrap_or_default(),
                src_tab: src.tab.clone(),
                src: src.range,
                dst: CellRange {
                    r0: dst.r,
                    c0: dst.c,
                    r1: dst.r + h,
                    c1: dst.c + w,
                },
            }
        }
        _ => unreachable!(),
    }
}

fn paste_src(st: &Paste) -> (String, CellRange) {
    match st {
        Paste::Copy { src_tab, src, .. } | Paste::Move { src_tab, src, .. } => {
            (src_tab.clone(), *src)
        }
        Paste::Fill { tab, src, .. } => (tab.clone(), *src),
    }
}

fn transform_paste(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let mut st = paste_state(op);
    let mut dropped: Vec<Dropped> = Vec::new();
    let mut dropped_op = false;
    let is_move = matches!(st, Paste::Move { .. });
    for entry in log {
        let author = entry.author.as_ref();
        for step in &entry.steps {
            if dropped_op {
                break;
            }
            match step {
                Step::Insert { .. } | Step::Delete { .. } => {
                    let axis = match step {
                        Step::Insert { axis, .. } | Step::Delete { axis, .. } => axis_of(*axis),
                        _ => unreachable!(),
                    };
                    let dst_tab = st.tab().to_string();
                    let (src_tab, mut src) = paste_src(&st);
                    line_on_paste_range(&mut src, &src_tab, axis, step, false, index, author)?;
                    match &mut st {
                        Paste::Copy { src: s, .. } | Paste::Move { src: s, .. } => *s = src,
                        Paste::Fill { src: s, .. } => *s = src,
                    }
                    let mut dst_range = match &st {
                        Paste::Copy { dst, .. } | Paste::Fill { dst, .. } => *dst,
                        Paste::Move { dst, .. } => *dst,
                    };
                    line_on_paste_range(&mut dst_range, &dst_tab, axis, step, true, index, author)?;
                    match &mut st {
                        Paste::Copy { dst, .. } | Paste::Fill { dst, .. } => *dst = dst_range,
                        Paste::Move { dst, .. } => *dst = dst_range,
                    }
                }
                Step::Move { from, src, to, dst } => {
                    let (cur_tab, cur_src) = paste_src(&st);
                    let source_moved =
                        cur_tab.as_str() == from.as_str() && intersects(&cur_src, src);
                    if source_moved {
                        let whole = contains_rect(src, &cur_src);
                        if !whole {
                            return Err(reject_op(
                                index,
                                if is_move {
                                    RejectReason::Cut
                                } else {
                                    RejectReason::SourceGone
                                },
                                author,
                            ));
                        }
                        if is_move && cur_src == *src && cur_tab == *from {
                            return Err(reject_op(index, RejectReason::Cut, author));
                        }
                        if matches!(st, Paste::Fill { .. }) && to.as_str() != st.tab() {
                            return Err(reject_op(index, RejectReason::SourceGone, author));
                        }
                        let mapped = mapped_rect(&cur_src, src, dst);
                        let (dr, dc) = (
                            i64::from(dst.r) - i64::from(src.r0),
                            i64::from(dst.c) - i64::from(src.c0),
                        );
                        match &mut st {
                            Paste::Copy {
                                src: s, src_tab: t, ..
                            } => {
                                *s = mapped;
                                *t = to.clone();
                            }
                            Paste::Move {
                                src: s, src_tab: t, ..
                            } => {
                                *s = mapped;
                                *t = to.clone();
                            }
                            Paste::Fill { src: s, dst, .. } => {
                                *s = mapped;
                                let moved_dst = CellRange {
                                    r0: (i64::from(dst.r0) + dr) as u32,
                                    c0: (i64::from(dst.c0) + dc) as u32,
                                    r1: (i64::from(dst.r1) + dr) as u32,
                                    c1: (i64::from(dst.c1) + dc) as u32,
                                };
                                *dst = moved_dst;
                            }
                        }
                    }
                    // The destination follows a Move of its cells as a write does; a fill
                    // followed its source above already.
                    if !(source_moved && matches!(st, Paste::Fill { .. })) {
                        let dst_tab = st.tab().to_string();
                        let dst_range = match &st {
                            Paste::Copy { dst, .. } | Paste::Fill { dst, .. } => *dst,
                            Paste::Move { dst, .. } => *dst,
                        };
                        if dst_tab.as_str() == from.as_str() && intersects(&dst_range, src) {
                            if !contains_rect(src, &dst_range) {
                                return Err(reject_op(index, RejectReason::Changed, author));
                            }
                            let mapped = mapped_rect(&dst_range, src, dst);
                            match &mut st {
                                Paste::Copy { tab, dst, .. } | Paste::Move { tab, dst, .. } => {
                                    *tab = to.clone();
                                    *dst = mapped;
                                }
                                Paste::Fill { tab, dst, .. } => {
                                    if to.as_str() != tab.as_str() {
                                        return Err(reject_op(
                                            index,
                                            RejectReason::SourceGone,
                                            author,
                                        ));
                                    }
                                    *dst = mapped;
                                }
                            }
                        }
                    }
                }
                Step::Tab { .. } => {
                    let gone = deleted_tabs(step);
                    if gone.is_empty() {
                        continue;
                    }
                    let dst_tab = st.tab().to_string();
                    let (src_tab, _) = paste_src(&st);
                    let fill = matches!(st, Paste::Fill { .. });
                    if !fill && gone.iter().any(|k| k.as_str() == src_tab.as_str()) {
                        return Err(reject_op(index, RejectReason::SourceGone, author));
                    }
                    if gone.iter().any(|k| k.as_str() == dst_tab.as_str()) {
                        dropped.push(appeared_dropped(
                            author,
                            index,
                            st.dst_area(),
                            DropReason::Deleted,
                        ));
                        dropped_op = true;
                    }
                }
                _ => {}
            }
        }
    }
    let ops = if dropped_op {
        Vec::new()
    } else {
        vec![st.to_op()]
    };
    Ok(Rebased { ops, dropped })
}

// ── resize and freeze ───────────────────────────────────────────────────────

fn transform_resize(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let (tab, mut rows, mut cols) = match op {
        CellOp::Resize {
            tab, rows, cols, ..
        } => (tab.clone().unwrap_or_default(), rows.clone(), cols.clone()),
        _ => unreachable!(),
    };
    let mut dropped: Vec<Dropped> = Vec::new();
    let mut dropped_op = false;
    for entry in log {
        let author = entry.author.as_ref();
        for step in &entry.steps {
            if dropped_op {
                break;
            }
            if deleted_tabs(step)
                .iter()
                .any(|k| k.as_str() == tab.as_str())
            {
                dropped.push(appeared_dropped(author, index, 0, DropReason::Deleted));
                dropped_op = true;
                continue;
            }
            match step {
                Step::Insert {
                    tab: st,
                    axis,
                    at,
                    count,
                } if st.as_str() == tab.as_str() => {
                    let axis = axis_of(*axis);
                    let shift = |map: &mut Option<BTreeMap<String, u32>>| {
                        let Some(m) = map.as_mut() else { return };
                        let mut next = BTreeMap::new();
                        for (k, v) in m.iter() {
                            if let Ok(i) = k.parse::<u32>() {
                                let ni = if i >= *at {
                                    i.saturating_add(*count)
                                } else {
                                    i
                                };
                                next.insert(ni.to_string(), *v);
                            }
                        }
                        *m = next;
                    };
                    match axis {
                        Axis::Rows => shift(&mut rows),
                        Axis::Cols => shift(&mut cols),
                    }
                }
                Step::Delete {
                    tab: st,
                    axis,
                    at,
                    count,
                } if st.as_str() == tab.as_str() => {
                    let axis = axis_of(*axis);
                    let drop_deleted = |map: &mut Option<BTreeMap<String, u32>>| {
                        let Some(m) = map.as_mut() else { return };
                        let mut next = BTreeMap::new();
                        for (k, v) in m.iter() {
                            if let Ok(i) = k.parse::<u32>() {
                                let ni = if i < *at {
                                    Some(i)
                                } else if i < *at + *count {
                                    None
                                } else {
                                    Some(i - *count)
                                };
                                if let Some(ni) = ni {
                                    next.insert(ni.to_string(), *v);
                                }
                            }
                        }
                        *m = next;
                    };
                    match axis {
                        Axis::Rows => drop_deleted(&mut rows),
                        Axis::Cols => drop_deleted(&mut cols),
                    }
                }
                _ => {}
            }
        }
    }
    if dropped_op {
        return Ok(Rebased {
            ops: Vec::new(),
            dropped,
        });
    }
    let clean = |m: Option<BTreeMap<String, u32>>| -> Option<BTreeMap<String, u32>> {
        m.filter(|m| !m.is_empty())
    };
    let (rows, cols) = (clean(rows), clean(cols));
    if rows.is_none() && cols.is_none() {
        return Ok(Rebased {
            ops: Vec::new(),
            dropped,
        });
    }
    Ok(Rebased {
        ops: vec![CellOp::Resize {
            tab: Some(tab),
            cols,
            rows,
        }],
        dropped,
    })
}

fn transform_freeze(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let (tab, rows, columns) = match op {
        CellOp::Freeze {
            tab, rows, columns, ..
        } => (tab.clone().unwrap_or_default(), *rows, *columns),
        _ => unreachable!(),
    };
    let mut dropped: Vec<Dropped> = Vec::new();
    for entry in log {
        let author = entry.author.as_ref();
        for step in &entry.steps {
            if deleted_tabs(step)
                .iter()
                .any(|k| k.as_str() == tab.as_str())
            {
                dropped.push(appeared_dropped(author, index, 0, DropReason::Deleted));
                return Ok(Rebased {
                    ops: Vec::new(),
                    dropped,
                });
            }
        }
    }
    Ok(Rebased {
        ops: vec![CellOp::Freeze {
            tab: Some(tab),
            rows,
            columns,
        }],
        dropped,
    })
}

// ── rebase one op ───────────────────────────────────────────────────────────

fn transform_op(
    index: usize,
    op: &CellOp,
    log: &[Entry],
    names: &Names,
    default_tab: &str,
    pivots: &PivotGroups,
) -> Result<Rebased, Rejected> {
    match op {
        CellOp::Set { .. }
        | CellOp::SetRange { .. }
        | CellOp::SetAll { .. }
        | CellOp::Clear { .. }
        | CellOp::Format { .. }
        | CellOp::Borders { .. } => transform_write_pieces(index, op, log, names),
        CellOp::InsertRows { .. }
        | CellOp::DeleteRows { .. }
        | CellOp::InsertCols { .. }
        | CellOp::DeleteCols { .. } => transform_line_op(index, op, log),
        CellOp::Copy { .. } | CellOp::Fill { .. } | CellOp::Move { .. } => {
            transform_paste(index, op, log)
        }
        CellOp::Resize { .. } => transform_resize(index, op, log),
        CellOp::Freeze { .. } => transform_freeze(index, op, log),
        CellOp::Merge { .. } | CellOp::Unmerge { .. } => transform_merge(index, op, log),
        CellOp::CondInsert { .. }
        | CellOp::CondUpdate { .. }
        | CellOp::CondDelete { .. }
        | CellOp::CondMove { .. }
        | CellOp::BandSet { .. }
        | CellOp::BandDelete { .. } => transform_rule_op(index, op, log, names),
        CellOp::ExtractUnlink { .. } => transform_unlink(index, op, log),
        CellOp::ExtractRelink { .. } => transform_relink(index, op, log),
        CellOp::CommentAttach { .. } => transform_comment(index, op, log),
        CellOp::ObjectInsert { .. }
        | CellOp::ObjectMove { .. }
        | CellOp::ObjectOrder { .. }
        | CellOp::ObjectResize { .. }
        | CellOp::ObjectUpdate { .. }
        | CellOp::ObjectDelete { .. } => transform_object_op(index, op, log, names),
        CellOp::PivotToggle { .. } => transform_pivot_toggle(index, op, log, names, pivots),
        CellOp::Extract { .. } | CellOp::ExtractUpdate { .. } | CellOp::Explode { .. } => {
            transform_extract_op(index, op, log, names, default_tab, None)
        }
        CellOp::TabInsert { .. }
        | CellOp::TabDuplicate { .. }
        | CellOp::TabRename { .. }
        | CellOp::TabMove { .. }
        | CellOp::TabDelete { .. }
        | CellOp::TabRestore { .. }
        | CellOp::ChartOwnSheet { .. }
        | CellOp::ChartMoveBack { .. } => transform_sheet_op(index, op, log, names),
    }
}

/// Text written since the base rev, after a Move step: the source's moved text leaves its old
/// place, the destination is new text (its author's), and whatever stood there is overwritten.
fn text_rects_after_move(
    rects: Vec<(String, CellRange, Option<Person>)>,
    from: &str,
    src: &CellRange,
    to: &str,
    dst: &CellRange,
    author: &Option<Person>,
) -> Vec<(String, CellRange, Option<Person>)> {
    let mut next = Vec::new();
    for (t, r, by) in rects {
        let mut pieces = vec![r];
        if t == from {
            let mut after = Vec::new();
            for p in pieces {
                if let Some(i) = intersect(&p, src) {
                    after.extend(subtract_rect(p, &i));
                } else {
                    after.push(p);
                }
            }
            pieces = after;
        }
        if t == to {
            let mut after = Vec::new();
            for p in pieces {
                after.extend(subtract_rect(p, dst));
            }
            pieces = after;
        }
        for p in pieces {
            next.push((t.clone(), p, by.clone()));
        }
    }
    next.push((to.to_string(), *dst, author.clone()));
    next
}

// ── merge and unmerge ───────────────────────────────────────────────────────

fn transform_merge(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let (mut tab, mut range, mode, is_merge) = match op {
        CellOp::Merge { tab, range, mode } => {
            (tab.clone().unwrap_or_default(), *range, Some(*mode), true)
        }
        CellOp::Unmerge { tab, range } => (tab.clone().unwrap_or_default(), *range, None, false),
        _ => unreachable!("only merge and unmerge reach here"),
    };
    let mut dropped: Vec<Dropped> = Vec::new();
    let mut dropped_op = false;
    // Text written since the base rev, in current coordinates (`cleared` removes it again).
    let mut text_rects: Vec<(String, CellRange, Option<Person>)> = Vec::new();
    // Merges that came or went since the base rev, in current coordinates.
    let mut known_merges: Vec<(String, CellRange, Option<Person>)> = Vec::new();
    // Areas whose merges were removed since the base rev (for a redundant unmerge).
    let mut removal_ranges: Vec<(String, CellRange, Option<Person>)> = Vec::new();

    for entry in log {
        let author = entry.author.clone();
        for step in &entry.steps {
            match step {
                Step::Insert {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    let axis = axis_of(*axis);
                    if !dropped_op && tab == *st {
                        match merges::shift_range(&range, axis, *at, *count, true) {
                            Some(next) => range = next,
                            None => {
                                dropped.push(appeared_dropped(
                                    author.as_ref(),
                                    index,
                                    0,
                                    DropReason::Deleted,
                                ));
                                dropped_op = true;
                            }
                        }
                        if !dropped_op && is_merge {
                            let m = mode.expect("merge mode");
                            if merges::areas(&range, m).is_empty() {
                                dropped.push(appeared_dropped(
                                    author.as_ref(),
                                    index,
                                    0,
                                    DropReason::Deleted,
                                ));
                                dropped_op = true;
                            }
                        }
                    }
                    text_rects = text_rects
                        .into_iter()
                        .filter_map(|(t, r, by)| {
                            if t != *st {
                                return Some((t, r, by));
                            }
                            merges::shift_range(&r, axis, *at, *count, true).map(|n| (t, n, by))
                        })
                        .collect();
                    known_merges = known_merges
                        .into_iter()
                        .filter_map(|(t, r, by)| {
                            if t != *st {
                                return Some((t, r, by));
                            }
                            merges::shift_range(&r, axis, *at, *count, true).map(|n| (t, n, by))
                        })
                        .collect();
                    removal_ranges = removal_ranges
                        .into_iter()
                        .filter_map(|(t, r, by)| {
                            if t != *st {
                                return Some((t, r, by));
                            }
                            merges::shift_range(&r, axis, *at, *count, true).map(|n| (t, n, by))
                        })
                        .collect();
                }
                Step::Delete {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    let axis = axis_of(*axis);
                    if !dropped_op && tab == *st {
                        match merges::shift_range(&range, axis, *at, *count, false) {
                            Some(next) => {
                                range = next;
                                if is_merge {
                                    let m = mode.expect("merge mode");
                                    if merges::areas(&range, m).is_empty() {
                                        dropped.push(appeared_dropped(
                                            author.as_ref(),
                                            index,
                                            0,
                                            DropReason::Deleted,
                                        ));
                                        dropped_op = true;
                                    }
                                }
                            }
                            None => {
                                dropped.push(appeared_dropped(
                                    author.as_ref(),
                                    index,
                                    0,
                                    DropReason::Deleted,
                                ));
                                dropped_op = true;
                            }
                        }
                    }
                    text_rects = text_rects
                        .into_iter()
                        .filter_map(|(t, r, by)| {
                            if t != *st {
                                return Some((t, r, by));
                            }
                            merges::shift_range(&r, axis, *at, *count, false).map(|n| (t, n, by))
                        })
                        .collect();
                    known_merges = known_merges
                        .into_iter()
                        .filter_map(|(t, r, by)| {
                            if t != *st {
                                return Some((t, r, by));
                            }
                            merges::shift_range(&r, axis, *at, *count, false).map(|n| (t, n, by))
                        })
                        .collect();
                    removal_ranges = removal_ranges
                        .into_iter()
                        .filter_map(|(t, r, by)| {
                            if t != *st {
                                return Some((t, r, by));
                            }
                            merges::shift_range(&r, axis, *at, *count, false).map(|n| (t, n, by))
                        })
                        .collect();
                }
                Step::Move { from, src, to, dst } => {
                    if !dropped_op && tab == *from && intersects(&range, src) {
                        if contains_rect(src, &range) {
                            range = mapped_rect(&range, src, dst);
                            tab = to.clone();
                        } else if is_merge {
                            return Err(reject_op(index, RejectReason::Changed, author.as_ref()));
                        }
                    }
                    let dst_rect = CellRange {
                        r0: dst.r,
                        c0: dst.c,
                        r1: dst.r + (src.r1 - src.r0),
                        c1: dst.c + (src.c1 - src.c0),
                    };
                    text_rects =
                        text_rects_after_move(text_rects, from, src, to, &dst_rect, &author);
                }
                Step::Merged {
                    tab: st,
                    added,
                    removed,
                } => {
                    known_merges.retain(|(t, r, _)| !(t == st && removed.contains(r)));
                    for r in removed {
                        removal_ranges.push((st.clone(), *r, author.clone()));
                    }
                    for r in added {
                        known_merges.push((st.clone(), *r, author.clone()));
                    }
                }
                Step::Unmerged { tab: st, ranges } => {
                    known_merges.retain(|(t, r, _)| !(t == st && ranges.contains(r)));
                    for r in ranges {
                        removal_ranges.push((st.clone(), *r, author.clone()));
                    }
                }
                Step::Cells {
                    tab: st,
                    ranges,
                    what,
                    cleared,
                } => {
                    if *what == Some(crate::coedit::steps::CellChange::Style) {
                        continue;
                    }
                    if *cleared {
                        let mut next = Vec::new();
                        for (t, r, by) in text_rects.drain(..) {
                            if t != *st {
                                next.push((t, r, by));
                                continue;
                            }
                            let mut kept = vec![r];
                            for cut in ranges {
                                let mut inner = Vec::new();
                                for k in kept {
                                    inner.extend(subtract_rect(k, cut));
                                }
                                kept = inner;
                            }
                            for k in kept {
                                next.push((t.clone(), k, by.clone()));
                            }
                        }
                        text_rects = next;
                    } else {
                        for r in ranges {
                            text_rects.push((st.clone(), *r, author.clone()));
                        }
                    }
                }
                Step::Tab { .. } => {
                    for gone in deleted_tabs(step) {
                        if gone == tab && !dropped_op {
                            dropped.push(appeared_dropped(
                                author.as_ref(),
                                index,
                                0,
                                DropReason::Deleted,
                            ));
                            dropped_op = true;
                        }
                        text_rects.retain(|(t, _, _)| t != &gone);
                        known_merges.retain(|(t, _, _)| t != &gone);
                        removal_ranges.retain(|(t, _, _)| t != &gone);
                    }
                }
                _ => {}
            }
            if dropped_op {
                // Keep scanning only the steps that may clear others' text? No: once dropped
                // nothing more matters for this op.
                break;
            }
        }
        if dropped_op {
            break;
        }
    }

    if dropped_op {
        return Ok(Rebased {
            ops: Vec::new(),
            dropped,
        });
    }
    if is_merge {
        let mode = mode.expect("merge mode");
        let areas = merges::areas(&range, mode);
        let mut equal_by: Option<Option<Person>> = None;
        for (ktab, kr, kby) in &known_merges {
            if *ktab != tab {
                continue;
            }
            for area in &areas {
                if !intersects(area, kr) {
                    continue;
                }
                if area == kr {
                    if equal_by.is_none() {
                        equal_by = Some(kby.clone());
                    }
                } else {
                    return Err(reject_op(index, RejectReason::Changed, kby.as_ref()));
                }
            }
        }
        let all_equal = !areas.is_empty()
            && areas.iter().all(|area| {
                known_merges
                    .iter()
                    .any(|(ktab, kr, _)| *ktab == tab && kr == area)
            });
        if all_equal {
            let hidden: u64 = areas.iter().map(|a| area_of(a) - 1).sum();
            return Ok(Rebased {
                ops: Vec::new(),
                dropped: vec![appeared_dropped(
                    equal_by.as_ref().and_then(|o| o.as_ref()),
                    index,
                    hidden,
                    DropReason::Merged,
                )],
            });
        }
        let hidden = hidden_rects(&areas);
        if let Some((_, _, by)) = text_rects
            .iter()
            .find(|(t, r, _)| *t == tab && hidden.iter().any(|h| intersects(h, r)))
        {
            return Err(reject_op(
                index,
                RejectReason::TextWouldBeHidden,
                by.as_ref(),
            ));
        }
        return Ok(Rebased {
            ops: vec![CellOp::Merge {
                tab: Some(tab),
                range,
                mode,
            }],
            dropped,
        });
    }
    // Unmerge: redundant when every merge it could remove was already removed and none came
    // since inside its range.
    let mut remaining = vec![range];
    for (rtab, rr, _) in &removal_ranges {
        if *rtab != tab {
            continue;
        }
        let mut next = Vec::new();
        for r in remaining {
            next.extend(subtract_rect(r, rr));
        }
        remaining = next;
    }
    let any_known = known_merges
        .iter()
        .any(|(ktab, kr, _)| *ktab == tab && intersects(kr, &range));
    if remaining.is_empty() && !any_known {
        let by = removal_ranges
            .iter()
            .rev()
            .find(|(t, _, _)| *t == tab)
            .and_then(|(_, _, by)| by.clone());
        return Ok(Rebased {
            ops: Vec::new(),
            dropped: vec![appeared_dropped(by.as_ref(), index, 0, DropReason::Merged)],
        });
    }
    Ok(Rebased {
        ops: vec![CellOp::Unmerge {
            tab: Some(tab),
            range,
        }],
        dropped,
    })
}

// ── conditional formatting rules and alternating colours ────────────────────

fn transform_rule_op(
    index: usize,
    op: &CellOp,
    log: &[Entry],
    base_names: &Names,
) -> Result<Rebased, Rejected> {
    let mut names = base_names.clone();
    let tab = match op {
        CellOp::CondInsert { tab, .. }
        | CellOp::CondUpdate { tab, .. }
        | CellOp::CondDelete { tab, .. }
        | CellOp::CondMove { tab, .. }
        | CellOp::BandSet { tab, .. }
        | CellOp::BandDelete { tab, .. } => tab.clone().unwrap_or_default(),
        _ => unreachable!("only rule ops reach here"),
    };
    let mut cur_tab = tab.clone();
    let object = match op {
        CellOp::CondInsert { object, .. }
        | CellOp::CondUpdate { object, .. }
        | CellOp::CondDelete { object, .. }
        | CellOp::CondMove { object, .. } => object.clone(),
        _ => None,
    };
    let rule_id = match op {
        CellOp::CondInsert { rule, .. } | CellOp::CondUpdate { rule, .. } => Some(rule.id.clone()),
        CellOp::CondDelete { id, .. } | CellOp::CondMove { id, .. } => Some(id.clone()),
        CellOp::BandSet { band, .. } => Some(band.id.clone()),
        CellOp::BandDelete { id, .. } => Some(id.clone()),
        _ => None,
    };
    let is_update = matches!(op, CellOp::CondUpdate { .. });
    let is_delete = matches!(op, CellOp::CondDelete { .. } | CellOp::BandDelete { .. });
    let is_move = matches!(op, CellOp::CondMove { .. });
    let is_band = matches!(op, CellOp::BandSet { .. } | CellOp::BandDelete { .. });

    let mut rule: Option<CondRule> = match op {
        CellOp::CondInsert { rule, .. } | CellOp::CondUpdate { rule, .. } => Some(rule.clone()),
        _ => None,
    };
    let mut band: Option<Banding> = match op {
        CellOp::BandSet { band, .. } => Some(band.clone()),
        _ => None,
    };
    let mut pos: Option<u32> = match op {
        CellOp::CondInsert { at, .. } => Some(*at),
        CellOp::CondMove { to, .. } => Some(*to),
        _ => None,
    };
    let mut list_len: Option<u32> = None;
    let mut last_action: Option<(crate::coedit::steps::RuleAction, Option<Person>)> = None;
    let mut band_last: Option<(crate::coedit::steps::BandAction, Option<Person>)> = None;
    let mut table_dead: Option<Option<Person>> = None;
    let mut dropped: Vec<Dropped> = Vec::new();
    let mut dropped_op = false;

    for entry in log {
        let author = entry.author.clone();
        for step in &entry.steps {
            match step {
                Step::Tab { .. } => {
                    if deleted_tabs(step).iter().any(|k| k == &cur_tab) && !dropped_op {
                        dropped.push(appeared_dropped(
                            author.as_ref(),
                            index,
                            0,
                            DropReason::Deleted,
                        ));
                        dropped_op = true;
                    }
                }
                Step::Object {
                    tab: st,
                    id,
                    action,
                    ..
                } => {
                    if let Some(obj) = &object {
                        if id == obj {
                            if *action == crate::coedit::steps::ObjectAction::Deleted {
                                table_dead = Some(author.clone());
                            } else {
                                cur_tab = st.clone();
                            }
                        }
                    }
                }
                Step::Renamed {
                    kind,
                    from,
                    to,
                    object: step_object,
                    ..
                } => {
                    if let Some(rule) = rule.as_mut() {
                        match kind {
                            RenameKind::Tab => {
                                let sheets = [(from.clone(), to.clone())];
                                let edit = Edit::Rename {
                                    sheets: &sheets,
                                    tables: &[],
                                };
                                cond_rules::rename(std::slice::from_mut(rule), &edit);
                            }
                            RenameKind::Table => {
                                let tables = [(from.clone(), to.clone())];
                                let edit = Edit::Rename {
                                    sheets: &[],
                                    tables: &tables,
                                };
                                cond_rules::rename(std::slice::from_mut(rule), &edit);
                            }
                            RenameKind::Column => {
                                if let Some(obj) = &object {
                                    if step_object.as_deref() == Some(obj.as_str()) {
                                        if let CondTarget::Columns { columns } = &mut rule.target {
                                            for c in columns.iter_mut() {
                                                if c == from {
                                                    *c = to.clone();
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    names.follow_rename(step);
                }
                Step::Insert {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    if dropped_op || *st != cur_tab {
                        continue;
                    }
                    let here = names.tab(&cur_tab);
                    let moved = cond_rules::Moved::Lines {
                        tab: &here,
                        axis: axis_of(*axis),
                        at: *at,
                        count: *count,
                        insert: true,
                    };
                    if let Some(r) = rule.as_mut() {
                        match cond_rules::follow(r, &here, &moved) {
                            Some(new) => *r = new,
                            None => {
                                dropped.push(appeared_dropped(
                                    author.as_ref(),
                                    index,
                                    0,
                                    DropReason::Deleted,
                                ));
                                dropped_op = true;
                            }
                        }
                    } else if let Some(b) = band.as_mut() {
                        let next = cond_rules::follow_bands(std::slice::from_ref(b), &here, &moved);
                        match next.into_iter().next() {
                            Some(new) => *b = new,
                            None => {
                                dropped.push(appeared_dropped(
                                    author.as_ref(),
                                    index,
                                    0,
                                    DropReason::Deleted,
                                ));
                                dropped_op = true;
                            }
                        }
                    }
                }
                Step::Delete {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    if dropped_op || *st != cur_tab {
                        continue;
                    }
                    let here = names.tab(&cur_tab);
                    let moved = cond_rules::Moved::Lines {
                        tab: &here,
                        axis: axis_of(*axis),
                        at: *at,
                        count: *count,
                        insert: false,
                    };
                    if let Some(r) = rule.as_mut() {
                        match cond_rules::follow(r, &here, &moved) {
                            Some(new) => *r = new,
                            None => {
                                dropped.push(appeared_dropped(
                                    author.as_ref(),
                                    index,
                                    0,
                                    DropReason::Deleted,
                                ));
                                dropped_op = true;
                            }
                        }
                    } else if let Some(b) = band.as_mut() {
                        let next = cond_rules::follow_bands(std::slice::from_ref(b), &here, &moved);
                        match next.into_iter().next() {
                            Some(new) => *b = new,
                            None => {
                                dropped.push(appeared_dropped(
                                    author.as_ref(),
                                    index,
                                    0,
                                    DropReason::Deleted,
                                ));
                                dropped_op = true;
                            }
                        }
                    }
                }
                Step::Move { from, src, to, dst } => {
                    if dropped_op {
                        continue;
                    }
                    let here = names.tab(&cur_tab);
                    let from_name = names.tab(from);
                    let to_name = names.tab(to);
                    let moved = cond_rules::Moved::Block {
                        from: &from_name,
                        src: *src,
                        to: &to_name,
                        dr: i64::from(dst.r) - i64::from(src.r0),
                        dc: i64::from(dst.c) - i64::from(src.c0),
                    };
                    if let Some(r) = rule.as_mut() {
                        if let Some(new) = cond_rules::follow(r, &here, &moved) {
                            *r = new;
                        }
                    } else if let Some(b) = band.as_mut() {
                        if let Some(new) =
                            cond_rules::follow_bands(std::slice::from_ref(b), &here, &moved)
                                .into_iter()
                                .next()
                        {
                            *b = new;
                        }
                    }
                }
                Step::Rule {
                    tab: st,
                    object: sobj,
                    id: sid,
                    action,
                    at,
                    len,
                } => {
                    if *st != cur_tab || *sobj != object {
                        continue;
                    }
                    list_len = Some(*len);
                    if rule_id.as_deref() == Some(sid.as_str()) {
                        last_action = Some((*action, author.clone()));
                    }
                    if let Some(p) = pos.as_mut() {
                        match action {
                            crate::coedit::steps::RuleAction::Inserted if *at <= *p => {
                                *p = p.saturating_add(1);
                            }
                            crate::coedit::steps::RuleAction::Deleted if *at < *p => {
                                *p -= 1;
                            }
                            _ => {}
                        }
                    }
                }
                Step::Band {
                    tab: st,
                    id: sid,
                    action,
                    ..
                } => {
                    if !is_band || *st != cur_tab {
                        continue;
                    }
                    if let Some(bid) = &rule_id {
                        if bid == sid {
                            if *action == crate::coedit::steps::BandAction::Set && !is_delete {
                                return Err(reject_op(
                                    index,
                                    RejectReason::Changed,
                                    author.as_ref(),
                                ));
                            }
                            band_last = Some((*action, author.clone()));
                        }
                    }
                }
                _ => {}
            }
            if dropped_op {
                break;
            }
        }
        if dropped_op {
            break;
        }
    }

    if dropped_op {
        return Ok(Rebased {
            ops: Vec::new(),
            dropped,
        });
    }
    if let Some(by) = table_dead {
        return Ok(Rebased {
            ops: Vec::new(),
            dropped: vec![appeared_dropped(by.as_ref(), index, 0, DropReason::Deleted)],
        });
    }
    if let Some((action, by)) = &last_action {
        use crate::coedit::steps::RuleAction;
        if *action == RuleAction::Deleted && (is_update || is_delete || is_move) {
            return Ok(Rebased {
                ops: Vec::new(),
                dropped: vec![appeared_dropped(by.as_ref(), index, 0, DropReason::Deleted)],
            });
        }
        if *action == RuleAction::Updated && is_update {
            return Err(reject_op(index, RejectReason::Changed, by.as_ref()));
        }
    }
    if let Some((action, by)) = &band_last {
        if *action == crate::coedit::steps::BandAction::Delete && is_delete {
            return Ok(Rebased {
                ops: Vec::new(),
                dropped: vec![appeared_dropped(by.as_ref(), index, 0, DropReason::Deleted)],
            });
        }
    }
    if let Some(len) = list_len {
        if let Some(p) = pos.as_mut() {
            match op {
                CellOp::CondInsert { .. } => *p = (*p).min(len),
                CellOp::CondMove { .. } => {
                    if len == 0 {
                        return Ok(Rebased {
                            ops: Vec::new(),
                            dropped: vec![appeared_dropped(None, index, 0, DropReason::Deleted)],
                        });
                    }
                    *p = (*p).min(len.saturating_sub(1));
                }
                _ => {}
            }
        }
    }
    let out = match op {
        CellOp::CondInsert { .. } => {
            let mut out = op.clone();
            if let CellOp::CondInsert {
                at,
                rule: r,
                tab: t,
                ..
            } = &mut out
            {
                if let Some(p) = pos {
                    *at = p;
                }
                if let Some(new) = rule {
                    *r = new;
                }
                *t = Some(cur_tab.clone());
            }
            out
        }
        CellOp::CondUpdate { .. } => {
            let mut out = op.clone();
            if let CellOp::CondUpdate {
                rule: r, tab: t, ..
            } = &mut out
            {
                if let Some(new) = rule {
                    *r = new;
                }
                *t = Some(cur_tab.clone());
            }
            out
        }
        CellOp::CondMove { .. } => {
            let mut out = op.clone();
            if let CellOp::CondMove { to, tab: t, .. } = &mut out {
                if let Some(p) = pos {
                    *to = p;
                }
                *t = Some(cur_tab.clone());
            }
            out
        }
        CellOp::CondDelete { .. } => {
            let mut out = op.clone();
            if let CellOp::CondDelete { tab: t, .. } = &mut out {
                *t = Some(cur_tab.clone());
            }
            out
        }
        CellOp::BandSet { .. } => {
            let mut out = op.clone();
            if let CellOp::BandSet {
                band: b, tab: t, ..
            } = &mut out
            {
                if let Some(new) = band {
                    *b = new;
                }
                *t = Some(cur_tab.clone());
            }
            out
        }
        CellOp::BandDelete { .. } => {
            let mut out = op.clone();
            if let CellOp::BandDelete { tab: t, .. } = &mut out {
                *t = Some(cur_tab.clone());
            }
            out
        }
        _ => unreachable!(),
    };
    Ok(Rebased {
        ops: vec![out],
        dropped,
    })
}

// ── extract links ───────────────────────────────────────────────────────────

fn transform_unlink(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let CellOp::ExtractUnlink { tab, id } = op else {
        unreachable!("only extract_unlink reaches here");
    };
    let mut cur_tab = tab.clone().unwrap_or_default();
    let mut alive = true;
    let mut dead_by: Option<Person> = None;
    for entry in log {
        let author = entry.author.as_ref();
        for step in &entry.steps {
            match step {
                Step::Link {
                    tab: st,
                    id: sid,
                    action,
                    ..
                } if sid == id => match action {
                    crate::coedit::steps::LinkAction::Removed => {
                        if alive {
                            alive = false;
                            if dead_by.is_none() {
                                dead_by = author.cloned();
                            }
                        }
                    }
                    crate::coedit::steps::LinkAction::Added
                    | crate::coedit::steps::LinkAction::Updated => {
                        cur_tab = st.clone();
                        alive = true;
                        dead_by = None;
                    }
                },
                Step::Tab { .. } if alive && deleted_tabs(step).iter().any(|k| k == &cur_tab) => {
                    alive = false;
                    if dead_by.is_none() {
                        dead_by = author.cloned();
                    }
                }
                _ => {}
            }
        }
    }
    if alive {
        return Ok(Rebased {
            ops: vec![CellOp::ExtractUnlink {
                tab: Some(cur_tab),
                id: id.clone(),
            }],
            dropped: Vec::new(),
        });
    }
    Ok(Rebased {
        ops: Vec::new(),
        dropped: vec![appeared_dropped(
            dead_by.as_ref(),
            index,
            0,
            DropReason::Deleted,
        )],
    })
}

fn transform_relink(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let CellOp::ExtractRelink { tab, seal, step } = op else {
        unreachable!("only extract_relink reaches here");
    };
    let mut cur_tab = tab.clone().unwrap_or_default();
    let Some(inner) = step else {
        return Ok(Rebased {
            ops: vec![op.clone()],
            dropped: Vec::new(),
        });
    };
    let mut link = inner.link.clone();
    let cells = inner.cells.clone();
    let mut dropped: Vec<Dropped> = Vec::new();
    let mut dropped_op = false;
    for entry in log {
        let author = entry.author.as_ref();
        for st in &entry.steps {
            match st {
                Step::Tab { .. } => {
                    if deleted_tabs(st).iter().any(|k| k == &cur_tab) {
                        dropped.push(appeared_dropped(author, index, 0, DropReason::Deleted));
                        dropped_op = true;
                    }
                }
                Step::Insert {
                    tab: st_tab,
                    axis,
                    at,
                    count,
                } if st_tab == &cur_tab => {
                    if let Some(next) =
                        elinks::follow_lines(&link, axis_of(*axis), *at, *count, true)
                    {
                        link = next;
                    } else {
                        dropped.push(appeared_dropped(author, index, 0, DropReason::Deleted));
                        dropped_op = true;
                    }
                }
                Step::Delete {
                    tab: st_tab,
                    axis,
                    at,
                    count,
                } if st_tab == &cur_tab => {
                    if let Some(next) =
                        elinks::follow_lines(&link, axis_of(*axis), *at, *count, false)
                    {
                        link = next;
                    } else {
                        dropped.push(appeared_dropped(author, index, 0, DropReason::Deleted));
                        dropped_op = true;
                    }
                }
                Step::Move { from, src, to, dst } => {
                    let (next_tab, next_link) =
                        elinks::follow_move(&cur_tab, &link, from, to, *src, *dst);
                    cur_tab = next_tab;
                    link = next_link;
                }
                _ => {}
            }
            if dropped_op {
                break;
            }
        }
        if dropped_op {
            break;
        }
    }
    if dropped_op {
        return Ok(Rebased {
            ops: Vec::new(),
            dropped,
        });
    }
    Ok(Rebased {
        ops: vec![CellOp::ExtractRelink {
            tab: Some(cur_tab),
            seal: seal.clone(),
            step: Some(Box::new(Relink { link, cells })),
        }],
        dropped,
    })
}

// ── comments ────────────────────────────────────────────────────────────────

struct CommentItem {
    thread: Uuid,
    tab: String,
    r: u32,
    c: Option<u32>,
}

fn comment_op(tab: &str, items: &[CommentItem]) -> CellOp {
    CellOp::CommentAttach {
        tab: Some(tab.to_string()),
        items: items
            .iter()
            .map(|it| CommentAttachItem {
                thread: it.thread,
                r: it.r,
                c: it.c,
            })
            .collect(),
    }
}

fn transform_comment(index: usize, op: &CellOp, log: &[Entry]) -> Result<Rebased, Rejected> {
    let CellOp::CommentAttach { tab, items } = op else {
        unreachable!("only comment_attach reaches here");
    };
    let tab = tab.clone().unwrap_or_default();
    let mut state: Vec<Option<CommentItem>> = items
        .iter()
        .map(|it| {
            Some(CommentItem {
                thread: it.thread,
                tab: tab.clone(),
                r: it.r,
                c: it.c,
            })
        })
        .collect();
    let mut dead = 0u32;
    let mut dead_by: Option<Person> = None;
    let mut note_dead = |n: u32, author: Option<&Person>| {
        if n > 0 {
            dead += n;
            if dead_by.is_none() {
                dead_by = author.cloned();
            }
        }
    };
    for entry in log {
        let author = entry.author.as_ref();
        for step in &entry.steps {
            match step {
                Step::Tab { .. } => {
                    let gone = deleted_tabs(step);
                    if gone.is_empty() {
                        continue;
                    }
                    let mut n = 0u32;
                    for slot in state.iter_mut() {
                        if let Some(it) = slot {
                            if gone.iter().any(|k| k == &it.tab) {
                                *slot = None;
                                n += 1;
                            }
                        }
                    }
                    note_dead(n, author);
                }
                Step::Insert {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    let synth = line_op(st, axis_of(*axis), true, *at, *count);
                    let detached = follow_comments(&mut state, &synth);
                    for i in detached {
                        if state[i].take().is_some() {
                            note_dead(1, author);
                        }
                    }
                }
                Step::Delete {
                    tab: st,
                    axis,
                    at,
                    count,
                } => {
                    let synth = line_op(st, axis_of(*axis), false, *at, *count);
                    let detached = follow_comments(&mut state, &synth);
                    for i in detached {
                        if state[i].take().is_some() {
                            note_dead(1, author);
                        }
                    }
                }
                Step::Move { from, src, to, dst } => {
                    let synth = CellOp::Move {
                        tab: Some(to.clone()),
                        src: CellSource {
                            tab: from.clone(),
                            range: *src,
                        },
                        dst: *dst,
                    };
                    let detached = follow_comments(&mut state, &synth);
                    for i in detached {
                        if state[i].take().is_some() {
                            note_dead(1, author);
                        }
                    }
                }
                Step::Merged { tab: st, added, .. } => {
                    for area in added {
                        let synth = CellOp::Merge {
                            tab: Some(st.clone()),
                            range: *area,
                            mode: MergeMode::All,
                        };
                        let detached = follow_comments(&mut state, &synth);
                        for i in detached {
                            if state[i].take().is_some() {
                                note_dead(1, author);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut by_tab: BTreeMap<String, Vec<CommentItem>> = BTreeMap::new();
    for it in state.into_iter().flatten() {
        by_tab.entry(it.tab.clone()).or_default().push(it);
    }
    let ops: Vec<CellOp> = by_tab
        .iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(tab, items)| comment_op(tab, items))
        .collect();
    let dropped = if dead > 0 {
        vec![appeared_dropped(
            dead_by.as_ref(),
            index,
            0,
            DropReason::Deleted,
        )]
    } else {
        Vec::new()
    };
    Ok(Rebased { ops, dropped })
}

/// Shift every alive comment item through one synthetic op; returns the indices of items the
/// op detached (their line was deleted, a move overwrote them or pushed them off the sheet).
fn follow_comments(state: &mut [Option<CommentItem>], op: &CellOp) -> Vec<usize> {
    let alive: Vec<usize> = state
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.is_some().then_some(i))
        .collect();
    let places: Vec<Place> = alive
        .iter()
        .map(|&i| {
            let it = state[i].as_ref().expect("alive");
            Place {
                thread: it.thread,
                tab: it.tab.clone(),
                r: Some(it.r),
                c: it.c,
                detached: None,
            }
        })
        .collect();
    let shifted = places::shift_places(&places, std::slice::from_ref(op), "", (MAX_ROWS, MAX_COLS));
    let mut detached = Vec::new();
    for (&i, p) in alive.iter().zip(shifted) {
        if p.detached.is_some() || p.r.is_none() {
            detached.push(i);
            continue;
        }
        let it = state[i].as_mut().expect("alive");
        it.tab = p.tab;
        it.r = p.r.unwrap_or(it.r);
        it.c = p.c;
    }
    detached
}

// ── T5: objects, extracts, sheets ───────────────────────────────────────────

#[derive(Debug, Clone)]
struct ObjRec {
    kind: crate::coedit::steps::ObjectKind,
    tab: String,
    anchor: Anchor,
    alive: bool,
    deleted_by: Option<Person>,
    added_by: Option<Person>,
    updated_by: Option<Person>,
    toggled_by: Option<Person>,
    size: Option<TableSize>,
    own: Option<bool>,
    own_by: Option<Person>,
}

#[derive(Debug, Clone)]
struct LinkRec {
    tab: String,
    object: String,
    range: CellRange,
    alive: bool,
    changed: bool,
    changed_by: Option<Person>,
    removed_by: Option<Person>,
}

#[derive(Debug, Default)]
struct Replay {
    objs: BTreeMap<String, ObjRec>,
    tabs: BTreeMap<String, String>,
    table_names: BTreeMap<String, String>,
    tab_name_by: BTreeMap<String, Option<Person>>,
    table_name_by: BTreeMap<String, Option<Person>>,
    tab_deleted: BTreeMap<String, Option<Person>>,
    links: BTreeMap<String, LinkRec>,
    text_rects: Vec<(String, CellRange, Option<Person>)>,
    touched: BTreeMap<String, Option<Person>>,
    obj_changed: BTreeMap<String, Option<Person>>,
}

fn object_kind_anchor(o: &SheetObject) -> (crate::coedit::steps::ObjectKind, Anchor) {
    use crate::coedit::steps::ObjectKind;
    match o {
        SheetObject::Table { anchor, .. } => (ObjectKind::Table, *anchor),
        SheetObject::Pivot { anchor, .. } => (ObjectKind::Pivot, *anchor),
        SheetObject::Chart { anchor, .. } => (ObjectKind::Chart, *anchor),
    }
}

fn set_object_anchor(o: &mut SheetObject, at: Anchor) {
    match o {
        SheetObject::Table { anchor, .. }
        | SheetObject::Pivot { anchor, .. }
        | SheetObject::Chart { anchor, .. } => *anchor = at,
    }
}

fn step_tabs(step: &Step) -> Vec<String> {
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
        Step::Kept { tab, .. } => out.push(tab.clone()),
        Step::Reset => {}
    }
    out.sort();
    out.dedup();
    out
}

impl Replay {
    fn build(log: &[Entry], names: &Names) -> Self {
        let mut r = Replay {
            tabs: names.tabs.clone(),
            table_names: names.tables.clone(),
            ..Replay::default()
        };
        for entry in log {
            let author = entry.author.clone();
            for step in &entry.steps {
                for t in step_tabs(step) {
                    r.touched.entry(t).or_insert_with(|| author.clone());
                }
                match step {
                    Step::Insert {
                        tab: st,
                        axis,
                        at,
                        count,
                    } => {
                        let axis = axis_of(*axis);
                        for o in r.objs.values_mut() {
                            if o.tab == *st && o.alive {
                                let line = match axis {
                                    Axis::Rows => o.anchor.r,
                                    Axis::Cols => o.anchor.c,
                                };
                                let nl = crate::sheet::objects::floating_line(
                                    axis, line, *at, *count, true,
                                );
                                if axis == Axis::Rows {
                                    o.anchor.r = nl;
                                } else {
                                    o.anchor.c = nl;
                                }
                            }
                        }
                        r.text_rects = r
                            .text_rects
                            .into_iter()
                            .filter_map(|(t, rect, by)| {
                                if t != *st {
                                    return Some((t, rect, by));
                                }
                                merges::shift_range(&rect, axis, *at, *count, true)
                                    .map(|n| (t, n, by))
                            })
                            .collect();
                        for l in r.links.values_mut() {
                            if l.tab == *st && l.alive {
                                if let Some(next) =
                                    elinks::range_after_lines(&l.range, axis, *at, *count, true)
                                {
                                    if next != l.range {
                                        l.changed = true;
                                        l.changed_by = author.clone();
                                        l.range = next;
                                    }
                                } else {
                                    l.alive = false;
                                    l.removed_by = author.clone();
                                }
                            }
                        }
                    }
                    Step::Delete {
                        tab: st,
                        axis,
                        at,
                        count,
                    } => {
                        let axis = axis_of(*axis);
                        let end = at + count;
                        for o in r.objs.values_mut() {
                            if o.tab == *st && o.alive {
                                let line = match axis {
                                    Axis::Rows => o.anchor.r,
                                    Axis::Cols => o.anchor.c,
                                };
                                let nl = crate::sheet::objects::floating_line(
                                    axis, line, *at, *count, false,
                                );
                                if axis == Axis::Rows {
                                    o.anchor.r = nl;
                                } else {
                                    o.anchor.c = nl;
                                }
                                let _ = end;
                            }
                        }
                        r.text_rects = r
                            .text_rects
                            .into_iter()
                            .filter_map(|(t, rect, by)| {
                                if t != *st {
                                    return Some((t, rect, by));
                                }
                                merges::shift_range(&rect, axis, *at, *count, false)
                                    .map(|n| (t, n, by))
                            })
                            .collect();
                        for l in r.links.values_mut() {
                            if l.tab == *st && l.alive {
                                if let Some(next) =
                                    elinks::range_after_lines(&l.range, axis, *at, *count, false)
                                {
                                    if next != l.range {
                                        l.changed = true;
                                        l.changed_by = author.clone();
                                        l.range = next;
                                    }
                                } else {
                                    l.alive = false;
                                    l.removed_by = author.clone();
                                }
                            }
                        }
                    }
                    Step::Move { from, src, to, dst } => {
                        let dst_rect = CellRange {
                            r0: dst.r,
                            c0: dst.c,
                            r1: dst.r + (src.r1 - src.r0),
                            c1: dst.c + (src.c1 - src.c0),
                        };
                        r.text_rects = text_rects_after_move(
                            std::mem::take(&mut r.text_rects),
                            from,
                            src,
                            to,
                            &dst_rect,
                            &author,
                        );
                        for l in r.links.values_mut() {
                            if !l.alive {
                                continue;
                            }
                            if l.tab == *from && contains_rect(src, &l.range) {
                                l.range = mapped_rect(&l.range, src, dst);
                                l.tab = to.clone();
                                l.changed = true;
                                l.changed_by = author.clone();
                            } else if l.tab == *from && intersects(src, &l.range) {
                                l.changed = true;
                                l.changed_by = author.clone();
                            } else if l.tab == *to && intersects(&dst_rect, &l.range) {
                                l.alive = false;
                                l.removed_by = author.clone();
                            }
                        }
                    }
                    Step::Merged { tab: st, .. } => {
                        let _ = st;
                    }
                    Step::Cells {
                        tab: st,
                        ranges,
                        what,
                        cleared,
                    } => {
                        if *what == Some(crate::coedit::steps::CellChange::Style) {
                            continue;
                        }
                        if *cleared {
                            let mut next = Vec::new();
                            for (t, rect, by) in r.text_rects.drain(..) {
                                if t != *st {
                                    next.push((t, rect, by));
                                    continue;
                                }
                                let mut kept = vec![rect];
                                for cut in ranges {
                                    let mut inner = Vec::new();
                                    for k in kept {
                                        inner.extend(subtract_rect(k, cut));
                                    }
                                    kept = inner;
                                }
                                for k in kept {
                                    next.push((t.clone(), k, by.clone()));
                                }
                            }
                            r.text_rects = next;
                        } else {
                            for rect in ranges {
                                r.text_rects.push((st.clone(), *rect, author.clone()));
                            }
                        }
                    }
                    Step::Object {
                        tab,
                        id,
                        kind,
                        action,
                        from_tab,
                        from,
                        to,
                        size,
                        ..
                    } => {
                        if *action != crate::coedit::steps::ObjectAction::Deleted {
                            r.obj_changed
                                .entry(id.clone())
                                .or_insert_with(|| author.clone());
                        }
                        let rec = r.objs.entry(id.clone()).or_insert_with(|| ObjRec {
                            kind: *kind,
                            tab: tab.clone(),
                            anchor: from.or(*to).unwrap_or(Anchor { r: 0, c: 0 }),
                            alive: true,
                            deleted_by: None,
                            added_by: from_tab.as_ref().map(|_| author.clone()).unwrap_or(None),
                            updated_by: None,
                            toggled_by: None,
                            size: None,
                            own: None,
                            own_by: None,
                        });
                        match action {
                            crate::coedit::steps::ObjectAction::Inserted => {
                                *rec = ObjRec {
                                    kind: *kind,
                                    tab: tab.clone(),
                                    anchor: to.unwrap_or(Anchor { r: 0, c: 0 }),
                                    alive: true,
                                    deleted_by: None,
                                    added_by: author.clone(),
                                    updated_by: None,
                                    toggled_by: None,
                                    size: *size,
                                    own: None,
                                    own_by: None,
                                };
                            }
                            crate::coedit::steps::ObjectAction::Moved => {
                                rec.kind = *kind;
                                rec.tab = tab.clone();
                                rec.anchor = to.unwrap_or(rec.anchor);
                                rec.alive = true;
                                if from_tab.is_some() {
                                    rec.added_by = author.clone();
                                }
                            }
                            crate::coedit::steps::ObjectAction::Resized => {
                                rec.kind = *kind;
                                rec.anchor = to.unwrap_or(rec.anchor);
                                rec.size = *size;
                                rec.alive = true;
                            }
                            crate::coedit::steps::ObjectAction::Ordered => {
                                rec.kind = *kind;
                                rec.anchor = to.unwrap_or(rec.anchor);
                                rec.alive = true;
                            }
                            crate::coedit::steps::ObjectAction::Updated => {
                                rec.kind = *kind;
                                rec.anchor = to.unwrap_or(rec.anchor);
                                rec.alive = true;
                                rec.updated_by = author.clone();
                            }
                            crate::coedit::steps::ObjectAction::Toggled => {
                                rec.kind = *kind;
                                rec.anchor = to.unwrap_or(rec.anchor);
                                rec.alive = true;
                                rec.toggled_by = author.clone();
                            }
                            crate::coedit::steps::ObjectAction::Deleted => {
                                rec.kind = *kind;
                                rec.tab = tab.clone();
                                rec.anchor = from.unwrap_or(rec.anchor);
                                rec.alive = false;
                                rec.deleted_by = author.clone();
                                r.table_names.remove(id);
                            }
                        }
                    }
                    Step::Renamed {
                        kind,
                        from,
                        to,
                        tab,
                        object,
                    } => {
                        if let Some(t) = tab {
                            r.touched.entry(t.clone()).or_insert_with(|| author.clone());
                        }
                        match kind {
                            RenameKind::Tab => {
                                let found: Option<String> = r
                                    .tabs
                                    .iter()
                                    .find(|(k, n)| {
                                        tab.as_deref() == Some(k.as_str())
                                            || (tab.is_none() && *n == from)
                                    })
                                    .map(|(k, _)| k.clone());
                                if let Some(key) = found {
                                    r.tabs.insert(key.clone(), to.clone());
                                    r.tab_name_by.insert(key, author.clone());
                                }
                                let moved_tables: Vec<String> = r
                                    .table_names
                                    .iter()
                                    .filter(|(_, name)| *name == from)
                                    .map(|(id, _)| id.clone())
                                    .collect();
                                for id in moved_tables {
                                    r.table_names.insert(id.clone(), to.clone());
                                    r.table_name_by.insert(id, author.clone());
                                }
                            }
                            RenameKind::Table => {
                                if let Some(id) = object {
                                    r.table_names.insert(id.clone(), to.clone());
                                    r.table_name_by.insert(id.clone(), author.clone());
                                    r.obj_changed
                                        .entry(id.clone())
                                        .or_insert_with(|| author.clone());
                                }
                            }
                            RenameKind::Column => {
                                if let Some(id) = object {
                                    r.obj_changed
                                        .entry(id.clone())
                                        .or_insert_with(|| author.clone());
                                }
                            }
                        }
                    }
                    Step::Link {
                        tab: st,
                        id,
                        object,
                        range,
                        action,
                        ..
                    } => match action {
                        crate::coedit::steps::LinkAction::Added
                        | crate::coedit::steps::LinkAction::Updated => {
                            let rec = r.links.entry(id.clone()).or_insert_with(|| LinkRec {
                                tab: st.clone(),
                                object: object.clone(),
                                range: *range,
                                alive: true,
                                changed: true,
                                changed_by: None,
                                removed_by: None,
                            });
                            rec.tab = st.clone();
                            rec.object = object.clone();
                            rec.range = *range;
                            rec.alive = true;
                            rec.changed = true;
                            rec.removed_by = None;
                            if rec.changed_by.is_none() {
                                rec.changed_by = author.clone();
                            }
                        }
                        crate::coedit::steps::LinkAction::Removed => {
                            let rec = r.links.entry(id.clone()).or_insert_with(|| LinkRec {
                                tab: st.clone(),
                                object: object.clone(),
                                range: *range,
                                alive: false,
                                changed: true,
                                changed_by: None,
                                removed_by: None,
                            });
                            rec.alive = false;
                            rec.removed_by = author.clone();
                        }
                    },
                    Step::Tab {
                        deleted,
                        inserted,
                        restored,
                        moved: _,
                        chart_own,
                        chart_back,
                    } => {
                        if let Some(d) = deleted {
                            let key = d.tab.key.clone();
                            r.tabs.remove(&key);
                            r.tab_deleted.insert(key.clone(), author.clone());
                            for o in &d.tab.objects {
                                let (kind, at) = object_kind_anchor(o);
                                if let SheetObject::Table { name, .. } = o {
                                    r.table_names.remove(o.id());
                                    let _ = name;
                                }
                                r.objs.insert(
                                    o.id().to_string(),
                                    ObjRec {
                                        kind,
                                        tab: key.clone(),
                                        anchor: at,
                                        alive: false,
                                        deleted_by: author.clone(),
                                        added_by: None,
                                        updated_by: None,
                                        toggled_by: None,
                                        size: None,
                                        own: None,
                                        own_by: None,
                                    },
                                );
                            }
                            r.text_rects.retain(|(t, _, _)| t != &key);
                            for l in r.links.values_mut() {
                                if l.tab == key {
                                    l.alive = false;
                                    l.removed_by = author.clone();
                                }
                            }
                        }
                        if let Some(t) = inserted {
                            r.tabs.insert(t.key.clone(), t.name.clone());
                            r.tab_deleted.remove(&t.key);
                            r.tab_name_by.insert(t.key.clone(), author.clone());
                        }
                        if let Some(t) = restored {
                            r.tabs.insert(t.key.clone(), t.name.clone());
                            r.tab_deleted.remove(&t.key);
                            r.tab_name_by.insert(t.key.clone(), author.clone());
                        }
                        if let Some(c) = chart_own {
                            r.tabs.insert(c.tab.clone(), c.name.clone());
                            r.tab_deleted.remove(&c.tab);
                            r.tab_name_by.insert(c.tab.clone(), author.clone());
                            let rec = r.objs.entry(c.id.clone()).or_insert_with(|| ObjRec {
                                kind: crate::coedit::steps::ObjectKind::Chart,
                                tab: c.tab.clone(),
                                anchor: c.anchor,
                                alive: true,
                                deleted_by: None,
                                added_by: author.clone(),
                                updated_by: None,
                                toggled_by: None,
                                size: None,
                                own: None,
                                own_by: None,
                            });
                            rec.own = Some(true);
                            rec.own_by = author.clone();
                            rec.tab = c.tab.clone();
                            r.touched
                                .entry(c.tab.clone())
                                .or_insert_with(|| author.clone());
                        }
                        if let Some(c) = chart_back {
                            r.tabs.remove(&c.from_tab);
                            r.tab_deleted.insert(c.from_tab.clone(), author.clone());
                            let rec = r.objs.entry(c.id.clone()).or_insert_with(|| ObjRec {
                                kind: crate::coedit::steps::ObjectKind::Chart,
                                tab: c.tab.clone(),
                                anchor: c.anchor,
                                alive: true,
                                deleted_by: None,
                                added_by: None,
                                updated_by: None,
                                toggled_by: None,
                                size: None,
                                own: None,
                                own_by: None,
                            });
                            rec.own = Some(false);
                            rec.own_by = author.clone();
                            rec.tab = c.tab.clone();
                            rec.anchor = c.anchor;
                        }
                    }
                    _ => {}
                }
            }
        }
        r
    }
}

fn dropped_rebased(index: usize, by: Option<Person>, reason: DropReason) -> Rebased {
    Rebased {
        ops: Vec::new(),
        dropped: vec![appeared_dropped(by.as_ref(), index, 0, reason)],
    }
}

/// Where a fresh anchor on `tab` is after the lines inserted or deleted since the base rev. A
/// chart takes the next line when its line is deleted; a table or pivot is refused instead.
fn follow_anchor(
    index: usize,
    mut at: Anchor,
    tab: &str,
    kind: crate::coedit::steps::ObjectKind,
    log: &[Entry],
) -> Result<Option<Anchor>, Rejected> {
    for entry in log {
        for step in &entry.steps {
            match step {
                Step::Tab { .. } => {
                    if deleted_tabs(step).iter().any(|k| k == tab) {
                        return Ok(None);
                    }
                }
                Step::Insert {
                    tab: st,
                    axis,
                    at: sat,
                    count,
                } if st == tab => {
                    let axis = axis_of(*axis);
                    let line = match axis {
                        Axis::Rows => at.r,
                        Axis::Cols => at.c,
                    };
                    let nl = crate::sheet::objects::floating_line(axis, line, *sat, *count, true);
                    if axis == Axis::Rows {
                        at.r = nl;
                    } else {
                        at.c = nl;
                    }
                }
                Step::Delete {
                    tab: st,
                    axis,
                    at: sat,
                    count,
                } if st == tab => {
                    let axis = axis_of(*axis);
                    let line = match axis {
                        Axis::Rows => at.r,
                        Axis::Cols => at.c,
                    };
                    let end = sat + count;
                    if line >= *sat && line < end && kind != crate::coedit::steps::ObjectKind::Chart
                    {
                        return Err(reject_op(
                            index,
                            RejectReason::Changed,
                            entry.author.as_ref(),
                        ));
                    }
                    let nl = crate::sheet::objects::floating_line(axis, line, *sat, *count, false);
                    if axis == Axis::Rows {
                        at.r = nl;
                    } else {
                        at.c = nl;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(Some(at))
}

/// A chart's source range follows lines and moves on the sheet it reads, as a formula does.
fn follow_chart_source(object: &mut SheetObject, log: &[Entry], base_names: &Names) {
    let SheetObject::Chart { viz, .. } = object else {
        return;
    };
    let VizSource::Range(src) = &mut viz.source else {
        return;
    };
    let mut names = base_names.clone();
    for entry in log {
        for step in &entry.steps {
            match step {
                Step::Tab { .. } => {
                    if deleted_tabs(step).iter().any(|k| k == &src.tab) {
                        src.gone = true;
                    }
                }
                Step::Renamed { .. } => names.follow_rename(step),
                Step::Insert {
                    tab,
                    axis,
                    at,
                    count,
                } if !src.gone => {
                    let from_name = names.tab(&src.tab);
                    let step_name = names.tab(tab);
                    let edit = Edit::Insert {
                        tab: &step_name,
                        axis: axis_of(*axis),
                        at: *at,
                        count: *count,
                    };
                    match shift::follow(&from_name, &src.range, &edit) {
                        Some((_, r)) => src.range = r,
                        None => src.gone = true,
                    }
                }
                Step::Delete {
                    tab,
                    axis,
                    at,
                    count,
                } if !src.gone => {
                    let from_name = names.tab(&src.tab);
                    let step_name = names.tab(tab);
                    let edit = Edit::Delete {
                        tab: &step_name,
                        axis: axis_of(*axis),
                        at: *at,
                        count: *count,
                    };
                    match shift::follow(&from_name, &src.range, &edit) {
                        Some((_, r)) => src.range = r,
                        None => src.gone = true,
                    }
                }
                Step::Move {
                    from,
                    src: msrc,
                    to,
                    dst,
                } if !src.gone => {
                    let from_name = names.tab(from);
                    let to_name = names.tab(to);
                    let here_name = names.tab(&src.tab);
                    let edit = Edit::Move {
                        from: &from_name,
                        src: *msrc,
                        to: &to_name,
                        dr: i64::from(dst.r) - i64::from(msrc.r0),
                        dc: i64::from(dst.c) - i64::from(msrc.c0),
                    };
                    match shift::follow(&here_name, &src.range, &edit) {
                        Some((new_name, r)) => {
                            src.range = r;
                            if new_name != here_name {
                                if let Some((k, _)) =
                                    names.tabs.iter().find(|(_, n)| **n == new_name)
                                {
                                    src.tab = k.clone();
                                }
                            }
                        }
                        None => src.gone = true,
                    }
                }
                _ => {}
            }
        }
    }
}

fn transform_object_op(
    index: usize,
    op: &CellOp,
    log: &[Entry],
    names: &Names,
) -> Result<Rebased, Rejected> {
    let replay = Replay::build(log, names);
    let tab_deleted_author = |tab: &str| replay.tab_deleted.get(tab).cloned().flatten();
    match op {
        CellOp::ObjectInsert {
            tab,
            object,
            auto_cols,
            blocked,
        } => {
            let tab_key = tab.clone().unwrap_or_default();
            if !replay.tabs.contains_key(&tab_key) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(&tab_key),
                    DropReason::Deleted,
                ));
            }
            let (kind, anchor) = object_kind_anchor(object);
            let Some(new_anchor) = follow_anchor(index, anchor, &tab_key, kind, log)? else {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(&tab_key),
                    DropReason::Deleted,
                ));
            };
            let mut object = object.clone();
            if new_anchor != anchor {
                set_object_anchor(&mut object, new_anchor);
            }
            follow_chart_source(&mut object, log, names);
            Ok(Rebased {
                ops: vec![CellOp::ObjectInsert {
                    tab: Some(tab_key),
                    object,
                    auto_cols: *auto_cols,
                    blocked: *blocked,
                }],
                dropped: Vec::new(),
            })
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
            let rec = replay.objs.get(id);
            if let Some(r) = rec {
                if !r.alive {
                    return Ok(dropped_rebased(
                        index,
                        r.deleted_by.clone(),
                        DropReason::Deleted,
                    ));
                }
            }
            let cur_tab = rec
                .map(|r| r.tab.clone())
                .unwrap_or_else(|| tab.clone().unwrap_or_default());
            if !replay.tabs.contains_key(&cur_tab) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(&cur_tab),
                    DropReason::Deleted,
                ));
            }
            let target = to_tab.clone().unwrap_or_else(|| cur_tab.clone());
            if !replay.tabs.contains_key(&target) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(&target),
                    DropReason::Deleted,
                ));
            }
            let kind = rec
                .map(|r| r.kind)
                .or_else(|| names.kinds.get(id).copied())
                .unwrap_or(crate::coedit::steps::ObjectKind::Table);
            let Some(new_anchor) = follow_anchor(index, *anchor, &target, kind, log)? else {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(&target),
                    DropReason::Deleted,
                ));
            };
            let mut new_home: Option<ChartHome> = home.clone();
            if let Some(h) = new_home.as_mut() {
                if !replay.tabs.contains_key(&h.tab) {
                    return Err(reject_op(
                        index,
                        RejectReason::Changed,
                        tab_deleted_author(&h.tab).as_ref(),
                    ));
                }
                match follow_anchor(
                    index,
                    h.anchor,
                    &h.tab,
                    crate::coedit::steps::ObjectKind::Chart,
                    log,
                )? {
                    Some(a) => h.anchor = a,
                    None => {
                        return Err(reject_op(
                            index,
                            RejectReason::Changed,
                            tab_deleted_author(&h.tab).as_ref(),
                        ));
                    }
                }
            }
            Ok(Rebased {
                ops: vec![CellOp::ObjectMove {
                    tab: Some(cur_tab),
                    id: id.clone(),
                    anchor: new_anchor,
                    to_tab: to_tab.clone(),
                    blocked: *blocked,
                    index: *place,
                    home: new_home,
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::ObjectResize { tab, id, size, px } => {
            let (cur_tab, dropped) = object_place(&replay, id, tab, &tab_deleted_author);
            if let Some(by) = dropped {
                return Ok(dropped_rebased(index, by, DropReason::Deleted));
            }
            Ok(Rebased {
                ops: vec![CellOp::ObjectResize {
                    tab: Some(cur_tab),
                    id: id.clone(),
                    size: *size,
                    px: *px,
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::ObjectOrder {
            tab,
            id,
            index: place,
        } => {
            let (cur_tab, dropped) = object_place(&replay, id, tab, &tab_deleted_author);
            if let Some(by) = dropped {
                return Ok(dropped_rebased(index, by, DropReason::Deleted));
            }
            Ok(Rebased {
                ops: vec![CellOp::ObjectOrder {
                    tab: Some(cur_tab),
                    id: id.clone(),
                    index: *place,
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::ObjectDelete { tab, id } => {
            let (cur_tab, dropped) = object_place(&replay, id, tab, &tab_deleted_author);
            if let Some(by) = dropped {
                return Ok(dropped_rebased(index, by, DropReason::Deleted));
            }
            Ok(Rebased {
                ops: vec![CellOp::ObjectDelete {
                    tab: Some(cur_tab),
                    id: id.clone(),
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::ObjectUpdate { tab, object } => {
            let id = object.id().to_string();
            let rec = replay.objs.get(&id);
            if let Some(r) = rec {
                if !r.alive {
                    return Ok(dropped_rebased(
                        index,
                        r.deleted_by.clone(),
                        DropReason::Deleted,
                    ));
                }
                if let Some(by) = &r.updated_by {
                    return Err(reject_op(index, RejectReason::Changed, Some(by)));
                }
                if let Some(by) = &r.toggled_by {
                    return Err(reject_op(index, RejectReason::Changed, Some(by)));
                }
            }
            let cur_tab = rec
                .map(|r| r.tab.clone())
                .unwrap_or_else(|| tab.clone().unwrap_or_default());
            if !replay.tabs.contains_key(&cur_tab) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(&cur_tab),
                    DropReason::Deleted,
                ));
            }
            let mut new_object = object.clone();
            if let Some(r) = rec {
                set_object_anchor(&mut new_object, r.anchor);
                if let (SheetObject::Table { size, .. }, Some(s)) = (&mut new_object, r.size) {
                    *size = s;
                }
            }
            follow_chart_source(&mut new_object, log, names);
            Ok(Rebased {
                ops: vec![CellOp::ObjectUpdate {
                    tab: Some(cur_tab),
                    object: new_object,
                }],
                dropped: Vec::new(),
            })
        }
        _ => unreachable!("only object ops reach here"),
    }
}

fn object_place(
    replay: &Replay,
    id: &str,
    tab: &Option<String>,
    tab_deleted_author: &dyn Fn(&str) -> Option<Person>,
) -> (String, Option<Option<Person>>) {
    if let Some(rec) = replay.objs.get(id) {
        if !rec.alive {
            return (rec.tab.clone(), Some(rec.deleted_by.clone()));
        }
        if !replay.tabs.contains_key(&rec.tab) {
            return (rec.tab.clone(), Some(tab_deleted_author(&rec.tab)));
        }
        return (rec.tab.clone(), None);
    }
    let cur_tab = tab.clone().unwrap_or_default();
    if !replay.tabs.contains_key(&cur_tab) {
        return (cur_tab.clone(), Some(tab_deleted_author(&cur_tab)));
    }
    (cur_tab, None)
}

fn transform_pivot_toggle(
    index: usize,
    op: &CellOp,
    log: &[Entry],
    names: &Names,
    pivots: &PivotGroups,
) -> Result<Rebased, Rejected> {
    let CellOp::PivotToggle { tab, id, at, key } = op else {
        unreachable!("only pivot_toggle reaches here");
    };
    let replay = Replay::build(log, names);
    let tab_deleted_author = |t: &str| replay.tab_deleted.get(t).cloned().flatten();
    if let Some(rec) = replay.objs.get(id) {
        if !rec.alive {
            return Ok(dropped_rebased(
                index,
                rec.deleted_by.clone(),
                DropReason::Deleted,
            ));
        }
    }
    let cur_tab = replay
        .objs
        .get(id)
        .map(|r| r.tab.clone())
        .unwrap_or_else(|| tab.clone().unwrap_or_default());
    if !replay.tabs.contains_key(&cur_tab) {
        return Ok(dropped_rebased(
            index,
            tab_deleted_author(&cur_tab),
            DropReason::Deleted,
        ));
    }
    let mut key_opt = key.clone();
    let mut at_opt = *at;
    let mut drop_by: Option<Option<Person>> = None;
    if key_opt.is_none() {
        let mut layout_changed = false;
        let mut last_by: Option<Person> = None;
        for entry in log {
            for step in &entry.steps {
                if let Step::Object {
                    id: sid, action, ..
                } = step
                {
                    if sid == id
                        && matches!(
                            action,
                            crate::coedit::steps::ObjectAction::Updated
                                | crate::coedit::steps::ObjectAction::Toggled
                        )
                    {
                        layout_changed = true;
                        last_by = entry.author.clone();
                    }
                }
            }
        }
        if layout_changed {
            match at {
                Some(a) => {
                    if let Some(k) = pivots.at.get(&(id.clone(), a.r, a.c)) {
                        key_opt = Some(k.clone());
                        at_opt = None;
                    } else {
                        drop_by = Some(last_by);
                    }
                }
                None => drop_by = Some(last_by),
            }
        }
    }
    if drop_by.is_none() {
        if let Some(k) = &key_opt {
            let mut same: Option<Option<Person>> = None;
            for entry in log {
                for step in &entry.steps {
                    if let Step::Object {
                        id: sid,
                        action: crate::coedit::steps::ObjectAction::Toggled,
                        key: Some(sk),
                        ..
                    } = step
                    {
                        if sid == id && sk == k {
                            same = Some(entry.author.clone());
                        }
                    }
                }
            }
            if same.is_some() {
                drop_by = same;
            }
        }
    }
    if let Some(by) = drop_by {
        return Ok(dropped_rebased(index, by, DropReason::ChangedByOther));
    }
    Ok(Rebased {
        ops: vec![CellOp::PivotToggle {
            tab: Some(cur_tab),
            id: id.clone(),
            at: at_opt,
            key: key_opt,
        }],
        dropped: Vec::new(),
    })
}

fn transform_extract_op(
    index: usize,
    op: &CellOp,
    log: &[Entry],
    names: &Names,
    default_tab: &str,
    target: Option<&[CellRange]>,
) -> Result<Rebased, Rejected> {
    let replay = Replay::build(log, names);
    let path_tab = default_tab.to_string();
    let tab_deleted_author = |t: &str| replay.tab_deleted.get(t).cloned().flatten();
    if !replay.tabs.contains_key(&path_tab) && !path_tab.is_empty() {
        return Ok(dropped_rebased(
            index,
            tab_deleted_author(&path_tab),
            DropReason::Deleted,
        ));
    }
    let (mut table_id, link_id) = match op {
        CellOp::Extract { object, .. } | CellOp::Explode { object, .. } => {
            (Some(object.clone()), None)
        }
        CellOp::ExtractUpdate { id, .. } => (None, Some(id.clone())),
        _ => unreachable!(),
    };
    let mut link_problem: Option<Option<Person>> = None;
    if let Some(lid) = &link_id {
        if let Some(l) = replay.links.get(lid) {
            table_id = Some(l.object.clone());
            if !l.alive {
                link_problem = Some(l.removed_by.clone());
            } else if l.changed || l.tab != path_tab {
                link_problem = Some(l.changed_by.clone());
            }
        }
    }
    let mut table_deleted: Option<Option<Person>> = None;
    let mut table_changed: Option<Option<Person>> = None;
    if let Some(tid) = &table_id {
        if let Some(rec) = replay.objs.get(tid) {
            if !rec.alive {
                table_deleted = Some(rec.deleted_by.clone());
            } else if let Some(by) = replay.obj_changed.get(tid) {
                table_changed = Some(by.clone());
            } else if rec.tab != path_tab {
                table_changed = Some(None);
            }
        }
    } else if link_id.is_some() && !path_tab.is_empty() {
        if let Some(rec) = replay
            .objs
            .values()
            .find(|r| r.tab == path_tab && !r.alive && r.deleted_by.is_some())
        {
            table_deleted = Some(rec.deleted_by.clone());
        }
    }
    if let Some(by) = table_deleted {
        return Err(Rejected::ExtractSourceGone { index, by });
    }
    if let Some(by) = link_problem {
        return Err(Rejected::ExtractReviewChanged { index, by });
    }
    if let Some(by) = table_changed {
        return Err(Rejected::ExtractReviewChanged { index, by });
    }
    // With no target given, the whole sheet is one.
    let met = match target {
        Some(target) => meets(log, &path_tab, target),
        None => replay.touched.get(&path_tab).cloned(),
    };
    if let Some(by) = met {
        return Err(Rejected::ExtractReviewChanged { index, by });
    }
    Ok(Rebased {
        ops: vec![op.clone()],
        dropped: Vec::new(),
    })
}

fn name_clash(
    replay: &Replay,
    candidate: &str,
    exclude_key: Option<&str>,
) -> Option<Option<Person>> {
    let fold = crate::sheet::model::fold_tab_name(candidate);
    for (k, n) in &replay.tabs {
        if Some(k.as_str()) == exclude_key {
            continue;
        }
        if crate::sheet::model::fold_tab_name(n) == fold {
            return Some(replay.tab_name_by.get(k).cloned().flatten());
        }
    }
    for (id, n) in &replay.table_names {
        if crate::sheet::model::fold_tab_name(n) == fold {
            return Some(replay.table_name_by.get(id).cloned().flatten());
        }
    }
    None
}

fn transform_sheet_op(
    index: usize,
    op: &CellOp,
    log: &[Entry],
    names: &Names,
) -> Result<Rebased, Rejected> {
    let replay = Replay::build(log, names);
    let tab_deleted_author = |t: &str| replay.tab_deleted.get(t).cloned().flatten();
    match op {
        CellOp::TabInsert {
            key,
            name,
            index: at,
            content,
        } => {
            if let Some(by) = name_clash(&replay, name, None) {
                return Err(reject_op(index, RejectReason::NameTaken, by.as_ref()));
            }
            let len = replay.tabs.len() as u32;
            Ok(Rebased {
                ops: vec![CellOp::TabInsert {
                    key: key.clone(),
                    name: name.clone(),
                    index: (*at).min(len),
                    content: content.clone(),
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::TabDuplicate {
            from,
            key,
            name,
            ids,
        } => {
            if replay.tab_deleted.contains_key(from) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(from),
                    DropReason::Deleted,
                ));
            }
            if let Some(by) = name_clash(&replay, name, None) {
                return Err(reject_op(index, RejectReason::NameTaken, by.as_ref()));
            }
            Ok(Rebased {
                ops: vec![CellOp::TabDuplicate {
                    from: from.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    ids: ids.clone(),
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::TabRename { key, name } => {
            if replay.tab_deleted.contains_key(key) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(key),
                    DropReason::Deleted,
                ));
            }
            if let Some(by) = name_clash(&replay, name, Some(key.as_str())) {
                return Err(reject_op(index, RejectReason::NameTaken, by.as_ref()));
            }
            Ok(Rebased {
                ops: vec![CellOp::TabRename {
                    key: key.clone(),
                    name: name.clone(),
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::TabMove { key, index: at } => {
            if replay.tab_deleted.contains_key(key) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(key),
                    DropReason::Deleted,
                ));
            }
            let max = (replay.tabs.len() as u32).saturating_sub(1);
            Ok(Rebased {
                ops: vec![CellOp::TabMove {
                    key: key.clone(),
                    index: (*at).min(max),
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::TabDelete { key, active } => {
            if !replay.tabs.contains_key(key) {
                return Ok(dropped_rebased(
                    index,
                    tab_deleted_author(key),
                    DropReason::Deleted,
                ));
            }
            if let Some((_, _, by)) = replay.text_rects.iter().find(|(t, _, _)| t == key) {
                return Err(reject_op(index, RejectReason::SheetInUse, by.as_ref()));
            }
            if let Some(rec) = replay
                .objs
                .values()
                .find(|r| r.alive && r.tab == *key && r.added_by.is_some())
            {
                return Err(reject_op(
                    index,
                    RejectReason::SheetInUse,
                    rec.added_by.as_ref(),
                ));
            }
            Ok(Rebased {
                ops: vec![CellOp::TabDelete {
                    key: key.clone(),
                    active: active.clone(),
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::TabRestore { key, seq } => Ok(Rebased {
            ops: vec![CellOp::TabRestore {
                key: key.clone(),
                seq: *seq,
            }],
            dropped: Vec::new(),
        }),
        CellOp::ChartOwnSheet {
            id,
            key,
            name,
            restore,
        } => {
            if let Some(rec) = replay.objs.get(id) {
                if !rec.alive {
                    return Ok(dropped_rebased(
                        index,
                        rec.deleted_by.clone(),
                        DropReason::Deleted,
                    ));
                }
                if rec.own == Some(true) {
                    return Ok(dropped_rebased(
                        index,
                        rec.own_by.clone(),
                        DropReason::ChangedByOther,
                    ));
                }
            }
            if let Some(by) = name_clash(&replay, name, None) {
                return Err(reject_op(index, RejectReason::NameTaken, by.as_ref()));
            }
            Ok(Rebased {
                ops: vec![CellOp::ChartOwnSheet {
                    id: id.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    restore: restore.clone(),
                }],
                dropped: Vec::new(),
            })
        }
        CellOp::ChartMoveBack {
            id,
            to_tab,
            anchor,
            restore,
        } => {
            if let Some(rec) = replay.objs.get(id) {
                if !rec.alive {
                    return Ok(dropped_rebased(
                        index,
                        rec.deleted_by.clone(),
                        DropReason::Deleted,
                    ));
                }
                if rec.own == Some(false) {
                    return Ok(dropped_rebased(
                        index,
                        rec.own_by.clone(),
                        DropReason::ChangedByOther,
                    ));
                }
            }
            if !replay.tabs.contains_key(to_tab) {
                return Err(reject_op(
                    index,
                    RejectReason::Changed,
                    tab_deleted_author(to_tab).as_ref(),
                ));
            }
            let Some(new_anchor) = follow_anchor(
                index,
                *anchor,
                to_tab,
                crate::coedit::steps::ObjectKind::Chart,
                log,
            )?
            else {
                return Err(reject_op(
                    index,
                    RejectReason::Changed,
                    tab_deleted_author(to_tab).as_ref(),
                ));
            };
            Ok(Rebased {
                ops: vec![CellOp::ChartMoveBack {
                    id: id.clone(),
                    to_tab: to_tab.clone(),
                    anchor: new_anchor,
                    restore: restore.clone(),
                }],
                dropped: Vec::new(),
            })
        }
        _ => unreachable!("only sheet ops reach here"),
    }
}

// ── carrying the log through a batch op ─────────────────────────────────────

fn op_tabs(op: &CellOp, default_tab: &str) -> Vec<String> {
    match op {
        CellOp::Move { tab, src, .. } | CellOp::Copy { tab, src, .. } => {
            let mut v = vec![
                tab.clone().unwrap_or_else(|| default_tab.to_string()),
                src.tab.clone(),
            ];
            v.retain(|t| !t.is_empty());
            v.sort();
            v.dedup();
            v
        }
        CellOp::Fill { tab, .. } => {
            let t = tab.clone().unwrap_or_else(|| default_tab.to_string());
            if t.is_empty() {
                Vec::new()
            } else {
                vec![t]
            }
        }
        _ => {
            let t = op_tab(op, default_tab).to_string();
            if t.is_empty() {
                Vec::new()
            } else {
                vec![t]
            }
        }
    }
}

/// One insert or delete of `n` lines at `at`, on the tab and axis of the batch op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    insert: bool,
    at: u32,
    n: u32,
}

/// `x`, made on the same lines as `y`, as it reads after `y`: none when `y` deleted all it
/// deletes, two when `y` inserted inside them (higher first, so one is applied after the other).
/// `x_first` says whose lines come first when both insert at one place.
fn after(x: Line, y: Line, x_first: bool) -> [Option<Line>; 2] {
    let y_end = y.at.saturating_add(y.n);
    let moved = |at| Some(Line { at, ..x });
    if x.insert {
        let at = if y.insert {
            if y.at < x.at || (y.at == x.at && !x_first) {
                x.at.saturating_add(y.n)
            } else {
                x.at
            }
        } else if x.at < y.at {
            x.at
        } else if x.at <= y_end {
            y.at
        } else {
            x.at - y.n
        };
        return [moved(at), None];
    }
    let end = x.at.saturating_add(x.n);
    if y.insert {
        return if y.at <= x.at {
            [moved(x.at.saturating_add(y.n)), None]
        } else if y.at >= end {
            [Some(x), None]
        } else {
            let high = Line {
                at: y_end,
                n: end - y.at,
                ..x
            };
            let low = Line {
                n: y.at - x.at,
                ..x
            };
            [Some(high), Some(low)]
        };
    }
    let before = y_end.min(x.at).saturating_sub(y.at);
    let both = end.min(y_end).saturating_sub(x.at.max(y.at));
    let left = x.n - both;
    let at = x.at - before;
    [(left > 0).then_some(Line { at, n: left, ..x }), None]
}

/// Two runs of line edits made on the same lines, each applied in order: `ops` as they read
/// after `steps`, and `steps` as they read after `ops`. Where both insert at one place, the
/// lines of `steps`, the committed ones, come first.
fn cross(ops: &[Line], steps: &[Line]) -> (Vec<Line>, Vec<Line>) {
    match (ops, steps) {
        ([], _) => (Vec::new(), steps.to_vec()),
        (_, []) => (ops.to_vec(), Vec::new()),
        ([op], [step]) => (
            after(*op, *step, false).into_iter().flatten().collect(),
            after(*step, *op, true).into_iter().flatten().collect(),
        ),
        ([first, rest @ ..], _) if !rest.is_empty() => {
            let (mut done, steps) = cross(&[*first], steps);
            let (more, steps) = cross(rest, &steps);
            done.extend(more);
            (done, steps)
        }
        (_, [first, rest @ ..]) => {
            let (ops, mut done) = cross(ops, &[*first]);
            let (ops, more) = cross(&ops, rest);
            done.extend(more);
            (ops, done)
        }
    }
}

/// The batch op that changes what later ops of the batch name by position.
enum Carried {
    Lines {
        tab: String,
        axis: Axis,
        /// The op as it reads at the step the walk has reached.
        now: Vec<Line>,
    },
    Move(Paste),
}

/// Carry the log in place through an earlier line or move op of the batch, so the next op reads
/// its positions in the same coordinate system. The op and each step are moved past each other:
/// the step through the op as it reads there, and the op through the step before the next one.
fn carry_log_in_place(
    log: &mut [Entry],
    index: usize,
    op: &CellOp,
    default_tab: &str,
) -> Result<(), Rejected> {
    let is_move = matches!(op, CellOp::Move { .. });
    let mut carried = if let Some((tab, axis, insert)) = line_op_tab(op) {
        let (CellOp::InsertRows { at, count, .. }
        | CellOp::DeleteRows { at, count, .. }
        | CellOp::InsertCols { at, count, .. }
        | CellOp::DeleteCols { at, count, .. }) = op
        else {
            return Ok(());
        };
        let line = Line {
            insert,
            at: *at,
            n: *count,
        };
        Carried::Lines {
            tab: tab.to_string(),
            axis,
            now: vec![line],
        }
    } else if is_move {
        Carried::Move(paste_state(op))
    } else {
        return Ok(());
    };
    let tabs = op_tabs(op, default_tab);
    for entry in log.iter() {
        for step in &entry.steps {
            if let Step::Move { from, to, .. } = step {
                if tabs
                    .iter()
                    .any(|t| t.as_str() == from.as_str() || t.as_str() == to.as_str())
                {
                    return Err(reject_op(
                        index,
                        if is_move {
                            RejectReason::Cut
                        } else {
                            RejectReason::Changed
                        },
                        entry.author.as_ref(),
                    ));
                }
            }
        }
    }
    for entry in log.iter_mut() {
        let author = entry.author.clone();
        match &mut carried {
            Carried::Lines { tab, axis, now } => {
                carry_lines(&mut entry.steps, tab, *axis, now);
            }
            Carried::Move(paste) => {
                let old = std::mem::take(&mut entry.steps);
                for step in old {
                    if let Step::Insert { axis, .. } | Step::Delete { axis, .. } = &step {
                        let axis = axis_of(*axis);
                        let dst_tab = paste.tab().to_string();
                        if let Paste::Move {
                            src_tab, src, dst, ..
                        } = paste
                        {
                            let by = author.as_ref();
                            line_on_paste_range(src, src_tab, axis, &step, false, index, by)?;
                            line_on_paste_range(dst, &dst_tab, axis, &step, true, index, by)?;
                        }
                        entry.steps.push(step);
                        continue;
                    }
                    entry
                        .steps
                        .extend(carry_move_step(step, &paste.to_op(), default_tab));
                }
            }
        }
    }
    Ok(())
}

/// Carry one entry's steps through the line op `now`, which follows them.
fn carry_lines(steps: &mut Vec<Step>, tab: &str, axis: Axis, now: &mut Vec<Line>) {
    let mut i = 0;
    while i < steps.len() && !now.is_empty() {
        let line = match &steps[i] {
            Step::Insert {
                tab: t,
                axis: a,
                at,
                count,
            } if t.as_str() == tab && axis_of(*a) == axis => Some((true, *a, *at, *count)),
            Step::Delete {
                tab: t,
                axis: a,
                at,
                count,
            } if t.as_str() == tab && axis_of(*a) == axis => Some((false, *a, *at, *count)),
            _ => None,
        };
        let new: Vec<Step> = if let Some((insert, line_axis, at, n)) = line {
            let (ops, moved) = cross(now, &[Line { insert, at, n }]);
            *now = ops;
            moved
                .into_iter()
                .map(|l| {
                    let (tab, axis) = (tab.to_string(), line_axis);
                    if l.insert {
                        Step::Insert {
                            tab,
                            axis,
                            at: l.at,
                            count: l.n,
                        }
                    } else {
                        Step::Delete {
                            tab,
                            axis,
                            at: l.at,
                            count: l.n,
                        }
                    }
                })
                .collect()
        } else {
            let mut list = vec![std::mem::replace(&mut steps[i], Step::Reset)];
            for l in now.iter() {
                list = list
                    .into_iter()
                    .flat_map(|step| carry_step(step, tab, axis, *l))
                    .collect();
            }
            list
        };
        let n = new.len();
        steps.splice(i..=i, new);
        i += n;
    }
}

/// A step that names places, after the line edit `line` of `otab`.
fn carry_step(step: Step, otab: &str, oaxis: Axis, line: Line) -> Option<Step> {
    let Line {
        insert,
        at,
        n: count,
    } = line;
    let follow_range =
        |r: &CellRange| crate::sheet::merges::shift_range(r, oaxis, at, count, insert);
    let follow_anchor = |anchor: &mut Anchor| {
        let line = match oaxis {
            Axis::Rows => &mut anchor.r,
            Axis::Cols => &mut anchor.c,
        };
        *line = crate::sheet::objects::floating_line(oaxis, *line, at, count, insert);
    };
    let step = match step {
        Step::Cells {
            tab,
            ranges,
            what,
            cleared,
        } if tab.as_str() == otab => {
            let ranges: Vec<CellRange> = if insert {
                ranges
                    .into_iter()
                    .flat_map(|r| ins_rect(r, oaxis, at, count, axis_max(oaxis)).0)
                    .collect()
            } else {
                ranges
                    .into_iter()
                    .filter_map(|r| del_rect(r, oaxis, at, count).0)
                    .collect()
            };
            if ranges.is_empty() {
                return None;
            }
            Step::Cells {
                tab,
                ranges,
                what,
                cleared,
            }
        }
        Step::Merged {
            tab,
            added,
            removed,
        } if tab.as_str() == otab => {
            let follow = |r: CellRange| -> Option<CellRange> {
                if insert {
                    Some(grow_rect_insert(r, oaxis, at, count))
                } else {
                    del_rect(r, oaxis, at, count).0.filter(|n| area_of(n) > 1)
                }
            };
            let added: Vec<CellRange> = added.into_iter().filter_map(follow).collect();
            let removed: Vec<CellRange> = removed.into_iter().filter_map(follow).collect();
            if added.is_empty() && removed.is_empty() {
                return None;
            }
            Step::Merged {
                tab,
                added,
                removed,
            }
        }
        Step::Kept { tab, ranges, by } if tab.as_str() == otab => {
            let ranges: Vec<CellRange> = if insert {
                ranges
                    .into_iter()
                    .flat_map(|r| ins_rect(r, oaxis, at, count, axis_max(oaxis)).0)
                    .collect()
            } else {
                ranges
                    .into_iter()
                    .filter_map(|r| del_rect(r, oaxis, at, count).0)
                    .collect()
            };
            if ranges.is_empty() {
                return None;
            }
            Step::Kept { tab, ranges, by }
        }
        Step::Unmerged { tab, ranges } if tab.as_str() == otab => {
            let ranges: Vec<CellRange> = ranges
                .into_iter()
                .filter_map(|r| {
                    if insert {
                        Some(grow_rect_insert(r, oaxis, at, count))
                    } else {
                        del_rect(r, oaxis, at, count).0
                    }
                })
                .collect();
            if ranges.is_empty() {
                return None;
            }
            Step::Unmerged { tab, ranges }
        }
        Step::Layout {
            tab,
            rows,
            cols,
            frozen,
        } if tab.as_str() == otab => {
            let shift_keys = |keys: &[u32]| -> Vec<u32> {
                keys.iter()
                    .filter_map(|&k| {
                        if insert {
                            Some(if k >= at { k + count } else { k })
                        } else if k >= at && k < at + count {
                            None
                        } else if k >= at + count {
                            Some(k - count)
                        } else {
                            Some(k)
                        }
                    })
                    .collect()
            };
            let (rows, cols) = match oaxis {
                Axis::Rows => (shift_keys(&rows), cols),
                Axis::Cols => (rows, shift_keys(&cols)),
            };
            if rows.is_empty() && cols.is_empty() && frozen.is_none() {
                return None;
            }
            Step::Layout {
                tab,
                rows,
                cols,
                frozen,
            }
        }
        Step::Band {
            tab,
            id,
            action,
            range,
        } if tab.as_str() == otab => {
            // Colours whose every line went are gone, whatever the step did to them.
            let (action, range) = match follow_range(&range) {
                Some(range) => (action, range),
                None => (BandAction::Delete, range),
            };
            Step::Band {
                tab,
                id,
                action,
                range,
            }
        }
        Step::Link {
            tab,
            id,
            object,
            range,
            header,
            action,
        } if tab.as_str() == otab => {
            let (action, range) = match follow_range(&range) {
                Some(range) => (action, range),
                None => (LinkAction::Removed, range),
            };
            Step::Link {
                tab,
                id,
                object,
                range,
                header,
                action,
            }
        }
        Step::Object {
            tab,
            id,
            kind,
            action,
            from_tab,
            mut from,
            mut to,
            index,
            key,
            size,
        } => {
            if from_tab.as_deref().unwrap_or(&tab) == otab {
                if let Some(anchor) = from.as_mut() {
                    follow_anchor(anchor);
                }
            }
            if tab.as_str() == otab {
                if let Some(anchor) = to.as_mut() {
                    follow_anchor(anchor);
                }
            }
            Step::Object {
                tab,
                id,
                kind,
                action,
                from_tab,
                from,
                to,
                index,
                key,
                size,
            }
        }
        Step::Tab {
            deleted,
            inserted,
            restored,
            moved,
            mut chart_own,
            mut chart_back,
        } => {
            if let Some(own) = chart_own.as_mut().filter(|c| c.from_tab == otab) {
                follow_anchor(&mut own.anchor);
            }
            if let Some(back) = chart_back.as_mut().filter(|c| c.tab == otab) {
                follow_anchor(&mut back.anchor);
            }
            Step::Tab {
                deleted,
                inserted,
                restored,
                moved,
                chart_own,
                chart_back,
            }
        }
        other => other,
    };
    Some(step)
}

fn carry_move_step(step: Step, op: &CellOp, default_tab: &str) -> Vec<Step> {
    let CellOp::Move { tab, src, dst, .. } = op else {
        return vec![step];
    };
    let from = src.tab.as_str();
    let to = tab.as_deref().unwrap_or(default_tab);
    let s_rect = src.range;
    let d_rect = CellRange {
        r0: dst.r,
        c0: dst.c,
        r1: dst.r + (s_rect.r1 - s_rect.r0),
        c1: dst.c + (s_rect.c1 - s_rect.c0),
    };
    let map_rects = |tab: &str, rects: &[CellRange]| -> BTreeMap<String, Vec<CellRange>> {
        let mut out: BTreeMap<String, Vec<CellRange>> = BTreeMap::new();
        if tab != from {
            if tab == to {
                let stays: Vec<CellRange> = rects
                    .iter()
                    .flat_map(|r| subtract_rect(*r, &d_rect))
                    .collect();
                if !stays.is_empty() {
                    out.insert(tab.to_string(), stays);
                }
            } else {
                out.insert(tab.to_string(), rects.to_vec());
            }
            return out;
        }
        let mut stay = Vec::new();
        let mut go = Vec::new();
        for rect in rects {
            if let Some(i) = intersect(rect, &s_rect) {
                stay.extend(subtract_rect(*rect, &i));
                go.push(mapped_rect(&i, &s_rect, dst));
            } else {
                stay.push(*rect);
            }
        }
        if !stay.is_empty() {
            out.insert(tab.to_string(), stay);
        }
        if !go.is_empty() {
            out.entry(to.to_string()).or_default().extend(go);
        }
        out
    };
    match step {
        Step::Cells {
            tab,
            ranges,
            what,
            cleared,
        } => map_rects(&tab, &ranges)
            .into_iter()
            .map(|(tab, ranges)| Step::Cells {
                tab,
                ranges,
                what,
                cleared,
            })
            .collect(),
        Step::Merged {
            tab,
            added,
            removed,
        } => {
            let mut added_map = map_rects(&tab, &added);
            let removed_map = map_rects(&tab, &removed);
            let mut tabs: BTreeSet<String> = BTreeSet::new();
            tabs.extend(added_map.keys().cloned());
            tabs.extend(removed_map.keys().cloned());
            let mut out = Vec::new();
            for t in tabs {
                let a = added_map.remove(&t).unwrap_or_default();
                let r = removed_map.get(&t).cloned().unwrap_or_default();
                if !a.is_empty() || !r.is_empty() {
                    out.push(Step::Merged {
                        tab: t,
                        added: a,
                        removed: r,
                    });
                }
            }
            out
        }
        Step::Unmerged { tab, ranges } => map_rects(&tab, &ranges)
            .into_iter()
            .map(|(tab, ranges)| Step::Unmerged { tab, ranges })
            .collect(),
        other => vec![other],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coedit::steps::{CellChange, ObjectAction, ObjectKind};

    fn rect(r0: u32, r1: u32) -> CellRange {
        CellRange {
            r0,
            c0: 0,
            r1,
            c1: 0,
        }
    }

    fn link(range: CellRange, action: LinkAction) -> Step {
        Step::Link {
            tab: "s1".into(),
            id: "x1".into(),
            object: "t1".into(),
            range,
            header: true,
            action,
        }
    }

    fn band(range: CellRange, action: BandAction) -> Step {
        Step::Band {
            tab: "s1".into(),
            id: "b1".into(),
            action,
            range,
        }
    }

    fn moved_object(from: u32, to: u32) -> Step {
        Step::Object {
            tab: "s1".into(),
            id: "o1".into(),
            kind: ObjectKind::Chart,
            action: ObjectAction::Moved,
            from_tab: None,
            from: Some(Anchor { r: from, c: 0 }),
            to: Some(Anchor { r: to, c: 0 }),
            index: None,
            key: None,
            size: None,
        }
    }

    fn carried(steps: Vec<Step>, op: serde_json::Value) -> Vec<Step> {
        let mut log = vec![Entry::new(1, None, steps)];
        let op: CellOp = serde_json::from_value(op).unwrap();
        carry_log_in_place(&mut log, 0, &op, "s1").unwrap();
        log.remove(0).steps
    }

    /// Everything a later op of the batch reads by place follows an earlier line op of it.
    #[test]
    fn links_colours_and_anchors_follow_a_line_op_of_the_batch() {
        let insert = serde_json::json!({ "op": "insert_rows", "tab": "s1", "at": 0, "count": 2 });
        let got = carried(
            vec![
                link(rect(3, 4), LinkAction::Added),
                band(rect(3, 4), BandAction::Set),
                moved_object(3, 5),
            ],
            insert,
        );
        assert_eq!(
            got,
            [
                link(rect(5, 6), LinkAction::Added),
                band(rect(5, 6), BandAction::Set),
                moved_object(5, 7),
            ]
        );
    }

    /// What the batch's own delete takes away entirely is gone for its later ops.
    #[test]
    fn a_link_or_colours_the_batch_deletes_are_gone() {
        let delete = serde_json::json!({ "op": "delete_rows", "tab": "s1", "at": 3, "count": 2 });
        let got = carried(
            vec![
                link(rect(3, 4), LinkAction::Added),
                band(rect(3, 4), BandAction::Set),
            ],
            delete,
        );
        assert_eq!(
            got,
            [
                link(rect(3, 4), LinkAction::Removed),
                band(rect(3, 4), BandAction::Delete),
            ]
        );
    }

    /// The batch's cut is where the committed insert put it when a later step is read through it.
    #[test]
    fn a_cut_of_the_batch_follows_the_committed_lines_above_it() {
        let cells = |r| Step::Cells {
            tab: "s1".into(),
            ranges: vec![rect(r, r)],
            what: Some(CellChange::Text),
            cleared: false,
        };
        let insert = Step::Insert {
            tab: "s1".into(),
            axis: LineAxis::Rows,
            at: 0,
            count: 3,
        };
        // Row 2 as the writer saw it is row 5 after the insert, and goes to row 23.
        let cut = serde_json::json!({ "op": "move", "tab": "s1",
            "src": { "tab": "s1", "range": { "r0": 2, "c0": 0, "r1": 2, "c1": 0 } },
            "dst": { "r": 20, "c": 0 } });
        let got = carried(vec![insert.clone(), cells(5)], cut);
        assert_eq!(got, [insert, cells(23)]);
    }
}
