//! G6: Extract copies the rows of a connected table into cells, Explode replaces the table with
//! them (plan 2026-12-25-r5-sheets-g6-extract-functions-plan.md).
//!
//! Everyone who can open the workbook sees what is written, so this is a permission boundary:
//! [`authorize`] runs every check as the person who clicks, for the preview and again for the
//! write, and [`read`] reads as them. The rows are read before the workbook's model is taken.

pub mod links;
pub mod plan;
pub mod values;
pub mod write;

pub(crate) use plan::still_allowed;
pub use plan::{authorize, read, Ask, Extracted, Reviewed};

/// Cells one extract may write, the header row included.
pub const MAX_CELLS: u64 = 100_000;

/// Bytes of cell inputs one extract may write, as JSON has them (a quote is two), so that a redo
/// fits in one request: [`MAX_CELLS`] long texts would be 3 GB.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;

/// [`MAX_CELLS`], or what this server lets one request touch when that is less.
pub(crate) fn max_cells(st: &crate::routes_workbook::SheetsApiState) -> u64 {
    MAX_CELLS.min(st.sheets.limits.max_cells_per_request)
}
