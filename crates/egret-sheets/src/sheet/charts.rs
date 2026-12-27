//! G5: a chart on a sheet of its own ("own sheet", plan 2026-12-25-r5-sheets-g5-floating-charts
//! C3). It is the same chart object with `fill_sheet`, moved there and back by one document save;
//! it covers the whole sheet, so nothing else can be put on that sheet. And the stacking order:
//! the place of an object in its sheet's `objects` (C2).

use crate::dto::{Anchor, CellRange, SheetObject};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::objects;
use crate::sheet::ops::OpFailure;

/// The sentences of a document that puts a filling chart where it cannot be.
pub const MUST_BE_ALONE: &str = "A chart that fills its sheet must be alone on it";
pub const NEEDS_EMPTY_SHEET: &str = "A chart that fills its sheet needs an empty sheet";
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
