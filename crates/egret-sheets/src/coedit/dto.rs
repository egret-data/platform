//! Wire types of co-editing (plan 2026-12-28-r5-sheets-coedit-plan.md, T1).
//!
//! What a write lost and why goes to its writer only. Reasons name what happened to the place,
//! never a value.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::collab::dto::Person;

/// Cells of a write that were left out, because of what others changed since its `base_rev`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Dropped {
    /// The op in the list that was sent.
    #[schema(minimum = 0)]
    pub index: u32,
    #[schema(minimum = 0)]
    pub cells: u32,
    pub reason: DropReason,
    /// Who made the change; absent when that is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub by: Option<Person>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DropReason {
    /// Their rows, columns, sheet or object are gone.
    Deleted,
    /// A merge hides them.
    Merged,
    /// Only for an undo: someone else changed them since, and theirs is kept.
    ChangedByOther,
}

/// `details` of 409 `op_rejected`: the whole batch was not made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OpRejected {
    /// The op in the list that was sent.
    #[schema(minimum = 0)]
    pub index: u32,
    pub reason: RejectReason,
    /// Who made the change; absent when that is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub by: Option<Person>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// The object or rule was changed.
    Changed,
    /// The cells to copy or cut are not together any more.
    SourceGone,
    /// The block was cut and pasted elsewhere.
    Cut,
    /// A sheet has this name now.
    NameTaken,
    /// A merge would hide text that was typed since.
    TextWouldBeHidden,
    /// Someone wrote on the sheet that would be deleted.
    SheetInUse,
}
