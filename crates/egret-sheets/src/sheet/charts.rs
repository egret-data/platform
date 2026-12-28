//! G5: a chart on a sheet of its own ("own sheet", plan 2026-12-25-r5-sheets-g5-floating-charts
//! C3). It is the same chart object with `fill_sheet`, moved there and back by one document save;
//! it covers the whole sheet, so nothing else can be put on that sheet. And the stacking order:
//! the place of an object in its sheet's `objects` (C2). And the size of a floating chart, which
//! follows the rows and columns under it (T2).

use std::collections::BTreeMap;

use crate::doc::MAX_RANGE_CELLS;
use crate::dto::{Anchor, CellOp, CellRange, ChartHome, ChartPx, SheetObject, VizSource};
use crate::sheet::content::{Grid, DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT, MAX_COLS, MAX_ROWS};
use crate::sheet::objects;
use crate::sheet::ops::{ObjectMap, OpFailure};
use crate::sheet::shift::{self, Axis, Edit};

/// The least width and height of a chart, and the most of both, in px.
pub const MIN_PX: (u32, u32) = (120, 80);
pub const MAX_PX: u32 = 4000;

/// The sentences of a document that puts a filling chart where it cannot be.
pub const MUST_BE_ALONE: &str = "A chart that fills its sheet must be alone on it";
pub const NEEDS_EMPTY_SHEET: &str = "A chart that fills its sheet needs an empty sheet";
pub const NO_HOME: &str = "Only a chart that fills its sheet and has a `home` takes a new one";
pub const HOME_WITHOUT_FILL: &str = "Only a chart that fills its sheet has a `home`";

/// Whether `obj` is a chart that fills its sheet.
pub fn fills(obj: &SheetObject) -> bool {
    matches!(
        obj,
        SheetObject::Chart {
            fill_sheet: true,
            ..
        }
    )
}

/// Refuse op `index` when `object` and a chart that fills its sheet would share one (409
/// `object_overlap`, naming the other). A floating chart has no footprint, so the overlap rule of
/// the ops does not see it. `others`: the objects of the sheet without `object`.
pub fn check_alone<'a>(
    index: usize,
    object: &SheetObject,
    others: impl IntoIterator<Item = &'a SheetObject>,
) -> Result<(), OpFailure> {
    let mut others = others.into_iter();
    let other = match fills(object) {
        true => others.next(),
        false => others.find(|o| fills(o)),
    };
    let Some(other) = other else { return Ok(()) };
    let at = objects::footprint(other, (MAX_ROWS, MAX_COLS)).unwrap_or_else(|| {
        let Anchor { r, c } = objects::anchor_of(other);
        CellRange {
            r0: r,
            c0: c,
            r1: r,
            c1: c,
        }
    });
    Err(OpFailure::ObjectOverlap {
        index,
        object: Some(other.name().to_string()),
        reason: objects::overlap_message(other, &at),
    })
}

/// `new` with the size and the own sheet of the chart it replaces: `object_update` changes what a
/// chart shows, not where it is or how large.
pub fn keep_place(new: &SheetObject, stored: &SheetObject) -> SheetObject {
    let mut out = new.clone();
    if let (
        SheetObject::Chart {
            px,
            fill_sheet,
            home,
            ..
        },
        SheetObject::Chart {
            px: old_px,
            fill_sheet: old_fill,
            home: old_home,
            ..
        },
    ) = (&mut out, stored)
    {
        *px = *old_px;
        *fill_sheet = *old_fill;
        home.clone_from(old_home);
    }
    out
}

/// Put the object `id` of `list` at `index`, the end when past it (G5: the stacking order, the
/// last is on top). Returns where it was, `None` when it is not there.
pub fn restack(list: &mut Vec<SheetObject>, id: &str, index: u32) -> Option<usize> {
    let from = list.iter().position(|o| o.id() == id)?;
    let object = list.remove(from);
    list.insert(place(list, Some(index)), object);
    Some(from)
}

/// Where in `list` an object asked to go to `index` is inserted: at most, or without one, the end.
pub fn place(list: &[SheetObject], index: Option<u32>) -> usize {
    index.map_or(list.len(), |i| list.len().min(i as usize))
}

/// A change to the lines of one axis of a sheet.
pub enum LineEdit<'a> {
    Insert {
        at: u32,
        count: u32,
    },
    Delete {
        at: u32,
        count: u32,
    },
    /// The new sizes in px; 0 hides a line.
    Resize(&'a BTreeMap<u32, u32>),
}

fn default_px(axis: Axis) -> u32 {
    match axis {
        Axis::Rows => DEFAULT_ROW_HEIGHT,
        Axis::Cols => DEFAULT_COL_WIDTH,
    }
}

