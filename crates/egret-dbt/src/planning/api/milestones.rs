//! Milestone routes of the planning API (spec 9.1 operations 16 to 19).
//! T1b stubs: permissions are checked before the path, query or body is read, then 501 until
//! T2c lands the handlers.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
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

use super::{body, milestone_state, not_yet, uuid};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/milestones",
            get(list_milestones).post(create_milestone),
        )
        .route(
            "/ws/{workspace}/dbt/plan/milestones/{milestone}",
            axum::routing::patch(update_milestone).delete(delete_milestone),
        )
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/milestones",
    summary = "List milestones",
    description = "Ordered by due date, those without one last, then by title. `state` is `open` (default), `closed` or `all`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("state" = Option<DbtPlanningMilestoneState>, Query, description = "open (default), closed or all"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningMilestoneList),
        (status = 400, description = "`invalid_input` (state)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_milestones(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningMilestoneList>> {
    need_read(&st, &ctx).await?;
    let _state = milestone_state(raw.0)?;
    not_yet()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/milestones",
    summary = "Create a milestone",
    description = "A title of 1 to 100 characters, unique in the workspace (any case). A due date in the past passes. At most 200 milestones per workspace.",
    tag = "dbt",
    params(WorkspacePath),
    request_body = DbtPlanningCreateMilestone,
    responses(
        (status = 201, description = "Created", body = DbtPlanningMilestone),
        (status = 400, description = "Invalid body (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`plan_milestone_exists` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_milestone(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw_body: Result<Json<DbtPlanningCreateMilestone>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningMilestone>)> {
    need_write(&st, &ctx).await?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/milestones/{milestone}",
    summary = "Edit a milestone",
    description = "Fields that are absent stay unchanged; `due_date: null` clears it. Closing a milestone keeps its issues and takes it out of the picker.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("milestone" = Uuid, Path, description = "Milestone id"),
    ),
    request_body = DbtPlanningUpdateMilestone,
    responses(
        (status = 200, description = "OK", body = DbtPlanningMilestone),
        (status = 400, description = "Invalid body (`invalid_input`) or milestone id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such milestone in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_milestone_exists`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_milestone(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, milestone)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateMilestone>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningMilestone>> {
    need_write(&st, &ctx).await?;
    let _id = uuid(&milestone, "milestone id")?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/milestones/{milestone}",
    summary = "Delete a milestone",
    description = "Its issues stay, without a milestone, with an event on each.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("milestone" = Uuid, Path, description = "Milestone id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid milestone id (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such milestone in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_milestone(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, milestone)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    let _id = uuid(&milestone, "milestone id")?;
    not_yet()
}
