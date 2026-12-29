//! Wire types for the Egret Sheets API (spec docs/en/specs/2026-12-22-r5-sheets-s1-design.md
//! §5–§6, extended by the S2 spec 2026-12-22-r5-sheets-s2-design.md §5, §5.1, §6.3, §7.2).
//!
//! `ColumnMeta` and `FilterOp` already exist as component schemas in the merged document
//! (`egret-core`'s `{name,type}` column metadata and `egret-bi`'s chart filter ops). utoipa's
//! merge keeps the first schema with a given name, so the sheets shapes carry the spec's
//! Rust names but are emitted as `SheetColumnMeta` and `SheetFilterOp`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::coedit::dto::Dropped;

pub use crate::cond_dto::*;
pub use crate::sheet::cond::{
    Banding, CondRule, CondStyle, CondTarget, CondWhen, NumOp, PointKind, ScalePoint, TextOp,
};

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
    /// Whether the CALLER has bookmarked this workbook.
    pub bookmarked: bool,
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
    /// Filled cells one workbook may hold across its sheet tabs (1–200,000, default 200,000).
    pub max_cells: u64,
    /// Calculated columns one data tab may hold (1–50, default 50).
    pub max_calc_columns: u32,
    /// Rows a sheet tab may use (1–100,000, default 100,000).
    pub max_sheet_rows: u32,
    /// Result rows of one pivot or chart run (100–10,000, default 10,000); a larger result is
    /// cut and flagged `too_many_rows`.
    pub viz_max_rows: u32,
    /// Whether data-tab values may be pasted into sheet tabs (default `allow`). Applies to
    /// pastes the client declares with `from_data_tab`; an advisory control.
    pub paste_from_data: PasteFromDataMode,
    /// Largest import file in MB (1–100, default 100). S4; absent in a pre-S4 body → default.
    #[serde(default = "default_import_max_mb")]
    #[schema(required = true)]
    pub import_max_mb: u32,
    /// Rows one export may write (1–1,000,000, default 1,000,000); more rows are cut and the
    /// job is flagged `truncated`. S4; absent in a pre-S4 body → default.
    #[serde(default = "default_export_max_rows")]
    #[schema(required = true)]
    pub export_max_rows: u32,
    /// Whether new refresh schedules may be set (default `allow`); `block` refuses them with
    /// `403 schedules_blocked` and pauses none. S4; absent in a pre-S4 body → default.
    #[serde(default)]
    #[schema(required = true)]
    pub refresh_schedules: RefreshSchedulesMode,
    /// Whether up to 20 people edit a workbook at the same time. Absent when `off`, the default.
    #[serde(default, skip_serializing_if = "CoeditSetting::is_off")]
    pub coedit: CoeditSetting,
}

/// `sheets.coedit`: `off` (default) keeps one editor at a time, `on` lets up to 20 people edit a
/// workbook together. A workbook's own answer is `EditState.mode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoeditSetting {
    #[default]
    Off,
    On,
}

impl CoeditSetting {
    fn is_off(&self) -> bool {
        *self == Self::Off
    }
}

/// Default `import_max_mb` (S4 spec §7.5).
pub const DEFAULT_IMPORT_MAX_MB: u32 = 100;
/// Default `export_max_rows` (S4 spec §7.5).
pub const DEFAULT_EXPORT_MAX_ROWS: u32 = 1_000_000;

fn default_import_max_mb() -> u32 {
    DEFAULT_IMPORT_MAX_MB
}

fn default_export_max_rows() -> u32 {
    DEFAULT_EXPORT_MAX_ROWS
}

/// `sheets.refresh_schedules` (S4 spec §4.2, §7.5): `allow` (default) or `block`, which
/// refuses new schedules (`403 schedules_blocked`) and leaves existing ones running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefreshSchedulesMode {
    #[default]
    Allow,
    Block,
}

/// `sheets.paste_from_data` (S2 decision O2): `allow` writes the paste and audits it as
/// `sheet.paste`; `block` refuses it with `403 paste_blocked`.
///
/// Client-declared, advisory control: a paste counts as "from a data tab" only when the client
/// sends `set_range.from_data_tab`. The server does not detect it, so a client that omits the
/// field (or types the values) is neither blocked nor audited as `sheet.paste`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PasteFromDataMode {
    Allow,
    Block,
}

/// Partial update of the workspace limits; absent fields are unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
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
    /// Filled cells per workbook (1–200,000). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1, maximum = 200000)]
    pub max_cells: Option<u64>,
    /// Calculated columns per data tab (1–50). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1, maximum = 50)]
    pub max_calc_columns: Option<u32>,
    /// Rows per sheet tab (1–100,000). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1, maximum = 100000)]
    pub max_sheet_rows: Option<u32>,
    /// Result rows of one pivot or chart run (100–10,000). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 100, maximum = 10000)]
    pub viz_max_rows: Option<u32>,
    /// `allow` or `block` (advisory: applies to pastes the client declares with
    /// `from_data_tab`). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub paste_from_data: Option<PasteFromDataMode>,
    /// Largest import file in MB (1–100). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1, maximum = 100)]
    pub import_max_mb: Option<u32>,
    /// Rows one export may write (1–1,000,000). Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1, maximum = 1000000)]
    pub export_max_rows: Option<u32>,
    /// `allow` or `block` new refresh schedules. Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub refresh_schedules: Option<RefreshSchedulesMode>,
    /// `off` or `on`. `on` is refused with 400 on `coedit` while the server cannot do it yet, or
    /// keeps documents at schema 1. Omit to keep; `null` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub coedit: Option<CoeditSetting>,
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
    /// The last refresh run of a `scheduled`/`manual` workbook (S4 spec §4.5), for the
    /// banner; `null` for `on_open` or before the first run. Always sent.
    #[serde(default)]
    #[schema(required = true)]
    pub refresh_status: Option<RefreshStatus>,
    /// S5 §5: the last `rev` that moved rows or columns, changed the ordered tab keys, changed a
    /// name a formula can refer to (a tab name, a data tab's calculated column id or name, a
    /// data column label) or restored a version. Ops made at a `rev` below it may not be
    /// reapplied.
    #[serde(default)]
    pub layout_rev: i64,
    /// S5 §5: the last `rev` made by a document PUT or a version restore, or by cell ops that
    /// changed a table, pivot or chart where it stands, conditional formatting rules or
    /// alternating colours: open the tab again.
    #[serde(default)]
    pub doc_rev: i64,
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

/// Move a workbook into a folder, or back to Uncategorized with `folder_id: null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookSetFolder {
    pub folder_id: Option<Uuid>,
}

/// The name a version author is shown with when they are gone or outside this workspace. Never an
/// email, a part of one, or an id.
pub const DELETED_USER: &str = "Deleted user";

/// One person who wrote in a version (GET `…/versions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VersionAuthor {
    pub id: Uuid,
    /// The person's display name; `"Unnamed user"` when they are a live member (or platform
    /// admin) with no usable name, and `"Deleted user"` when they are gone or of another
    /// workspace. Never an email or a part of one.
    pub display_name: String,
}

/// One entry of the version history (GET `…/versions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VersionSummary {
    pub version: i64,
    pub author: Uuid,
    /// Everyone who wrote in this version, `author` first, with display names.
    pub authors: Vec<VersionAuthor>,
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
    /// Where a data tab's rows come from; required iff `kind = data`, absent on sheet tabs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TabSource>,
    /// Calculated columns of a data tab (≤ 50); never on sheet tabs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calculated: Vec<CalcColumn>,
    /// Content ref of a sheet tab (`sha256:…`), set by the server. On save, an existing sheet
    /// tab keeps its stored content whatever the client sends. A new sheet tab keeps the sent
    /// ref only when it names content already stored for this workbook (duplicating a tab:
    /// send the source tab's `content`); any other value, or none, gives an empty sheet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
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
    /// What a pivot or chart tab shows (S3 spec §5); never on data or sheet tabs. Absent,
    /// not `null`, when unset, so S1/S2 documents re-serialise byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viz: Option<SheetViz>,
    /// Tables, pivots and charts anchored on this sheet (G2, document schema 2); absent, not
    /// `[]`, when there are none, so schema-1 documents re-serialise byte-identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<SheetObject>,
}

// ── G2: sheet objects (grid-first spec §5.2; plan 2026-12-24-r5-sheets-g2) ───

/// Zero-based cell a sheet object is anchored at (its top-left corner).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Anchor {
    #[schema(minimum = 0)]
    pub r: u32,
    #[schema(minimum = 0)]
    pub c: u32,
}

/// Data rows and columns a connected table shows (excluding its caption and header lines).
/// Validated by the server, not the wire type: rows 1–500, columns 1–500.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TableSize {
    #[schema(minimum = 1, maximum = 500)]
    pub rows: u32,
    #[schema(minimum = 1, maximum = 500)]
    pub cols: u32,
}

/// Pixel size of a floating chart. Validated by the server: width 120–4000, height 80–4000.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ChartPx {
    #[schema(minimum = 120, maximum = 4000)]
    pub w: u32,
    #[schema(minimum = 80, maximum = 4000)]
    pub h: u32,
}

/// Cells a pivot's output covers for one viewer. Never stored: a size would tell a filtered
/// viewer how many groups others see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PivotExtent {
    pub rows: u32,
    pub cols: u32,
}