fn line_px(grid: &Grid, axis: Axis, line: u32) -> u32 {
    let sizes = match axis {
        Axis::Rows => &grid.row_heights,
        Axis::Cols => &grid.col_widths,
    };
    sizes.get(&line).copied().unwrap_or(default_px(axis))
}

/// The lines under a chart that starts with `first` and is `px` long, each with the px of it that
/// the chart covers: all of it but for the last one, 0 for a hidden line. A line that starts where
/// the chart ends is not under it.
fn lines_under(grid: &Grid, axis: Axis, first: u32, px: u32) -> BTreeMap<u32, u32> {
    let end = match axis {
        Axis::Rows => MAX_ROWS,
        Axis::Cols => MAX_COLS,
    };
    let mut left = px;
    let mut out = BTreeMap::new();
    for line in first..end {
        if left == 0 {
            break;
        }
        let covered = line_px(grid, axis, line).min(left);
        out.insert(line, covered);
        left -= covered;
    }
    out
}

/// The cells under a floating chart, from the sizes of the lines; `None` for every other object.
pub fn chart_span(obj: &SheetObject, grid: &Grid) -> Option<CellRange> {
    let SheetObject::Chart {
        anchor,
        px,
        fill_sheet: false,
        ..
    } = obj
    else {
        return None;
    };
    let last = |axis, first, px| {
        let under = lines_under(grid, axis, first, px);
        under.last_key_value().map_or(first, |(line, _)| *line)
    };
    Some(CellRange {
        r0: anchor.r,
        c0: anchor.c,
        r1: last(Axis::Rows, anchor.r, px.h),
        c1: last(Axis::Cols, anchor.c, px.w),
    })
}

/// Size the floating charts of sheet `key` for `edit`, before `grid` and the anchors change: a
/// chart grows by the lines inserted inside it, shrinks by what it covered of deleted ones, and
/// follows a resized or hidden one by the difference, never by more than it covered. Returns the
/// ops that put each chart back once the edit is undone. They hold the old size, because the size
/// stops at the limits and undoing the edit sizes the chart as well.
pub fn resize_with_lines(
    key: &str,
    objs: &mut [SheetObject],
    grid: &Grid,
    axis: Axis,
    edit: &LineEdit<'_>,
) -> Vec<CellOp> {
    let (min, end) = match axis {
        Axis::Rows => (MIN_PX.1, MAX_ROWS),
        Axis::Cols => (MIN_PX.0, MAX_COLS),
    };
    let mut undo = Vec::new();
    for obj in objs {
        let SheetObject::Chart {
            id,
            anchor,
            px,
            fill_sheet: false,
            ..
        } = obj
        else {
            continue;
        };
        let (old_anchor, old): (Anchor, ChartPx) = (*anchor, *px);
        let (first, length) = match axis {
            Axis::Rows => (anchor.r, &mut px.h),
            Axis::Cols => (anchor.c, &mut px.w),
        };
        let under = lines_under(grid, axis, first, *length);
        // The corner stays where it is although undoing the edit moves it: pushed against the
        // sheet's edge, or on the first deleted line, whose place the next line takes.
        let stays = match edit {
            LineEdit::Insert { at, count } => {
                *at <= first && u64::from(first) + u64::from(*count) >= u64::from(end)
            }
            LineEdit::Delete { at, .. } => *at == first,
            LineEdit::Resize(_) => false,
        };
        if stays {
            undo.push(CellOp::ObjectMove {
                tab: Some(key.to_string()),
                id: id.clone(),
                anchor: old_anchor,
                to_tab: None,
                blocked: false,
                index: None,
                home: None,
            });
        }
        // `None`: neither the edit nor its undo reaches the chart's size.
        let change: Option<i64> = match edit {
            LineEdit::Insert { at, count } if *at > first => under
                .contains_key(at)
                .then(|| i64::from(*count) * i64::from(default_px(axis))),
            LineEdit::Insert { .. } => stays.then_some(0),
            LineEdit::Delete { at, count } => {
                let gone = under.range(*at..at.saturating_add(*count));
                let gone: Vec<i64> = gone.map(|(_, covered)| i64::from(*covered)).collect();
                (!gone.is_empty()).then(|| -gone.iter().sum::<i64>())
            }
            LineEdit::Resize(sizes) => {
                let by: Vec<i64> = sizes
                    .iter()
                    .filter_map(|(line, new)| {
                        let covered = i64::from(*under.get(line)?);
                        let by = i64::from(*new) - i64::from(line_px(grid, axis, *line));
                        (by != 0).then(|| by.max(-covered))
                    })
                    .collect();
                (!by.is_empty()).then(|| by.iter().sum())
            }
        };
        let Some(change) = change else { continue };
        let new = (i64::from(*length) + change).clamp(i64::from(min), i64::from(MAX_PX));
        *length = new as u32;
        undo.push(CellOp::ObjectResize {
            tab: Some(key.to_string()),
            id: id.clone(),
            size: None,
            px: Some(old),
        });
    }
    undo
}

