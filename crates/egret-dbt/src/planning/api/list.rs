//! List and board routes of the planning API (spec 9.1 operations 1, 10 and 11).
//! T1b stubs: permissions are checked before the query or the body is read, then 501 until
//! T2b lands the handlers.

use axum::extract::rejection::JsonRejection;
use axum::extract::{RawQuery, State};
use axum::routing::get;
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;

use crate::error::DbtResult;
use crate::planning::{need_read, need_write};
use crate::routes::DbtState;

use super::{body, limit, not_yet, parse_query, value};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route("/ws/{workspace}/dbt/plan/issues", get(list_issues))
        .route(
            "/ws/{workspace}/dbt/plan/board",
            get(get_board).patch(update_board),
        )
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/issues",
    summary = "List issues by search text",
    description = "`q` is the search text of spec 9.3 (at most 500 characters): plain words match title or key (`EG-9`, any case); qualifiers `is:`, `label:`, `assignee:`, `author:`, `milestone:`, `type:`, `status:`, `reason:`, `parent:`, `no:` and `sort:` filter, and the last of a single-value qualifier counts. An empty `q` means every issue. `open` and `closed` ignore `is:`, `status:` and `reason:`. Pages of 25 by default (`limit` 1 to 100).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("q" = Option<String>, Query, description = "Search text (at most 500 characters); empty means every issue"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
        ("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 25)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssuePage),
        (status = 400, description = "`invalid_input`, `invalid_cursor` or `plan_search_invalid` (`details.term`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_issues(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningIssuePage>> {
    need_read(&st, &ctx).await?;
    let p = parse_query(raw);
    let _limit = limit(&p)?;
    let _cursor = value(&p, "cursor");
    let _q = value(&p, "q");
    not_yet()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/board",
    summary = "Get the board",
    description = "The workspace's board: its name (the workspace's name until changed) and four columns in status order, each with its total and the 50 cards by last change. `is:` in `q` is ignored here.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("q" = Option<String>, Query, description = "Search text; `is:` is ignored"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningBoard),
        (status = 400, description = "`invalid_input` or `plan_search_invalid` (`details.term`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn get_board(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningBoard>> {
    need_read(&st, &ctx).await?;
    let p = parse_query(raw);
    let _q = value(&p, "q");
    not_yet()
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/board",
    summary = "Rename the board",
    description = "`name: null` resets the board's name to the workspace's name. 1 to 80 characters.",
    tag = "dbt",
    params(WorkspacePath),
    request_body = DbtPlanningUpdateBoard,
    responses(
        (status = 200, description = "OK", body = DbtPlanningBoardName),
        (status = 400, description = "Invalid body (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_board(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw_body: Result<Json<DbtPlanningUpdateBoard>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningBoardName>> {
    need_write(&st, &ctx).await?;
    let _req = body(raw_body)?;
    not_yet()
}
