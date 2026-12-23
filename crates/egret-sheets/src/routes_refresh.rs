//! S4 refresh routes: a workbook's refresh policy, "Update for everyone" / "Run now", and
//! the admin list of schedules (spec 2026-12-23-r5-sheets-s4-design.md §4, §7.1).
//!
//! B1 froze the contract: every handler answers `501 not_implemented`. B3 builds the
//! policy and the run, B11 the schedules list, each in its own function here.

use axum::extract::Path;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::dto::{RefreshPolicy, RefreshPolicyUpdate, RefreshStatus, SheetSchedules};
use crate::routes_workbook::{domain, SheetsHttpError, SheetsResult};

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/refresh",
    summary = "Get a workbook's refresh policy",
    description = "The refresh mode, schedule, current refresh point and last run. Readers see it too, for the status bar and the failure banner.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "The refresh policy", body = RefreshPolicy),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_refresh(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<RefreshPolicy>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}/refresh",
    summary = "Change a workbook's refresh mode or schedule",
    description = "Needs write on the workbook. Only the owner sets or changes a schedule; a workspace admin may only pause it (`enabled: false`). Switching to `scheduled` or `manual` takes a refresh point at once; switching to `on_open` removes the point and the schedule.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = RefreshPolicyUpdate,
    responses(
        (status = 200, description = "The refresh policy as stored", body = RefreshPolicy),
        (status = 400, description = "`invalid_input`: a schedule that does not fit its cadence, an unknown time zone, or `scheduled` without a schedule", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access; `not_owner`: only the owner of this workbook can change its schedule; `schedules_blocked`: a workspace admin has turned off refresh schedules", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn put_refresh(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    Json(_req): Json<RefreshPolicyUpdate>,
) -> SheetsResult<Json<RefreshPolicy>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/refresh/run",
    summary = "Update the workbook's data for everyone",
    description = "Needs write on the workbook. Validates every data tab as the caller (the owner's run is `run_now`, anyone else's `update`) and, when all pass, moves the shared refresh point. Runs inline, at most 60 seconds per tab.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "The run's result; a failed run keeps the old point and lists each failed tab's reason", body = RefreshStatus),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 409, description = "`refresh_running`: a refresh of this workbook is already running", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn run_refresh(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<RefreshStatus>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/schedules",
    summary = "List the workspace's workbook schedules",
    description = "For workspace admins (`sheet:manage`): every scheduled workbook with its owner, next run and last status, including paused ones.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
    ),
    responses(
        (status = 200, description = "Scheduled workbooks", body = SheetSchedules),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing `sheet:manage`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_schedules(
    WsContext(_ctx): WsContext,
    Path(_workspace): Path<String>,
) -> SheetsResult<Json<SheetSchedules>> {
    Err(domain(SheetsHttpError::NotImplemented))
}
