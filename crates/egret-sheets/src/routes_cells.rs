//! S2 sheet-tab cell routes: apply ops and read a range (spec §6.2, §6.3, §7.1).
//! Frozen by B1; the handlers answer `501 not_implemented` until B6 wires them.

use axum::extract::{Path, State};
use axum::Json;
use egret_core::http::{ApiError, ErrorBody};
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::dto::{ApplyOpsRequest, ApplyOpsResponse, ReadCellsRequest, ReadCellsResponse};
use crate::routes_workbook::{SheetsApiState, SheetsHttpError, SheetsResult};

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells",
    summary = "Apply edit ops to a sheet tab",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
        ("If-Match" = String, Header, description = "The workbook rev from the last ETag, quoted or bare"),
    ),
    request_body = ApplyOpsRequest,
    responses(
        (status = 200, description = "New rev and version, changed cells and the inverse ops", body = ApplyOpsResponse),
        (status = 400, description = "`invalid_input` (malformed body, more than 500 ops, unknown op named as `ops[i].op`); `invalid_op` (op `index` cannot apply: `reason`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 409, description = "`version_conflict`: the workbook changed since it was read", body = ErrorBody),
        (status = 413, description = "`sheet_too_large` (over the filled-cell limit of the workbook or 100,000 cells touched); `payload_too_large` (body over the limit)", body = ErrorBody),
        (status = 428, description = "`precondition_required`: If-Match is missing", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn apply_ops(
    State(_st): State<SheetsApiState>,
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _tab)): Path<(String, Uuid, String)>,
) -> SheetsResult<Json<ApplyOpsResponse>> {
    Err(ApiError::Domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells/read",
    summary = "Read computed cells of a sheet tab by range",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = ReadCellsRequest,
    responses(
        (status = 200, description = "Cells in the range, computed for the viewer", body = ReadCellsResponse),
        (status = 400, description = "Invalid range or session", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn read_cells(
    State(_st): State<SheetsApiState>,
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _tab)): Path<(String, Uuid, String)>,
) -> SheetsResult<Json<ReadCellsResponse>> {
    Err(ApiError::Domain(SheetsHttpError::NotImplemented))
}