/// An object on a sheet. Object ids and tab keys share one namespace per document
/// (`[a-z0-9]{1,16}`); a migrated tab's key becomes its object id. Table and pivot objects
/// occupy a footprint of cells that no input may overlap; a chart floats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SheetObject {
    /// A connected table: rows from `source`, read-only in the grid.
    Table {
        id: String,
        /// Unique among sheet names and table names (case-folded); `Name[Col]` in formulas.
        name: String,
        anchor: Anchor,
        size: TableSize,
        /// The table fills the whole sheet; nothing else except charts may be on that sheet.
        #[serde(default)]
        fill_sheet: bool,
        source: TabSource,
        #[serde(default)]
        columns: Vec<TabColumn>,
        #[serde(default)]
        order: Vec<String>,
        #[serde(default)]
        sort: Vec<SortSpec>,
        #[serde(default)]
        filters: Vec<FilterSpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        calculated: Vec<CalcColumn>,
        #[serde(default)]
        frozen: FrozenConfig,
        /// Looks of the header, the body, single columns and the frame (G3 C2). Fill, font,
        /// colour and alignment only; omitted when empty.
        // Boxed: the patches are large and most tables have none.
        #[serde(default, skip_serializing_if = "styles_absent")]
        styles: Option<Box<TableStyles>>,
        /// Conditional formatting of this table's columns, first rule first (G7b).
        ///
        /// A rule names columns, so a workbook or version the server sends never has them: read
        /// `ObjectHeader.cond_formats`. The answer to an edit has them for a table whose rules
        /// that edit changed. Sent without them, a table that is stored keeps its rules;
        /// `cond_delete` removes one.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[schema(max_items = 100)]
        cond_formats: Vec<CondRule>,
    },
    /// A pivot over a table (or another pivot), its output shown from the anchor.
    Pivot {
        id: String,
        name: String,
        anchor: Anchor,
        viz: SheetViz,
        /// Looks per part of the output, which survive a pivot that grows or shrinks (G4).
        /// How large the output is belongs to each viewer: `ObjectHeader.pivot.extent`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        styles: Vec<PivotPartStyle>,
    },
    /// A floating chart; never blocks cells, unless it fills its sheet. The order of a sheet's
    /// `objects` is the stacking order of its charts, the last on top; charts lie above tables
    /// and pivots.
    Chart {
        id: String,
        name: String,
        anchor: Anchor,
        px: ChartPx,
        viz: SheetViz,
        /// The chart fills the whole sheet and is alone on it, on an otherwise empty sheet (G5).
        /// Set and taken back by saving the document; omitted when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fill_sheet: bool,
        /// Where "Move back" puts a chart that fills its sheet; omitted when unset, and only
        /// allowed with `fill_sheet`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        home: Option<ChartHome>,
    },
}

/// The look of one part of a pivot's output (G4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PivotPartStyle {
    pub part: PivotPart,
    /// The value field the style is for, as the pivot's `metrics` spell it (`sum:amount`), applied
    /// after the styles for all of them. The number format of the values also shows the field's
    /// totals, unless their part has one. Null for all of them. Only with `part: values`; anything else is 400.
    #[serde(default)]
    pub metric: Option<String>,
    pub style: StylePatch,
}

/// Which part of a pivot's output a cell belongs to.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PivotPart {
    Header,
    RowLabels,
    Values,
    Subtotal,
    GrandTotal,
}

/// The place a chart had before it got a sheet of its own (G5). `tab` may name a sheet that was
/// deleted since. `anchor` follows the rows and columns inserted or deleted on that sheet, like the
/// corner of a floating chart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ChartHome {
    pub tab: String,
    pub anchor: Anchor,
}

/// How a connected table looks (G3 C2). The patches take fill, font, colour and alignment: the
/// number format has one home, the column, and the frame is `outline`. `borders` and `num_fmt`
/// in a patch are refused (`invalid_op`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TableStyles {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<StylePatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<StylePatch>,
    /// By source or calculated column id; an id the table does not list is refused.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub columns: BTreeMap<String, StylePatch>,
    /// The frame around the whole table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<BorderSide>,
}

impl TableStyles {
    pub fn is_empty(&self) -> bool {
        self.header.is_none()
            && self.body.is_none()
            && self.columns.is_empty()
            && self.outline.is_none()
    }
}

fn styles_absent(s: &Option<Box<TableStyles>>) -> bool {
    s.as_ref().is_none_or(|s| s.is_empty())
}

/// The `type` tags of [`SheetObject`].
pub const OBJECT_TYPES: &[&str] = &["table", "pivot", "chart"];

/// Check the shape of an object literal the way a client sent it and name the failing field.
/// serde loses the path inside an internally tagged enum, so the tag and the small structs
/// (`anchor`, `size`, `px`, `home`, a pivot's `styles`) are checked here with their paths, under `base`
/// (`ops[2].object`, `tabs[0].objects[1]`). It leaves the rest (`source`, `viz`, …) to the
/// caller's `serde_path_to_error`, which reports `base` for those.
pub fn check_object_json(value: &serde_json::Value, base: &str) -> Result<(), ValidationError> {
    let Some(tag) = value.get("type").and_then(serde_json::Value::as_str) else {
        return Err(ValidationError::new(format!("{base}.type"), "missing type"));
    };
    if !OBJECT_TYPES.contains(&tag) {
        return Err(ValidationError::new(
            format!("{base}.type"),
            format!("unknown object type `{tag}`"),
        ));
    }
    fn part<T: serde::de::DeserializeOwned>(
        value: &serde_json::Value,
        base: &str,
        key: &str,
        required: bool,
    ) -> Result<(), ValidationError> {
        match value.get(key) {
            None | Some(serde_json::Value::Null) if !required => Ok(()),
            None => Err(ValidationError::new(
                format!("{base}.{key}"),
                format!("missing field `{key}`"),
            )),
            Some(v) => serde_path_to_error::deserialize::<_, T>(v.clone())
                .map(|_| ())
                .map_err(|e| {
                    let path = e.path().to_string();
                    let field = if path == "." {
                        format!("{base}.{key}")
                    } else if path.starts_with('[') {
                        format!("{base}.{key}{path}")
                    } else {
                        format!("{base}.{key}.{path}")
                    };
                    ValidationError::new(field, e.inner().to_string())
                }),
        }
    }
    part::<Anchor>(value, base, "anchor", true)?;
    match tag {
        "table" => part::<TableSize>(value, base, "size", true)?,
        // An `extent` is ignored whatever it holds: a pivot's size is each viewer's own.
        "pivot" => {
            part::<Vec<PivotPartStyle>>(value, base, "styles", false)?;
            check_part_metrics(value, base)?;
        }
        _ => {
            part::<ChartPx>(value, base, "px", true)?;
            part::<ChartHome>(value, base, "home", false)?;
        }
    }
    Ok(())
}

/// `metric` only with `part: values`, over the raw `styles` of a pivot whose shape is checked.
fn check_part_metrics(pivot: &serde_json::Value, base: &str) -> Result<(), ValidationError> {
    let styles = pivot.get("styles").and_then(serde_json::Value::as_array);
    for (i, s) in styles.into_iter().flatten().enumerate() {
        let metric = s.get("metric").is_some_and(|m| !m.is_null());
        if metric && s.get("part").and_then(serde_json::Value::as_str) != Some("values") {
            return Err(ValidationError::new(
                format!("{base}.styles[{i}].metric"),
                "metric applies to the part `values` only",
            ));
        }
    }
    Ok(())
}

/// One object of a sheet as `open` returns it: no definition, only what the grid needs to
/// draw it. Table headers carry the viewer's columns (masks applied); windows load lazily.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ObjectHeader {
    pub id: String,
    /// `table`, `pivot` or `chart`.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub anchor: Anchor,
    /// Cells the object occupies; `null` for a chart.
    #[serde(default)]
    #[schema(required = true)]
    pub footprint: Option<CellRange>,
    /// A table's columns for this viewer; `[]` for other objects or when describing failed.
    #[serde(default)]
    #[schema(required = true)]
    pub columns: Vec<ColumnMeta>,
    /// When the table's data was read; `null` for other objects.
    #[serde(default)]
    #[schema(required = true)]
    pub data_as_of: Option<DateTime<Utc>>,
    /// Whether the table's Iceberg tables are pinned to the session's snapshot ids.
    #[serde(default)]
    #[schema(required = true)]
    pub pinned: bool,
    /// A chart's size (G5); `null` for other objects.
    #[serde(default)]
    #[schema(required = true)]
    pub px: Option<ChartPx>,
    /// Whether a chart fills its sheet (G5); `false` for other objects, a filling table too.
    #[serde(default)]
    #[schema(required = true)]
    pub fill_sheet: bool,
    /// A chart's type, one of `egret_sheets::viz::CHART_TYPES` (G5); `null` for other objects.
    #[serde(default)]
    #[schema(required = true)]
    pub viz_type: Option<String>,
    /// Why `columns` is empty when the describe failed (G3 C8); omitted when it worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ObjectHeaderError>,
    /// A table's conditional formatting rules, first rule first (G7b); absent when there are
    /// none, and with any `error`, because a rule names columns. The only place they are sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cond_formats: Vec<CondRule>,
    /// This viewer's output of a pivot (G4); null for other objects. `footprint` is its range,
    /// one cell unless `state` is `ok`.
    #[serde(default)]
    pub pivot: Option<PivotView>,
}

/// What one viewer sees of a pivot (G4): computed with their own masks and row filters, and
/// never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PivotView {
    pub state: PivotState,
    /// The sentence for `blocked`, `too_many_cells` and `error`; null otherwise. `blocked`:
    /// "This pivot needs A1:F40, but B12 is not empty. Clear those cells or move the pivot.",
    /// "This pivot needs A1:F40, which overlaps the table "Orders" (D1:H17). Move one of them."
    /// or "This pivot needs 812 columns; a sheet has 702. Add a filter or move a field to
    /// Rows." `too_many_cells`: "Too many cells; add a filter".
    pub message: Option<String>,
    /// The code of a failed run for `error`, such as `source_forbidden`; null otherwise.
    pub code: Option<String>,
    /// Rows and columns shown, or wanted when the pivot is blocked; null while `pending` or
    /// `empty`.
    pub extent: Option<PivotExtent>,
    /// Rows of the output that are headers.
    #[schema(minimum = 0)]
    pub header_rows: u32,
    /// Columns of the output that are row labels.
    #[schema(minimum = 0)]
    pub label_cols: u32,
    /// Group labels that expand or collapse.
    pub toggles: Vec<PivotToggleCell>,
    pub warnings: Vec<String>,
    /// Fields whose values are masked for this viewer.
    pub masked_fields: Vec<String>,
    /// When the data was read; null before a run.
    pub data_as_of: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PivotState {
    /// No value field, or no row and column field.
    Empty,
    /// Not computed yet for this viewer: ask with `pivots/run`. Its anchor holds `#N/A`.
    Pending,
    Ok,
    /// It does not fit where it is; its anchor holds `#SPILL!` and nothing is overwritten.
    Blocked,
    TooManyCells,
    /// The run failed; `code` and `message` say why.
    Error,
}

/// A group label that expands or collapses, relative to the pivot's anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PivotToggleCell {
    #[schema(minimum = 0)]
    pub r: u32,
    #[schema(minimum = 0)]
    pub c: u32,
    pub collapsed: bool,
}

/// Why a table header has no columns (G3 C8). The grid shows the sentence for the code and never
/// an empty table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObjectHeaderError {
    /// The viewer may not read the source: no column name, value or count is sent.
    SourceForbidden,
    /// The workbook changed while the header was read.
    VersionConflict,
    /// The source could not be read now (engine down, source gone, timeout).
    SourceError,
}

