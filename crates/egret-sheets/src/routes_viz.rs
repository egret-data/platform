//! S3 viz routes: run a pivot or chart tab, drill through a pivot cell, and list the
//! dashboards that hold a workbook's charts (spec 2026-12-23-r5-sheets-s3-design.md §7.1).
//!
//! B1 froze the contract: every handler answered `501 not_implemented`. B3 built the run
//! (`viz::run`); B6 builds the drill-through and B8 the dashboards list, each in its own function here.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::http::ErrorBody;
use egret_query_api::Engine;
use egret_workspace::context::WsContext;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::dto::{
    ColumnMeta, PivotsRunRequest, PivotsRunResponse, TabKind, ValidationError, VizDrillRequest,
    VizDrillResponse, VizRunRequest, VizRunResponse, VizSource, WorkbookDashboard,
    WorkbookDashboards,
};
use crate::routes_workbook::{
    calc_lookups, calc_plan, data_source, describe, domain, find_tab, parse_body, read_json,
    readable_workbook, session_error, source_error, LookupPins, SheetsApiState, SheetsHttpError,
    SheetsResult,
};
use crate::viz::drill::{drill_tab, DrillError, AUDIT_DRILL};
use crate::viz::run::viz_http;
use crate::viz::{Labels, VizError};
use crate::{audit, calc, settings, source};
use egret_core::authz::{AuthTarget, ObjectRef, Resource};

