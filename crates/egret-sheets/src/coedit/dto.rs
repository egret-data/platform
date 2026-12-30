//! Wire types of co-editing (plan 2026-12-28-r5-sheets-coedit-plan.md, T1).
//!
//! What a write lost and why goes to its writer only. Reasons name what happened to the place,
//! never a value.

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::collab::dto::Person;
use crate::dto::{CellAddr, CellRange};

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

/// Data of the stream event `edits`: one write, the same for every receiver. It says where
/// something moved or changed, never what is there; each receiver reads that under its own rights.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EditsEvent {
    /// The workbook's rev after the write.
    pub rev: i64,
    pub author: Person,
    /// The browser tab that wrote.
    pub client: Uuid,
    /// In the order they happened: a place in a step counts after the steps before it.
    pub steps: Vec<WireStep>,
    /// Wait at least this long between two reads because of these events.
    #[schema(minimum = 0)]
    pub refresh_min_ms: u64,
}

/// What one write did to the places and cells of the workbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum WireStep {
    /// Rows or columns were inserted before line `at`, or deleted from it on.
    Lines {
        tab: String,
        axis: LineAxis,
        #[schema(minimum = 0)]
        at: u32,
        #[schema(minimum = 1)]
        count: u32,
        insert: bool,
    },
    /// Cells were cut from `src` of sheet `from` and pasted at `dst` of sheet `to`.
    Moved {
        from: String,
        src: CellRange,
        to: String,
        dst: CellAddr,
    },
    /// Cells changed: read them again. More ranges than fit are given as the box around them.
    Cells {
        tab: String,
        #[schema(max_items = 200)]
        ranges: Vec<CellRange>,
    },
    /// The layout of the sheet changed: read it again (`cells/read` with `layout`).
    Sheet { tab: String },
    /// The workbook changed: read it again.
    Doc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineAxis {
    Rows,
    Cols,
}

/// Data of the stream event `presence`: where one browser tab is. All fields are always there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PresenceEvent {
    pub client: Uuid,
    /// Null, like everything but `client`, once it has `left`.
    #[schema(required = true)]
    pub user: Option<Person>,
    /// One of 8 colours, 0 to 7; the same for all tabs of a person.
    #[schema(required = true, minimum = 0, maximum = 7)]
    pub color: Option<u8>,
    #[schema(required = true)]
    pub tab: Option<String>,
    /// Null when nothing is selected, or the selection is in a table or pivot: then `object`.
    #[schema(required = true)]
    pub sel: Option<CellRange>,
    /// The table or pivot the selection is in. Its place in there is not said, because it would
    /// tell how many rows the person sees.
    #[schema(required = true)]
    pub object: Option<String>,
    /// A cell editor is open.
    pub editing: bool,
    pub left: bool,
}

/// Data of the stream event `resync`: the steps in between are not to be had; read the workbook
/// again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ResyncEvent {
    pub reason: ResyncReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResyncReason {
    /// `from` is older than the log, or the receiver was too slow.
    TooOld,
    /// A version was restored.
    Restored,
    /// Editing together was turned on or off.
    Mode,
}

/// `POST …/{id}/presence`: where this browser tab is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PresenceRequest {
    /// The browser tab, as in `GET …/stream`.
    pub client: Uuid,
    pub tab: String,
    #[schema(required = true)]
    pub sel: Option<CellRange>,
    pub editing: bool,
}

/// `?client=&from=` of `GET …/{id}/stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StreamQuery {
    /// The tab's client id.
    pub client: Uuid,
    /// Edited together: send the `edits` after this rev first, to go on after a lost connection.
    /// Ignored with one editor at a time, where `hello` says everything.
    #[param(minimum = 1)]
    pub from: Option<i64>,
}

/// Examples of the events in the document of the stream.
pub const EDITS_EXAMPLE: &str = r#"event: edits
data: {"rev":4190,"author":{"id":"9a4c2f10-7b1e-4c7a-8f35-2d90b6e1a4c3","name":"Lan"},"client":"77d1e0a4-3c52-4b8e-9f06-5a7b1c2d3e4f","steps":[{"step":"lines","tab":"s1","axis":"rows","at":3,"count":2,"insert":true},{"step":"moved","from":"s1","src":{"r0":8,"c0":0,"r1":9,"c1":1},"to":"s2","dst":{"r":0,"c":0}},{"step":"cells","tab":"s1","ranges":[{"r0":3,"c0":0,"r1":4,"c1":2}]},{"step":"sheet","tab":"s2"},{"step":"doc"}],"refresh_min_ms":250}

"#;
pub const PRESENCE_EXAMPLE: &str = r#"event: presence
data: {"client":"77d1e0a4-3c52-4b8e-9f06-5a7b1c2d3e4f","user":{"id":"9a4c2f10-7b1e-4c7a-8f35-2d90b6e1a4c3","name":"Lan"},"color":3,"tab":"s1","sel":{"r0":6,"c0":1,"r1":6,"c1":1},"object":null,"editing":true,"left":false}

"#;
pub const LEFT_EXAMPLE: &str = r#"event: presence
data: {"client":"77d1e0a4-3c52-4b8e-9f06-5a7b1c2d3e4f","user":null,"color":null,"tab":null,"sel":null,"object":null,"editing":false,"left":true}

"#;
pub const RESYNC_EXAMPLE: &str = r#"event: resync
data: {"reason":"restored"}

"#;
