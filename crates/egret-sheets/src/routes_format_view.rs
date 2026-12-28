//! `POST …/cells/format-view` (G7b): the colours of a sheet's rules for one viewer. What a colour may tell
//! a viewer is in [`crate::sheet::cond_cells`].

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::Json;
use egret_core::http::ErrorBody;
use egret_core::WorkspaceContext;
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::cond_dto::FORMAT_VIEW_MAX_CELLS;
use crate::dto::{
    CellRange, FormatViewRequest, FormatViewResponse, SheetObject, SheetTab, TabKind,
    ValidationError, Workbook,
};
use crate::pivot_engine::{self, Placed, Wait, Want};
use crate::routes_cells::{check_session, moved_on, with_model, DATA_TAB};
use crate::routes_workbook::{
    find_tab, parse_body, readable_workbook, SheetsApiState, SheetsResult,
};
use crate::sheet::cache::CacheKey;
use crate::sheet::cond_cells::Around;
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::model::SheetModel;
use crate::sheet::objects::footprint;

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/cells/format-view",
    summary = "Colours of a sheet tab's rules for the visible cells",
    description = "What the conditional formatting rules set on the cells of the range, worked out from the caller's own values, so two people may see different colours. Ask only when the sheet has rules, and again after an edit. A rule that cannot run for the caller is in `skipped` and colours nothing; the values are never affected.",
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
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`); calculation took too long (`sheet_eval_timeout`)", body = ErrorBody),
    ),
)]
pub(crate) async fn format_view(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, tab)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<FormatViewResponse>> {
    let wb = readable_workbook(&st, &ctx, id).await?;
    let req: FormatViewRequest = parse_body(body)?;
    // A read that met a workbook which moved on runs once more on the fresh row.
    match format_view_on(&st, &ctx, &wb, &tab, &req).await {
        Err(e) if moved_on(&e) => {
            let wb = readable_workbook(&st, &ctx, id).await?;
            format_view_on(&st, &ctx, &wb, &tab, &req).await
        }
        done => done,
    }
}

fn check_area(r: &CellRange) -> Result<(), ValidationError> {
    if r.r1 < r.r0 || r.c1 < r.c0 {
        return Err(ValidationError::new(
            "range",
            "The range ends before it starts",
        ));
    }
    if r.r1 >= MAX_ROWS || r.c1 >= MAX_COLS {
        return Err(ValidationError::new(
            "range",
            "The range is outside the sheet",
        ));
    }
    let cells = u64::from(r.r1 - r.r0 + 1) * u64::from(r.c1 - r.c0 + 1);
    if cells > FORMAT_VIEW_MAX_CELLS {
        let most = format!("at most {FORMAT_VIEW_MAX_CELLS} cells per request (got {cells})");
        return Err(ValidationError::new("range", most));
    }
    Ok(())
}

/// The cells under the connected tables of sheet `t`.
pub(crate) fn under_tables(t: &SheetTab) -> Vec<CellRange> {
    let tables = t.objects.iter().filter_map(|o| match o {
        SheetObject::Table { .. } => footprint(o, (MAX_ROWS, MAX_COLS)),
        _ => None,
    });
    tables.collect()
}

/// What decides which rules of a sheet may run for the viewer `placed` is for.
pub(crate) fn around(tables: Vec<CellRange>, placed: &Placed) -> Around {
    let masked = placed
        .iter()
        .filter(|(_, p)| !p.view.masked_fields.is_empty());
    Around {
        tables,
        masked_pivots: masked.map(|(id, _)| id.clone()).collect(),
        ..Around::default()
    }
}

async fn format_view_on(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
    req: &FormatViewRequest,
) -> SheetsResult<Json<FormatViewResponse>> {
    let t = find_tab(&wb.doc, tab)?;
    let (pins, issued_at) = check_session(st, ctx, wb, tab, req.session.as_deref())?;
    if t.kind != TabKind::Sheet {
        return Err(ValidationError::new("tab", DATA_TAB).into());
    }
    check_area(&req.range)?;
    let tables = under_tables(&t);
    let pins = crate::lift_engine::read_pins(st, ctx, wb, pins).await?;
    let viewer = ctx.principal.user_id.0;
    let key = CacheKey::new(wb.id, wb.rev, viewer, req.session.as_deref(), &pins);
    // As `cells/read`: the colours belong to the values that read gives.
    let want = Want::new(tab, Wait::UpTo(pivot_engine::EDIT_WAIT));
    let pivots = pivot_engine::prepare(st, ctx, wb, want, &pins, issued_at).await?;
    let slow = st.sheets.cache.has_slow_rules(&key, tab);
    let (on, range) = (tab.to_string(), req.range);
    // Rule formulas give up before the request does, so the other rules still answer.
    let deadline = std::time::Instant::now() + st.sheets.limits.rule_timeout;
    let job = move |m: SheetModel, placed: Placed| {
        let mut around = around(tables, &placed);
        around.slow_formulas = slow;
        Ok(m.format_view(&on, range, &around, Some(deadline)))
    };
    let (model, painted) = with_model(st, ctx, wb, &key, &pins, issued_at, pivots, job).await?;
    if painted.out_of_time {
        st.sheets.cache.note_slow_rules(&key, tab);
    }
    if let Some(model) = model {
        st.sheets.cache.put(key, model);
    }
    Ok(Json(FormatViewResponse {
        rev: wb.rev,
        styles: painted.styles,
        cells: painted.cells,
        skipped: painted.skipped,
    }))
}
