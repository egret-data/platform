//! Wire types for the Egret Sheets API (spec docs/en/specs/2026-12-22-r5-sheets-s1-design.md
//! §5–§6).
//!
//! `ColumnMeta` and `FilterOp` already exist as component schemas in the merged document
//! (`egret-core`'s `{name,type}` column metadata and `egret-bi`'s chart filter ops). utoipa's
//! merge keeps the first schema with a given name, so the sheets shapes carry the spec's
//! Rust names but are emitted as `SheetColumnMeta` and `SheetFilterOp`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Largest window a single request may ask for (spec §6 `limit≤500`).
pub const WINDOW_MAX_ROWS: u32 = 500;

// ── Validation ──────────────────────────────────────────────────────────────

/// A DTO validation failure: 400 with code `invalid_input` naming the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub field: String,
    pub message: String,
}

impl ValidationError {
    pub const CODE: &'static str = "invalid_input";

    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }

    pub fn code(&self) -> &'static str {
        Self::CODE
    }
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for ValidationError {}

// ── Workbooks ───────────────────────────────────────────────────────────────

/// One workbook in a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookSummary {
    pub id: Uuid,
    pub name: String,
    pub folder_id: Option<Uuid>,
    pub created_by: Uuid,
    /// The creator's display name (`users.name`), so a reader without
    /// `workspace:manage_members` can show an owner. `null` when the creator
    /// is deleted or has no name; never an email or an id.
    #[schema(required = true)]
    pub created_by_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Current history version number (the `ETag` is the workbook `rev`, not this).
    pub version: i64,
    /// Set while the workbook is in the trash.
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Effective Egret Sheets limits for one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SheetsSettingsResponse {
    /// Tabs one workbook may hold (1–20, default 20).
    pub max_tabs: u32,
    /// Largest `limit` of one window request (1–500, default 500).
    pub window_max_rows: u32,
    /// Cells one clipboard copy may carry (1–1,000,000, default 100,000).
    pub copy_max_cells: u32,
}

/// Partial update of the workspace limits; absent fields are unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SheetsSettingsUpdate {
    /// Tabs one workbook may hold (1–20). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1)]
    pub max_tabs: Option<u32>,
    /// Largest `limit` of one window request (1–500). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1)]
    pub window_max_rows: Option<u32>,
    /// Cells one clipboard copy may carry (1–1,000,000). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1)]
    pub copy_max_cells: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookList {
    pub items: Vec<WorkbookSummary>,
}

