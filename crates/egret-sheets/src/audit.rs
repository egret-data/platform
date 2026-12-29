//! Audit events for Egret Sheets (spec §6). Every event carries the workbook id
//! (`resource_id`) and the workbook version (`detail.version`).

use egret_audit::{mutation_for, AuditSink};
use egret_core::WorkspaceContext;
use serde_json::{json, Value};
use uuid::Uuid;

pub const RESOURCE_TYPE: &str = "sheet";

pub const CREATE: &str = "sheet.create";
pub const UPDATE: &str = "sheet.update";
pub const DUPLICATE: &str = "sheet.duplicate";
/// A workbook moved into a folder, or back to Uncategorized (`folder_id: null`).
pub const FOLDER: &str = "sheet.folder";
pub const TRASH: &str = "sheet.trash";
pub const RESTORE: &str = "sheet.restore";
pub const DELETE: &str = "sheet.delete";
pub const VERSION_RESTORE: &str = "sheet.version_restore";
pub const OPEN: &str = "sheet.open";
pub const REFRESH: &str = "sheet.refresh";
/// A workbook's refresh mode, schedule or pause changed (S4 spec §7.4): `detail` carries
/// `mode`, `cadence` and `enabled`, never the time or the zone.
pub const REFRESH_SETTINGS: &str = "sheet.refresh_settings";
/// The owner could not be told that a refresh failed; `detail.kind` says why, never an address.
pub const REFRESH_NOTIFY_FAILED: &str = "sheet.refresh_notify_failed";
/// A scheduled refresh paused because the owner lost access (`detail.code`: `owner_no_access`).
pub const REFRESH_PAUSED: &str = "sheet.refresh_paused";
/// Data-tab values pasted into a sheet tab (S2 spec §7.3, decision O2): `detail` carries the
/// target `tab`, `from_data_tab` and the `cells` count, never a value.
pub const PASTE: &str = "sheet.paste";
/// A file was imported as a new sheet tab (S4 spec §5.1): `detail` carries `format`, `bytes`,
/// `rows`, `cols`, `cells` and `sheet_count`, never the file name or a value.
pub const IMPORT: &str = "sheet.import";
/// A tab or a selection was exported (S4 spec §7.4): `detail` carries `tab`, `kind`, `format`,
/// `scope`, `rows`, `columns`, `truncated`, `bytes` and `job`, never a value or the file name.
pub const EXPORT: &str = "sheet.export";
/// A table's rows were copied into cells, or replaced it (G6): `detail` carries `tab`, `object`,
/// `rows`, `columns`, `cells`, the counts `skipped` and `unknown` and `linked`; never a value, a
/// column or a filter.
pub const EXTRACT: &str = "sheet.extract";
pub const EXTRACT_UPDATE: &str = "sheet.extract_update";
pub const EXPLODE: &str = "sheet.explode";
/// A workspace admin changed the sheets limits (`resource_type` `workspace`).
pub const SETTINGS_UPDATE: &str = "sheet.settings_update";
/// A tab got the edit lease (S5 spec §11.3): `detail` carries `via` (`free`, `expired`,
/// `take_over`, `request`, `idle_request`, `own_tab`) and `from_user` when it came from
/// someone; never the lease id.
pub const EDIT_START: &str = "sheet.edit_start";
/// A take over of the edit lease (§4.4); `from_user` is the holder it comes from.
pub const EDIT_TAKE_OVER: &str = "sheet.edit_take_over";

/// Comment events (S5 spec §11.3). `detail` holds `thread`, `comment`, `kind`, a count of
/// `mentions` and, for a delete, `own`: never the text, a cell address or a mentioned person.
pub const COMMENT_CREATE: &str = "sheet.comment_create";
pub const COMMENT_UPDATE: &str = "sheet.comment_update";
pub const COMMENT_DELETE: &str = "sheet.comment_delete";
pub const COMMENT_RESOLVE: &str = "sheet.comment_resolve";
pub const COMMENT_REOPEN: &str = "sheet.comment_reopen";
/// The row key of a connected table was chosen (S5 B8): `detail` holds `object` and the count of
/// `columns`, never a column name or a value.
pub const ROW_KEY: &str = "sheet.row_key";

/// Emit one sheets mutation event. `extra` may add keys (never overriding `version`).
pub fn emit(
    sink: &AuditSink,
    ctx: &WorkspaceContext,
    action: &str,
    workbook_id: Uuid,
    version: i64,
    extra: Value,
) {
    let mut detail = json!({ "version": version });
    if let (Value::Object(extra), Some(detail_obj)) = (extra, detail.as_object_mut()) {
        for (k, v) in extra {
            if k != "version" {
                detail_obj.insert(k, v);
            }
        }
    }
    sink.emit(mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        RESOURCE_TYPE,
        Some(workbook_id.to_string()),
        detail,
    ));
}

/// Emit the audit event of a settings change: `detail.before` and `detail.after`
/// hold the effective limits, so the change is reviewable without a diff of rows.
pub fn emit_settings(sink: &AuditSink, ctx: &WorkspaceContext, before: Value, after: Value) {
    sink.emit(mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        SETTINGS_UPDATE,
        "workspace",
        Some(ctx.workspace_id.0.to_string()),
        json!({ "before": before, "after": after }),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_match_spec_events() {
        assert_eq!(
            [
                CREATE,
                UPDATE,
                DUPLICATE,
                TRASH,
                RESTORE,
                DELETE,
                VERSION_RESTORE,
                OPEN,
                REFRESH,
                PASTE
            ],
            [
                "sheet.create",
                "sheet.update",
                "sheet.duplicate",
                "sheet.trash",
                "sheet.restore",
                "sheet.delete",
                "sheet.version_restore",
                "sheet.open",
                "sheet.refresh",
                "sheet.paste",
            ]
        );
    }
}
