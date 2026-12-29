//! Workspace settings for Egret Sheets (spec §6 "Admin (workspace settings)") and
//! the workspace feature check that wraps the whole sheets router.
//!
//! Two mechanisms, because the platform already has two:
//!
//! - the **on/off switch** is the `sheets` workspace feature
//!   (`egret_workspace::features`), so it is administered where every other
//!   module switch is (`PUT /api/admin/workspaces/{id}/features`) instead of
//!   through a second, sheets-only admin route;
//! - the **limits** live in the existing `workspaces.settings` jsonb column
//!   (migration `0003`), under the key `sheets`
//!   (`{"max_tabs":…,"window_max_rows":…,"copy_max_cells":…,"max_cells":…,
//!   "max_calc_columns":…,"max_sheet_rows":…,"viz_max_rows":…,"import_max_mb":…,
//!   "export_max_rows":…,"paste_from_data":"allow"|"block",
//!   "refresh_schedules":"allow"|"block","coedit":"off"|"on"}`). The column had
//!   no reader or writer before this, so no second table is needed: an absent
//!   key is the code-defined default in [`SETTINGS`], and only [`set`] writes
//!   it, so every stored value has passed [`validate`]. [`set`] merges into the
//!   `sheets` object in one `UPDATE`, leaving other settings keys alone.
//!
//! Admins change the limits through `GET`/`PUT
//! /api/v1/ws/{ws}/sheets/settings` (`routes.rs`); `GET` is also how the
//! frontend reads `copy_max_cells`.
//!
//! The switch cannot be checked in `WsContext`: the sheets surface is frozen at
//! `/api/v1/ws/{ws}/sheets…` (B1), and `features::ws_path_suffix` only
//! recognises `/api/ws/` paths, so the generic gate never sees these routes.
//! [`feature_gate`] therefore runs as one router-level layer, built once in
//! [`crate::sheets_app`]. It authenticates first (a caller without a session
//! still gets 401, not a 503 that reveals the workspace's feature state) and
//! answers `503 sheets_not_enabled` before any handler runs.

use axum::extract::{FromRequestParts, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use egret_core::ids::WorkspaceId;
use egret_core::{Error, Result};
use egret_metastore::Db;
use egret_workspace::context::WsContext;
use serde_json::Value;

use crate::doc;
use crate::dto::{CoeditSetting, ValidationError};
use crate::routes::{SheetsApiState, SheetsHttpError};

/// The workspace feature key that switches Egret Sheets on for a workspace.
pub const FEATURE: &str = "sheets";
/// The error code on the 503 (`spec §6`).
pub const NOT_ENABLED: &str = "sheets_not_enabled";

/// The value type of one workspace setting.
#[derive(Debug, Clone, Copy)]
pub enum SettingKind {
    /// An integer in `min..=max`.
    Int { default: i64, min: i64, max: i64 },
    /// One of `choices` (a JSON string).
    Choice {
        default: &'static str,
        choices: &'static [&'static str],
    },
}

/// One typed workspace setting.
#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: SettingKind,
}

impl SettingSpec {
    /// The integer default (`None` for a choice).
    pub fn int_default(&self) -> Option<i64> {
        match self.kind {
            SettingKind::Int { default, .. } => Some(default),
            SettingKind::Choice { .. } => None,
        }
    }
}

/// `sheets.paste_from_data` values (S2 spec §7.4, decision O2).
pub const PASTE_ALLOW: &str = "allow";
pub const PASTE_BLOCK: &str = "block";
/// `sheets.refresh_schedules` values (S4 spec §4.2, §7.5).
pub const SCHEDULES_ALLOW: &str = "allow";
pub const SCHEDULES_BLOCK: &str = "block";
/// `sheets.coedit` values.
pub const COEDIT_OFF: &str = "off";
pub const COEDIT_ON: &str = "on";