/// One workbook with its current document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Workbook {
    pub id: Uuid,
    pub name: String,
    pub folder_id: Option<Uuid>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
    pub deleted_at: Option<DateTime<Utc>>,
    pub doc: WorkbookDoc,
    /// Concurrency token behind the ETag. Bumped on every write, including a coalesced autosave
    /// that keeps `version`. Server-internal: never serialised, so the HTTP contract is unchanged.
    #[serde(skip)]
    #[schema(ignore)]
    pub rev: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookCreate {
    pub name: String,
    #[serde(default)]
    pub folder_id: Option<Uuid>,
    pub doc: WorkbookDoc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookUpdate {
    #[serde(default)]
    pub name: Option<String>,
    pub doc: WorkbookDoc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookDuplicate {
    pub name: String,
}

/// One entry of the version history (GET `…/versions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VersionSummary {
    pub version: i64,
    pub author: Uuid,
    pub created_at: DateTime<Utc>,
    /// e.g. "Restored from v12" or "Unsaved copy"; null for an ordinary save.
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VersionsResponse {
    pub items: Vec<VersionSummary>,
}

/// One version with its document (GET `…/versions/{v}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VersionDetail {
    pub version: i64,
    pub doc: WorkbookDoc,
}

// ── Workbook document (spec §5, version 1) ──────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookDoc {
    pub schema: u32,
    #[serde(default)]
    pub tabs: Vec<SheetTab>,
    pub active_tab: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SheetTab {
    /// Stable within the document, `[a-z0-9]{1,16}`.
    pub key: String,
    pub name: String,
    pub kind: TabKind,
    pub source: TabSource,
    #[serde(default)]
    pub columns: Vec<TabColumn>,
    /// Display order; missing source columns are appended.
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub frozen: FrozenConfig,
    #[serde(default)]
    pub sort: Vec<SortSpec>,
    #[serde(default)]
    pub filters: Vec<FilterSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TabKind {
    Data,
}

/// Where a tab's rows come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TabSource {
    Table {
        database_id: Uuid,
        catalog: String,
        schema: String,
        table: String,
    },
    Dataset {
        dataset_id: Uuid,
    },
    SavedQuery {
        query_id: Uuid,
    },
    Sql {
        database_id: Uuid,
        sql: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TabColumn {
    /// Source column id (the column name as shown by the engine).
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[schema(minimum = 0)]
    pub width: u32,
    #[serde(default)]
    pub format: ColumnFormat,
}

/// Display number format; tagged on `kind`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ColumnFormat {
    #[default]
    General,
    Number {
        #[schema(minimum = 0)]
        decimals: u32,
        #[serde(default)]
        thousands: bool,
    },
    Percent {
        #[schema(minimum = 0)]
        decimals: u32,
    },
    Currency {
        code: String,
        #[schema(minimum = 0)]
        decimals: u32,
    },
    Date {
        pattern: String,
    },
    Text,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FrozenConfig {
    #[serde(default)]
    #[schema(minimum = 0)]
    pub columns: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SortSpec {
    pub column: String,
    pub dir: SortDir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct FilterSpec {
    pub column: String,
    pub op: FilterOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
}

/// Filter operators of spec §5. Emitted as `SheetFilterOp`: `FilterOp` is already a global
/// component name in the merged document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = SheetFilterOp)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    #[serde(rename = "in")]
    In,
    NotIn,
    Contains,
    StartsWith,
    IsNull,
    NotNull,
    Between,
}

// ── Tab opening and metadata ────────────────────────────────────────────────

/// Cell type tag carried by window cells and column metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum ColumnType {
    #[serde(rename = "n")]
    N,
    #[serde(rename = "s")]
    S,
    #[serde(rename = "b")]
    B,
    #[serde(rename = "d")]
    D,
    #[serde(rename = "ts")]
    Ts,
}

/// One column of an opened data tab (spec §6). Emitted as `SheetColumnMeta` because
/// `ColumnMeta` is already the global name of `egret_core::ColumnMeta` (`{name, type}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = SheetColumnMeta)]
pub struct ColumnMeta {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    #[schema(rename = "type")]
    pub ty: ColumnType,
    /// The source's declared unique key column.
    pub key: bool,
    /// The viewer reads this column masked: `true` when every engine profile
    /// serving the table masks it for the viewer, `false` when none transforms
    /// it, `null` when egret cannot tell (a SQL, dataset or saved-query source,
    /// a catalog no profile serves, an undecidable or split policy answer).
    #[schema(required = true)]
    pub masked: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OpenTabResponse {
    /// Opaque HMAC-signed session token; null for live (unpinned) views and SQL sources.
    pub session: Option<String>,
    pub columns: Vec<ColumnMeta>,
    pub data_as_of: DateTime<Utc>,
    /// Whether the tab's Iceberg tables are pinned to the session's snapshot ids.
    pub pinned: bool,
}

// ── Window (S0 §4.1 contract) ───────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WindowRequest {
    #[schema(minimum = 0)]
    pub offset: u64,
    #[schema(minimum = 1, maximum = 500)]
    pub limit: u32,
    #[serde(default)]
    pub session: Option<String>,
}

impl WindowRequest {
    pub fn validate(&self) -> Result<(), ValidationError> {
        self.validate_with(WINDOW_MAX_ROWS)
    }

    /// [`Self::validate`] with the workspace's `window_max_rows` setting
    /// (`settings::SheetsSettings::window_max_rows`, at most the API maximum),
    /// so a tighter limit is refused before the engine is asked for a window.
    ///
    /// The window handler (`read_window`) calls this with the workspace's
    /// setting, so the limit is enforced over HTTP.
    pub fn validate_with(&self, max_rows: u32) -> Result<(), ValidationError> {
        if self.limit == 0 {
            return Err(ValidationError::new("limit", "limit must be at least 1"));
        }
        if self.limit > max_rows.min(WINDOW_MAX_ROWS) {
            return Err(ValidationError::new(
                "limit",
                format!("limit must be at most {}", max_rows.min(WINDOW_MAX_ROWS)),
            ));
        }
        Ok(())
    }
}

/// One window cell; tagged on `t`. `n` is always a decimal string, never a JSON number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "t")]
pub enum Cell {
    /// Decimal number as a string, keeping the engine's exact scale.
    #[serde(rename = "n")]
    N { v: String },
    /// Text.
    #[serde(rename = "s")]
    S { v: String },
    /// Boolean.
    #[serde(rename = "b")]
    B { v: bool },
    /// Date, `YYYY-MM-DD`.
    #[serde(rename = "d")]
    D { v: String },
    /// Timestamp, RFC 3339.
    #[serde(rename = "ts")]
    Ts { v: String },
    /// Empty / SQL NULL.
    #[serde(rename = "null")]
    Null,
    /// Error code, e.g. `#DIV/0!`.
    #[serde(rename = "e")]
    E { v: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WindowResponse {
    #[schema(minimum = 0)]
    pub offset: u64,
    pub rows: Vec<Vec<Cell>>,
    /// Null while the total is still being counted.
    #[schema(minimum = 0)]
    pub total: Option<u64>,
    pub total_exact: bool,
    pub session: Option<String>,
    pub data_as_of: DateTime<Utc>,
}

/// 202 body while a sorted/filtered window is building beyond the time budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WindowBuilding {
    pub building: bool,
    /// 0..1 progress.
    #[schema(minimum = 0, maximum = 1)]
    pub progress: f32,
}

// ── Count, summary, edge ────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CountRequest {
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CountResponse {
    #[schema(minimum = 0)]
    pub total: u64,
    pub exact: bool,
}

/// Either a half-open row range `{from, to}` or the literal string `"all"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum SummaryRows {
    Range(RowsRange),
    All(SummaryAll),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RowsRange {
    #[schema(minimum = 0)]
    pub from: u64,
    #[schema(minimum = 0)]
    pub to: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum SummaryAll {
    #[serde(rename = "all")]
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SummaryRequest {
    #[serde(default)]
    pub session: Option<String>,
    pub column: String,
    pub rows: SummaryRows,
}

/// Decimal strings; `null` for non-numeric aggregations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SummaryResponse {
    #[schema(minimum = 0)]
    pub count: u64,
    pub sum: Option<String>,
    pub avg: Option<String>,
    pub min: Option<String>,
    pub max: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeDir {
    Down,
    Up,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EdgeRequest {
    #[serde(default)]
    pub session: Option<String>,
    pub column: String,
    #[schema(minimum = 0)]
    pub from_row: u64,
    pub dir: EdgeDir,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EdgeResponse {
    #[schema(minimum = 0)]
    pub row: u64,
}