/// The dashboard read action (`egret-bi`'s `dashboard:read`).
const DASHBOARD_READ: &str = "dashboard:read";
/// Dashboard read probes of one dashboards list in flight at once.
const DASHBOARD_PROBES: usize = 8;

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
        (status = 403, description = "No read access to the workbook or its source, or to the source of a pivot in a chart's range (`source_forbidden`), or the session belongs to another user (`session_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 409, description = "The range of a chart holds a pivot that is pending, blocked, failed or without a result (`pivot_unavailable`); the message is the pivot's own, `details.pivot` its `id`, `state` and `code`", body = ErrorBody),
        (status = 410, description = "The session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 422, description = "The engine refused the run for a resource limit: memory, CPU, scanned bytes or time (`viz_too_heavy`); remove a count distinct or add a filter", body = ErrorBody),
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
    crate::viz::run::run_viz(&st, &ctx, id, &tab, req, &limits)
        .await
        .map(Json)
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/viz/drill",
    summary = "Drill through a pivot cell",
    description = "The cell is given by its keys (`cell`) or by its place in the pivot's output (`at`): exactly one of them. `session` is one of the tab that shows the cell: the source table's with `cell`, the sheet's with `at`. Returns a new, unsaved data tab holding the rows behind the cell: the pivot's filters plus one filter per key (`eq`, `is_null` for a blank key, a date range for a date-grouped key). The client saves it with the workbook PUT.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Key of a pivot tab"),
    ),
    request_body = VizDrillRequest,
    responses(
        (status = 200, description = "The drill-through data tab, not saved. On a schema-2 document it is a `sheet` tab holding one filled table object instead of a `data` tab", body = VizDrillResponse),
        (status = 400, description = "`viz_field_missing`, `viz_source_missing`, `invalid_session` or `invalid_input` (a key that is not a row or column field; both or neither of `cell` and `at`, or an `at` that is a heading, a label or outside the pivot, on the field `at`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or its source (`source_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 409, description = "With `at`: `version_conflict` (`details.current_version`), the workbook is no longer at `rev`: read the cells again; or the pivot is pending, blocked, failed or without a result (`pivot_unavailable`); the message is the pivot's own, `details.pivot` its `id`, `state` and `code`", body = ErrorBody),
        (status = 410, description = "The session expired (`session_expired`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); with `at`, calculation took too long (`sheet_eval_timeout`)", body = ErrorBody),
    ),
)]
pub(crate) async fn drill_viz(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Response> {
    let req: VizDrillRequest = serde_json::from_value(read_json(body)?)
        .map_err(|e| ValidationError::new("body", e.to_string()))?;
    // Read access first: a non-reader learns nothing about the doc or the session.
    let mut wb = readable_workbook(&st, &ctx, id).await?;
    let at = match (&req.cell, &req.at) {
        (Some(_), None) => None,
        (None, Some(at)) => Some(*at),
        _ => return Err(ValidationError::new("at", "give exactly one of cell and at").into()),
    };
    if find_tab(&wb.doc, &tab_key)?.kind != TabKind::Pivot {
        return Err(drill_http(DrillError::NotAPivot, &[], ""));
    }
    let by_place = match at {
        None => None,
        Some(at) => {
            use crate::routes_cells::{moved_on, pivot_cell_keys};
            // The place was read on a screen of `rev`.
            let same = |wb: &crate::dto::Workbook| match req.rev {
                Some(rev) if rev != wb.rev => Err(domain(SheetsHttpError::VersionConflict {
                    current_rev: wb.rev,
                    applied: false,
                })),
                _ => Ok(()),
            };
            let first = match same(&wb) {
                Ok(()) => pivot_cell_keys(&st, &ctx, &wb, &tab_key, &req.session, at).await,
                Err(e) => Err(e),
            };
            Some(match first {
                // As `run_pivots`: once more on the fresh row when the workbook moved on.
                Err(e) if moved_on(&e) => {
                    wb = readable_workbook(&st, &ctx, id).await?;
                    same(&wb)?;
                    pivot_cell_keys(&st, &ctx, &wb, &tab_key, &req.session, at).await?
                }
                done => done?,
            })
        }
    };
    let pivot = find_tab(&wb.doc, &tab_key)?;
    let pivot = &*pivot;
    let source_key = match pivot.viz.as_ref().map(|v| &v.source) {
        Some(VizSource::Tab(k)) if pivot.kind == TabKind::Pivot => k.clone(),
        _ if pivot.kind != TabKind::Pivot => {
            return Err(drill_http(DrillError::NotAPivot, &[], ""))
        }
        _ => return Err(drill_http(DrillError::SourceMissing, &[], "")),
    };
    let Some(source_tab) =
        crate::doc::resolve_source(&wb.doc, &source_key).map(|s| s.to_data_tab())
    else {
        return Err(drill_http(DrillError::SourceMissing, &[], ""));
    };
    let source_tab = &source_tab;
    let (cell, pins, opened_at) = match by_place {
        Some(keys) => keys,
        None => {
            // A pivot tab reads its data tab with that tab's session (S3 §4.2), so the drill checks
            // it against the data tab, and a source, sort or filter edited since the open ends it.
            let claims = st
                .signer
                .validate(
                    &req.session,
                    wb.id,
                    &source_key,
                    ctx.principal.user_id.0,
                    chrono::Utc::now(),
                )
                .map_err(session_error)?;
            if !claims.matches_tab(source_tab) {
                return Err(domain(SheetsHttpError::SessionExpired));
            }
            let opened_at = claims.issued_at();
            (req.cell.unwrap_or_default(), claims.snaps, Some(opened_at))
        }
    };
    let src = source::resolve(&st.db, &*st.pdp, &ctx, data_source(source_tab)?)
        .await
        .map_err(source_error)?;
    if src.engine != Engine::Trino {
        return Err(domain(SheetsHttpError::UnsupportedEngine));
    }
    // The viewer's columns (types, labels, broken calculated columns); no rows are read.
    let engine_columns = describe(&st, &ctx, &src, &pins).await?;
    let lookups = if source_tab.calculated.is_empty() {
        Vec::new()
    } else {
        calc_lookups(
            &st,
            &ctx,
            &wb.doc,
            source_tab,
            false,
            LookupPins::Session(&pins),
        )
        .await
    };
    let plan = calc_plan(
        source_tab,
        &src,
        &pins,
        &engine_columns,
        &lookups,
        calc::now_for(opened_at, chrono::Utc::now()),
        limits.max_calc_columns,
    );
    let columns = plan.open_columns(source_tab, &[], &lookups);
    let tab = match drill_tab(&wb.doc, &tab_key, &cell, &columns, chrono_tz::UTC) {
        Ok(tab) => tab,
        Err(e) => return Err(drill_http(e, &columns, &source_tab.name)),
    };
    // Spec §7.3: the workbook, the tab and how many keys, never a value.
    audit::emit(
        &st.audit,
        &ctx,
        AUDIT_DRILL,
        wb.id,
        wb.version,
        json!({ "tab": tab_key, "fields": cell.len() }),
    );
    Ok(Json(VizDrillResponse { tab }).into_response())
}

/// A drill failure as a response: the viz errors go through the run's mapping ([`viz_http`]); the
/// rest are `invalid_input` with the drill's own fixed sentence (labels only, never a cell value).
fn drill_http(
    e: DrillError,
    columns: &[ColumnMeta],
    source_name: &str,
) -> egret_core::http::ApiError<SheetsHttpError> {
    let labels = Labels::new("pivot", source_name, columns);
    match e {
        DrillError::Viz(v) => viz_http(v, &labels),
        DrillError::SourceMissing => viz_http(VizError::SourceMissing, &labels),
        other => ValidationError::new("cell", other.message(columns, source_name)).into(),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/pivots/run",
    summary = "Compute the pivots of a sheet",
    description = "Runs the pivots the sheet needs on the engine as the viewer, so masks and row filters apply, places their output and recalculates the sheet. Each pivot's outcome is the `pivot` of its object header; one that fails never fails the call. Nothing evaluated is stored. A pivot over 50,000 cells, headers included, or with a cut result is not shown: `Too many cells; add a filter`. One that does not fit is `blocked` and overwrites nothing: `This pivot needs A1:F40, but B12 is not empty. Clear those cells or move the pivot.`, `This pivot needs A1:F40, which overlaps the table \"Orders\" (D1:H17). Move one of them.` `This pivot needs 812 columns; a sheet has 702. Add a filter or move a field to Rows.` or `This pivot needs 812 rows, but there is room for 2 from F99999 down. Move it up.`",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Key of a sheet tab: the sheet, not the pivot, because placing one pivot recalculates the whole sheet and can make room for another"),
    ),
    request_body = PivotsRunRequest,
    responses(
        (status = 200, description = "The sheet and its object headers after the run", body = PivotsRunResponse),
        (status = 400, description = "`invalid_input` (`tab` is not a sheet, or an id in `pivots` is not a pivot on it) or `invalid_session`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook, or the session belongs to another user (`session_forbidden`)", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "The session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); calculation took too long (`sheet_eval_timeout`)", body = ErrorBody),
    ),
)]
pub(crate) async fn run_pivots(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<PivotsRunResponse>> {
    // Read access first: a non-reader learns nothing about the workbook.
    let wb = readable_workbook(&st, &ctx, id).await?;
    let req: PivotsRunRequest = parse_body(body)?;
    // A run that met a workbook which moved on runs once more on the fresh row: what the engine
    // answered is in the viewer's cache by then.
    match crate::routes_cells::run_pivots_on(&st, &ctx, &wb, &tab_key, &req).await {
        Err(e) if crate::routes_cells::moved_on(&e) => {
            let wb = readable_workbook(&st, &ctx, id).await?;
            crate::routes_cells::run_pivots_on(&st, &ctx, &wb, &tab_key, &req).await
        }
        done => done,
    }
    .map(Json)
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_workbook_dashboards(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<WorkbookDashboards>> {
    // Read on the workbook first: a non-reader learns nothing about its dashboards.
    let wb = readable_workbook(&st, &ctx, id).await?;
    let rows = egret_bi::DashboardRepo::new(st.db.clone())
        .sheet_chart_usage(ctx.workspace_id.0, wb.id)
        .await
        .map_err(|e| egret_core::Error::Internal(anyhow::anyhow!("dashboard usage: {e}")))?;
    // The dashboard detail route's own decision, per dashboard (workspace grant, object grant,
    // Blocked). `probe`: a list filter records no denied decision per hidden row. The PDP has
    // no batch call, so at most [`DASHBOARD_PROBES`] run at once, in the list's order. An error
    // fails the request, never shows the row.
    let subject = ctx.principal.subject();
    let pdp = &st.pdp;
    use futures_util::{StreamExt, TryStreamExt};
    let decided: Vec<Option<WorkbookDashboard>> = futures_util::stream::iter(rows)
        .map(|row| {
            let subject = &subject;
            let obj = ObjectRef {
                kind: "dashboard".to_string(),
                id: row.dashboard_id,
                folder_id: row.folder_id,
                workspace_id: ctx.workspace_id,
            };
            async move {
                let allow = pdp
                    .probe(subject, DASHBOARD_READ, &Resource::Object(obj))
                    .await?
                    .allow;
                Ok::<_, egret_core::Error>(allow.then_some(WorkbookDashboard {
                    dashboard_id: row.dashboard_id,
                    name: row.name,
                    tab_keys: row.tab_keys,
                }))
            }
        })
        .buffered(DASHBOARD_PROBES)
        .try_collect()
        .await?;
    let items = decided.into_iter().flatten().collect();
    Ok(Json(WorkbookDashboards { items }))
}
