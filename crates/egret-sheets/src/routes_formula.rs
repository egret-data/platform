//! S2 formula routes: the published function list and the formula check (spec §7.1).
//! Frozen by B1; the handlers answer `501 not_implemented` until B5 wires them.

use axum::extract::{Path, State};
use axum::Json;
use egret_core::http::{ApiError, ErrorBody};
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::dto::{FormulaCheckRequest, FormulaCheckResponse, FunctionList};
use crate::routes_workbook::{SheetsApiState, SheetsHttpError, SheetsResult};

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/functions",
    summary = "List the published formula functions",
    tag = "sheets",
    params(("ws" = String, Path, description = "Workspace id or slug")),
    responses(
        (status = 200, description = "Every published function with its syntax and the paths it runs on", body = FunctionList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No `sheet:read` permission", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_functions(
    State(_st): State<SheetsApiState>,
    WsContext(_ctx): WsContext,
    Path(_workspace): Path<String>,
) -> SheetsResult<Json<FunctionList>> {
    Err(ApiError::Domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/formula/check",
    summary = "Check a formula without running it",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = FormulaCheckRequest,
    responses(
        (status = 200, description = "Whether the formula is valid, its kind and type, its references or the error span", body = FormulaCheckResponse),
        (status = 400, description = "Invalid request (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn check_formula(
    State(_st): State<SheetsApiState>,
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<FormulaCheckResponse>> {
    Err(ApiError::Domain(SheetsHttpError::NotImplemented))
}