/// The full object list of one sheet whose objects an op request changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TabObjects {
    pub tab: String,
    pub objects: Vec<SheetObject>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TabKind {
    /// Rows from a source (table, dataset, saved query or SQL).
    Data,
    /// A free grid of typed cells evaluated by IronCalc.
    Sheet,
    /// A pivot over a data tab, computed on the engine as the viewer (S3).
    Pivot,
    /// A chart over a data tab, a pivot tab or a sheet range (S3).
    Chart,
}

// ── S3: pivot and chart tabs (spec §5, §7.2) ────────────────────────────────

/// The definition of a pivot or chart tab. Nothing evaluated is stored here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SheetViz {
    pub source: VizSource,
    /// `pivot_table` on a pivot tab; one of `egret_sheets::viz::CHART_TYPES` on a chart tab.
    pub viz_type: String,
    /// Explore `ChartParamsV2` (`version: 2`, `spec`, `settings`); `spec.filters` is always `[]`.
    #[schema(value_type = Object)]
    pub params: serde_json::Value,
    /// The tab's own filters, sent to the engine as bound parameters.
    #[serde(default)]
    pub filters: Vec<FilterSpec>,
}

/// Where a pivot or chart reads from: exactly one of a data tab, a pivot tab or a sheet
/// range, as `{"tab":"t1"}`, `{"pivot":"t3"}` or `{"range":{…}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VizSource {
    /// Key of a data tab.
    Tab(String),
    /// Key of a pivot tab (charts only).
    Pivot(String),
    /// A range of a sheet tab (charts only).
    Range(RangeSource),
}

/// A sheet-tab range a chart reads (≤ 10,000 cells).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RangeSource {
    /// Key of a sheet tab.
    pub tab: String,
    pub range: CellRange,
    /// The first row holds the headers. Defaults to `true`.
    #[serde(default = "default_true")]
    #[schema(default = true)]
    pub headers: bool,
    /// The cells were deleted, or others were pasted over all of them: what a formula shows as
    /// `#REF!`. `tab` and `range` say where they were; a run answers 400 `viz_source_missing`
    /// until another source is picked. Set by the server; left out when `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

fn default_true() -> bool {
    true
}

/// One calculated column of a data tab (S2 spec §5). `id` matches `c_[a-z0-9_]{1,30}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CalcColumn {
    pub id: String,
    pub name: String,
    /// Excel-style formula, starting with `=`.
    pub formula: String,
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
    /// The cell holds an error value (calculated columns; source cells never do).
    IsError,
    /// The cell is blank **or** an error: the pivot's `(blank)` group. A calculated dimension
    /// projects an error as NULL, so a drill-through of that group needs this, not `is_null`
    /// (which leaves errors out). A source column's blank is its NULL, as for `is_null`.
    IsBlank,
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
    /// A calculated column (S2 spec §5). Always sent.
    #[serde(default)]
    #[schema(required = true)]
    pub calc: bool,
    /// The formula of a calculated column; `null` for a source column.
    #[serde(default)]
    #[schema(required = true)]
    pub formula: Option<String>,
    /// Why a calculated column cannot be computed; `null` when it can.
    #[serde(default)]
    #[schema(required = true)]
    pub error: Option<ColumnError>,
}

/// A calculated column that cannot be computed: a fixed `code` and a sentence for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ColumnError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OpenTabResponse {
    /// Which kind of tab was opened; a sheet tab has no columns and carries `sheet`.
    pub kind: TabKind,
    /// Opaque HMAC-signed session token; null for live (unpinned) views and SQL sources.
    pub session: Option<String>,
    pub columns: Vec<ColumnMeta>,
    pub data_as_of: DateTime<Utc>,
    /// Whether the tab's Iceberg tables are pinned to the session's snapshot ids.
    pub pinned: bool,
    /// The grid of a sheet tab; absent for data tabs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<SheetSnapshot>,
    /// What a pivot or chart tab reads from (S3); absent for data and sheet tabs, whose
    /// `session` and `columns` are their own. On a pivot/chart tab they are the source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viz_source: Option<VizSource>,
    /// References the server skipped on this read because their column is gone (S4
    /// spec §4.7). Always sent: `[]` when there are none.
    #[serde(default)]
    #[schema(required = true)]
    pub stale: Vec<StaleRef>,
    /// Notes about the data shown (`point_partial`, `point_expired`, `stale_refs`,
    /// `live_source`). Always sent: `[]` when there are none.
    #[serde(default)]
    #[schema(required = true)]
    pub warnings: Vec<TabWarning>,
    /// The workbook's refresh mode (S4 spec §4.1).
    #[serde(default)]
    #[schema(required = true)]
    pub refresh_mode: RefreshMode,
    /// When the refresh point this read is pinned to was taken; `null` when the tab read
    /// the latest data. Always sent.
    #[serde(default)]
    #[schema(required = true)]
    pub point_at: Option<DateTime<Utc>>,
    /// The objects of a sheet tab (G2); absent when there are none or on other tabs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<ObjectHeader>,
    /// A pivot this sheet shows, or one on another sheet its formulas read, is not calculated yet
    /// for this viewer (G4): call `pivots/run` with `pivots: []`. Until then those formulas are
    /// `#N/A`. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pivots_pending: bool,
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
    /// Error code, e.g. `#DIV/0!`, with an optional sentence explaining it (`m`).
    #[serde(rename = "e")]
    E {
        v: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        m: Option<String>,
    },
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
    /// What the table's rules set on these rows for this viewer (G7b); absent when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<WindowCond>,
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

// ── S2: functions and formula check (spec §7.2) ─────────────────────────────

/// Function category in the published list (spec §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FunctionCategory {
    Math,
    Logic,
    Text,
    Date,
    Lookup,
    Aggregate,
    Info,
    Statistical,
    Financial,
    Engineering,
    Database,
}

/// Where a function may be used: compiled to SQL on a data tab or evaluated on a sheet tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FormulaPath {
    Data,
    Sheet,
}

/// One argument of a published function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FunctionArg {
    pub name: String,
    pub summary: String,
    pub optional: bool,
    /// The argument may repeat (`criteria_range2, criteria2, …`).
    pub repeat: bool,
}

/// One published function (spec §7.2, §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FunctionDoc {
    pub name: String,
    pub category: FunctionCategory,
    /// e.g. `SUMIFS(sum_range, criteria_range1, criteria1, …)`.
    pub syntax: String,
    pub summary: String,
    pub args: Vec<FunctionArg>,
    pub paths: Vec<FormulaPath>,
    #[schema(required = true)]
    pub notes: Option<String>,
    /// Anchor of the function's entry in the user docs.
    pub docs_anchor: String,
}

/// `GET /functions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FunctionList {
    pub items: Vec<FunctionDoc>,
}

/// A zero-based cell address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CellAddr {
    #[schema(minimum = 0)]
    pub r: u32,
    #[schema(minimum = 0)]
    pub c: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FormulaCheckRequest {
    /// Tab key the formula belongs to.
    pub tab: String,
    pub formula: String,
    /// The cell being edited on a sheet tab; `null` for a calculated column.
    #[serde(default)]
    #[schema(required = true)]
    pub at: Option<CellAddr>,
}

/// What a formula computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FormulaKind {
    Row,
    Aggregate,
    Lookup,
    Cell,
}

/// What a reference in a formula points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefTarget {
    Column,
    Cell,
    Range,
    TabColumn,
}

/// The `[start, end)` offsets [`FormulaRef`] and [`FormulaError`] carry for the byte range
/// `bytes` of `formula`: UTF-16 code units counted from the start of the formula string,
/// including the leading `=`, so they index the editor's JavaScript string directly.
///
/// Every server-side span must go through this; a Rust byte or `char` index is wrong as soon as
/// the formula holds non-ASCII text (`ệ` is 3 bytes, `😀` is 2 code units).
///
/// # Panics
/// When `bytes` is out of range or does not fall on `char` boundaries.
pub fn utf16_span(formula: &str, bytes: std::ops::Range<usize>) -> (u32, u32) {
    let units = |text: &str| text.encode_utf16().count() as u32;
    let start = units(&formula[..bytes.start]);
    (start, start + units(&formula[bytes.start..bytes.end]))
}

/// One reference found in a formula.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FormulaRef {
    pub text: String,
    /// Start of the reference: UTF-16 code units from the start of the formula string,
    /// including the leading `=` (computed with `utf16_span`).
    #[schema(minimum = 0)]
    pub start: u32,
    /// End of the reference, exclusive, in the same UTF-16 units as `start`.
    #[schema(minimum = 0)]
    pub end: u32,
    pub target: RefTarget,
    /// The tab a `Tab[Col]` reference names; `null` otherwise.
    #[schema(required = true)]
    pub tab: Option<String>,
}

/// Why a formula does not check, with the span it is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FormulaError {
    pub code: String,
    pub message: String,
    /// Start of the span: UTF-16 code units from the start of the formula string, including
    /// the leading `=` (computed with `utf16_span`).
    #[schema(minimum = 0)]
    pub start: u32,
    /// End of the span, exclusive, in the same UTF-16 units as `start`.
    #[schema(minimum = 0)]
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FormulaCheckResponse {
    pub ok: bool,
    #[schema(required = true)]
    pub kind: Option<FormulaKind>,
    #[serde(rename = "type")]
    #[schema(rename = "type", required = true)]
    pub ty: Option<ColumnType>,
    pub refs: Vec<FormulaRef>,
    #[schema(required = true)]
    pub error: Option<FormulaError>,
}

// ── S2: sheet tabs (spec §5.1, §6.3, §7.2) ──────────────────────────────────

/// Largest number of ops one `POST …/cells` may carry (spec §7.2).
pub const MAX_OPS_PER_REQUEST: usize = 500;

/// Zero-based inclusive cell range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CellRange {
    #[schema(minimum = 0)]
    pub r0: u32,
    #[schema(minimum = 0)]
    pub c0: u32,
    #[schema(minimum = 0)]
    pub r1: u32,
    #[schema(minimum = 0)]
    pub c1: u32,
}

/// Horizontal alignment of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HAlign {
    Left,
    Center,
    Right,
}

