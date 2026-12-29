//! Co-editing routes: `presence`, where a person is in a workbook that is edited together.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use egret_core::http::ErrorBody;
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::coedit::dto::PresenceRequest;
use crate::coedit::presence;
use crate::collab::dto::EditMode;
use crate::dto::{CellRange, ValidationError};
use crate::routes_workbook::{domain, read_json, readable_workbook, SheetsHttpError, SheetsResult};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::SheetsApiState;

/// A selection may be whole rows, whole columns or the whole sheet.
fn check_selection(r: &CellRange) -> Result<(), ValidationError> {
    if r.r1 < r.r0 || r.c1 < r.c0 {
        let why = "range must have r0 <= r1 and c0 <= c1";
        return Err(ValidationError::new("sel", why));
    }
    if r.r1 >= MAX_ROWS || r.c1 >= MAX_COLS {
        return Err(ValidationError::new("sel", "range is outside the sheet"));
    }
    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/presence",
    summary = "Say where you are in a workbook",
    description = "Only where the workbook is edited together (`EditState.mode` is `coedit`). The others get it as the stream event `presence`; it is not stored. A tab that sends nothing for 30 seconds is gone. Never retry it: the next one replaces it. Needs read.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body(content = PresenceRequest, example = json!({
        "client": "77d1e0a4-3c52-4b8e-9f06-5a7b1c2d3e4f", "tab": "s1",
        "sel": { "r0": 6, "c0": 1, "r1": 6, "c1": 1 }, "editing": true })),
    responses(
        (status = 204, description = "Taken"),
        (status = 400, description = "`invalid_input`: `details.field` names it, such as a `tab` that is not there or a `sel` outside the sheet", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 409, description = "`coedit_off`: one person edits at a time here", body = ErrorBody,
         example = json!({ "error": "Editing together is off. Reload the page to continue.", "code": "coedit_off", "details": {} })),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn send_presence(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<StatusCode> {
    let wb = readable_workbook(&st, &ctx, id).await?;
    let req: PresenceRequest = serde_path_to_error::deserialize(read_json(body)?).map_err(|e| {
        let path = e.path().to_string();
        let field = if path == "." { "body".into() } else { path };
        ValidationError::new(field, e.inner().to_string())
    })?;
    if crate::coedit::mode_of(&st, ctx.workspace_id).await? == EditMode::Lease {
        return Err(domain(SheetsHttpError::CoeditOff));
    }
    if req.client.is_nil() {
        return Err(ValidationError::new("client", "client must not be the nil UUID").into());
    }
    if !wb.doc.tabs.iter().any(|t| t.key == req.tab) {
        return Err(ValidationError::new("tab", "no such sheet in this workbook").into());
    }
    if let Some(sel) = &req.sel {
        check_selection(sel)?;
    }
    let (client, user) = (req.client, ctx.principal.user_id.0);
    // A client that is someone else's, or too fast, is not told it: there is nothing to retry.
    if st.hub.admit_presence(wb.id, client, user) {
        let event = presence::event(&st, &ctx, &wb, req).await?;
        st.hub.publish_presence(wb.id, user, event).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
