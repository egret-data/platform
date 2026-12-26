//! `POST …/cells/format-view` (G7b): the colours of a sheet's rules for one viewer. B2 fixes the
//! contract; B4 builds it.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::dto::{FormatViewRequest, FormatViewResponse};
use crate::routes_workbook::{
    domain, readable_workbook, SheetsApiState, SheetsHttpError, SheetsResult,
};

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells/format-view",
    summary = "Colours of a sheet tab's rules for the visible cells",
    description = "What the conditional formatting rules set on the cells of the range, worked out from the caller's own values, so two people may see different colours. Ask only when the sheet has rules, and again after an edit. A rule that cannot run for the caller is in `skipped` and colours nothing; the values are never affected. Not built yet: `501 not_implemented`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = FormatViewRequest,
    responses(
        (status = 200, description = "Matched cells and what the rules set on them", body = FormatViewResponse),
        (status = 400, description = "Invalid range or more than 5,000 cells (`invalid_input`), a data tab (`invalid_input`) or an invalid session (`invalid_session`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook; `session_forbidden` (the session belongs to another user)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "Session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); calculation took too long (`sheet_eval_timeout`)", body = ErrorBody),
    ),
)]
pub(crate) async fn format_view(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, _tab)): Path<(String, Uuid, String)>,
    _body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<FormatViewResponse>> {
    readable_workbook(&st, &ctx, id).await?;
    Err(domain(SheetsHttpError::NotImplemented))
}
