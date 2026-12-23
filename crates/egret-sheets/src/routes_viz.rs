//! S3 viz routes: run a pivot or chart tab, drill through a pivot cell, and list the
//! dashboards that hold a workbook's charts (spec 2026-12-23-r5-sheets-s3-design.md §7.1).
//!
//! B1 froze the contract: every handler answered `501 not_implemented`. B3 built the run
//! (`viz::run`); B6 builds the drill-through and B8 the dashboards list, each in its own function here.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::{Extension, Json};
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::dto::{
    VizDrillRequest, VizDrillResponse, VizRunRequest, VizRunResponse, WorkbookDashboards,
};
use crate::routes_workbook::{domain, parse_body, SheetsApiState, SheetsHttpError, SheetsResult};
use crate::settings;

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/viz/run",
    summary = "Run a pivot or chart tab",
    description = "Runs the tab's saved `viz`, or `draft` (an unsaved edit, validated the same way), on the engine as the viewer with the source tab's session pins. Nothing evaluated is stored.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Key of a pivot or chart tab"),
    ),
    request_body = VizRunRequest,
    responses(
        (status = 200, description = "Result rows; warnings `too_many_rows`, `calc_errors`, `masked`", body = VizRunResponse),
        (status = 400, description = "`viz_field_missing` (with `fields`), `viz_aggregate_not_allowed`, `viz_source_missing`, `unsupported_engine` (not a Trino connection), `invalid_session` or `invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or its source (`source_forbidden`), or the session belongs to another user (`session_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "The session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 429, description = "Too many pivots are calculating at once for this viewer (`too_many_runs`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "The engine took more than 60 seconds (`viz_timeout`), or sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn run_viz(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab)): Path<(String, Uuid, String)>,
    body: Result<Json<serde_json::Value>, JsonRejection>,
) -> SheetsResult<Json<VizRunResponse>> {
    let req: VizRunRequest = parse_body(body)?;
    crate::viz::run::run_viz(&st, &ctx, id, &tab, req, limits.max_calc_columns)
        .await
        .map(Json)
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/viz/drill",
    summary = "Drill through a pivot cell",
    description = "Returns a new, unsaved data tab holding the rows behind the cell: the pivot's filters plus one filter per key (`eq`, `is_null` for a blank key, a date range for a date-grouped key). The client saves it with the workbook PUT.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Key of a pivot tab"),
    ),
    request_body = VizDrillRequest,
    responses(
        (status = 200, description = "The drill-through data tab, not saved", body = VizDrillResponse),
        (status = 400, description = "`viz_field_missing`, `viz_source_missing`, `invalid_session` or `invalid_input` (a key that is not a row or column field)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or its source (`source_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "The session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn drill_viz(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id, _tab)): Path<(String, Uuid, String)>,
    Json(_req): Json<VizDrillRequest>,
) -> SheetsResult<Json<VizDrillResponse>> {
    Err(domain(SheetsHttpError::NotImplemented))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/dashboards",
    summary = "Dashboards that show this workbook's charts",
    description = "Only dashboards the caller may read. Used by the trash and tab-delete warnings.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "Dashboards with this workbook's chart tabs", body = WorkbookDashboards),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_workbook_dashboards(
    WsContext(_ctx): WsContext,
    Path((_workspace, _id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<WorkbookDashboards>> {
    Err(domain(SheetsHttpError::NotImplemented))
}
