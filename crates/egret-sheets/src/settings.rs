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
//!   (`{"max_tabs":…,"window_max_rows":…,"copy_max_cells":…}`). The column had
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
use crate::dto::ValidationError;
use crate::routes::{SheetsApiState, SheetsHttpError};

/// The workspace feature key that switches Egret Sheets on for a workspace.
pub const FEATURE: &str = "sheets";
/// The error code on the 503 (`spec §6`).
pub const NOT_ENABLED: &str = "sheets_not_enabled";

/// One typed workspace setting.
#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub default: i64,
    pub min: i64,
    pub max: i64,
}

/// Every workspace setting this build knows, in the order the docs list them.
pub const SETTINGS: &[SettingSpec] = &[
    SettingSpec {
        key: "max_tabs",
        label: "Maximum data tabs per workbook",
        description: "Upper bound on the tabs a workbook document may hold.",
        default: 20,
        min: 1,
        max: 20,
    },
    SettingSpec {
        key: "window_max_rows",
        label: "Maximum rows per window request",
        description: "Upper bound on `limit` in a window request (the API maximum is 500).",
        default: 500,
        min: 1,
        max: 500,
    },
    SettingSpec {
        key: "copy_max_cells",
        label: "Maximum cells in one copy",
        description: "Clipboard budget for one copy in the grid.",
        default: 100_000,
        min: 1,
        max: 1_000_000,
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

/// Check one value against its spec and return the canonical integer.
///
/// The error's `field` is the key (`max_tabs`), which is what a 400 reports.
pub fn validate(key: &str, value: &Value) -> std::result::Result<i64, ValidationError> {
    let spec = spec(key)
        .ok_or_else(|| ValidationError::new(key, format!("unknown sheets setting `{key}`")))?;
    let n = value
        .as_i64()
        .ok_or_else(|| ValidationError::new(key, format!("{key} must be an integer")))?;
    if n < spec.min || n > spec.max {
        return Err(ValidationError::new(
            key,
            format!(
                "{key} must be between {} and {} (got {n})",
                spec.min, spec.max
            ),
        ));
    }
    Ok(n)
}

/// The effective sheets settings for one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheetsSettings {
    pub max_tabs: usize,
    pub window_max_rows: u32,
    pub copy_max_cells: u32,
}

impl Default for SheetsSettings {
    fn default() -> Self {
        Self {
            max_tabs: spec("max_tabs").map_or(20, |s| s.default as usize),
            window_max_rows: spec("window_max_rows").map_or(500, |s| s.default as u32),
            copy_max_cells: spec("copy_max_cells").map_or(100_000, |s| s.default as u32),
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
            let Ok(n) = validate(key, value) else {
                continue;
            };
            match key.as_str() {
                "max_tabs" => out.max_tabs = n as usize,
                "window_max_rows" => out.window_max_rows = n as u32,
                "copy_max_cells" => out.copy_max_cells = n as u32,
                _ => {}
            }
        }
        out
    }

    /// The document limits the save path enforces.
    pub fn doc_limits(&self) -> doc::Limits {
        doc::Limits {
            max_tabs: self.max_tabs,
            ..doc::Limits::default()
        }
    }
}

/// Read a workspace's effective sheets settings (one query, defaults for absent keys).
pub async fn load(db: &Db, ws: WorkspaceId) -> Result<SheetsSettings> {
    let stored: Option<Option<Value>> =
        sqlx::query_scalar("SELECT settings -> 'sheets' FROM workspaces WHERE id = $1")
            .bind(ws.0)
            .fetch_optional(&db.pool)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
    Ok(SheetsSettings::from_stored(stored.flatten().as_ref()))
}

/// Merge `updates` (`key` → integer) into `workspaces.settings.sheets`.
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
        let n = validate(key, value).map_err(SetError::Invalid)?;
        patch.insert(key.clone(), Value::from(n));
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
        assert_eq!(s.doc_limits().max_tabs, 20);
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
        ] {
            assert!(validate(key, &value).is_ok(), "{key}={value}");
        }
        for (key, value) in [
            ("max_tabs", json!(0)),
            ("max_tabs", json!(21)),
            ("copy_max_cells", json!(1_000_001)),
            ("copy_max_cells", json!(1.5)),
            ("copy_max_cells", json!("100")),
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
        assert_eq!(SheetsSettings::from_stored(None), SheetsSettings::default());
        assert_eq!(
            SheetsSettings::from_stored(Some(&json!("not an object"))),
            SheetsSettings::default()
        );
    }
}
