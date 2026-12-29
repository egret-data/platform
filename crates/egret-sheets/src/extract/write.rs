//! Puts the cells of an extract on the sheet, as one edit with an inverse that never asks the
//! source again.

use std::collections::BTreeMap;

use super::links;
use super::plan::Extracted;
use crate::coedit::steps::{CellWhat, LinkAction, OpChange, Step};
use crate::dto::{
    CellOp, CellRange, ClearWhat, ExtractBlock, ExtractBlockKind, ExtractLink, SheetObject,
    StylePatch,
};
use crate::sheet::content::{Grid, GridCell, MAX_COLS, MAX_ROWS};
use crate::sheet::merges;
use crate::sheet::ops::{self, Applied, Env, ObjectMap, OpFailure};
use crate::sheet::pivot_ops::Pivots;

/// Why the cells were not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    Op(OpFailure),
    Blocked(ExtractBlock),
}

/// What else the write does besides putting cells down.
#[derive(Debug, Clone, Default)]
pub struct How {
    /// The table an explode removes.
    pub explode: Option<String>,
    /// The linked block an update replaces.
    pub replaces: Option<ExtractLink>,
    /// The link the block has afterwards.
    pub link: Option<ExtractLink>,
}

/// The first thing in the way in `range`: the sheet's edge, a filled cell, a merge, another
/// linked block, or another object than `skip`. What `own`, the block of the update, holds goes
/// with it. `max_rows` is the workspace's row
/// limit; `pivots` says how large the caller sees the pivots.
pub fn blocked_by(
    grid: &Grid,
    list: &[SheetObject],
    range: &CellRange,
    skip: Option<&str>,
    own: Option<&ExtractLink>,
    max_rows: u32,
    pivots: &Pivots,
) -> Option<ExtractBlock> {
    let is_own = |r: &CellRange| own.is_some_and(|l| merges::contains(&l.range, r));
    let at = |r: u32, c: u32| CellRange {
        r0: r,
        c0: c,
        r1: r,
        c1: c,
    };
    let block = |kind, range, name| Some(ExtractBlock { kind, range, name });
    if range.r1 >= max_rows.min(MAX_ROWS) || range.c1 >= MAX_COLS {
        return block(ExtractBlockKind::SheetEdge, *range, None);
    }
    let filled = grid
        .cells
        .range((range.r0, 0)..=(range.r1, u32::MAX))
        .find(|(&(r, c), x)| {
            c >= range.c0 && c <= range.c1 && !x.input.is_empty() && !is_own(&at(r, c))
        });
    if let Some((&(r, c), _)) = filled {
        return block(ExtractBlockKind::Cells, at(r, c), None);
    }
    let mut merged = grid.merges.iter();
    if let Some(m) = merged.find(|m| merges::intersects(m, range) && !is_own(m)) {
        return block(ExtractBlockKind::Merge, *m, None);
    }
    if let Some(l) = links::in_the_way(grid, range, own.map(|l| l.id.as_str())) {
        return block(ExtractBlockKind::Cells, l.range, None);
    }
    let (other, at) = pivots.first_overlap(list, range, skip)?;
    block(ExtractBlockKind::Object, at, Some(other.name().to_string()))
}

/// What an update does first: the old block goes, with the merges made inside it and its number
/// formats. Colours and borders stay, as on the cells of a new extract.
fn empty_block(key: &str, grid: &Grid, old: &ExtractLink) -> Vec<CellOp> {
    let tab = || Some(key.to_string());
    let mut out: Vec<CellOp> = grid
        .merges
        .iter()
        .filter(|m| merges::contains(&old.range, m))
        .map(|m| CellOp::Unmerge {
            tab: tab(),
            range: *m,
        })
        .collect();
    out.push(CellOp::Clear {
        tab: tab(),
        range: old.range,
        what: ClearWhat::Contents,
    });
    let formatted = grid
        .style_areas(&old.range)
        .iter()
        .any(|(_, s)| s.num_fmt.is_some());
    if formatted {
        out.push(CellOp::Format {
            tab: tab(),
            range: old.range,
            style: StylePatch {
                num_fmt: Some(None),
                ..StylePatch::default()
            },
        });
    }
    out
}