/// One deduplicated cell style; cells refer to it by `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CellStyle {
    #[schema(minimum = 0)]
    pub id: u32,
    #[schema(required = true)]
    pub num_fmt: Option<String>,
    pub b: bool,
    pub i: bool,
    pub u: bool,
    #[schema(required = true)]
    pub h: Option<HAlign>,
    /// Font family (G7a); absent means the grid font (Inter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Font size in pt, 6–72; absent means 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 6, maximum = 72)]
    pub size: Option<u8>,
    /// Text colour `#rrggbb` (lower-case); absent means the theme text colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Fill colour `#rrggbb` (lower-case); absent means no fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub strike: bool,
    /// Vertical alignment; absent means bottom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<VAlign>,
    /// Text wrapping; absent means overflow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<Wrap>,
    /// Borders of this cell's own sides. An edge shared by two cells is drawn if either side
    /// has it; when both do, the top/left cell's side wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub borders: Option<Borders>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Vertical alignment of a cell (G7a).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum VAlign {
    Top,
    Middle,
    Bottom,
}

/// What text longer than its cell does (G7a): spill into empty neighbours, wrap, or clip.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Wrap {
    Overflow,
    Wrap,
    Clip,
}

/// Line style of one border side (G7a).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyle {
    Thin,
    Medium,
    Thick,
    Dashed,
    Dotted,
    Double,
}

/// One border side. Fields in alphabetical order (stored content is canonical JSON).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
pub struct BorderSide {
    /// `#rrggbb`, stored lower-case.
    pub color: String,
    pub style: BorderStyle,
}

/// The four sides of a cell; `null` is no border on that side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Borders {
    #[schema(required = true)]
    pub top: Option<BorderSide>,
    #[schema(required = true)]
    pub right: Option<BorderSide>,
    #[schema(required = true)]
    pub bottom: Option<BorderSide>,
    #[schema(required = true)]
    pub left: Option<BorderSide>,
}

/// One edit of a cell's borders, per side: an absent side keeps it, `null` removes it, a value
/// sets it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BordersPatch {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<BorderSide>)]
    pub top: Option<Option<BorderSide>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<BorderSide>)]
    pub right: Option<Option<BorderSide>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<BorderSide>)]
    pub bottom: Option<Option<BorderSide>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<BorderSide>)]
    pub left: Option<Option<BorderSide>>,
}

/// Which sides of which cells a `borders` op sets (Google Sheets' border menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BorderPreset {
    All,
    Outer,
    Inner,
    Horizontal,
    Vertical,
    Top,
    Bottom,
    Left,
    Right,
    None,
}

/// How a `merge` op groups its range: one area, one per row, or one per column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeMode {
    All,
    Horizontal,
    Vertical,
}

/// The full merge list of one sheet tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TabMerges {
    pub tab: String,
    pub ranges: Vec<CellRange>,
}

/// One computed cell of a sheet tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SheetCell {
    /// The tab the cell is on, set only when it differs from the tab in the request path
    /// (an op's `changed` list includes dependents on other sheet tabs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[schema(minimum = 0)]
    pub r: u32,
    #[schema(minimum = 0)]
    pub c: u32,
    /// What the user typed (`=…` for a formula); `null` for an empty styled cell.
    #[schema(required = true)]
    pub i: Option<String>,
    /// The computed value.
    pub v: Cell,
    /// The value formatted with the cell's number format; `null` when it is the plain value.
    #[schema(required = true)]
    pub f: Option<String>,
    /// Style id (`CellStyle.id`).
    #[schema(minimum = 0)]
    pub s: u32,
}

/// Frozen panes of a sheet tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SheetFrozen {
    #[schema(minimum = 0)]
    pub rows: u32,
    #[schema(minimum = 0)]
    pub columns: u32,
}

/// A sheet tab as opened by one viewer (values computed for them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SheetSnapshot {
    #[schema(minimum = 0)]
    pub rows: u32,
    #[schema(minimum = 0)]
    pub cols: u32,
    pub cells: Vec<SheetCell>,
    pub styles: Vec<CellStyle>,
    /// Column index (as a string) → width in px; 0 hides.
    pub col_widths: BTreeMap<String, u32>,
    /// Row index (as a string) → height in px; 0 hides.
    pub row_heights: BTreeMap<String, u32>,
    pub frozen: SheetFrozen,
    /// More cells exist than the snapshot carries; read the rest by range.
    pub truncated: bool,
    /// Merged areas, sorted by top-left cell; `[]` when none.
    #[serde(default)]
    #[schema(required = true)]
    pub merges: Vec<CellRange>,
    /// Blocks extracted from a table with a link (G6); absent when the sheet has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extracts: Vec<LinkedBlock>,
    /// Conditional formatting rules of the sheet's cells, first rule first (G7b); absent when none.
    /// Ask `cells/format-view` for what they set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cond_formats: Vec<CondRule>,
    /// Alternating colours, sorted by top-left cell (G7b); absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub banding: Vec<Banding>,
}

/// Source of an internal paste or move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CellSource {
    pub tab: String,
    pub range: CellRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CopyMode {
    All,
    Values,
    Formulas,
    /// Styles and merges only, inputs unchanged (paint format).
    Formats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClearWhat {
    Contents,
    Formats,
    All,
}

/// Deserialise a present field as `Some(value)`, so `null` becomes `Some(None)` and an absent
/// field (via `#[serde(default)]`) stays `None`.
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// A style patch: an absent field keeps its value, `null` resets it, a value sets it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StylePatch {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>)]
    pub num_fmt: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<bool>)]
    pub b: Option<Option<bool>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<bool>)]
    pub i: Option<Option<bool>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<bool>)]
    pub u: Option<Option<bool>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<HAlign>)]
    pub h: Option<Option<HAlign>>,
    /// One of the allowed font families.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>)]
    pub font: Option<Option<String>>,
    /// Font size in pt, a whole number from 6 to 72.
    // Read as any JSON value so a wrong one (`300`, `6.5`, `"12"`) is answered as
    // `ops[i].style.size` with a plain sentence rather than a serde error.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<i64>, minimum = 6, maximum = 72)]
    pub size: Option<Option<serde_json::Value>>,
    /// Text colour `#rrggbb`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>)]
    pub color: Option<Option<String>>,
    /// Fill colour `#rrggbb`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>)]
    pub fill: Option<Option<String>>,
    /// Strikethrough.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<bool>)]
    pub strike: Option<Option<bool>>,
    /// Vertical alignment.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<VAlign>)]
    pub v: Option<Option<VAlign>>,
    /// Text wrapping.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<Wrap>)]
    pub wrap: Option<Option<Wrap>>,
    /// Per-side border edit; `null` removes all four sides.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<BordersPatch>)]
    pub borders: Option<Option<BordersPatch>>,
}

