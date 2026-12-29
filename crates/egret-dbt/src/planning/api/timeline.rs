//! Timeline, comment and people routes of the planning API (spec 9.1 operations 6 to 9 and
//! 20). T1b stubs: permissions are checked before the path, query or body is read, then 501
//! until T2a lands the handlers.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;

use crate::error::DbtResult;
use crate::planning::errors::PlanError;
use crate::planning::{need_read, need_write};
use crate::routes::DbtState;

use super::{body, limit, not_yet, number, parse_query, uuid, value};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}/timeline",
            get(issue_timeline),
        )
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}/comments",
            post(create_comment),
        )
        .route(
            "/ws/{workspace}/dbt/plan/comments/{comment}",
            axum::routing::patch(update_comment).delete(delete_comment),
        )
        .route("/ws/{workspace}/dbt/plan/people", get(list_people))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/timeline",
    summary = "List an issue's timeline",
    description = "Comments and events, oldest first. For a reader without `dbt:cr:read` the events naming a pull request or branch are left out and `closed` carries `reason` only. A deleted comment keeps its place without text; a deleted user shows as `actor: null`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
        ("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 25)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningTimelinePage),
        (status = 400, description = "`invalid_input` or `invalid_cursor`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn issue_timeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningTimelinePage>> {
    need_read(&st, &ctx).await?;
    let _n = number(&n, "issue number")?;
    let p = parse_query(raw);
    let _limit = limit(&p)?;
    let _cursor = value(&p, "cursor");
    not_yet()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/comments",
    summary = "Comment on an issue",
    description = "Adds a comment; at most 10,000 characters, at most 2,000 comments per issue and 30 comments a minute by this person. Allowed on a closed issue.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    request_body = DbtPlanningCreateComment,
    responses(
        (status = 201, description = "Created", body = DbtPlanningTimelineEntry),
        (status = 400, description = "Invalid body (`invalid_input`) or issue number", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_limit_reached` (2,000 comments on the issue)", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`) or `plan_person_not_allowed`", body = ErrorBody),
        (status = 429, description = "More than 30 comments a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningCreateComment>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningTimelineEntry>)> {
    need_write(&st, &ctx).await?;
    let _n = number(&n, "issue number")?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/comments/{comment}",
    summary = "Edit a comment",
    description = "Only the author may edit a comment; anyone else is 403 `plan_not_author`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    request_body = DbtPlanningUpdateComment,
    responses(
        (status = 200, description = "OK", body = DbtPlanningTimelineEntry),
        (status = 400, description = "Invalid body (`invalid_input`) or comment id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such comment in this workspace", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, comment)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateComment>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningTimelineEntry>> {
    need_write(&st, &ctx).await?;
    let _id = uuid(&comment, "comment id")?;
    let _req = body(raw_body)?;
    not_yet()
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/comments/{comment}",
    summary = "Delete a comment",
    description = "The author or someone with `dbt:manage`; anyone else is 403 `plan_not_author`. The comment keeps its place without text.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid comment id (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such comment in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, comment)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    let _id = uuid(&comment, "comment id")?;
    not_yet()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/people",
    summary = "Search people to assign or mention",
    description = "People who can read plans of the workspace: members through a group, not inactive or service accounts. A name matches everybody called that; at most 10 people. `q` is at most 100 characters. An equal display name gets a `hint`, never the email.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("q" = Option<String>, Query, description = "Search text (at most 100 characters)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningPersonList),
        (status = 400, description = "`invalid_input` (search text over 100 characters)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_people(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningPersonList>> {
    need_read(&st, &ctx).await?;
    let p = parse_query(raw);
    if let Some(q) = value(&p, "q") {
        if q.chars().count() > 100 {
            return Err(PlanError::Invalid("q must be at most 100 characters".into()).into());
        }
    }
    not_yet()
}
