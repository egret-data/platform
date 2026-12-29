//! HTTP routes of the scheduled rerun: read, create/change, approve and take over.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::env_access::Want;
use crate::error::{DbtApiError, DbtResult};
use crate::release_api::{emit, need_to, require_env_access};
use crate::routes::DbtState;
use crate::wap_schedule::store;
use crate::{DBT_DEPLOY, DBT_RELEASE_READ};

fn body_error(e: JsonRejection) -> DbtApiError {
    egret_core::Error::InvalidInput(format!("invalid request body: {}", e.body_text())).into()
}

pub fn schedule_router() -> Router<DbtState> {
    const P: &str = "/ws/{workspace}/dbt/projects/{id}/environments/{env}";
    Router::new()
        .route(
            &format!("{P}/redeploy-schedule"),
            get(get_schedule).put(put_schedule),
        )
        .route(
            &format!("{P}/redeploy-schedule/approve"),
            post(approve_schedule),
        )
        .route(&format!("{P}/redeploy-schedule/take-over"), post(take_over))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/redeploy-schedule",
    summary = "Read the scheduled rerun of an environment",
    description = "The environment's \"Run again on a schedule\": daily, weekly or hourly in a time zone, on or off, next run, last result, approval state and the last build duration. `schedule` is `null` when none is set yet. Only write-audit-publish environments can have one.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRedeployScheduleView),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or environment not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_schedule(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRedeployScheduleView>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "read the redeploy schedule").await?;
    Ok(Json(
        store::view(&st.projects.db(), ctx.workspace_id.0, id, env).await?,
    ))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/redeploy-schedule",
    summary = "Create or change the scheduled rerun of an environment",
    description = "Sets the schedule to daily, weekly or hourly at a local time in a time zone, on or off. Needs write-audit-publish on and a current release (`wap_not_enabled`, `wap_no_current_release`). Only the owner may change it (`schedule_not_owner`); somebody who may deploy takes it over first. Editing the form lapses an approval for the old form. Where a run to this environment needs approval the schedule waits for it; where none is needed it starts at its next firing.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtRedeployScheduleRequest,
    responses(
        (status = 200, description = "OK", body = DbtRedeployScheduleView),
        (status = 400, description = "Invalid schedule form or time zone", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, no deploy access to the environment, or not the owner (`schedule_not_owner`)", body = ErrorBody),
        (status = 404, description = "Project or environment not found", body = ErrorBody),
        (status = 409, description = "The environment does not use write-audit-publish (`wap_not_enabled`) or has no current release (`wap_no_current_release`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn put_schedule(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRedeployScheduleRequest>, JsonRejection>,
) -> DbtResult<Json<DbtRedeployScheduleView>> {
    need_to(&st, &ctx, DBT_DEPLOY, "change the redeploy schedule").await?;
    require_env_access(&st, &ctx, id, env, Want::Request).await?;
    let Json(req) = body.map_err(body_error)?;
    let (view, notes) = store::put_schedule(
        &st.projects.db(),
        ctx.workspace_id.0,
        id,
        env,
        ctx.principal.user_id.0,
        &req,
    )
    .await?;
    emit(&st, &ctx, notes);
    Ok(Json(view))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/redeploy-schedule/approve",
    summary = "Approve the scheduled rerun for its current release and form",
    description = "A person who may approve deployments in the environment approves the schedule once; the runs after start by themselves. Nobody approves their own schedule where the policy forbids that for deployments (403 `self_approval`). 409 `schedule_not_waiting_approval` when no approval is needed or it is already approved.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRedeployScheduleView),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, no approve access to the environment, or `self_approval`", body = ErrorBody),
        (status = 404, description = "Project, environment or schedule not found", body = ErrorBody),
        (status = 409, description = "The schedule is not waiting for approval (`schedule_not_waiting_approval`) or the environment has no current release (`wap_no_current_release`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn approve_schedule(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRedeployScheduleView>> {
    need_to(&st, &ctx, DBT_DEPLOY, "approve a redeploy schedule").await?;
    require_env_access(&st, &ctx, id, env, Want::Approve).await?;
    let (view, notes) = store::approve_schedule(
        &st.projects.db(),
        ctx.workspace_id.0,
        id,
        env,
        ctx.principal.user_id.0,
    )
    .await?;
    emit(&st, &ctx, notes);
    Ok(Json(view))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/redeploy-schedule/take-over",
    summary = "Take over the scheduled rerun of an environment",
    description = "A person who may deploy to the environment becomes the schedule's owner; a pause caused by the owner losing deploy access is cleared and the next run is recomputed.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRedeployScheduleView),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, or no deploy access to the environment", body = ErrorBody),
        (status = 404, description = "Project, environment or schedule not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn take_over(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRedeployScheduleView>> {
    need_to(&st, &ctx, DBT_DEPLOY, "take over a redeploy schedule").await?;
    require_env_access(&st, &ctx, id, env, Want::Request).await?;
    let (view, notes) = store::take_over(
        &st.projects.db(),
        ctx.workspace_id.0,
        id,
        env,
        ctx.principal.user_id.0,
    )
    .await?;
    emit(&st, &ctx, notes);
    Ok(Json(view))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(get_schedule, put_schedule, approve_schedule, take_over),
    components(schemas(
        DbtRedeployCadence,
        DbtRedeployScheduleState,
        DbtRedeployScheduleRequest,
        DbtRedeployScheduleDto,
        DbtRedeployScheduleView,
    ))
)]
pub struct ScheduleApi;