/// One edit of a sheet tab (spec §6.3). Every op may name another `tab`; the default is the
/// path's tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
// `Format` carries a lenient `StylePatch` (size read as a JSON value, G7a QA #1); ops are
// short-lived request items, so boxing it would only churn every constructor.
#[allow(clippy::large_enum_variant)]
pub enum CellOp {
    /// Type into one cell (`input: ""` clears contents, keeps style).
    Set {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(minimum = 0)]
        r: u32,
        #[schema(minimum = 0)]
        c: u32,
        input: String,
    },
    /// Paste literal inputs as given (external or values-only paste). `from_data_tab` is the
    /// **key** of the data tab the values were copied from (a tab's id is its key); it must name
    /// a data tab of this workbook, otherwise 400 `invalid_op` (audited as `sheet.paste`,
    /// decision O2). `from_data_tab` is declared by the client: the paste switch and the audit
    /// it drives are an advisory control, not enforcement.
    SetRange {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(minimum = 0)]
        r: u32,
        #[schema(minimum = 0)]
        c: u32,
        inputs: Vec<Vec<String>>,
        /// Client-declared key of the data tab the values were copied from. Advisory: the server cannot tell where pasted values came from, so a client that leaves `from_data_tab` out writes a plain paste that `sheets.paste_from_data = block` does not refuse and `sheet.paste` does not audit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_data_tab: Option<String>,
    },
    /// Ctrl+Enter: the same input into every cell, relative refs adjusted from the top-left.
    SetAll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        range: CellRange,
        input: String,
    },
    /// Internal paste; refs shifted; a `dst` larger than `src` repeats it. Cells of a pivot in
    /// `src` paste their values in every mode but `formats`, which leaves them out; that is a data
    /// paste (`sheets.paste_from_data`, audited as `sheet.paste` with the pivot's id).
    Copy {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        src: CellSource,
        dst: CellRange,
        mode: CopyMode,
    },
    /// Cut + paste; dependents rewritten to the new place.
    Move {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        src: CellSource,
        dst: CellAddr,
    },
    /// Fill handle / Ctrl+D / Ctrl+R.
    Fill {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        src: CellRange,
        dst: CellRange,
        series: bool,
    },
    /// Delete / Clear formats / Clear all.
    Clear {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        range: CellRange,
        what: ClearWhat,
    },
    /// Patch the style of every cell in `range`.
    Format {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        range: CellRange,
        style: StylePatch,
    },
    InsertRows {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(minimum = 0)]
        at: u32,
        #[schema(minimum = 1)]
        count: u32,
    },
    /// Refs into deleted rows become `#REF!`.
    DeleteRows {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(minimum = 0)]
        at: u32,
        #[schema(minimum = 1)]
        count: u32,
    },
    InsertCols {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(minimum = 0)]
        at: u32,
        #[schema(minimum = 1)]
        count: u32,
    },
    /// Refs into deleted columns become `#REF!`.
    DeleteCols {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(minimum = 0)]
        at: u32,
        #[schema(minimum = 1)]
        count: u32,
    },
    /// Column widths / row heights in px keyed by index; 0 hides.
    Resize {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cols: Option<BTreeMap<String, u32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rows: Option<BTreeMap<String, u32>>,
    },
    /// Freeze panes.
    Freeze {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(minimum = 0)]
        rows: u32,
        #[schema(minimum = 0)]
        columns: u32,
    },
    /// Set or clear border sides over `range` by `preset`; `side` is required unless the preset
    /// is `none`.
    Borders {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        range: CellRange,
        preset: BorderPreset,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side: Option<BorderSide>,
    },
    /// Merge `range` into one area (`all`), one per row or one per column; the top-left input
    /// of each area is kept, the others are cleared.
    Merge {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        range: CellRange,
        mode: MergeMode,
    },
    /// Remove every merge that intersects `range`; cleared inputs are not restored.
    Unmerge {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        range: CellRange,
    },
    /// Add a table, pivot or chart (G2). The inverse is `object_delete`. 409 `object_overlap`
    /// when its footprint meets another footprint or a filled cell, `doc_schema` on a schema-1
    /// document while the server keeps documents at schema 1.
    ObjectInsert {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        object: SheetObject,
        /// Tables only (G3 C1): the server describes the source as the caller and sets
        /// `size.cols` to the number of columns it shows, at most 500, before it checks the
        /// footprint. 403 `source_forbidden` when the caller cannot read the source.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto_cols: bool,
        /// Pivots only (G4), as an `inverse` gives it: the pivot had no room there, and may be
        /// put back without it. It shows `#SPILL!`; only the cell at its anchor must be free.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        blocked: bool,
    },
    /// Move an object to `anchor`, optionally to another sheet `to_tab`. `tab` names where it
    /// is now. `index` is its new place in the target sheet's `objects` (G5; clamped to the end),
    /// left out: the end of another sheet, or the place it has. The inverse is `object_move` back,
    /// with the old `index` after a move to another sheet.
    /// `home` is the new way back of a chart that fills its sheet and has one; anything else is 400
    /// `invalid_op`. The inverse of inserted or deleted rows and columns holds it when undoing them
    /// alone would not bring the old `home` back.
    ObjectMove {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        id: String,
        anchor: Anchor,
        #[serde(default)]
        to_tab: Option<String>,
        /// As in `object_insert`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        blocked: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        home: Option<ChartHome>,
    },
    /// Put an object at `index` of its sheet's `objects`, the stacking order (G5): 0 is the
    /// bottom, past the end is the top. The inverse is `object_order` to the old index.
    ObjectOrder {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        id: String,
        index: u32,
    },
    /// Resize a table (`size`) or a chart (`px`); the other is ignored. The inverse is
    /// `object_resize` to the previous size.
    ObjectResize {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        id: String,
        #[serde(default)]
        size: Option<TableSize>,
        #[serde(default)]
        px: Option<ChartPx>,
    },
    /// Replace an object's definition (table settings, viz); same id, type and anchor. A chart's
    /// size, `fill_sheet` and `home` are not part of it: resize with `object_resize`, move to or
    /// from an own sheet by saving the document. The inverse is `object_update` with the previous definition.
    ObjectUpdate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        object: SheetObject,
    },
    /// Remove an object. Its cells were never stored, so nothing else changes. The inverse is
    /// `object_insert` with the full object.
    ObjectDelete {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        id: String,
    },
    /// S5 B6: put comment threads back on `tab` exactly; the server ends every `inverse` with it
    /// when the ops moved or detached a thread. Threads of another workbook and deleted ones are
    /// ignored; a place outside the sheet or more than 1,000 items is 400 `invalid_op`. `c` is
    /// null for a row thread. Needs what every op needs (write access and the edit lease).
    CommentAttach {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[schema(max_items = 1000)]
        items: Vec<CommentAttachItem>,
    },
    /// Expand or collapse one group of a pivot (G4). Exactly one of `at` (the label's cell) and
    /// `key` (the group as an `inverse` names it); both or neither is 400 on `ops[i].at`. The
    /// inverse is `pivot_toggle` with the `key`.
    PivotToggle {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        id: String,
        /// Relative to the pivot's anchor, as `PivotToggleCell` gives it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<Anchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// G6: copy the rows of table `object` into cells of the path's sheet from `at`, as the
    /// caller reads them. Everyone who can open the workbook then sees the values, so it needs
    /// `sheet:export` and `sheets.paste_from_data` not `block`. Must be the only op of its
    /// request. The inverse is a `clear`; it never asks the source again.
    Extract {
        object: String,
        /// The table's session from `open`; null when it opened without one (`pinned: false`).
        #[schema(required = true)]
        source_session: Option<String>,
        /// `review` of the preview the person saw. Anything it covers that changed since (the
        /// target, the snapshot, the table's settings, its columns, their masks, the number of
        /// rows) answers
        /// 409 `extract_review_changed` and writes nothing.
        review: String,
        at: CellAddr,
        /// Write the column labels as the first row.
        header: bool,
        /// Keep an [`ExtractLink`], so the block can be updated.
        link: bool,
        /// Column ids to leave out. Must hold every masked column.
        #[schema(max_items = 500)]
        skip_columns: Vec<String>,
        /// Column ids the person accepted although Egret cannot tell whether they are masked.
        #[schema(max_items = 500)]
        accept_unknown: Vec<String>,
    },
    /// G6: run a linked extract again as the caller and replace its block. Checks as `extract`.
    /// Each column keeps its place: one that is skipped or that the table no longer shows is left
    /// empty, and comes back with a later update. A block without header whose table has no rows
    /// left keeps one empty row.
    ExtractUpdate {
        /// The link's id.
        id: String,
        #[schema(required = true)]
        source_session: Option<String>,
        review: String,
        #[schema(max_items = 500)]
        skip_columns: Vec<String>,
        #[schema(max_items = 500)]
        accept_unknown: Vec<String>,
    },
    /// G6: forget a link; its cells stay. The inverse is `extract_relink`.
    ExtractUnlink {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        id: String,
    },
    /// G6: put a link back as it was; an `inverse` has it for whatever removed or changed one.
    /// Only the person who got that `inverse` can send it, unchanged, to the same sheet; anything
    /// else is `invalid_op`. It gives no right to the table: an update checks everything again as
    /// its caller. When the table is no longer in the workbook, or the cells of the block are not
    /// what they were, the op does nothing.
    ExtractRelink {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        /// The step as the server sealed it; it says nothing to a client.
        seal: String,
        /// What `seal` holds, on the server alone.
        #[serde(skip)]
        step: Option<Box<Relink>>,
    },
    /// G6: replace table `object`, on the path's sheet, with its rows as cells from the table's
    /// top-left cell. Checks as `extract`. The inverse clears the cells and puts the table back.
    Explode {
        object: String,
        #[schema(required = true)]
        source_session: Option<String>,
        review: String,
        header: bool,
        #[schema(max_items = 500)]
        skip_columns: Vec<String>,
        #[schema(max_items = 500)]
        accept_unknown: Vec<String>,
    },
    /// Add a conditional formatting rule at place `at` (0 is first, the number of rules is last)
    /// (G7b). `object` is a table on the tab; absent means the sheet's own cells. The inverse is
    /// `cond_delete`.
    CondInsert {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        rule: CondRule,
        #[schema(minimum = 0)]
        at: u32,
    },
    /// Replace the rule with `rule.id`, in its place. The inverse is `cond_update`.
    CondUpdate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        rule: CondRule,
    },
    /// Remove a rule. The inverse is `cond_insert` at its old place.
    CondDelete {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        id: String,
    },
    /// Move a rule to place `to` of the list as it is without the rule. The inverse is
    /// `cond_move`.
    CondMove {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        id: String,
        #[schema(minimum = 0)]
        to: u32,
    },
    /// Add alternating colours to a range, or replace those with the same `id` (G7b). 409
    /// `object_overlap` (`object` null) when another one shares a cell. The inverse is
    /// `band_delete` or `band_set`.
    BandSet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        band: Banding,
    },
    /// Remove alternating colours. The inverse is `band_set`.
    BandDelete {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
        id: String,
    },
    /// Add a sheet. The inverse is `tab_delete`. `key` is made by the client: `[a-z0-9]{1,16}`,
    /// not used in the workbook.
    TabInsert {
        key: String,
        name: String,
        /// Its place in the list of sheets; past the end is the end.
        #[schema(minimum = 0)]
        index: u32,
        /// Stored content of this workbook, as an import gives it; absent: an empty sheet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(nullable = false)]
        content: Option<String>,
    },
    /// Copy sheet `from` to a new sheet right after it. The inverse is `tab_delete`.
    TabDuplicate {
        from: String,
        /// As in `tab_insert`.
        key: String,
        name: String,
        /// The new id of every object of `from`, by its id there; made by the client.
        ids: BTreeMap<String, String>,
    },
    /// Rename a sheet; formulas follow. The inverse is `tab_rename`.
    TabRename { key: String, name: String },
    /// Move a sheet to `index` of the list without it; past the end is the end. The inverse is
    /// `tab_move`.
    TabMove {
        key: String,
        #[schema(minimum = 0)]
        index: u32,
    },
    /// Delete a sheet. The inverse is `tab_restore`.
    TabDelete {
        key: String,
        /// Undo only: the active tab it had before the deleted tab became active.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(ignore)]
        active: Option<String>,
    },
    /// Put back the sheet that the write with rev `seq` deleted. 403 `source_forbidden` when the
    /// caller cannot read the source of one of its tables. The inverse is `tab_delete`.
    TabRestore { key: String, seq: i64 },
    /// Move a chart to a new sheet `key`, which it fills. The inverse is `chart_move_back`.
    ChartOwnSheet {
        id: String,
        /// As in `tab_insert`.
        key: String,
        name: String,
        /// Undo only: where the chart's own sheet was and how it looked before `chart_move_back`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(ignore)]
        restore: Option<ChartOwnRestore>,
    },
    /// Move a chart that fills its sheet to `anchor` of `to_tab` and delete the sheet it leaves.
    /// The inverse is `chart_own_sheet`.
    ChartMoveBack {
        id: String,
        to_tab: String,
        anchor: Anchor,
        /// Undo only: where the chart was among its host's objects and the active tab before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(ignore)]
        restore: Option<ChartBackRestore>,
    },
}

/// Undo metadata for `chart_own_sheet`: the chart's own sheet before `chart_move_back`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ChartOwnRestore {
    /// The place of the own sheet in the tabs list.
    pub index: u32,
    /// The chart's anchor on its own sheet.
    pub anchor: Anchor,
    /// The chart's home before the move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<ChartHome>,
    /// The active tab before the move.
    pub active: String,
}

/// Undo metadata for `chart_move_back`: where the chart was in its host, and the active tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ChartBackRestore {
    pub index: u32,
    pub active: String,
}

impl CellOp {
    /// `extract`, `extract_update` or `explode`: reads the source, so it must be the only op of
    /// its request.
    pub fn reads_source(&self) -> bool {
        matches!(
            self,
            CellOp::Extract { .. } | CellOp::ExtractUpdate { .. } | CellOp::Explode { .. }
        )
    }

    /// An op on the list of sheets, or one that moves a chart to a sheet of its own or back.
    pub fn is_sheet_op(&self) -> bool {
        matches!(
            self,
            CellOp::TabInsert { .. }
                | CellOp::TabDuplicate { .. }
                | CellOp::TabRename { .. }
                | CellOp::TabMove { .. }
                | CellOp::TabDelete { .. }
                | CellOp::TabRestore { .. }
                | CellOp::ChartOwnSheet { .. }
                | CellOp::ChartMoveBack { .. }
        )
    }

