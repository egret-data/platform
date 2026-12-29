//! Link routes of the planning API (spec 9.1 operations 21 to 23).
//! T1b stubs: permissions are checked before the path is read, then 501 until T3b lands the
//! handlers.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;

use crate::error::DbtResult;
use crate::planning::{need_cr_read, need_link};
use crate::routes::DbtState;

use super::{not_yet, number, uuid};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}/pull-requests/{project}/{cr}",
            axum::routing::put(link_pull_request).delete(unlink_pull_request),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{cr}/issues",
            get(issues_of_pull_request),
        )
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/pull-requests/{project}/{cr}",
    summary = "Link a pull request to an issue",
    description = "Links a pull request of a dbt project of this workspace to an issue; merging the pull request into its default branch then closes the issue. Needs `dbt:plan:write` and `dbt:cr:read`. A link made by a keyword in the description stays and cannot be removed here.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
        ("project" = Uuid, Path, description = "dbt project id"),
        ("cr" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid issue number, project id or pull request number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:write or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue or pull request in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_limit_reached` (10 pull requests per issue)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn link_pull_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n, project, cr)): Path<(String, String, String, String)>,
) -> DbtResult<Json<DbtPlanningIssueDetail>> {
    need_link(&st, &ctx).await?;
    let _n = number(&n, "issue number")?;
    let _project = uuid(&project, "project id")?;
    let _cr = number(&cr, "pull request number")?;
    not_yet()
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/pull-requests/{project}/{cr}",
    summary = "Unlink a pull request from an issue",
    description = "Removes a link made by a person or a branch. A link that the description makes is 409 `plan_link_from_description` and changes nothing; edit the description instead.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
        ("project" = Uuid, Path, description = "dbt project id"),
        ("cr" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 204, description = "Unlinked"),
        (status = 400, description = "Invalid issue number, project id or pull request number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:write or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue, pull request or link in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_link_from_description`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn unlink_pull_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n, project, cr)): Path<(String, String, String, String)>,
) -> DbtResult<StatusCode> {
    need_link(&st, &ctx).await?;
    let _n = number(&n, "issue number")?;
    let _project = uuid(&project, "project id")?;
    let _cr = number(&cr, "pull request number")?;
    not_yet()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{cr}/issues",
    summary = "List the issues a pull request links",
    description = "The issues linked to a pull request of this dbt project, each with whether its link comes from the description (which cannot be unticked). `can_edit` says whether the caller may link or unlink from here. Needs `dbt:plan:read` and `dbt:cr:read`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "dbt project id"),
        ("cr" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueLinkList),
        (status = 400, description = "Invalid project id or pull request number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such pull request in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn issues_of_pull_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, cr)): Path<(String, String, String)>,
) -> DbtResult<Json<DbtPlanningIssueLinkList>> {
    need_cr_read(&st, &ctx).await?;
    let _project = uuid(&id, "project id")?;
    let _cr = number(&cr, "pull request number")?;
    not_yet()
}
