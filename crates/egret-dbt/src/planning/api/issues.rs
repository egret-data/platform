//! Issue routes of the planning API (spec 9.1 operations 2 to 5): create, get, update, delete.
//! T1b stubs: permissions are checked before the path or the body is read, then 501 until T2a
//! lands the handlers.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;

use crate::error::DbtResult;
use crate::planning::{need_read, need_write};
use crate::routes::DbtState;

use super::{body, not_yet, number};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route("/ws/{workspace}/dbt/plan/issues", post(create_issue))
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}",
            get(get_issue).patch(update_issue).delete(delete_issue),
        )
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/issues",
    summary = "Create an issue",
    description = "Creates an issue numbered `EG-<n>`; the title is the only required field. `status: \"done\"` creates a closed issue (as \"Add item\" in the Done column does). A sub-issue starts at level 1 below its parent; the parent keeps its status.",
    tag = "dbt",
    params(WorkspacePath),
    request_body = DbtPlanningCreateIssue,
    responses(
        (status = 201, description = "Created", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid body (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`plan_parent_cycle`, `plan_depth_limit`, `plan_children_limit` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_parent_not_found`, `plan_label_not_found`, `plan_milestone_not_found`, `plan_person_not_allowed`, `plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 issue writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw_body: Result<Json<DbtPlanningCreateIssue>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningIssueDetail>)> {
    need_write(&st, &ctx).await?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}",
    summary = "Get an issue",
    description = "The issue, its description, parent, children and viewer flags. Unknown, deleted and in another workspace are the same 404. `pull_requests` is `null` for a reader without `dbt:cr:read` (`pull_requests_count` stays); `branches` is empty and pull request events are left out.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid issue number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn get_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
) -> DbtResult<Json<DbtPlanningIssueDetail>> {
    need_read(&st, &ctx).await?;
    let _n = number(&n, "issue number")?;
    not_yet()
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}",
    summary = "Update an issue",
    description = "Fields that are absent stay unchanged; `type`, `parent` and `milestone` given as `null` are cleared. `assignees` and `labels` replace the whole set. `text_version` is required with `title` or `description`; an old one is 409 `plan_issue_stale` with `details.current`. `status: \"done\"` without `close_reason` closes as completed; a status other than done on a closed issue reopens it.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    request_body = DbtPlanningUpdateIssue,
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid body (`invalid_input`) or issue number", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_issue_stale` (`details.current` has title, description and version), `plan_parent_cycle`, `plan_depth_limit`, `plan_children_limit` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_parent_not_found`, `plan_label_not_found`, `plan_milestone_not_found`, `plan_person_not_allowed`, `plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 issue writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateIssue>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningIssueDetail>> {
    need_write(&st, &ctx).await?;
    let _n = number(&n, "issue number")?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}",
    summary = "Delete an issue",
    description = "Soft delete; the sub-issues become top issues, with an event on each. Only the creator or someone with `dbt:manage`. A deleted issue answers 404 on every route and its number is not used again.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid issue number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    let _n = number(&n, "issue number")?;
    not_yet()
}