    /// The key of the sheet this op makes.
    fn new_sheet_key(&self) -> Option<&str> {
        match self {
            CellOp::TabInsert { key, .. }
            | CellOp::TabDuplicate { key, .. }
            | CellOp::ChartOwnSheet { key, .. } => Some(key),
            _ => None,
        }
    }
}

/// Columns `skip_columns` or `accept_unknown` may name.
pub const MAX_EXTRACT_COLUMN_IDS: usize = 500;

/// The required fields of an op whose fields are checked by name (see [`optional_fields`]);
/// `None` for an op that ignores a field it does not know.
fn exact_fields(tag: &str) -> Option<&'static [&'static str]> {
    Some(match tag {
        "extract" => &[
            "object",
            "source_session",
            "review",
            "at",
            "header",
            "link",
            "skip_columns",
            "accept_unknown",
        ],
        "extract_update" => &[
            "id",
            "source_session",
            "review",
            "skip_columns",
            "accept_unknown",
        ],
        "extract_unlink" => &["id"],
        "extract_relink" => &["seal"],
        "explode" => &[
            "object",
            "source_session",
            "review",
            "header",
            "skip_columns",
            "accept_unknown",
        ],
        "tab_insert" => &["key", "name", "index"],
        "tab_duplicate" => &["from", "key", "name", "ids"],
        "tab_rename" => &["key", "name"],
        "tab_move" => &["key", "index"],
        "tab_delete" => &["key"],
        "tab_restore" => &["key", "seq"],
        "chart_own_sheet" => &["id", "key", "name"],
        "chart_move_back" => &["id", "to_tab", "anchor"],
        _ => return None,
    })
}

/// The fields such an op may leave out.
fn optional_fields(tag: &str) -> &'static [&'static str] {
    match tag {
        "extract_unlink" | "extract_relink" => &["tab"],
        "tab_insert" => &["content"],
        "tab_delete" => &["active"],
        "chart_own_sheet" | "chart_move_back" => &["restore"],
        _ => &[],
    }
}

/// An extract op carries exactly its fields: a misspelt or missing one could hide what the
/// person was asked to accept. So does an op on sheets.
fn check_exact_json(tag: &str, op: &serde_json::Value, at: &str) -> Result<(), ValidationError> {
    let (Some(fields), Some(op)) = (exact_fields(tag), op.as_object()) else {
        return Ok(());
    };
    if let Some(k) = op.keys().find(|k| {
        *k != "op" && !optional_fields(tag).contains(&k.as_str()) && !fields.contains(&k.as_str())
    }) {
        return Err(ValidationError::new(
            format!("{at}.{k}"),
            format!("unknown field `{k}`"),
        ));
    }
    if let Some(k) = fields.iter().find(|k| !op.contains_key(**k)) {
        return Err(ValidationError::new(
            format!("{at}.{k}"),
            format!("missing field `{k}`"),
        ));
    }
    for k in ["skip_columns", "accept_unknown"] {
        let n = op.get(k).and_then(|v| v.as_array()).map_or(0, Vec::len);
        if n > MAX_EXTRACT_COLUMN_IDS {
            return Err(ValidationError::new(
                format!("{at}.{k}"),
                format!("at most {MAX_EXTRACT_COLUMN_IDS} columns (got {n})"),
            ));
        }
    }
    Ok(())
}

/// The undo step that puts an extract link back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relink {
    pub link: ExtractLink,
    /// Hash of the inputs of its block at that time ([`crate::extract::links::cells_hash`]).
    pub cells: String,
}

/// A linked block as everyone who opens the workbook sees it (G6). Its columns are left out: a
/// reader may not know the table's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LinkedBlock {
    pub id: String,
    /// The table's id. The link stays when the table is gone; an update then answers 409
    /// `extract_source_gone`.
    pub object: String,
    pub range: CellRange,
    pub header: bool,
    /// When the block was last written.
    pub at: DateTime<Utc>,
}

impl From<&ExtractLink> for LinkedBlock {
    fn from(l: &ExtractLink) -> Self {
        Self {
            id: l.id.clone(),
            object: l.object.clone(),
            range: l.range,
            header: l.header,
            at: l.at,
        }
    }
}

/// A linked block with the columns it reads. Never in an answer: see [`LinkedBlock`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractLink {
    pub id: String,
    /// The table's id.
    pub object: String,
    pub range: CellRange,
    pub header: bool,
    /// The block's columns by id, in order; empty for one inserted into it since.
    pub columns: Vec<String>,
    /// When the block was last written.
    pub at: DateTime<Utc>,
}

/// What an `extract`, `extract_update` or `explode` wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExtractReport {
    #[schema(minimum = 0)]
    pub rows: u64,
    #[schema(minimum = 0)]
    pub columns: u32,
    /// Ids of the columns left out, those of the updated link that the table no longer shows too.
    pub skipped: Vec<String>,
    /// Numbers of more than 15 digits, written as text so that no digit is lost.
    #[schema(minimum = 0)]
    pub long_numbers: u64,
    /// Texts that lost characters: cut at the length a cell holds, or without the NUL characters
    /// no cell can store.
    #[schema(minimum = 0)]
    pub truncated: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExtractMode {
    Extract,
    Explode,
    Update,
}

/// `POST …/tabs/{tab}/extract/preview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtractPreviewRequest {
    /// The table to read; ignored for `update`, which reads the link's.
    pub object: String,
    /// The table's session from `open`; null when it opened without one (`pinned: false`).
    #[schema(required = true)]
    pub source_session: Option<String>,
    pub mode: ExtractMode,
    /// Where an extract would go; ignored for `explode` and `update`.
    #[schema(required = true)]
    pub at: Option<CellAddr>,
    /// Ignored for `update`, which keeps the link's.
    pub header: bool,
    /// The link to update; required for `update`, ignored otherwise.
    #[schema(required = true)]
    pub extract_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExtractBlockKind {
    /// A filled cell.
    Cells,
    Merge,
    /// A table or pivot.
    Object,
    /// The rows or columns do not fit on the sheet.
    SheetEdge,
}

/// The first thing in the way of an extract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExtractBlock {
    pub kind: ExtractBlockKind,
    pub range: CellRange,
    /// The object's name; null for the other kinds.
    #[schema(required = true)]
    pub name: Option<String>,
}

/// What an extract would write, for the caller, now. Nothing is written or audited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExtractPreview {
    /// Send it back in the op. It stands for the target (sheet, cell, header), the snapshot, the
    /// table's settings, its columns, their masks and the number of rows, and grants nothing: the
    /// op checks every permission again.
    pub review: String,
    #[schema(minimum = 0)]
    pub rows: u64,
    /// Visible columns without the masked ones.
    #[schema(minimum = 0)]
    pub columns: u32,
    /// Including the header row.
    #[schema(minimum = 0)]
    pub cells: u64,
    #[schema(minimum = 0)]
    pub max_cells: u64,
    /// Null when nothing would be written.
    #[schema(required = true)]
    pub range: Option<CellRange>,
    /// Ids of the columns masked for the caller, which must be skipped.
    pub masked: Vec<String>,
    /// Ids of the columns Egret cannot tell about; each is skipped or accepted.
    pub unknown: Vec<String>,
    /// `update` only: ids of the block's columns that stay empty, because they are masked for the
    /// caller or the table no longer shows them. The others keep their places.
    pub blank: Vec<String>,
    #[schema(required = true)]
    pub blocked_by: Option<ExtractBlock>,
    /// `explode` only, at most 20: the cells and objects that read the table.
    pub used_by: Vec<String>,
}

/// One thread of a [`CellOp::CommentAttach`]: where it goes back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CommentAttachItem {
    pub thread: Uuid,
    #[schema(minimum = 0)]
    pub r: u32,
    /// The column of a cell thread; null for a row thread.
    #[schema(required = true, minimum = 0)]
    pub c: Option<u32>,
}

/// The `op` tags of [`CellOp`], in spec §6.3 order.
pub const CELL_OP_TAGS: &[&str] = &[
    "set",
    "set_range",
    "set_all",
    "copy",
    "move",
    "fill",
    "clear",
    "format",
    "insert_rows",
    "delete_rows",
    "insert_cols",
    "delete_cols",
    "resize",
    "freeze",
    "borders",
    "merge",
    "unmerge",
    "object_insert",
    "object_move",
    "object_order",
    "object_resize",
    "object_update",
    "object_delete",
    "comment_attach",
    "pivot_toggle",
    "extract",
    "extract_update",
    "extract_unlink",
    "extract_relink",
    "explode",
    "cond_insert",
    "cond_update",
    "cond_delete",
    "cond_move",
    "band_set",
    "band_delete",
    "tab_insert",
    "tab_duplicate",
    "tab_rename",
    "tab_move",
    "tab_delete",
    "tab_restore",
    "chart_own_sheet",
    "chart_move_back",
];

/// `POST …/tabs/{tab}/cells` (≤ 500 ops).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ApplyOpsRequest {
    #[serde(default)]
    pub session: Option<String>,
    #[schema(max_items = 500)]
    pub ops: Vec<CellOp>,
    /// The rev the ops were made on, instead of `If-Match`, where the workbook is edited together
    /// (`EditState.mode` is `coedit`): the server moves them past every later change. Needs
    /// `client` and `X-Egret-Sheet-Write`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, minimum = 1)]
    pub base_rev: Option<i64>,
    /// The browser tab, as in `GET …/stream`; required with `base_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub client: Option<Uuid>,
    /// The ops take back an own write, whose rev is `base_rev`: cells that others changed since
    /// are left as they are and listed in `dropped`. Needs `base_rev`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undo: bool,
}

