//! Label routes of the planning API (spec 9.1 operations 12 to 15).
//! T1b stubs: permissions are checked before the path or the body is read, then 501 until T2c
//! lands the handlers.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;

use crate::error::DbtResult;
use crate::planning::{need_read, need_write};
use crate::routes::DbtState;

use super::{body, not_yet, uuid};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/labels",
            get(list_labels).post(create_label),
        )
        .route(
            "/ws/{workspace}/dbt/plan/labels/{label}",
            axum::routing::patch(update_label).delete(delete_label),
        )
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/labels",
    summary = "List labels",
    description = "Labels of the workspace, by name.",
    tag = "dbt",
    params(WorkspacePath),
    responses(
        (status = 200, description = "OK", body = DbtPlanningLabelList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_labels(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
) -> DbtResult<Json<DbtPlanningLabelList>> {
    need_read(&st, &ctx).await?;
    not_yet()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/labels",
    summary = "Create a label",
    description = "A label name of 1 to 50 characters, unique in the workspace (any case); the default colour is `gray`. Hidden characters anywhere in the name are refused. At most 200 labels per workspace.",
    tag = "dbt",
    params(WorkspacePath),
    request_body = DbtPlanningCreateLabel,
    responses(
        (status = 201, description = "Created", body = DbtPlanningLabel),
        (status = 400, description = "Invalid body (`invalid_input`), including an unknown colour", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`plan_label_exists` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_label(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw_body: Result<Json<DbtPlanningCreateLabel>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningLabel>)> {
    need_write(&st, &ctx).await?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/labels/{label}",
    summary = "Edit a label",
    description = "Renames or recolours a label; a name equal to another label's in any case is 409 `plan_label_exists`, its own name in another case passes.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("label" = Uuid, Path, description = "Label id"),
    ),
    request_body = DbtPlanningUpdateLabel,
    responses(
        (status = 200, description = "OK", body = DbtPlanningLabel),
        (status = 400, description = "Invalid body (`invalid_input`) or label id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such label in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_label_exists`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_label(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, label)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateLabel>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningLabel>> {
    need_write(&st, &ctx).await?;
    let _id = uuid(&label, "label id")?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/labels/{label}",
    summary = "Delete a label",
    description = "Removes the label from every issue, with an event on each.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("label" = Uuid, Path, description = "Label id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid label id (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such label in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_label(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, label)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    let _id = uuid(&label, "label id")?;
    not_yet()
}
