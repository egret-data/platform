//! Workspace settings for Egret Sheets (spec §6 "Admin (workspace settings)") and
//! the workspace feature check that wraps the whole sheets router.
//!
//! Two mechanisms, because the platform already has two:
//!
//! - the **on/off switch** is the `sheets` workspace feature
//!   (`egret_workspace::features`), so it is administered where every other
//!   module switch is (`PUT /api/admin/workspaces/{id}/features`) instead of
//!   through a second, sheets-only admin route;
//! - the **limits** are `workspace_settings` rows (migration `0304`): an absent
//!   row is the code-defined default in [`SETTINGS`], and only
//!   [`set`] writes them, so every stored value has passed [`validate`].
//!
//! The switch cannot be checked in `WsContext`: the sheets surface is frozen at
//! `/api/v1/ws/{ws}/sheets…` (B1), and `features::ws_path_suffix` only
//! recognises `/api/ws/` paths, so the generic gate never sees these routes.
//! [`feature_gate`] therefore runs as one router-level layer, built once in
//! `sheets_router()`. It authenticates first (a caller without a session still
//! gets 401, not a 503 that reveals the workspace's feature state) and answers
//! `503 sheets_not_enabled` before any handler runs.

use axum::extract::{FromRequestParts, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use egret_core::ids::WorkspaceId;
use egret_core::{Error, Result};
use egret_metastore::Db;
use egret_workspace::context::WsContext;
use serde_json::Value;

use crate::doc;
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
        key: "sheets.max_tabs",
        label: "Maximum data tabs per workbook",
        description: "Upper bound on the tabs a workbook document may hold.",
        default: 20,
        min: 1,
        max: 20,
    },
    SettingSpec {
        key: "sheets.window_max_rows",
        label: "Maximum rows per window request",
        description: "Upper bound on `limit` in a window request (the API maximum is 500).",
        default: 500,
        min: 1,
        max: 500,
    },
    SettingSpec {
        key: "sheets.copy_max_cells",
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
/// The error names the key (`sheets.max_tabs must be between 1 and 20 (got 0)`),
/// which is the `field` a 400 reports. Callers map it to
/// `Error::InvalidInput`, so an unknown key and an out-of-range value are
/// refused before anything is written.
pub fn validate(key: &str, value: &Value) -> std::result::Result<i64, String> {
    let spec = spec(key).ok_or_else(|| format!("unknown workspace setting `{key}`"))?;
    let n = value
        .as_i64()
        .ok_or_else(|| format!("{} must be an integer", spec.key))?;
    if n < spec.min || n > spec.max {
        return Err(format!(
            "{} must be between {} and {} (got {n})",
            spec.key, spec.min, spec.max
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
            max_tabs: spec("sheets.max_tabs").map_or(20, |s| s.default as usize),
            window_max_rows: spec("sheets.window_max_rows").map_or(500, |s| s.default as u32),
            copy_max_cells: spec("sheets.copy_max_cells").map_or(100_000, |s| s.default as u32),
        }
    }
}

impl SheetsSettings {
    /// Effective settings from stored `(key, value)` rows: a row that this
    /// build knows and validates overrides the default; an unknown key or a
    /// value out of range is ignored, so a hand-written row cannot widen a
    /// limit without passing [`validate`].
    pub fn from_rows<'a>(rows: impl IntoIterator<Item = (&'a String, &'a Value)>) -> Self {
        let mut out = Self::default();
        for (key, value) in rows {
            let Ok(n) = validate(key, value) else {
                continue;
            };
            match key.as_str() {
                "sheets.max_tabs" => out.max_tabs = n as usize,
                "sheets.window_max_rows" => out.window_max_rows = n as u32,
                "sheets.copy_max_cells" => out.copy_max_cells = n as u32,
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

/// Read a workspace's effective sheets settings (one query, defaults for absent rows).
pub async fn load(db: &Db, ws: WorkspaceId) -> Result<SheetsSettings> {
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT key, value FROM workspace_settings WHERE workspace_id = $1 AND key LIKE 'sheets.%'",
    )
    .bind(ws.0)
    .fetch_all(&db.pool)
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    let map: std::collections::HashMap<String, Value> = rows.into_iter().collect();
    Ok(SheetsSettings::from_rows(map.iter()))
}

/// Write `updates` (`key` → integer value) for `ws` in one transaction.
///
/// Every key and value is validated before the first write, so a batch with a
/// typo or an out-of-range number changes nothing.
pub async fn set(
    db: &Db,
    ws: WorkspaceId,
    updates: &[(String, Value)],
    actor: Option<egret_core::ids::UserId>,
) -> Result<()> {
    let mut checked = Vec::with_capacity(updates.len());
    for (key, value) in updates {
        let n = validate(key, value).map_err(Error::InvalidInput)?;
        checked.push((key.clone(), n));
    }
    let mut tx = db
        .pool
        .begin()
        .await
        .map_err(|e| Error::Internal(e.into()))?;
    for (key, n) in checked {
        sqlx::query(
            "INSERT INTO workspace_settings (workspace_id, key, value, updated_by) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (workspace_id, key) DO UPDATE \
             SET value = EXCLUDED.value, updated_at = now(), updated_by = EXCLUDED.updated_by",
        )
        .bind(ws.0)
        .bind(&key)
        .bind(Value::from(n))
        .bind(actor.map(|u| u.0))
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Internal(e.into()))?;
    }
    tx.commit().await.map_err(|e| Error::Internal(e.into()))?;
    Ok(())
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
            ("sheets.max_tabs", json!(1)),
            ("sheets.max_tabs", json!(20)),
            ("sheets.window_max_rows", json!(1)),
            ("sheets.window_max_rows", json!(500)),
            ("sheets.copy_max_cells", json!(1_000_000)),
        ] {
            assert!(validate(key, &value).is_ok(), "{key}={value}");
        }
        for (key, value) in [
            ("sheets.max_tabs", json!(0)),
            ("sheets.max_tabs", json!(21)),
            ("sheets.copy_max_cells", json!(1_000_001)),
            ("sheets.copy_max_cells", json!(1.5)),
            ("sheets.copy_max_cells", json!("100")),
        ] {
            let err = validate(key, &value).expect_err("out of range");
            assert!(err.contains(key), "{key}={value}: {err}");
        }
        assert!(validate("sheets.unknown", &json!(1))
            .expect_err("unknown")
            .contains("sheets.unknown"));
    }

    #[test]
    fn rows_override_defaults_only_when_this_build_can_validate_them() {
        let mut rows: std::collections::HashMap<String, Value> = Default::default();
        rows.insert("sheets.max_tabs".into(), json!(3));
        rows.insert("sheets.window_max_rows".into(), json!(100));
        rows.insert("sheets.unknown".into(), json!(7));
        let s = SheetsSettings::from_rows(rows.iter());
        assert_eq!(s.max_tabs, 3);
        assert_eq!(s.window_max_rows, 100);
        assert_eq!(s.copy_max_cells, 100_000);

        rows.insert("sheets.max_tabs".into(), json!(1_000));
        assert_eq!(
            SheetsSettings::from_rows(rows.iter()).max_tabs,
            20,
            "an unvalidatable row cannot widen a limit"
        );
    }
}