impl ApplyOpsRequest {
    /// Parse a raw body: an unknown or missing `op` is reported as `ops[i].op`, any other shape
    /// error with its field path, then [`Self::validate`].
    pub fn parse(value: serde_json::Value) -> Result<Self, ValidationError> {
        if let Some(ops) = value.get("ops").and_then(serde_json::Value::as_array) {
            for (i, op) in ops.iter().enumerate() {
                let field = format!("ops[{i}].op");
                match op.get("op").and_then(serde_json::Value::as_str) {
                    Some(tag) if CELL_OP_TAGS.contains(&tag) => {
                        if matches!(tag, "object_insert" | "object_update") {
                            if let Some(object) = op.get("object") {
                                check_object_json(object, &format!("ops[{i}].object"))?;
                            }
                        }
                        check_exact_json(tag, op, &format!("ops[{i}]"))?;
                    }
                    Some(tag) => {
                        return Err(ValidationError::new(field, format!("unknown op `{tag}`")))
                    }
                    None => return Err(ValidationError::new(field, "missing op")),
                }
            }
        }
        let req: Self = serde_path_to_error::deserialize(value).map_err(|e| {
            let path = e.path().to_string();
            let field = if path == "." {
                "body".to_string()
            } else {
                path
            };
            ValidationError::new(field, e.inner().to_string())
        })?;
        req.validate()?;
        Ok(req)
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.ops.is_empty() {
            return Err(ValidationError::new("ops", "at least one op is required"));
        }
        if self.ops.len() > MAX_OPS_PER_REQUEST {
            return Err(ValidationError::new(
                "ops",
                format!(
                    "at most {MAX_OPS_PER_REQUEST} ops per request (got {})",
                    self.ops.len()
                ),
            ));
        }
        match (self.base_rev, self.client) {
            (Some(rev), _) if rev < 1 => {
                return Err(ValidationError::new("base_rev", "base_rev starts at 1"))
            }
            (Some(_), None) => {
                let why = "client is required with base_rev";
                return Err(ValidationError::new("client", why));
            }
            (None, _) if self.undo => {
                let why = "base_rev is required with undo";
                return Err(ValidationError::new("base_rev", why));
            }
            _ => {}
        }
        for (i, op) in self.ops.iter().enumerate() {
            if op
                .new_sheet_key()
                .is_some_and(|k| !crate::doc::valid_tab_key(k))
            {
                return Err(ValidationError::new(
                    format!("ops[{i}].key"),
                    "tab key must match [a-z0-9]{1,16}",
                ));
            }
            if let CellOp::TabDuplicate { ids, .. } = op {
                if let Some(old) = ids.iter().find(|(_, id)| !crate::doc::valid_tab_key(id)) {
                    return Err(ValidationError::new(
                        format!("ops[{i}].ids.{}", old.0),
                        "object id must match [a-z0-9]{1,16}",
                    ));
                }
            }
            if let CellOp::Borders {
                preset, side: None, ..
            } = op
            {
                if *preset != BorderPreset::None {
                    return Err(ValidationError::new(
                        format!("ops[{i}].side"),
                        "Pick a border style and colour; only the preset none needs neither.",
                    ));
                }
            }
            if let CellOp::PivotToggle { at, key, .. } = op {
                if at.is_some() == key.is_some() {
                    return Err(ValidationError::new(
                        format!("ops[{i}].at"),
                        "give exactly one of at and key",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ApplyOpsResponse {
    /// New workbook rev (the next `If-Match`).
    pub rev: i64,
    /// History version the edit landed in.
    pub version: i64,
    /// Cells whose value or format changed, across sheet tabs; empty when `reload`.
    pub changed: Vec<SheetCell>,
    /// Styles referenced by `changed` that the client may not have yet.
    pub styles: Vec<CellStyle>,
    /// Ops that restore the previous state exactly (undo).
    pub inverse: Vec<CellOp>,
    #[schema(minimum = 0)]
    pub rows: u32,
    #[schema(minimum = 0)]
    pub cols: u32,
    /// More than 20,000 cells changed, or an `object_update` renamed a table and the server
    /// rewrote `Name[Col]` formulas on other sheets: re-open the workbook instead of patching.
    pub reload: bool,
    /// The full merge list of every tab whose merges changed; absent when none did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merges: Vec<TabMerges>,
    /// The full object list of every sheet whose objects changed (G2); absent when none did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<TabObjects>,
    /// The full rule list of every sheet whose rules changed, by an op on them or by moved rows,
    /// columns or cells (G7b); absent when none did. A table's rules are in `objects`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cond_formats: Vec<TabCondFormats>,
    /// The same for alternating colours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub banding: Vec<TabBanding>,
    /// The object headers of the path's sheet as `open` returns them, when that sheet shows or
    /// reads a pivot (G4): an edit can block one or make room for it. Absent otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<ObjectHeader>,
    /// A pivot this sheet shows, or one on another sheet its formulas read, is not calculated yet
    /// for this viewer (G4): call `pivots/run` with `pivots: []`. Until then those formulas are
    /// `#N/A`. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pivots_pending: bool,
    /// What an extract op wrote; absent for every other op (G6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract: Option<ExtractReport>,
    /// Every extract link of the path's sheet after the ops; absent when it has none (G6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extracts: Vec<LinkedBlock>,
    /// What was left out because of others' changes since `base_rev`; absent when nothing was.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<Dropped>,
    /// The ops were moved, so `changed` is not where they were sent to. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rebased: bool,
}

/// `POST …/tabs/{tab}/pivots/run` (G4): compute the pivots a sheet needs, for this viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PivotsRunRequest {
    /// The sheet's session, from `open`.
    pub session: String,
    /// Ids of pivots on the sheet; `[]` is every pending pivot the sheet needs, those on other
    /// sheets its formulas read included.
    #[serde(default)]
    pub pivots: Vec<String>,
}

/// The sheet after the run. Each pivot's outcome is in its header; one that fails never fails
/// the call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PivotsRunResponse {
    /// The whole grid again (at most 50,000 cells, as `open`).
    pub sheet: SheetSnapshot,
    pub objects: Vec<ObjectHeader>,
    /// As in `open`: true when the time was up before every pivot was calculated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pivots_pending: bool,
}

/// `POST …/tabs/{tab}/cells/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ReadCellsRequest {
    #[serde(default)]
    pub session: Option<String>,
    pub range: CellRange,
    /// Also send `rev` and `layout`, to follow a change that moved or restyled more than cells.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub layout: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ReadCellsResponse {
    pub cells: Vec<SheetCell>,
    /// The rev the cells are from; only when `layout` was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub rev: Option<i64>,
    /// The sheet as `open` gives it, without its cells (`cells` is `[]`, `truncated` false); only
    /// when it was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub layout: Option<SheetSnapshot>,
}

// ── S3: viz run, drill-through, workbook dashboards (spec §4.5, §6.2, §6.6, §7.2) ──

/// `POST …/tabs/{tab}/viz/run`: runs the saved `viz`, or `draft` (an unsaved edit).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VizRunRequest {
    /// The session of the source tab, from `open`.
    pub session: String,
    /// An unsaved edit, validated as a saved one; `null` runs the saved `viz`.
    #[serde(default)]
    pub draft: Option<SheetViz>,
}

/// One result column, as Explore's `ResultColumn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VizColumn {
    pub name: String,
    /// Engine type name (`varchar`, `bigint`, `decimal(18,2)`, …).
    #[serde(rename = "type")]
    #[schema(rename = "type")]
    pub ty: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VizWarningCode {
    /// The result was cut at `sheets.viz_max_rows`.
    TooManyRows,
    /// Rows whose calculated column has an error were left out of the aggregates.
    CalcErrors,
    /// Some values are masked for the viewer.
    Masked,
}

/// A 200 warning shown as a banner. `field` and `count` are always sent, `null` when unset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VizWarning {
    pub code: VizWarningCode,
    pub message: String,
    #[schema(required = true)]
    pub field: Option<String>,
    #[schema(required = true, minimum = 0)]
    pub count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VizRunResponse {
    pub columns: Vec<VizColumn>,
    /// Row-major cells as Explore returns them; DECIMAL values arrive as strings.
    pub rows: Vec<Vec<serde_json::Value>>,
    pub truncated: bool,
    pub warnings: Vec<VizWarning>,
    /// Fields whose values are masked for the viewer.
    pub masked_fields: Vec<String>,
    pub data_as_of: DateTime<Utc>,
}

/// `POST …/tabs/{tab}/viz/drill`: the double-clicked cell, by its keys (`cell`) or by its place
/// in the pivot's output (`at`, G4). Exactly one of them; both or neither is 400 on `at`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VizDrillRequest {
    /// Of the pivot's source table with `cell`; of the sheet the pivot stands on with `at`.
    pub session: String,
    /// Row and column keys of the cell (a total leaves out the rolled-up fields); `null` is the
    /// blank key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub cell: Option<BTreeMap<String, serde_json::Value>>,
    /// Relative to the pivot's anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Anchor>,
    /// With `at`: the workbook rev of the cells on the screen. Another one is 409
    /// `version_conflict`, because the place may hold another group by now. Without it the place is
    /// looked up in the pivot as it is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<i64>,
}

/// A new, unsaved data tab holding the rows behind a pivot cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VizDrillResponse {
    pub tab: SheetTab,
}

/// `GET /{id}/dashboards`: dashboards the caller may read that hold a chart of this workbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookDashboards {
    pub items: Vec<WorkbookDashboard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkbookDashboard {
    pub dashboard_id: Uuid,
    pub name: String,
    /// Keys of this workbook's chart tabs on the dashboard.
    pub tab_keys: Vec<String>,
}

// ── S4: refresh, stale references, export, import (spec 2026-12-23-r5-sheets-s4-design.md §7.2) ──

pub use egret_analytics_api::RefreshVia;

/// How a workbook's data tabs get their data (S4 spec §4.1). One mode per workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefreshMode {
    /// Latest data on every open (S1–S3 behaviour); no refresh point.
    #[default]
    OnOpen,
    /// A schedule moves the refresh point, running as the owner.
    Scheduled,
    /// Only "Update for everyone" or the owner's "Run now" moves the point.
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    Hourly,
    Daily,
    Weekly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

/// When a scheduled workbook refreshes (S4 spec §4.2). Which fields a cadence needs is
/// checked by the refresh policy, not by the wire type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefreshSchedule {
    pub cadence: Cadence,
    #[schema(minimum = 0, maximum = 59)]
    pub minute: u8,
    /// Hour of the day for `daily` and `weekly`; `null` for `hourly`.
    #[serde(default)]
    #[schema(required = true, minimum = 0, maximum = 23)]
    pub hour: Option<u8>,
    /// Day of the week for `weekly`; `null` otherwise.
    #[serde(default)]
    #[schema(required = true)]
    pub weekday: Option<Weekday>,
    /// IANA time zone the schedule is read in, e.g. `Asia/Ho_Chi_Minh`.
    pub timezone: String,
}

