//! S4 export routes: start a CSV/XLSX export job, read its progress, download the file
//! once, cancel (spec 2026-12-23-r5-sheets-s4-design.md §6, §7.1).
//!
//! B1 froze the contract: every handler answers `501 not_implemented`. B9 builds the jobs,
//! the permission check and the download.

use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::dto::{ExportJob, ExportRequest};
use crate::routes_workbook::{domain, SheetsHttpError, SheetsResult};

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/export",
    summary = "Export a tab as CSV or XLSX",
    description = "Starts a job that writes the tab as the caller sees it (filters, sort, visible columns, masks), at the session's snapshot. Needs read on the workbook and `sheet:export`. Pivot and chart tabs export their flat result and offer no `selection`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = ExportRequest,
    responses(
        (status = 202, description = "The job, queued", body = ExportJob),
        (status = 400, description = "`invalid_input` (a selection on a pivot or chart tab, a range outside the tab) or `invalid_session`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or its source (`source_forbidden`), or `export_forbidden`: you can open this workbook but not download its data", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "The session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 429, description = "`too_many_exports`: 2 downloads are already in progress for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn start_export(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _tab)): Path<(String, Uuid, String)>,
    Json(_req): Json<ExportRequest>,
) -> SheetsResult<(StatusCode, Json<ExportJob>)> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/exports/{job}",
    summary = "Read an export job",
    description = "Only the job's creator sees it; anyone else gets 404, a workspace admin included.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("job" = Uuid, Path, description = "Export job id"),
    ),
    responses(
        (status = 200, description = "The job's state and progress; `export_timeout` arrives as the job's `error`", body = ExportJob),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such job for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_export(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _job)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<Json<ExportJob>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/exports/{job}/file",
    summary = "Download an export's file",
    description = "Streams the file once, then deletes it. Only the job's creator may download it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("job" = Uuid, Path, description = "Export job id"),
    ),
    responses(
        (status = 200, description = "The file, with a `Content-Disposition: attachment` header naming it",
            content(
                (String = "text/csv"),
                (Vec<u8> = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
            )),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such job for you", body = ErrorBody),
        (status = 409, description = "The job is not `done` yet", body = ErrorBody),
        (status = 410, description = "`export_gone`: this download has expired or was already used", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn download_export(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _job)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<Response> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/exports/{job}",
    summary = "Cancel an export",
    description = "Stops a running job (and its engine query) or deletes a finished job's file. Only the job's creator may cancel it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("job" = Uuid, Path, description = "Export job id"),
    ),
    responses(
        (status = 204, description = "Cancelled"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such job for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn cancel_export(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _job)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<StatusCode> {
    Err(domain(SheetsHttpError::NotImplemented))
}
