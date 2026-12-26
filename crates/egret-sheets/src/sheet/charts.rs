//! G5: a chart on a sheet of its own ("own sheet", plan 2026-12-25-r5-sheets-g5-floating-charts
//! C3). It is the same chart object with `fill_sheet`, moved there and back by one document save;
//! it covers the whole sheet, so nothing else can be put on that sheet.
//!
//! The object ops of G5 are frozen in the contract and not built yet: [`refuse`] answers for them
//! before any op is applied. It goes away with the ops that replace it.

use crate::dto::{CellOp, SheetObject, WorkbookDoc};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::{objects, ops};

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

/// Why an op request is refused before its ops are applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// 501 `not_implemented`: part of the contract, built by a later task.
    NotBuilt,
    /// 409 `object_overlap`: a chart would land on another chart's own sheet.
    Overlap {
        index: usize,
        object: String,
        reason: String,
    },
}

/// Refuse what G5 has frozen but not built: `object_order`, `index` of `object_move`, and every
/// object op that brings, changes or takes away a filling chart (the undo of each needs one of
/// the first two or an insert that checks the sheet). A floating chart has no footprint, so the
/// overlap rule of the ops does not see it land on a filling chart: that is answered here.
pub fn refuse(doc: &WorkbookDoc, path_tab: &str, list: &[CellOp]) -> Result<(), Refused> {
    let filling = |id: &str| {
        doc.tabs
            .iter()
            .flat_map(|t| &t.objects)
            .any(|o| fills(o) && o.id() == id)
    };
    let is_chart = |id: &str| {
        doc.tabs
            .iter()
            .flat_map(|t| &t.objects)
            .any(|o| matches!(o, SheetObject::Chart { .. }) && o.id() == id)
    };
    for (index, op) in list.iter().enumerate() {
        let lands = match op {
            CellOp::ObjectOrder { .. } | CellOp::ObjectMove { index: Some(_), .. } => {
                return Err(Refused::NotBuilt)
            }
            CellOp::ObjectMove { id, .. }
            | CellOp::ObjectResize { id, .. }
            | CellOp::ObjectDelete { id, .. }
                if filling(id) =>
            {
                return Err(Refused::NotBuilt)
            }
            CellOp::ObjectInsert { object, .. } | CellOp::ObjectUpdate { object, .. }
                if filling(object.id())
                    || matches!(
                        object,
                        SheetObject::Chart {
                            fill_sheet: true,
                            ..
                        } | SheetObject::Chart { home: Some(_), .. }
                    ) =>
            {
                return Err(Refused::NotBuilt)
            }
            CellOp::ObjectInsert {
                object: SheetObject::Chart { .. },
                ..
            } => Some(ops::op_tab(op, path_tab)),
            CellOp::ObjectMove { id, to_tab, .. } if is_chart(id) => {
                Some(to_tab.as_deref().unwrap_or(ops::op_tab(op, path_tab)))
            }
            _ => None,
        };
        let there = lands
            .and_then(|key| doc.tabs.iter().find(|t| t.key == key))
            .and_then(|t| t.objects.iter().find(|o| fills(o)));
        if let Some(chart) = there {
            let at = objects::footprint(chart, (MAX_ROWS, MAX_COLS))
                .expect("a filling chart covers its sheet");
            return Err(Refused::Overlap {
                index,
                object: chart.name().to_string(),
                reason: objects::overlap_message(chart, &at),
            });
        }
    }
    Ok(())
}
