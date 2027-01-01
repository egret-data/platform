//! P4.2 change requests and CI: the git host adapter, the change request store and the CI
//! runner are real. See `egret-dbt-api::changes`.

use axum::body::Bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{WorkspaceContext, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::deploy_api::need;
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{
    DBT_CI_PREVIEW, DBT_CI_RUN, DBT_CR_CREATE, DBT_CR_READ, DBT_MANAGE, DBT_POLICY_MANAGE, DBT_READ,
};

pub(crate) fn body_error(e: JsonRejection) -> DbtApiError {
    egret_core::Error::InvalidInput(format!("invalid request body: {}", e.body_text())).into()
}

/// `dbt:read` plus the route's own permission, with a 403 that names the missing one.
pub(crate) async fn need_to(
    st: &DbtState,
    ctx: &WorkspaceContext,
    perm: &'static str,
    what: &str,
) -> Result<(), DbtApiError> {
    let refuse = |p: &str, what: &str| {
        ApiError::Domain(DbtHttpError::MissingPermission(format!(
            "You need {p} to {what}"
        )))
    };
    match need(st, ctx, &[]).await {
        Err(ApiError::Auth(egret_core::Error::Forbidden)) => return Err(refuse(DBT_READ, what)),
        other => other?,
    }
    match egret_core::authz::require(&*st.pdp, ctx, perm).await {
        Err(egret_core::Error::Forbidden) => Err(refuse(perm, what)),
        other => Ok(other?),
    }
}

/// `GET .../change-requests`: the page and the filters.
#[derive(serde::Deserialize)]
struct ListCrQuery {
    limit: Option<u32>,
    cursor: Option<String>,
    status: Option<DbtChangeRequestStatus>,
    branch: Option<String>,
    #[serde(default)]
    mine: bool,
}

/// Pagination of the list routes.
#[derive(serde::Deserialize)]
struct PageQuery {
    limit: Option<u32>,
    cursor: Option<String>,
}

pub fn change_router() -> Router<DbtState> {
    const P: &str = "/ws/{workspace}/dbt/projects/{id}";
    Router::new()
        .route(
            "/ws/{workspace}/dbt/change-requests",
            get(crate::pr_list::list_pull_requests),
        )
        .route(
            &format!("{P}/branches"),
            get(crate::branch_list::list_branches),
        )
        .route(
            &format!("{P}/git-host"),
            get(get_git_host).put(put_git_host).delete(delete_git_host),
        )
        .route(
            &format!("{P}/git-host/webhook-secret"),
            post(rotate_webhook_secret),
        )
        .route(
            &format!("{P}/change-requests"),
            get(list_change_requests).post(create_change_request),
        )
        .route(
            &format!("{P}/change-requests/{{n}}"),
            get(get_change_request).patch(update_change_request),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/commits"),
            get(crate::cr_conversation::list_cr_commits),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/comments"),
            post(crate::cr_conversation::create_cr_comment),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/comments/people"),
            get(crate::cr_conversation::list_cr_mention_people),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/read"),
            post(crate::cr_conversation::read_cr),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/comments/{{comment}}"),
            patch(crate::cr_conversation::update_cr_comment)
                .delete(crate::cr_conversation::delete_cr_comment),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/close"),
            post(close_change_request),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/reopen"),
            post(reopen_change_request),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/sync"),
            post(sync_change_request),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/timeline"),
            get(change_request_timeline),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/ci-runs"),
            get(list_ci_runs).post(create_ci_run),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/ci-runs/{{run}}"),
            get(get_ci_run),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/ci-runs/{{run}}/cancel"),
            post(cancel_ci_run),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/ci-runs/{{run}}/checks/{{check}}/log"),
            get(ci_check_log),
        )
        .route(
            &format!("{P}/ci-settings"),
            get(get_ci_settings).put(put_ci_settings),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/plan"),
            get(change_request_plan),
        )
        .route(
            &format!("{P}/change-requests/{{n}}/preview"),
            post(preview_change_request),
        )
}

/// The public route the git host calls. It lives outside the session and CSRF layers: the
/// request is authenticated by its HMAC signature alone (once implemented).
pub fn dbt_webhook_router() -> Router<DbtState> {
    Router::new()
        .route(
            "/hooks/dbt/{workspace_slug}/{project_id}/github",
            post(github_webhook),
        )
        .layer(axum::extract::DefaultBodyLimit::max(WEBHOOK_BODY_LIMIT))
}

/// The most a webhook delivery may carry (GitHub's own cap is 25 MB, a pull request event is a
/// few KB): a larger body is refused with 413 before it is read.
const WEBHOOK_BODY_LIMIT: usize = 1 << 20;

#[utoipa::path(
    post,
    path = "/api/hooks/dbt/{workspace_slug}/{project_id}/github",
    summary = "Git host webhook (GitHub)",
    description = "Public. Authenticated by `X-Hub-Signature-256` (HMAC-SHA256 of the raw body); a bad signature, an unknown project or a project without a webhook all answer the same 404. Idempotent by `X-GitHub-Delivery`.",
    tag = "dbt",
    params(
        ("workspace_slug" = String, Path, description = "Workspace slug"),
        ("project_id" = Uuid, Path, description = "Project id"),
    ),
    request_body(content = String, content_type = "application/json"),
    responses(
        (status = 200, description = "Handled", body = DbtWebhookAck),
        (status = 202, description = "Accepted; CI queued", body = DbtWebhookAck),
        (status = 404, description = "Unknown project, webhook not configured, bad signature or no `X-GitHub-Delivery`", body = ErrorBody),
        (status = 413, description = "Body over 1 MiB", body = ErrorBody),
        (status = 429, description = "Too many deliveries for this project, or too many failed authentications (separate budgets of 300 per minute); the host retries", body = ErrorBody),
    ),
)]
async fn github_webhook(
    State(st): State<DbtState>,
    Path((slug, project)): Path<(String, Uuid)>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> DbtResult<(StatusCode, Json<DbtWebhookAck>)> {
    let a = crate::webhook::handle(&st, &slug, project, &headers, &body).await?;
    Ok((StatusCode::OK, Json(a)))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/git-host",
    summary = "Get the git host connection",
    description = "The project's git host connection. Neither the token nor the webhook secret is returned. Needs `dbt:manage`, like changing it.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtGitHostDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found or no connection", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_git_host(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtGitHostDto>> {
    need_to(&st, &ctx, DBT_MANAGE, "read the git host connection").await?;
    Ok(Json(crate::git_host_api::get(&st, &ctx, &ws, id).await?))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/git-host",
    summary = "Connect the git host",
    description = "Needs `dbt:manage` (the git-host connection is not a change-request permission). Stores the connection and probes the host with the token. 422 `git_host_unauthorized`, 502 `git_host_unreachable`. Once the project has pull requests its API host cannot change, also after a disconnect: 409 `project_repository_in_use`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtPutGitHostRequest,
    responses(
        (status = 200, description = "OK", body = DbtGitHostDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 422, description = "`git_host_unauthorized` or `repo_host_blocked`", body = ErrorBody),
        (status = 502, description = "`git_host_unreachable` or `git_host_error`", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 409, description = "`project_repository_in_use`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn put_git_host(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtPutGitHostRequest>, JsonRejection>,
) -> DbtResult<Json<DbtGitHostDto>> {
    need_to(&st, &ctx, DBT_MANAGE, "connect the git host").await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(
        crate::git_host_api::put(&st, &ctx, &ws, id, req).await?,
    ))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/git-host",
    summary = "Disconnect the git host",
    description = "Needs `dbt:manage`. Open pull requests are kept and stop syncing (`sync.state = disconnected`).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 204, description = "No content"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_git_host(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_MANAGE, "disconnect the git host").await?;
    crate::git_host_api::delete(&st, &ctx, id).await
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/git-host/webhook-secret",
    summary = "Create or rotate the webhook secret",
    description = "Needs `dbt:manage`. Returns the secret once. Calling it again rotates it; the previous secret stays valid for 10 minutes.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtWebhookSecretDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`git_host_not_connected`", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn rotate_webhook_secret(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtWebhookSecretDto>> {
    need_to(&st, &ctx, DBT_MANAGE, "manage the webhook secret").await?;
    Ok(Json(
        crate::git_host_api::rotate_secret(&st, &ctx, &ws, id).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests",
    summary = "List pull requests",
    description = "Most recently updated first, cursor pagination.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
        ("status" = Option<DbtChangeRequestStatus>, Query, description = "Only this status"),
        ("branch" = Option<String>, Query, description = "Only this head branch"),
        ("mine" = Option<bool>, Query, description = "Only the caller's own"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtChangeRequestPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`git_host_not_connected`", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_change_requests(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<ListCrQuery>,
) -> DbtResult<Json<DbtChangeRequestPage>> {
    need_to(&st, &ctx, DBT_CR_READ, "list pull requests").await?;
    let filter = crate::cr_api::ListQuery {
        status: q.status,
        branch: q.branch.as_deref(),
        mine: q.mine,
    };
    Ok(Json(
        crate::cr_api::list(&st, &ctx, id, filter, q.limit, q.cursor.as_deref()).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests",
    summary = "Open a pull request",
    description = "Opens a pull request on the git host from a branch that is already on the remote, stores the pull request and queues CI.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtCreateChangeRequestRequest,
    responses(
        (status = 201, description = "OK", body = DbtChangeRequestDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`git_host_not_connected` or `change_request_exists`", body = ErrorBody),
        (status = 422, description = "`branch_not_on_remote`, `base_equals_head`, `branch_without_commits` or `protected_branch`", body = ErrorBody),
        (status = 502, description = "`git_host_error` or `git_host_unreachable`", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateChangeRequestRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtChangeRequestDto>)> {
    need_to(&st, &ctx, DBT_CR_CREATE, "open pull requests").await?;
    let Json(req) = body.map_err(body_error)?;
    Ok((
        StatusCode::CREATED,
        Json(crate::cr_api::create(&st, &ctx, id, req).await?),
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}",
    summary = "Get a pull request",
    description = "The pull request with the newest page of its timeline.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtChangeRequestDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtChangeRequestDetailDto>> {
    need_to(&st, &ctx, DBT_CR_READ, "read pull requests").await?;
    Ok(Json(crate::cr_api::get(&st, &ctx, id, n).await?))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}",
    summary = "Edit a pull request",
    description = "Title, description and draft flag; the change goes to the host too. Its author, or `dbt:manage`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    request_body = DbtUpdateChangeRequestRequest,
    responses(
        (status = 200, description = "OK", body = DbtChangeRequestDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 409, description = "`change_request_merged`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn update_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtUpdateChangeRequestRequest>, JsonRejection>,
) -> DbtResult<Json<DbtChangeRequestDto>> {
    need_to(&st, &ctx, DBT_CR_CREATE, "edit pull requests").await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(crate::cr_api::update(&st, &ctx, id, n, req).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/close",
    summary = "Close a pull request",
    description = "Closes the pull request on the host. Its author, or `dbt:manage`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtChangeRequestDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 409, description = "`change_request_merged`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn close_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtChangeRequestDto>> {
    need_to(&st, &ctx, DBT_CR_CREATE, "close pull requests").await?;
    Ok(Json(
        crate::cr_api::set_open(&st, &ctx, id, n, false).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reopen",
    summary = "Reopen a pull request",
    description = "409 `change_request_merged` for a merged one. Its author, or `dbt:manage`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtChangeRequestDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 409, description = "`change_request_merged`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn reopen_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtChangeRequestDto>> {
    need_to(&st, &ctx, DBT_CR_CREATE, "reopen pull requests").await?;
    Ok(Json(crate::cr_api::set_open(&st, &ctx, id, n, true).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/sync",
    summary = "Sync a pull request now",
    description = "Reads the pull request from the host and updates state, head, mergeable, title and description.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtChangeRequestDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 502, description = "`git_host_error` or `git_host_unreachable`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn sync_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtChangeRequestDto>> {
    need_to(&st, &ctx, DBT_CR_READ, "sync pull requests").await?;
    Ok(Json(crate::cr_api::sync(&st, &ctx, id, n).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/timeline",
    summary = "Pull request timeline",
    description = "Newest first, cursor pagination.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrEventPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn change_request_timeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    Query(q): Query<PageQuery>,
) -> DbtResult<Json<DbtCrEventPage>> {
    need_to(&st, &ctx, DBT_CR_READ, "read pull requests").await?;
    Ok(Json(
        crate::cr_api::timeline(&st, &ctx, id, n, q.limit, q.cursor.as_deref()).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/ci-runs",
    summary = "List CI runs",
    description = "Newest first, cursor pagination.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCiRunPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_ci_runs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((ws, id, n)): Path<(String, Uuid, i32)>,
    Query(q): Query<PageQuery>,
) -> DbtResult<Json<DbtCiRunPage>> {
    need_to(&st, &ctx, DBT_CR_READ, "read CI runs").await?;
    Ok(Json(
        crate::ci_api::list(&st, &ctx, &ws, id, n, q.limit, q.cursor.as_deref()).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/ci-runs/{run}",
    summary = "Get a CI run",
    description = "The run with its checks.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        ("run" = Uuid, Path, description = "CI run id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCiRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request or run not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_ci_run(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((ws, id, n, run)): Path<(String, Uuid, i32, Uuid)>,
) -> DbtResult<Json<DbtCiRunDto>> {
    need_to(&st, &ctx, DBT_CR_READ, "read CI runs").await?;
    Ok(Json(crate::ci_api::get(&st, &ctx, &ws, id, n, run).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/ci-runs",
    summary = "Run CI again",
    description = "Queues a run on the current head. 409 `ci_in_progress` when one is queued or running on it, `ci_not_configured` without a CI environment.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 202, description = "OK", body = DbtCiRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:ci:run, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 409, description = "`ci_in_progress` or `ci_not_configured`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_ci_run(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<(StatusCode, Json<DbtCiRunDto>)> {
    need_to(&st, &ctx, DBT_CI_RUN, "run CI").await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(crate::ci_api::create(&st, &ctx, &ws, id, n).await?),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/ci-runs/{run}/cancel",
    summary = "Cancel a CI run",
    description = "Cancels a queued or running run.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        ("run" = Uuid, Path, description = "CI run id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCiRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:ci:run, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request or run not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn cancel_ci_run(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((ws, id, n, run)): Path<(String, Uuid, i32, Uuid)>,
) -> DbtResult<Json<DbtCiRunDto>> {
    need_to(&st, &ctx, DBT_CI_RUN, "cancel CI runs").await?;
    Ok(Json(
        crate::ci_api::cancel(&st, &ctx, &ws, id, n, run).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/ci-runs/{run}/checks/{check}/log",
    summary = "Log of a CI check",
    description = "The check's log, redacted.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        ("run" = Uuid, Path, description = "CI run id"),
        ("check" = String, Path, description = "Check name: parse, lint, impact, slim-build or tests"),
    ),
    responses(
        (status = 200, description = "OK", body = String, content_type = "text/plain"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request, run, check or log not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn ci_check_log(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n, run, check)): Path<(String, Uuid, i32, Uuid, String)>,
) -> DbtResult<String> {
    need_to(&st, &ctx, DBT_CR_READ, "read CI logs").await?;
    crate::ci_api::log(&st, &ctx, id, n, run, &check).await
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/ci-settings",
    summary = "Get the project's CI settings",
    description = "",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCiSettings),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_ci_settings(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtCiSettings>> {
    need_to(&st, &ctx, DBT_CR_READ, "read CI settings").await?;
    Ok(Json(crate::ci_api::get_settings(&st, &ctx, id).await?))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/ci-settings",
    summary = "Update the project's CI settings",
    description = "",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtCiSettings,
    responses(
        (status = 200, description = "OK", body = DbtCiSettings),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`validation`", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn put_ci_settings(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCiSettings>, JsonRejection>,
) -> DbtResult<Json<DbtCiSettings>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "change CI settings").await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(crate::ci_api::put_settings(&st, &ctx, id, req).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/plan",
    summary = "Plan of a pull request",
    description = "What the change would rebuild, from the manifest diff of its head against the baseline. 404 `plan_not_ready` until the `impact` check has run.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found` or `plan_not_ready`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn change_request_plan(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtPlanDto>> {
    need_to(&st, &ctx, DBT_CR_READ, "read plans").await?;
    Ok(Json(crate::preview::plan(&st, &ctx, id, n).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/preview",
    summary = "Preview a model's data",
    description = "A few rows of a model built by the latest passed CI run, read from the CI schema. Off unless `dbt.preview_enabled` is on (404 otherwise). Refused with `preview_forbidden` (and audited as `dbt_cr:preview_denied`) when the caller has no Read on the published name `<target_schema>.<model>` (a model never published: on the target schema) or when a mask or row filter could apply, since the rows are read as the CI run-as account. An engine timeout is 504 `preview_timeout`; any other engine failure 409 `preview_failed`. A project whose engine is not Trino (StarRocks has no SQL executor yet) is 400 `invalid input`, before any SQL is sent.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    request_body = DbtCrPreviewRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrPreviewDto),
        (status = 400, description = "Invalid input: a limit outside 1..=100, or the project's engine is not one SQL can be sent to yet (StarRocks)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:ci:preview, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 403, description = "`preview_forbidden`", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`, `model_not_built`, or the preview is switched off (`dbt.preview_enabled`)", body = ErrorBody),
        (status = 409, description = "`ci_not_ready`, or `preview_failed` (the engine failed the read)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 504, description = "`preview_timeout`: the engine did not answer in time", body = ErrorBody),
    ),
)]
async fn preview_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtCrPreviewRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrPreviewDto>> {
    need_to(&st, &ctx, DBT_CI_PREVIEW, "preview data").await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(crate::preview::preview(&st, &ctx, id, n, req).await?))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        crate::pr_list::list_pull_requests,
        crate::branch_list::list_branches,
        crate::cr_conversation::list_cr_commits,
        crate::cr_conversation::create_cr_comment,
        crate::cr_conversation::update_cr_comment,
        crate::cr_conversation::delete_cr_comment,
        crate::cr_conversation::list_cr_mention_people,
        crate::cr_conversation::read_cr,
        get_git_host,
        put_git_host,
        delete_git_host,
        rotate_webhook_secret,
        list_change_requests,
        create_change_request,
        get_change_request,
        update_change_request,
        close_change_request,
        reopen_change_request,
        sync_change_request,
        change_request_timeline,
        list_ci_runs,
        get_ci_run,
        create_ci_run,
        cancel_ci_run,
        ci_check_log,
        get_ci_settings,
        put_ci_settings,
        change_request_plan,
        preview_change_request,
        github_webhook,
    ),
    components(schemas(
        DbtGitHostKind,
        DbtStatusPublish,
        DbtGitHostWebhook,
        DbtGitHostTokenCheck,
        DbtGitHostDto,
        DbtPutGitHostRequest,
        DbtWebhookSecretDto,
        DbtWebhookAck,
        DbtChangeRequestStatus,
        DbtCiState,
        DbtCiSchemaState,
        DbtSyncState,
        DbtCrHost,
        DbtCrAuthor,
        DbtCrCi,
        DbtCrSchema,
        DbtCrSync,
        DbtCrViewerCan,
        DbtChangeRequestDto,
        DbtCrEvent,
        DbtCrEventPage,
        DbtCrComment,
        DbtCrTimelineReview,
        DbtCrCommentRequest,
        DbtCommit,
        DbtCommitList,
        DbtChangeRequestDetailDto,
        DbtChangeRequestPage,
        DbtCreateChangeRequestRequest,
        DbtUpdateChangeRequestRequest,
        DbtCiTrigger,
        DbtCiRunStatus,
        DbtCheckStatus,
        DbtCheckCounts,
        DbtCiCheckDto,
        DbtCiBaseline,
        DbtStatusPublishState,
        DbtCiRunDto,
        DbtCiRunPage,
        DbtCiNoBaseline,
        DbtCiSettings,
        DbtPlanChange,
        DbtBreaking,
        DbtPlanSummary,
        DbtPlanModel,
        DbtPlanDownstream,
        DbtPlanExposure,
        DbtPlanDto,
        DbtCrPreviewRequest,
        DbtCrPreviewColumn,
        DbtCrPreviewDto,
        DbtPullRequestReview,
        DbtPullRequest,
        DbtPullRequestPage,
        DbtBranchList,
    ))
)]
pub struct ChangeApi;
