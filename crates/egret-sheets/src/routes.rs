//! HTTP routes for Egret Sheets (`/api/v1/ws/{ws}/sheets…`).
//!
//! Contract task: every route is mounted and documented; the handlers answer `501
//! not_implemented` until the store, window and aggregation tasks fill them in.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};

use crate::dto::*;

/// Shared state for the sheets routes. Filled in as the store and query seams are wired.
#[derive(Clone, Default)]
pub struct SheetsApiState;

/// Failures the sheets API adds to the shared error taxonomy.
#[derive(Debug)]
pub enum SheetsHttpError {
    /// 501: the route is part of the frozen contract and not built yet.
    NotImplemented,
    /// 400: a DTO failed validation (`invalid_input`, naming the field).
    Validation(ValidationError),
}

impl From<ValidationError> for SheetsHttpError {
    fn from(v: ValidationError) -> Self {
        Self::Validation(v)
    }
}

impl IntoResponse for SheetsHttpError {
    fn into_response(self) -> Response {
        match self {
            Self::NotImplemented => (
                StatusCode::NOT_IMPLEMENTED,
                Json(ErrorBody {
                    error: "not implemented yet".into(),
                    code: Some("not_implemented".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::Validation(v) => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: format!("invalid input: {}", v.message),
                    code: Some(v.code().to_string()),
                    details: Some(serde_json::json!({ "field": v.field })),
                }),
            )
                .into_response(),
        }
    }
}

type SheetsResult<T> = Result<T, ApiError<SheetsHttpError>>;

fn not_implemented() -> ApiError<SheetsHttpError> {
    ApiError::Domain(SheetsHttpError::NotImplemented)
}

pub fn sheets_router() -> Router<SheetsApiState> {
    Router::new()
        .route(
            "/v1/ws/{ws}/sheets",
            get(list_workbooks).post(create_workbook),
        )
        .route(
            "/v1/ws/{ws}/sheets/{id}",
            get(get_workbook)
                .put(update_workbook)
                .delete(delete_workbook),
        )
        .route(
            "/v1/ws/{ws}/sheets/{id}/duplicate",
            post(duplicate_workbook),
        )
        .route("/v1/ws/{ws}/sheets/{id}/trash", post(trash_workbook))
        .route("/v1/ws/{ws}/sheets/{id}/restore", post(restore_workbook))
        .route("/v1/ws/{ws}/sheets/{id}/versions", get(list_versions))
        .route("/v1/ws/{ws}/sheets/{id}/versions/{v}", get(get_version))
        .route(
            "/v1/ws/{ws}/sheets/{id}/versions/{v}/restore",
            post(restore_version),
        )
        .route("/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open", post(open_tab))
        .route(
            "/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window",
            post(read_window),
        )
        .route(
            "/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window-build",
            delete(cancel_window_build),
        )
        .route("/v1/ws/{ws}/sheets/{id}/tabs/{tab}/count", post(count_rows))
        .route(
            "/v1/ws/{ws}/sheets/{id}/tabs/{tab}/summary",
            post(summarize_column),
        )
        .route("/v1/ws/{ws}/sheets/{id}/tabs/{tab}/edge", post(find_edge))
        .route(
            "/v1/ws/{ws}/sheets/{id}/tabs/{tab}/refresh",
            post(refresh_tab),
        )
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets",
    summary = "List workbooks",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("q" = Option<String>, Query, description = "Name search"),
        ("folder_id" = Option<Uuid>, Query, description = "Restrict to a folder"),
        ("trash" = Option<bool>, Query, description = "List the trash bin instead of live workbooks when true"),
    ),
    responses(
        (status = 200, description = "Workbooks the caller can read", body = WorkbookList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing sheet:read", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn list_workbooks() -> SheetsResult<Json<WorkbookList>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets",
    summary = "Create a workbook",
    tag = "sheets",
    params(("ws" = String, Path, description = "Workspace id or slug")),
    request_body = WorkbookCreate,
    responses(
        (status = 201, description = "Workbook created", body = Workbook),
        (status = 400, description = "Invalid name or workbook document", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing sheet:write", body = ErrorBody),
        (status = 404, description = "Folder not in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn create_workbook() -> SheetsResult<Json<Workbook>> {
    Err(not_implemented())
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}",
    summary = "Get a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "Workbook with its current document and version", body = Workbook,
         headers(("ETag" = String, description = "Quoted current version, e.g. \"3\""))),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn get_workbook() -> SheetsResult<Json<Workbook>> {
    Err(not_implemented())
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}",
    summary = "Update a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("If-Match" = String, Header, description = "Current workbook version, quoted or bare"),
    ),
    request_body = WorkbookUpdate,
    responses(
        (status = 200, description = "Saved as a new version", body = Workbook,
         headers(("ETag" = String, description = "Quoted new version"))),
        (status = 400, description = "Invalid name or workbook document", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 409, description = "Stale version (`version_conflict`)", body = ErrorBody),
        (status = 428, description = "If-Match is missing", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn update_workbook() -> SheetsResult<Json<Workbook>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/duplicate",
    summary = "Duplicate a workbook",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook to copy"),
    ),
    request_body = WorkbookDuplicate,
    responses(
        (status = 201, description = "Copy owned by the caller; shares are not copied", body = Workbook),
        (status = 400, description = "Invalid name", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook, or missing sheet:write", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn duplicate_workbook() -> SheetsResult<Json<Workbook>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/trash",
    summary = "Move a workbook to trash",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 204, description = "Workbook moved to the trash"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the owner, or missing sheet:manage", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn trash_workbook() -> SheetsResult<StatusCode> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/restore",
    summary = "Restore a workbook from trash",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 204, description = "Workbook restored from the trash"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the owner, or missing sheet:manage", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn restore_workbook() -> SheetsResult<StatusCode> {
    Err(not_implemented())
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}",
    summary = "Delete a workbook permanently",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 204, description = "Workbook permanently deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Not the owner, or missing sheet:manage", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 409, description = "Workbook is not in the trash", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn delete_workbook() -> SheetsResult<StatusCode> {
    Err(not_implemented())
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/versions",
    summary = "List workbook versions",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "Saved versions, newest first", body = VersionsResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn list_versions() -> SheetsResult<Json<VersionsResponse>> {
    Err(not_implemented())
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/versions/{v}",
    summary = "Get a workbook version",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("v" = i64, Path, description = "Version number"),
    ),
    responses(
        (status = 200, description = "The version with its document", body = VersionDetail),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or version", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn get_version() -> SheetsResult<Json<VersionDetail>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/versions/{v}/restore",
    summary = "Restore a workbook version",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("v" = i64, Path, description = "Version to restore as a new version"),
    ),
    responses(
        (status = 200, description = "Restored as a new version labelled \"Restored from v{v}\"", body = Workbook),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or version", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn restore_version() -> SheetsResult<Json<Workbook>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/open",
    summary = "Open a workbook data tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    responses(
        (status = 200, description = "Session pin, column metadata and data timestamp", body = OpenTabResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source (`source_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn open_tab() -> SheetsResult<Json<OpenTabResponse>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window",
    summary = "Read a window of rows",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = WindowRequest,
    responses(
        (status = 200, description = "Rows in the requested window", body = WindowResponse),
        (status = 202, description = "Index is being built; retry after Retry-After", body = WindowBuilding,
         headers(("Retry-After" = String, description = "Seconds until the next poll"))),
        (status = 400, description = "Invalid window request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn read_window() -> SheetsResult<Json<WindowResponse>> {
    Err(not_implemented())
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/window-build",
    summary = "Cancel a window build",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    responses(
        (status = 204, description = "Window build cancelled"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to this workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn cancel_window_build() -> SheetsResult<StatusCode> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/count",
    summary = "Count rows in a tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = CountRequest,
    responses(
        (status = 200, description = "Row count under the tab's filters", body = CountResponse),
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn count_rows() -> SheetsResult<Json<CountResponse>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/summary",
    summary = "Summarize a column selection",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = SummaryRequest,
    responses(
        (status = 200, description = "Aggregates as decimal strings; null for non-numeric values", body = SummaryResponse),
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn summarize_column() -> SheetsResult<Json<SummaryResponse>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/edge",
    summary = "Find the next edge row in a column",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = EdgeRequest,
    responses(
        (status = 200, description = "Row index of the next non-empty/empty boundary", body = EdgeResponse),
        (status = 400, description = "Invalid request or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn find_edge() -> SheetsResult<Json<EdgeResponse>> {
    Err(not_implemented())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/refresh",
    summary = "Refresh a workbook data tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    responses(
        (status = 200, description = "A new session pin and column metadata", body = OpenTabResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or source (`source_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
async fn refresh_tab() -> SheetsResult<Json<OpenTabResponse>> {
    Err(not_implemented())
}

/// OpenAPI fragment for `/api/v1/ws/{ws}/sheets…`.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_workbooks,
        create_workbook,
        get_workbook,
        update_workbook,
        duplicate_workbook,
        trash_workbook,
        restore_workbook,
        delete_workbook,
        list_versions,
        get_version,
        restore_version,
        open_tab,
        read_window,
        cancel_window_build,
        count_rows,
        summarize_column,
        find_edge,
        refresh_tab,
    ),
    components(schemas(
        WorkbookSummary,
        WorkbookList,
        Workbook,
        WorkbookCreate,
        WorkbookUpdate,
        WorkbookDuplicate,
        VersionSummary,
        VersionsResponse,
        VersionDetail,
        WorkbookDoc,
        SheetTab,
        TabKind,
        TabSource,
        TabColumn,
        ColumnFormat,
        FrozenConfig,
        SortSpec,
        SortDir,
        FilterSpec,
        FilterOp,
        ColumnType,
        ColumnMeta,
        OpenTabResponse,
        WindowRequest,
        WindowResponse,
        WindowBuilding,
        CountRequest,
        CountResponse,
        SummaryRequest,
        SummaryRows,
        RowsRange,
        SummaryAll,
        SummaryResponse,
        EdgeRequest,
        EdgeDir,
        EdgeResponse,
        Cell,
        ErrorBody,
    )),
    tags((name = "sheets", description = "Egret Sheets: workbooks, data tabs, windows, summaries and version history")),
)]
pub struct SheetsApi;