/// Every workspace setting this build knows, in the order the docs list them.
///
/// The S2 limits (`max_cells`, `max_calc_columns`, `max_sheet_rows`) can only tighten the
/// spec values: their upper bound is the default, which is also the server's hard ceiling.
pub const SETTINGS: &[SettingSpec] = &[
    SettingSpec {
        key: "max_tabs",
        label: "Maximum data tabs per workbook",
        description: "Upper bound on the tabs a workbook document may hold.",
        kind: SettingKind::Int {
            default: 20,
            min: 1,
            max: 20,
        },
    },
    SettingSpec {
        key: "window_max_rows",
        label: "Maximum rows per window request",
        description: "Upper bound on `limit` in a window request (the API maximum is 500).",
        kind: SettingKind::Int {
            default: 500,
            min: 1,
            max: 500,
        },
    },
    SettingSpec {
        key: "copy_max_cells",
        label: "Maximum cells in one copy",
        description: "Clipboard budget for one copy in the grid.",
        kind: SettingKind::Int {
            default: 100_000,
            min: 1,
            max: 1_000_000,
        },
    },
    SettingSpec {
        key: "max_cells",
        label: "Maximum filled cells per workbook",
        description: "Filled cells a workbook may hold across its sheet tabs.",
        kind: SettingKind::Int {
            default: crate::sheet::MAX_FILLED_CELLS as i64,
            min: 1,
            max: crate::sheet::MAX_FILLED_CELLS as i64,
        },
    },
    SettingSpec {
        key: "max_calc_columns",
        label: "Maximum calculated columns per data tab",
        description: "Calculated columns one data tab may hold.",
        kind: SettingKind::Int {
            default: 50,
            min: 1,
            max: 50,
        },
    },
    SettingSpec {
        key: "max_sheet_rows",
        label: "Maximum rows per sheet tab",
        description: "Rows a sheet tab may use; a cell below the limit is refused.",
        kind: SettingKind::Int {
            default: crate::sheet::content::MAX_ROWS as i64,
            min: 1,
            max: crate::sheet::content::MAX_ROWS as i64,
        },
    },
    SettingSpec {
        key: "viz_max_rows",
        label: "Maximum result rows of a pivot or chart",
        description: "Rows one pivot or chart run returns; a larger result is cut and \
                      flagged `too_many_rows` (S3 spec §7.4).",
        kind: SettingKind::Int {
            default: crate::viz::run::DEFAULT_MAX_ROWS,
            min: 100,
            max: crate::viz::run::DEFAULT_MAX_ROWS,
        },
    },
    SettingSpec {
        key: "import_max_mb",
        label: "Maximum size of an imported file (MB)",
        description: "An XLSX or CSV upload over this size is refused with `import_too_large` \
                      (S4 spec §5.1).",
        kind: SettingKind::Int {
            default: crate::dto::DEFAULT_IMPORT_MAX_MB as i64,
            min: 1,
            max: crate::dto::DEFAULT_IMPORT_MAX_MB as i64,
        },
    },
    SettingSpec {
        key: "export_max_rows",
        label: "Maximum rows in one export",
        description: "Rows one export may write; more rows are cut and the job is flagged \
                      `truncated` (S4 spec §5.2).",
        kind: SettingKind::Int {
            default: crate::dto::DEFAULT_EXPORT_MAX_ROWS as i64,
            min: 1,
            max: crate::dto::DEFAULT_EXPORT_MAX_ROWS as i64,
        },
    },
    SettingSpec {
        key: "refresh_schedules",
        label: "Allow refresh schedules",
        description: "`allow` or `block`: `block` refuses new refresh schedules with \
                      `schedules_blocked` and leaves existing ones running (S4 spec §4.2).",
        kind: SettingKind::Choice {
            default: SCHEDULES_ALLOW,
            choices: &[SCHEDULES_ALLOW, SCHEDULES_BLOCK],
        },
    },
    SettingSpec {
        key: "paste_from_data",
        label: "Paste data-tab values into sheet tabs",
        description:
            "`allow` (audited as `sheet.paste`) or `block` (refused with `paste_blocked`). \
             Advisory: it applies to pastes the client declares as coming from a data tab \
             (`from_data_tab`); the server does not detect the source of pasted values.",
        kind: SettingKind::Choice {
            default: PASTE_ALLOW,
            choices: &[PASTE_ALLOW, PASTE_BLOCK],
        },
    },
    SettingSpec {
        key: "coedit",
        label: "Edit together",
        description: "`off`: one person edits a workbook at a time. `on`: up to 20 people do.",
        kind: SettingKind::Choice {
            default: COEDIT_OFF,
            choices: &[COEDIT_OFF, COEDIT_ON],
        },
    },
];

/// True if `key` names a setting this build knows.
pub fn is_known(key: &str) -> bool {
    SETTINGS.iter().any(|s| s.key == key)
}

/// The spec for `key`, or `None` for an unknown key.
pub fn spec(key: &str) -> Option<&'static SettingSpec> {
    SETTINGS.iter().find(|s| s.key == key)
}

fn int_default(key: &str) -> i64 {
    spec(key).and_then(SettingSpec::int_default).unwrap_or(0)
}

