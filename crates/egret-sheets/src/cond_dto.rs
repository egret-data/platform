//! Wire types of the format view and of rule changes (G7b B2; plan
//! 2026-12-25-r5-sheets-g7b-format-plan.md, "API contract"). The rules themselves are in
//! [`crate::sheet::cond`].

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::dto::CellRange;
use crate::sheet::cond::{Banding, CondRule, CondStyle};

/// Cells one format-view request may ask for.
pub const FORMAT_VIEW_MAX_CELLS: u64 = 5_000;

/// `POST …/tabs/{tab}/cells/format-view`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FormatViewRequest {
    #[serde(default)]
    pub session: Option<String>,
    /// At most 5,000 cells.
    pub range: CellRange,
}

/// What the sheet's rules set on the cells of the range, worked out from this viewer's own
/// values. Never cached for another viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FormatViewResponse {
    /// The workbook rev the colours belong to; drop the answer when it is not the one shown.
    pub rev: i64,
    pub styles: Vec<CondStyle>,
    /// `[row, column, index in styles]`, matched cells only.
    pub cells: Vec<[u32; 3]>,
    /// Rules that did not run for this viewer.
    pub skipped: Vec<CondSkip>,
}

/// What a table's rules set on the rows of one window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WindowCond {
    pub styles: Vec<CondStyle>,
    /// `[row, column, index in styles]`, matched cells only; rows count from `offset`, columns as
    /// in `rows`.
    pub cells: Vec<[u32; 3]>,
    pub skipped: Vec<CondSkip>,
}

/// A rule that did not run for this viewer. Only the rule's id and a fixed reason: never a value,
/// a count or an engine message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CondSkip {
    /// `CondRule.id`.
    pub rule: String,
    pub reason: CondSkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CondSkipReason {
    /// The rule reads a column that is masked for this viewer.
    Masked,
    /// The rules took too long; the values are not affected.
    TooSlow,
    /// The rule's formula could not be calculated.
    FormulaError,
    /// The table's source could not be read, or no longer has the column.
    SourceUnavailable,
}

/// The full rule list of one sheet tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TabCondFormats {
    pub tab: String,
    pub rules: Vec<CondRule>,
}

/// The full list of alternating colours of one sheet tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TabBanding {
    pub tab: String,
    pub bands: Vec<Banding>,
}
