//! Co-editing: up to 20 people edit one workbook at the same time
//! (spec docs/en/specs/2026-12-24-r5-sheets-realtime-coedit.md).
//!
//! `sheets.coedit` turns it on per workspace. While it is off, the default, everything works as
//! with one editor at a time and nothing here has an effect.

pub(crate) mod commit;
pub mod dto;
pub mod lane;
pub(crate) mod log;
pub mod position;
pub(crate) mod presence;
pub mod routes;
pub mod steps;
pub mod sweep;
pub mod transform;
pub mod undo;

use egret_core::ids::WorkspaceId;

use crate::collab::dto::EditMode;
use crate::collab::lease::WriteGuard;
use crate::dto::{ApplyOpsRequest, CoeditSetting, ValidationError};
use crate::routes_workbook::{domain, SheetsHttpError, SheetsResult};
use crate::settings::{self, SheetsSettings};
use crate::sheet::SheetService;
use crate::SheetsApiState;

/// Whether this build can do it. Until then `sheets.coedit = on` is refused.
pub const READY: bool = false;
/// People who edit one workbook at the same time.
pub const MAX_EDITORS: u32 = 20;

pub const NOT_READY_MESSAGE: &str = "\"on\" is not available yet";
pub const NEEDS_SCHEMA_2_MESSAGE: &str =
    "Editing together needs document schema 2 (sheets.doc_schema)";

/// How the workbooks of a workspace with these `settings` are edited. Only a schema-2 document
/// has every change as an op, so a server that keeps documents at schema 1 keeps the lease.
pub fn mode(settings: &SheetsSettings, ready: bool, doc_schema: u32) -> EditMode {
    if ready && doc_schema >= 2 && settings.coedit == CoeditSetting::On {
        EditMode::Coedit
    } else {
        EditMode::Lease
    }
}

/// [`mode`] of a workspace as stored now. Reads nothing when the server cannot co-edit.
pub(crate) async fn mode_of(st: &SheetsApiState, ws: WorkspaceId) -> egret_core::Result<EditMode> {
    let (ready, doc_schema) = (st.sheets.coedit_ready, st.sheets.doc_schema);
    if !ready || !st.sheets.objects_enabled() {
        return Ok(EditMode::Lease);
    }
    Ok(mode(&settings::load(&st.db, ws).await?, ready, doc_schema))
}

/// Why `sheets.coedit = on` cannot be stored on this server.
pub(crate) fn can_turn_on(server: &SheetService) -> Result<(), ValidationError> {
    let why = match () {
        () if !server.objects_enabled() => NEEDS_SCHEMA_2_MESSAGE,
        () if !server.coedit_ready => NOT_READY_MESSAGE,
        () => return Ok(()),
    };
    Err(ValidationError::new("coedit", why))
}

/// Checks what a write says about its base (`base_rev`, `client`, `undo`) and whether this server
/// can take it. `if_match` is the request's `If-Match`, if it has one; `head` the workbook's rev.
///
/// `Ok` means: write it as with one editor at a time. A `base_rev` changes nothing there, because
/// that write is only made when nothing has changed since its `If-Match`.
pub(crate) async fn check_base(
    st: &SheetsApiState,
    ws: WorkspaceId,
    req: &ApplyOpsRequest,
    guard: &WriteGuard,
    if_match: Option<i64>,
    head: i64,
) -> SheetsResult<()> {
    let Some(base) = req.base_rev else {
        return Ok(());
    };
    if guard.write_id.is_none() {
        let why = "X-Egret-Sheet-Write is required with base_rev";
        return Err(ValidationError::new("X-Egret-Sheet-Write", why).into());
    }
    if if_match.is_some_and(|rev| rev != base) {
        return Err(ValidationError::new("base_rev", "base_rev and If-Match differ").into());
    }
    if base > head {
        let why = "base_rev is newer than the workbook";
        return Err(ValidationError::new("base_rev", why).into());
    }
    match (mode_of(st, ws).await?, if_match) {
        // `commit` takes these writes. Only a setting turned on during the request leads here.
        (EditMode::Coedit, _) => Err(domain(SheetsHttpError::VersionConflict {
            current_rev: head,
            applied: false,
        })),
        (EditMode::Lease, None) => Err(domain(SheetsHttpError::CoeditOff)),
        (EditMode::Lease, Some(_)) => Ok(()),
    }
}