/// Check one value against its spec and return the canonical JSON value
/// (an integer, or the choice string).
///
/// The error's `field` is the key (`max_tabs`), which is what a 400 reports.
pub fn validate(key: &str, value: &Value) -> std::result::Result<Value, ValidationError> {
    let spec = spec(key)
        .ok_or_else(|| ValidationError::new(key, format!("unknown sheets setting `{key}`")))?;
    match spec.kind {
        SettingKind::Int { min, max, .. } => {
            let n = value
                .as_i64()
                .ok_or_else(|| ValidationError::new(key, format!("{key} must be an integer")))?;
            if n < min || n > max {
                return Err(ValidationError::new(
                    key,
                    format!("{key} must be between {min} and {max} (got {n})"),
                ));
            }
            Ok(Value::from(n))
        }
        SettingKind::Choice { choices, .. } => match value.as_str() {
            Some(v) if choices.contains(&v) => Ok(Value::from(v)),
            _ => Err(ValidationError::new(
                key,
                format!("{key} must be one of {}", choices.join(", ")),
            )),
        },
    }
}

/// `sheets.paste_from_data`.
///
/// A client-declared, advisory control: it acts on `set_range` ops that carry `from_data_tab`,
/// which only the client sets. A paste without it is written as an ordinary edit, unblocked and
/// without a `sheet.paste` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PasteFromData {
    /// Paste is written and audited as `sheet.paste` (the default, decision O2).
    #[default]
    Allow,
    /// Paste is refused with `403 paste_blocked`.
    Block,
}

impl PasteFromData {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => PASTE_ALLOW,
            Self::Block => PASTE_BLOCK,
        }
    }
}

/// `sheets.refresh_schedules`: `Block` refuses new refresh schedules (`403 schedules_blocked`)
/// and leaves existing ones running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RefreshSchedules {
    #[default]
    Allow,
    Block,
}

impl RefreshSchedules {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => SCHEDULES_ALLOW,
            Self::Block => SCHEDULES_BLOCK,
        }
    }
}

/// The effective sheets settings for one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheetsSettings {
    pub max_tabs: usize,
    pub window_max_rows: u32,
    pub copy_max_cells: u32,
    /// Filled cells per workbook across its sheet tabs.
    pub max_cells: u64,
    /// Calculated columns per data tab.
    pub max_calc_columns: usize,
    /// Rows a sheet tab may use (row indexes `0..max_sheet_rows`).
    pub max_sheet_rows: u32,
    /// Result rows of one pivot or chart run (100…10,000).
    pub viz_max_rows: u32,
    /// Largest import upload, in MiB (1…100).
    pub import_max_mb: u32,
    /// Rows one export may write (1…1,000,000); more rows are cut and flagged `truncated`.
    pub export_max_rows: u32,
    pub paste_from_data: PasteFromData,
    pub refresh_schedules: RefreshSchedules,
    /// As stored. What a workbook does is [`crate::coedit::mode`].
    pub coedit: CoeditSetting,
}

impl Default for SheetsSettings {
    fn default() -> Self {
        Self {
            max_tabs: int_default("max_tabs") as usize,
            window_max_rows: int_default("window_max_rows") as u32,
            copy_max_cells: int_default("copy_max_cells") as u32,
            max_cells: int_default("max_cells") as u64,
            max_calc_columns: int_default("max_calc_columns") as usize,
            max_sheet_rows: int_default("max_sheet_rows") as u32,
            viz_max_rows: int_default("viz_max_rows") as u32,
            import_max_mb: int_default("import_max_mb") as u32,
            export_max_rows: int_default("export_max_rows") as u32,
            paste_from_data: PasteFromData::default(),
            refresh_schedules: RefreshSchedules::default(),
            coedit: CoeditSetting::default(),
        }
    }
}

