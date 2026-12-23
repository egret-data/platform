//! S4 import routes: upload an XLSX/CSV file, preview it with detected types, commit it as
//! a new sheet tab, or drop it (spec 2026-12-23-r5-sheets-s4-design.md §5, §7.1).
//!
//! B1 froze the contract: every handler answers `501 not_implemented`. B6 builds them on
//! B5's parser.
//!
//! The upload route carries its own body limit ([`crate::routes::IMPORT_BODY_LIMIT_BYTES`])
//! instead of the 1 MiB document cap. The stub reads the whole body so that limit is what
//! answers an oversized upload, exactly as the real handler will.

use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::dto::{ImportCommit, ImportPreview, ImportPreviewQuery, ImportResult, ImportUpload};
use crate::routes_workbook::{domain, SheetsHttpError, SheetsResult};

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports",
    summary = "Upload a file to import",
    description = "Needs write on the workbook and `sheet:write`. The file is recognised by its content, not its name. Values only: formulas arrive as their last values and text starting with `=` stays text. Nothing is added to the workbook until the commit.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body(content = ImportUpload, content_type = "multipart/form-data", description = "One `file` part: an `.xlsx`, `.csv` or `.tsv` file of at most `import_max_mb` (default 100 MB)."),
    responses(
        (status = 201, description = "The upload, parsed, with a preview of its first rows and detected column types", body = ImportPreview),
        (status = 400, description = "`invalid_input`: no `file` part", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 413, description = "`import_too_large`: the file is over the workspace's `import_max_mb`", body = ErrorBody),
        (status = 415, description = "`import_format`: not an XLSX, CSV or TSV file", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn upload_import(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
    _body: Bytes,
) -> SheetsResult<(StatusCode, Json<ImportPreview>)> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports/{import}",
    summary = "Preview an upload again",
    description = "Re-reads the upload with another worksheet, encoding or delimiter. Only the uploader sees it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("import" = Uuid, Path, description = "Upload id"),
        ImportPreviewQuery,
    ),
    responses(
        (status = 200, description = "The preview", body = ImportPreview),
        (status = 400, description = "`invalid_input`: no such worksheet, encoding or delimiter", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such upload for you", body = ErrorBody),
        (status = 410, description = "`import_expired`: this upload has expired", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_import(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _import)): Path<(String, Uuid, Uuid)>,
    Query(_query): Query<ImportPreviewQuery>,
) -> SheetsResult<Json<ImportPreview>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports/{import}/commit",
    summary = "Turn an upload into a new sheet tab",
    description = "Converts the upload with the confirmed column types and returns the new sheet tab. Not saved: the client adds it with the workbook PUT. Needs write on the workbook; only the uploader may commit.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("import" = Uuid, Path, description = "Upload id"),
    ),
    request_body = ImportCommit,
    responses(
        (status = 200, description = "The new sheet tab and what was converted", body = ImportResult),
        (status = 400, description = "`invalid_input`, or `import_too_many_cells`: the sheet would be over the workbook's cell limit", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook", body = ErrorBody),
        (status = 404, description = "No such upload for you", body = ErrorBody),
        (status = 410, description = "`import_expired`: this upload has expired", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn commit_import(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _import)): Path<(String, Uuid, Uuid)>,
    Json(_req): Json<ImportCommit>,
) -> SheetsResult<Json<ImportResult>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports/{import}",
    summary = "Drop an upload",
    description = "Deletes the uploaded file. Only the uploader may drop it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("import" = Uuid, Path, description = "Upload id"),
    ),
    responses(
        (status = 204, description = "Dropped"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such upload for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_import(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _import)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<StatusCode> {
    Err(domain(SheetsHttpError::NotImplemented))
}
