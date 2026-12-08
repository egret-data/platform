//! P4.1 Release & Deploy: releases, deployments, promotion policy and the Home inbox.
//!
//! Declared with their final bodies and permissions; every handler authorises first and answers
//! 501 `not_implemented` until its logic lands. Environment and run read models already carry the
//! new fields (`release_id`, `promotion_policy`).

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, RawQuery, State};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::deploy_api::need;
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{DBT_DEPLOY, DBT_POLICY_MANAGE, DBT_RELEASE_CREATE, DBT_RELEASE_READ};

fn body_error(e: JsonRejection) -> DbtApiError {
    egret_core::Error::InvalidInput(format!("invalid request body: {}", e.body_text())).into()
}

fn not_implemented<T>() -> DbtResult<T> {
    Err(ApiError::Domain(DbtHttpError::NotImplemented))
}

/// Pagination of the releases list; read by the handler that lands, never rejected before authz.
#[derive(serde::Deserialize)]
struct PageQuery {
    #[allow(dead_code)]
    limit: Option<u32>,
    #[allow(dead_code)]
    cursor: Option<String>,
}

pub fn release_router() -> Router<DbtState> {
    const P: &str = "/ws/{workspace}/dbt/projects/{id}";
    Router::new()
        .route(
            &format!("{P}/releases"),
            get(list_releases).post(create_release),
        )
        .route(&format!("{P}/releases/{{release}}"), get(get_release))
        .route(
            &format!("{P}/environments/{{env}}/promotion-policy"),
            patch(update_promotion_policy),
        )
        .route(
            &format!("{P}/environments/{{env}}/deployments"),
            post(create_deployment),
        )
        .route(&format!("{P}/deployments"), get(list_deployments))
        .route(&format!("{P}/deployments/{{dep}}"), get(get_deployment))
        .route(
            &format!("{P}/deployments/{{dep}}/approve"),
            post(approve_deployment),
        )
        .route(
            &format!("{P}/deployments/{{dep}}/reject"),
            post(reject_deployment),
        )
        .route(
            &format!("{P}/deployments/{{dep}}/cancel"),
            post(cancel_deployment),
        )
        .route("/ws/{workspace}/dbt/inbox", get(inbox))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/releases",
    summary = "List dbt releases",
    description = "Newest first, cursor pagination.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtReleasePage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_releases(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    Query(_q): Query<PageQuery>,
) -> DbtResult<Json<DbtReleasePage>> {
    need(&st, &ctx, &[DBT_RELEASE_READ]).await?;
    not_implemented()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/releases",
    summary = "Create a dbt release",
    description = "Creates a release by hand from a commit (P4.1; from P4.2 CI on the default branch creates them). Egret checks out `sha`, runs `dbt parse` and stores the manifest. 409 `release_exists` when the commit already has one.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtCreateReleaseRequest,
    responses(
        (status = 201, description = "Created", body = DbtReleaseDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid `sha`", body = ErrorBody),
        (status = 409, description = "The commit already has a release (`release_exists`)", body = ErrorBody),
        (status = 422, description = "The commit is not in the repository, or `dbt parse` failed", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn create_release(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateReleaseRequest>, JsonRejection>,
) -> DbtResult<Json<DbtReleaseDto>> {
    need(&st, &ctx, &[DBT_RELEASE_CREATE]).await?;
    let Json(_req) = body.map_err(body_error)?;
    not_implemented()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/releases/{release}",
    summary = "Get a dbt release",
    description = "The release with its changelog.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("release" = Uuid, Path, description = "Release id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtReleaseDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_release(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _x)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtReleaseDetailDto>> {
    need(&st, &ctx, &[DBT_RELEASE_READ]).await?;
    not_implemented()
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/promotion-policy",
    summary = "Change an environment's promotion policy",
    description = "Replaces the policy. `allow_self_approval: true` is refused (400).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtPromotionPolicy,
    responses(
        (status = 200, description = "OK", body = DbtEnvironmentDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the policy is looser than the workspace floor (`policy_forbids`), or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid field", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn update_promotion_policy(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _x)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtPromotionPolicy>, JsonRejection>,
) -> DbtResult<Json<DbtEnvironmentDto>> {
    need(&st, &ctx, &[DBT_POLICY_MANAGE]).await?;
    let Json(_req) = body.map_err(body_error)?;
    not_implemented()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments",
    summary = "List dbt deployments",
    description = "History, newest first, cursor pagination.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("environment" = Option<Uuid>, Query, description = "Only this environment"),
        ("status" = Option<Vec<DbtDeploymentStatus>>, Query, description = "Repeat to filter by several statuses"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDeploymentPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn list_deployments(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    RawQuery(_raw): RawQuery,
) -> DbtResult<Json<DbtDeploymentPage>> {
    need(&st, &ctx, &[DBT_RELEASE_READ]).await?;
    not_implemented()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}",
    summary = "Get a dbt deployment",
    description = "The deployment with its timeline: request, approvals, start, finish and error.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("dep" = Uuid, Path, description = "Deployment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDeploymentDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn get_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _x)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need(&st, &ctx, &[DBT_RELEASE_READ]).await?;
    not_implemented()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/deployments",
    summary = "Deploy a release to an environment",
    description = "Promote a release, or roll back to an earlier one. A `manual` policy makes the deployment `pending_approval`; a rollback skips approval. One open deployment per environment (`deploy_in_progress`). A promotion inside a freeze window is refused (`freeze_window`); a rollback is not. Once active, the environment's jobs run on the release's commit from their next run, without cutting a run that is already running.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtCreateDeploymentRequest,
    responses(
        (status = 201, description = "Created", body = DbtDeploymentDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "The environment already has a deployment `deploying` or `pending_approval` (`deploy_in_progress`)", body = ErrorBody),
        (status = 423, description = "The environment is in a freeze window (`freeze_window`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn create_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _x)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtCreateDeploymentRequest>, JsonRejection>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need(&st, &ctx, &[DBT_DEPLOY]).await?;
    let Json(_req) = body.map_err(body_error)?;
    not_implemented()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/approve",
    summary = "Approve a dbt deployment",
    description = "403 `self_approval` when the caller requested the deployment or authored a commit of the release.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("dep" = Uuid, Path, description = "Deployment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDeploymentDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, or `self_approval`, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "The deployment is not `pending_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn approve_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _x)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need(&st, &ctx, &[DBT_DEPLOY]).await?;
    not_implemented()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/reject",
    summary = "Reject a dbt deployment",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("dep" = Uuid, Path, description = "Deployment id"),
    ),
    request_body = DbtRejectDeploymentRequest,
    responses(
        (status = 200, description = "OK", body = DbtDeploymentDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "The deployment is not `pending_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn reject_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _x)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRejectDeploymentRequest>, JsonRejection>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need(&st, &ctx, &[DBT_DEPLOY]).await?;
    let Json(_req) = body.map_err(body_error)?;
    not_implemented()
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/cancel",
    summary = "Cancel a dbt deployment",
    description = "Only the requester, and only while the deployment is `pending_approval`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("dep" = Uuid, Path, description = "Deployment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDeploymentDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "The deployment is not `pending_approval`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn cancel_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id, _x)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need(&st, &ctx, &[DBT_DEPLOY]).await?;
    not_implemented()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/inbox",
    summary = "Home inbox",
    description = "What needs the caller: deployments waiting for their approval, failed runs of jobs they own and, from P4.2, change requests.",
    tag = "dbt",
    params(WorkspacePath),
    responses(
        (status = 200, description = "OK", body = DbtInboxPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Declared but not implemented yet (`not_implemented`)", body = ErrorBody),
    ),
)]
async fn inbox(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
) -> DbtResult<Json<DbtInboxPage>> {
    need(&st, &ctx, &[DBT_RELEASE_READ]).await?;
    not_implemented()
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_releases,
        create_release,
        get_release,
        update_promotion_policy,
        list_deployments,
        get_deployment,
        create_deployment,
        approve_deployment,
        reject_deployment,
        cancel_deployment,
        inbox,
    ),
    components(schemas(
        DbtReleaseSource,
        DbtReleaseEnvRef,
        DbtReleaseDto,
        DbtReleaseDetailDto,
        DbtChangelogEntry,
        DbtReleasePage,
        DbtCreateReleaseRequest,
        DbtPromotionMode,
        DbtFreezeWindow,
        DbtPromotionPolicy,
        DbtDeploymentStatus,
        DbtDeploymentKind,
        DbtApprovalDecision,
        DbtDeploymentApprovalDto,
        DbtDeploymentTimeline,
        DbtDeploymentDto,
        DbtDeploymentDetailDto,
        DbtDeploymentPage,
        DbtCreateDeploymentRequest,
        DbtRejectDeploymentRequest,
        DbtInboxKind,
        DbtInboxItem,
        DbtInboxPage,
    ))
)]
pub struct ReleaseApi;