/// Give `chart` the way back `home`; returns the one it had. The error is the reason of a 400.
pub fn set_home(chart: &mut SheetObject, home: &ChartHome) -> Result<ChartHome, String> {
    let SheetObject::Chart {
        fill_sheet: true,
        home: Some(old),
        ..
    } = chart
    else {
        return Err(NO_HOME.into());
    };
    objects::check_home("object", true, home).map_err(|e| format!("{}: {}", e.field, e.message))?;
    Ok(std::mem::replace(old, home.clone()))
}

/// What [`shift_homes`] did.
#[derive(Default)]
pub struct Homes {
    /// The sheet and the id of each chart whose home moved.
    pub moved: Vec<(String, String)>,
    /// The ops for the homes that undoing the edit would leave elsewhere.
    pub undo: Vec<CellOp>,
}

/// Move the ways back that name sheet `key` for inserting (`insert`) or deleting `count` lines
/// there: "Move back" then finds the cells the chart came from. The charts are on other sheets.
pub fn shift_homes(
    key: &str,
    all: &mut ObjectMap,
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Homes {
    let mut out = Homes::default();
    for (tab, obj) in all
        .iter_mut()
        .flat_map(|(tab, list)| list.iter_mut().map(move |o| (tab, o)))
    {
        let SheetObject::Chart {
            id,
            anchor,
            home: Some(home),
            ..
        } = obj
        else {
            continue;
        };
        if home.tab != key {
            continue;
        }
        let line = objects::axis_line(axis, &home.anchor);
        let to = objects::floating_line(axis, line, at, count, insert);
        // Its line was deleted, or it stopped at the edge of the sheet.
        if objects::floating_line(axis, to, at, count, !insert) != line {
            out.undo.push(CellOp::ObjectMove {
                tab: Some(tab.clone()),
                id: id.clone(),
                anchor: *anchor,
                to_tab: None,
                blocked: false,
                index: None,
                home: Some(home.clone()),
            });
        }
        if to != line {
            home.anchor = objects::with_axis_line(axis, &home.anchor, to);
            out.moved.push((tab.clone(), id.clone()));
        }
    }
    out
}

/// What [`follow_ranges`] did.
#[derive(Default)]
pub struct Ranges {
    /// The sheet and the id of each chart that reads other cells now.
    pub moved: Vec<(String, String)>,
    /// The charts as they were, where undoing the edit would not give them their cells back.
    pub undo: Vec<CellOp>,
}

/// Let the cells that charts of any sheet read follow `edit`, whose tabs are named by their keys, as
/// a formula over them does. `back` is what the edit's inverse does to them by itself, `None` when
/// that is nothing. Call it before anything else changes a chart: `undo` holds whole charts, and
/// runs once their places are back. The error is the reason of a 400.
pub fn follow_ranges(
    all: &mut ObjectMap,
    edit: &Edit<'_>,
    back: Option<&Edit<'_>>,
) -> Result<Ranges, String> {
    let mut out = Ranges::default();
    for (tab, obj) in all
        .iter_mut()
        .flat_map(|(tab, list)| list.iter_mut().map(move |o| (tab, o)))
    {
        let before = obj.clone();
        let SheetObject::Chart { id, name, viz, .. } = obj else {
            continue;
        };
        let VizSource::Range(source) = &mut viz.source else {
            continue;
        };
        if source.gone {
            continue;
        }
        let old = (source.tab.clone(), source.range);
        let new = shift::follow(&old.0, &old.1, edit);
        if new.as_ref() == Some(&old) {
            continue;
        }
        let undone = match (&new, back) {
            (Some((t, r)), Some(back)) => shift::follow(t, r, back),
            (now, _) => now.clone(),
        };
        if undone.as_ref() != Some(&old) {
            out.undo.push(CellOp::ObjectUpdate {
                tab: Some(tab.clone()),
                object: before,
            });
        }
        match new {
            Some((t, r)) => {
                let cells = (u64::from(r.r1 - r.r0) + 1) * (u64::from(r.c1 - r.c0) + 1);
                if cells > MAX_RANGE_CELLS {
                    return Err(format!(
                        "That would make the chart \"{name}\" read more than 10,000 cells. Give it a smaller range first."
                    ));
                }
                (source.tab, source.range) = (t, r);
            }
            None => source.gone = true,
        }
        out.moved.push((tab.clone(), id.clone()));
    }
    Ok(out)
}