impl SheetsSettings {
    /// Effective settings from the stored `sheets` object: a key that this
    /// build knows and validates overrides the default; an unknown key or a
    /// value out of range is ignored, so a hand-written row cannot widen a
    /// limit without passing [`validate`].
    pub fn from_stored(stored: Option<&Value>) -> Self {
        let mut out = Self::default();
        let Some(Value::Object(map)) = stored else {
            return out;
        };
        for (key, value) in map {
            let Ok(v) = validate(key, value) else {
                continue;
            };
            let n = v.as_i64().unwrap_or(0);
            match key.as_str() {
                "max_tabs" => out.max_tabs = n as usize,
                "window_max_rows" => out.window_max_rows = n as u32,
                "copy_max_cells" => out.copy_max_cells = n as u32,
                "max_cells" => out.max_cells = n as u64,
                "max_calc_columns" => out.max_calc_columns = n as usize,
                "max_sheet_rows" => out.max_sheet_rows = n as u32,
                "viz_max_rows" => out.viz_max_rows = n as u32,
                "import_max_mb" => out.import_max_mb = n as u32,
                "export_max_rows" => out.export_max_rows = n as u32,
                "refresh_schedules" => {
                    out.refresh_schedules = if v.as_str() == Some(SCHEDULES_BLOCK) {
                        RefreshSchedules::Block
                    } else {
                        RefreshSchedules::Allow
                    }
                }
                "coedit" => {
                    out.coedit = if v.as_str() == Some(COEDIT_ON) {
                        CoeditSetting::On
                    } else {
                        CoeditSetting::Off
                    }
                }
                "paste_from_data" => {
                    out.paste_from_data = if v.as_str() == Some(PASTE_BLOCK) {
                        PasteFromData::Block
                    } else {
                        PasteFromData::Allow
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The document limits the save path enforces.
    pub fn doc_limits(&self) -> doc::Limits {
        doc::Limits {
            max_tabs: self.max_tabs,
            max_calc_columns: self.max_calc_columns,
            ..doc::Limits::default()
        }
    }

    /// True when new refresh schedules may be set.
    pub fn schedules_allowed(&self) -> bool {
        self.refresh_schedules == RefreshSchedules::Allow
    }

    /// True when a paste from a data tab is allowed.
    pub fn paste_allowed(&self) -> bool {
        self.paste_from_data == PasteFromData::Allow
    }
}

/// Read a workspace's effective sheets settings (one query, defaults for absent keys).
/// [`load`] inside a transaction.
pub(crate) async fn load_in(
    tx: &mut sqlx::PgConnection,
    ws: WorkspaceId,
) -> Result<SheetsSettings> {
    let stored: Option<Option<Value>> =
        sqlx::query_scalar("SELECT settings -> 'sheets' FROM workspaces WHERE id = $1")
            .bind(ws.0)
            .fetch_optional(tx)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
    Ok(SheetsSettings::from_stored(stored.flatten().as_ref()))
}

pub async fn load(db: &Db, ws: WorkspaceId) -> Result<SheetsSettings> {
    let stored: Option<Option<Value>> =
        sqlx::query_scalar("SELECT settings -> 'sheets' FROM workspaces WHERE id = $1")
            .bind(ws.0)
            .fetch_optional(&db.pool)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
    Ok(SheetsSettings::from_stored(stored.flatten().as_ref()))
}

/// Merge `updates` (`key` → value) into `workspaces.settings.sheets`.
///
/// Every key and value is validated before the write, so a batch with a typo
/// or an out-of-range number changes nothing; the merge is one `UPDATE`, so
/// concurrent writers of different keys do not lose each other's change.
/// Returns the effective settings afterwards. The first invalid entry is the
/// error (its `field` names the key).
pub async fn set(
    db: &Db,
    ws: WorkspaceId,
    updates: &[(String, Value)],
) -> std::result::Result<SheetsSettings, SetError> {
    let mut patch = serde_json::Map::new();
    for (key, value) in updates {
        let v = validate(key, value).map_err(SetError::Invalid)?;
        patch.insert(key.clone(), v);
    }
    let stored: Option<Value> = sqlx::query_scalar(
        "UPDATE workspaces \
         SET settings = jsonb_set(settings, '{sheets}', \
                                  COALESCE(settings -> 'sheets', '{}'::jsonb) || $2::jsonb, true) \
         WHERE id = $1 RETURNING settings -> 'sheets'",
    )
    .bind(ws.0)
    .bind(Value::Object(patch))
    .fetch_optional(&db.pool)
    .await
    .map_err(|e| SetError::Db(Error::Internal(e.into())))?
    .ok_or_else(|| SetError::Db(Error::NotFound("workspace".into())))?;
    Ok(SheetsSettings::from_stored(stored.as_ref()))
}

/// Why [`set`] wrote nothing.
#[derive(Debug)]
pub enum SetError {
    /// A key or value failed [`validate`].
    Invalid(ValidationError),
    /// The database or the workspace lookup failed.
    Db(Error),
}

/// Router-level layer: authenticate and resolve the workspace, refuse a
/// workspace with the `sheets` feature off, and hand the effective settings to
/// the handlers through request extensions (so a save enforces the workspace's
/// `max_tabs` without a second read).
pub async fn feature_gate(
    State(st): State<SheetsApiState>,
    request: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = request.into_parts();
    let ctx = match WsContext::from_request_parts(&mut parts, &st).await {
        Ok(WsContext(ctx)) => ctx,
        Err(e) => return e.into_response(),
    };
    let disabled = match st.workspaces.disabled_features(ctx.workspace_id).await {
        Ok(d) => d,
        Err(e) => return egret_core::http::ApiError::<SheetsHttpError>::from(e).into_response(),
    };
    if disabled.contains(FEATURE) {
        return SheetsHttpError::NotEnabled.into_response();
    }
    let settings = match load(&st.db, ctx.workspace_id).await {
        Ok(s) => s,
        Err(e) => return egret_core::http::ApiError::<SheetsHttpError>::from(e).into_response(),
    };
    parts.extensions.insert(settings);
    next.run(Request::from_parts(parts, body)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_are_the_spec_values() {
        let s = SheetsSettings::default();
        assert_eq!(s.max_tabs, 20);
        assert_eq!(s.window_max_rows, 500);
        assert_eq!(s.copy_max_cells, 100_000);
        assert_eq!(s.max_cells, 200_000);
        assert_eq!(s.max_calc_columns, 50);
        assert_eq!(s.max_sheet_rows, 100_000);
        assert_eq!(s.paste_from_data, PasteFromData::Allow);
        assert!(s.paste_allowed());
        assert_eq!(s.doc_limits().max_tabs, 20);
        assert_eq!(s.doc_limits().max_calc_columns, 50);
        assert_eq!(s.doc_limits().max_doc_bytes, doc::MAX_DOC_BYTES);
    }

    #[test]
    fn validate_admits_the_bounds_and_names_the_key() {
        for (key, value) in [
            ("max_tabs", json!(1)),
            ("max_tabs", json!(20)),
            ("window_max_rows", json!(1)),
            ("window_max_rows", json!(500)),
            ("copy_max_cells", json!(1_000_000)),
            ("max_cells", json!(1)),
            ("max_cells", json!(200_000)),
            ("max_calc_columns", json!(1)),
            ("max_calc_columns", json!(50)),
            ("max_sheet_rows", json!(1)),
            ("max_sheet_rows", json!(100_000)),
            ("paste_from_data", json!("allow")),
            ("paste_from_data", json!("block")),
        ] {
            assert!(validate(key, &value).is_ok(), "{key}={value}");
        }
        for (key, value) in [
            ("max_tabs", json!(0)),
            ("max_tabs", json!(21)),
            ("copy_max_cells", json!(1_000_001)),
            ("copy_max_cells", json!(1.5)),
            ("copy_max_cells", json!("100")),
            ("max_cells", json!(0)),
            ("max_cells", json!(200_001)),
            ("max_calc_columns", json!(0)),
            ("max_calc_columns", json!(51)),
            ("max_sheet_rows", json!(0)),
            ("max_sheet_rows", json!(100_001)),
            ("paste_from_data", json!("Allow")),
            ("paste_from_data", json!(true)),
            ("paste_from_data", json!(1)),
        ] {
            let err = validate(key, &value).expect_err("out of range");
            assert_eq!(err.field, key, "{key}={value}");
        }
        assert_eq!(
            validate("unknown", &json!(1)).expect_err("unknown").field,
            "unknown"
        );
    }

    #[test]
    fn stored_keys_override_defaults_only_when_this_build_can_validate_them() {
        let s = SheetsSettings::from_stored(Some(&json!({
            "max_tabs": 3, "window_max_rows": 100, "unknown": 7
        })));
        assert_eq!(s.max_tabs, 3);
        assert_eq!(s.window_max_rows, 100);
        assert_eq!(s.copy_max_cells, 100_000);

        assert_eq!(
            SheetsSettings::from_stored(Some(&json!({ "max_tabs": 1_000 }))).max_tabs,
            20,
            "an unvalidatable value cannot widen a limit"
        );
        let s = SheetsSettings::from_stored(Some(&json!({
            "max_cells": 10, "max_calc_columns": 2, "max_sheet_rows": 5, "paste_from_data": "block"
        })));
        assert_eq!(
            (s.max_cells, s.max_calc_columns, s.max_sheet_rows),
            (10, 2, 5)
        );
        assert_eq!(s.paste_from_data, PasteFromData::Block);
        assert_eq!(
            SheetsSettings::from_stored(Some(&json!({ "paste_from_data": "maybe" })))
                .paste_from_data,
            PasteFromData::Allow,
            "an unknown choice falls back to the default"
        );
        assert_eq!(SheetsSettings::from_stored(None), SheetsSettings::default());
        assert_eq!(
            SheetsSettings::from_stored(Some(&json!("not an object"))),
            SheetsSettings::default()
        );
    }
}