/// A workbook's refresh policy (`GET/PUT …/{id}/refresh`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefreshPolicy {
    pub mode: RefreshMode,
    #[schema(required = true)]
    pub schedule: Option<RefreshSchedule>,
    /// `false` = the schedule is paused.
    pub enabled: bool,
    pub owner_id: Uuid,
    /// When the current refresh point was taken; `null` without one.
    #[schema(required = true)]
    pub point_at: Option<DateTime<Utc>>,
    #[schema(required = true)]
    pub next_run_at: Option<DateTime<Utc>>,
    #[schema(required = true)]
    pub status: Option<RefreshStatus>,
    /// Whether the caller may change the schedule (only the owner may).
    pub can_edit_schedule: bool,
}

/// `PUT …/{id}/refresh` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefreshPolicyUpdate {
    pub mode: RefreshMode,
    #[serde(default)]
    #[schema(required = true)]
    pub schedule: Option<RefreshSchedule>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefreshState {
    Ok,
    Failed,
    Running,
    Skipped,
}

/// One tab a refresh run could not validate: a fixed `code` (spec §6.3) and a sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefreshTabStatus {
    pub key: String,
    pub code: String,
    pub message: String,
}

/// The last refresh run of a workbook (S4 spec §4.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefreshStatus {
    pub state: RefreshState,
    pub at: DateTime<Utc>,
    pub via: RefreshVia,
    pub tabs: Vec<RefreshTabStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StaleKind {
    Filter,
    Sort,
    Column,
    Frozen,
    PivotField,
    ChartField,
}

/// A reference to a column that is no longer in the tab's source (S4 spec §4.7); the
/// server skipped it on this read and never rewrites the doc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StaleRef {
    pub kind: StaleKind,
    /// Key of the tab holding the reference.
    pub tab: String,
    /// The missing column's id.
    pub column: String,
    /// The column's label as the user last saw it.
    pub label: String,
    /// Position in the tab's filter/sort/column list; `null` where there is none.
    #[schema(required = true, minimum = 0)]
    pub index: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TabWarningCode {
    PointPartial,
    PointExpired,
    StaleRefs,
    LiveSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TabWarning {
    pub code: TabWarningCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Csv,
    Xlsx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportScope {
    Tab,
    Selection,
}

/// `POST …/tabs/{tab}/export` body (S4 spec §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExportRequest {
    pub format: ExportFormat,
    pub scope: ExportScope,
    /// The range for `scope = selection`.
    #[serde(default)]
    pub selection: Option<CellRange>,
    /// The data tab's open session, so the export reads the snapshot on screen.
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Expired,
}

/// Why an export job failed: a fixed `code` (spec §6.3) and a sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExportJobError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportWarningCode {
    /// XLSX text longer than a cell holds was cut.
    TextTruncated,
    /// `NaN` or infinite numbers were left empty.
    NotANumber,
    /// Merged areas left out of an XLSX file.
    MergesNotExported,
    /// Conditional formatting rules and alternating colours left out of the file: every one of a CSV
    /// file or a table; of a sheet tab as XLSX those the caller may not see the colours of, those
    /// that read what is not in the file, and those Excel cannot show.
    RulesNotExported,
    /// A CSV file of a formatted sheet tab holds values only.
    FormatsNotInCsv,
    /// A pivot of a sheet tab was blocked, failed or not calculated in time: its place in the file
    /// holds an error, and so do the formulas that read it. The message names it; one per pivot.
    PivotWithoutResult,
    /// A connected table of the sheet is not in the file: the caller may not read its source, or
    /// nobody can. Its place holds only its name. The message names it; one per table.
    TableNotExported,
    /// A connected table of the sheet was read at the latest data, because the data of when the
    /// sheet was opened, or of the last refresh, can no longer be read. The message names it; one
    /// per table.
    TableLatestData,
    /// The file has only the first rows, or not all columns, of a connected table that is larger
    /// than its place: in a CSV, where it cannot run on below its place. `count` is the rows in the
    /// file. The message names the table; one per table.
    TableRowsNotExported,
}

/// One notice about a finished export (G7b): a fixed code, a sentence and a count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExportWarning {
    pub code: ExportWarningCode,
    pub message: String,
    /// How many cells or areas it affects; `null` when not counted.
    #[schema(required = true)]
    pub count: Option<u64>,
}

/// An export job, visible only to its creator (S4 spec §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExportJob {
    pub id: Uuid,
    pub state: ExportState,
    pub format: ExportFormat,
    pub rows_written: u64,
    /// The workspace row cap stopped the export early.
    pub truncated: bool,
    /// Sanitised download name, e.g. `Sales - Orders.xlsx`.
    pub file_name: String,
    /// File size once `done`; `null` before.
    #[schema(required = true)]
    pub bytes: Option<u64>,
    #[schema(required = true)]
    pub error: Option<ExportJobError>,
    /// What the file holds differently from the tab, once `done`; absent when nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ExportWarning>,
    pub created_at: DateTime<Utc>,
    /// When the file is deleted if never downloaded.
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportColumnType {
    Text,
    Number,
    Percent,
    Date,
    Datetime,
    Boolean,
}

/// One column of an import preview with its detected type (S4 spec §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportColumn {
    #[schema(minimum = 0)]
    pub index: u32,
    pub name: String,
    pub detected: ImportColumnType,
    /// A few values as they appear in the file.
    pub samples: Vec<String>,
    /// Cells that do not fit `detected` (imported as text).
    pub mismatches: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    Xlsx,
    Csv,
    Tsv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportDateOrder {
    Dmy,
    Mdy,
    Ymd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub enum ImportDecimalSep {
    #[serde(rename = ".")]
    Dot,
    #[serde(rename = ",")]
    Comma,
}

/// One worksheet of an uploaded XLSX file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportSheetInfo {
    pub name: String,
    pub rows: u64,
    pub cols: u32,
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportWarningCode {
    FormulasAsValues,
    MergedCells,
    ImportTypeMismatch,
    TextTruncated,
    FakeLeapDay,
    TooManyCells,
    /// Formats changed to the closest Egret format.
    FormatsChanged,
    /// Formats left out.
    FormatsDropped,
    /// Merged areas left out; their cells keep their values.
    MergesDropped,
    /// Conditional formatting rules left out.
    RulesDropped,
    /// The file's formats could not be read: values only.
    StylesUnreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportWarning {
    pub code: ImportWarningCode,
    pub message: String,
    /// The column it is about; `null` for the whole file.
    #[schema(required = true, minimum = 0)]
    pub column: Option<u32>,
    /// How many cells it affects; `null` when not counted.
    #[schema(required = true)]
    pub count: Option<u64>,
}

/// The formats an XLSX worksheet brings when imported with `keep_formats` (G7b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportFormats {
    /// Cells with a format, empty ones included.
    pub styled_cells: u64,
    /// Merged areas.
    pub merges: u64,
    /// Conditional formatting rules that are kept.
    pub rules: u64,
}

/// An uploaded file, parsed but not stored as a tab yet (S4 spec §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportPreview {
    pub id: Uuid,
    pub format: ImportFormat,
    pub bytes: u64,
    /// Worksheets of an XLSX file; empty for CSV/TSV.
    pub sheets: Vec<ImportSheetInfo>,
    /// The worksheet previewed; `null` for CSV/TSV.
    #[schema(required = true)]
    pub sheet: Option<String>,
    /// Text encoding of a CSV/TSV file; `null` for XLSX.
    #[schema(required = true)]
    pub encoding: Option<String>,
    /// Field delimiter of a CSV/TSV file; `null` for XLSX.
    #[schema(required = true)]
    pub delimiter: Option<String>,
    /// Whether the first row is read as column names.
    pub header: bool,
    pub date_order: ImportDateOrder,
    pub decimal_sep: ImportDecimalSep,
    pub columns: Vec<ImportColumn>,
    /// The first rows as cells.
    pub rows: Vec<Vec<Cell>>,
    pub total_rows: u64,
    pub cells: u64,
    /// What `keep_formats` keeps; absent for CSV/TSV and when the formats cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formats: Option<ImportFormats>,
    /// Notices of an import that keeps the formats.
    pub warnings: Vec<ImportWarning>,
    /// When the upload is deleted if not committed.
    pub expires_at: DateTime<Utc>,
}

/// The multipart body of `POST …/{id}/imports`: one `file` part.
#[derive(Debug, Clone, ToSchema)]
pub struct ImportUpload {
    /// The `.xlsx`, `.csv` or `.tsv` file.
    #[schema(value_type = String, format = Binary)]
    pub file: Vec<u8>,
}

/// `?sheet=&encoding=&delimiter=` of `GET …/imports/{import}`: preview another worksheet,
/// encoding or delimiter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImportPreviewQuery {
    pub sheet: Option<String>,
    pub encoding: Option<String>,
    pub delimiter: Option<String>,
}

/// One column as the user confirmed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportCommitColumn {
    #[schema(minimum = 0)]
    pub index: u32,
    #[serde(rename = "type")]
    pub ty: ImportColumnType,
    pub name: String,
}

/// `POST …/imports/{import}/commit` body: store the upload as a new sheet tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportCommit {
    #[serde(default)]
    #[schema(required = true)]
    pub sheet: Option<String>,
    pub header: bool,
    pub columns: Vec<ImportCommitColumn>,
    pub date_order: ImportDateOrder,
    pub decimal_sep: ImportDecimalSep,
    pub tab_name: String,
    /// XLSX: keep number formats, fonts, colours, borders, alignment, merged cells, column
    /// widths, row heights and frozen panes. `false`: values only. Ignored for CSV/TSV.
    #[serde(default = "keep_formats_default")]
    #[schema(default = true)]
    pub keep_formats: bool,
}

fn keep_formats_default() -> bool {
    true
}

/// The new sheet tab (not saved: the client adds it with the workbook PUT).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ImportResult {
    pub tab: SheetTab,
    pub rows: u64,
    pub cols: u32,
    pub cells: u64,
    pub warnings: Vec<ImportWarning>,
}

/// One scheduled workbook in the admin list (`GET …/sheets/schedules`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SheetSchedule {
    pub workbook_id: Uuid,
    pub workbook_name: String,
    pub owner_id: Uuid,
    pub owner_name: String,
    pub schedule: RefreshSchedule,
    pub enabled: bool,
    #[schema(required = true)]
    pub next_run_at: Option<DateTime<Utc>>,
    #[schema(required = true)]
    pub status: Option<RefreshStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SheetSchedules {
    pub items: Vec<SheetSchedule>,
}