/// Write `x` on sheet `key`.
pub fn apply(
    grids: &mut BTreeMap<String, &mut Grid>,
    env: &Env<'_>,
    key: &str,
    x: &Extracted,
    how: &How,
    list: &mut ObjectMap,
) -> Result<Applied, Refused> {
    let invalid = |reason: String| Refused::Op(OpFailure::Invalid { index: 0, reason });
    let no_sheet = || invalid(format!("No sheet tab `{key}` in this workbook"));
    let mut first: Vec<CellOp> = Vec::new();
    if let Some(id) = &how.explode {
        // Its inverse puts the table back under the objects that were above it.
        first.push(CellOp::ObjectDelete {
            tab: Some(key.to_string()),
            id: id.clone(),
        });
    }
    if let Some(old) = &how.replaces {
        let grid = grids.get(key).ok_or_else(no_sheet)?;
        // Clearing the whole block takes its link off; the inverse puts it back.
        first.extend(empty_block(key, grid, old));
    }
    let mut applied = ops::apply_in(grids, env, key, &first, list).map_err(Refused::Op)?;
    let grid = grids.get_mut(key).ok_or_else(no_sheet)?;
    let on_sheet = list.get(key).map_or(&[][..], Vec::as_slice);
    if let Some(b) = blocked_by(
        grid,
        on_sheet,
        &x.range,
        None,
        None,
        env.max_rows,
        env.pivots,
    ) {
        return Err(Refused::Blocked(b));
    }
    if how.link.is_some() {
        links::room(grid).map_err(invalid)?;
    }
    let mut inverse = undo(key, grid, x);
    inverse.append(&mut applied.inverse);
    applied.inverse = inverse;
    let mut written: Vec<(u32, u32)> = Vec::with_capacity(x.cells.len());
    for (r, c, v) in &x.cells {
        let at = (x.range.r0 + r, x.range.c0 + c);
        // A colour or border already on the empty cell stays.
        let mut style = grid
            .cells
            .get(&at)
            .map(|s| s.style.clone())
            .unwrap_or_default();
        // A number format would show the value as something else (5 as `500%`).
        style.num_fmt = v.num_fmt.map(str::to_string);
        let input = v.text.clone();
        grid.cells.insert(at, GridCell { input, style });
        written.push(at);
    }
    applied
        .touched
        .entry(key.to_string())
        .or_default()
        .extend(written.iter().copied());
    // The undo clears the whole block, which takes the link off with it.
    grid.extracts.extend(how.link.clone());
    applied.tabs.insert(key.to_string());
    // One op's steps: what its inner ops did (an explode's delete, an update's clear), the cells
    // it wrote and the link it added or replaced.
    let mut combined = OpChange::new(0);
    for c in std::mem::take(&mut applied.changes) {
        combined.head.extend(c.head);
        combined.tail.extend(
            c.tail
                .into_iter()
                .filter(|s| !matches!(s, Step::Link { .. })),
        );
        for (tab, cells) in c.cells.into_iter().chain(c.rewrote) {
            combined.cells.entry(tab).or_default().extend(cells);
        }
    }
    combined.what = CellWhat::Both;
    combined
        .cells
        .entry(key.to_string())
        .or_default()
        .extend(written);
    if let Some(link) = &how.link {
        let action = if how.replaces.is_some() {
            LinkAction::Updated
        } else {
            LinkAction::Added
        };
        combined.tail.push(Step::Link {
            tab: key.to_string(),
            id: link.id.clone(),
            object: link.object.clone(),
            range: link.range,
            header: link.header,
            action,
        });
    }
    if !combined.is_empty() {
        applied.changes.push(combined);
    }
    Ok(applied)
}

/// Empties the block again. When the write changes a number format, every style of the block is
/// put back too.
fn undo(key: &str, grid: &Grid, x: &Extracted) -> Vec<CellOp> {
    let restyles = x.cells.iter().any(|(r, c, v)| {
        let old = grid.cells.get(&(x.range.r0 + r, x.range.c0 + c));
        v.num_fmt != old.and_then(|o| o.style.num_fmt.as_deref())
    });
    let what = if restyles {
        ClearWhat::All
    } else {
        ClearWhat::Contents
    };
    let mut out = vec![CellOp::Clear {
        tab: Some(key.to_string()),
        range: x.range,
        what,
    }];
    if restyles {
        // The first op of a restore resets the whole range, which the clear just did.
        out.extend(ops::style_restore(key, grid, &x.range).into_iter().skip(1));
    }
    out
}
