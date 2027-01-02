//! Deployment environments and jobs (dbt Studio P3, BE#1): CRUD, validation, audit, runs, logs,
//! artifacts, state and defer. None of these answers 501.
//!
//! Every route authorises `dbt:read` AND its own permission before it looks at the body.
//! Environments and jobs are reached through `dbt.projects` on the caller's workspace, so an id
//! of another workspace is a 404, never a read.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Error, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{
    DBT_DEVELOP, DBT_ENVIRONMENT_MANAGE, DBT_ENVIRONMENT_READ, DBT_JOB_MANAGE, DBT_JOB_READ,
    DBT_JOB_RUN, DBT_PIPELINE_MANAGE, DBT_READ, DBT_RUN_READ,
};

fn body_error(e: JsonRejection) -> DbtApiError {
    Error::InvalidInput(format!("invalid request body: {}", e.body_text())).into()
}

/// `dbt:read` plus each given permission: every deploy permission implies `dbt:read`, and the
/// PDP checks both so a grant of the narrow one alone is not enough.
pub(crate) async fn need(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    perms: &[&str],
) -> DbtResult<()> {
    egret_core::authz::require(&*st.pdp, ctx, DBT_READ).await?;
    for p in perms {
        egret_core::authz::require(&*st.pdp, ctx, p).await?;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct RunLogQuery {
    after: Option<u64>,
}

#[derive(serde::Deserialize)]
struct JobsQuery {
    environment: Option<Uuid>,
}

pub fn deploy_router() -> Router<DbtState> {
    const P: &str = "/ws/{workspace}/dbt/projects/{id}";
    Router::new()
        .route(
            &format!("{P}/environments"),
            get(list_environments).post(create_environment),
        )
        .route(
            &format!("{P}/environments/{{env}}"),
            get(get_environment)
                .patch(update_environment)
                .delete(delete_environment),
        )
        .route(
            &format!("{P}/environments/{{env}}/state"),
            get(environment_state),
        )
        .route(&format!("{P}/jobs"), get(list_jobs).post(create_job))
        .route(
            &format!("{P}/jobs/validate-schedule"),
            post(validate_schedule),
        )
        .route(
            &format!("{P}/jobs/{{job}}"),
            get(get_job).patch(update_job).delete(delete_job),
        )
        .route(&format!("{P}/jobs/{{job}}/run"), post(run_job))
        .route(&format!("{P}/jobs/{{job}}/runs"), get(list_job_runs))
        .route(&format!("{P}/runs"), get(list_runs))
        .route(&format!("{P}/runs/{{run}}"), get(get_run))
        .route(&format!("{P}/runs/{{run}}/cancel"), post(cancel_run))
        .route(
            &format!("{P}/runs/{{run}}/steps/{{step}}/logs"),
            get(run_step_logs),
        )
        .route(
            &format!("{P}/runs/{{run}}/artifacts/{{name}}"),
            get(run_artifact),
        )
        .route(&format!("{P}/session/defer"), post(session_defer))
}

// ── Handlers ────────────────────────────────────────────────────────────────

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments",
    summary = "List dbt environments",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = Vec<DbtEnvironmentDto>),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:environment:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_environments(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<Vec<DbtEnvironmentDto>>> {
    need(&st, &ctx, &[DBT_ENVIRONMENT_READ]).await?;
    let mut envs = environments::list(&st, &ctx, id).await?;
    for e in &mut envs {
        fill_viewer_can(&st, &ctx, e).await?;
    }
    Ok(Json(envs))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments",
    summary = "Create dbt environment",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtCreateEnvironmentRequest,
    responses(
        (status = 201, description = "Created", body = DbtEnvironmentDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:environment:manage, or dbt:environment:set_run_as when `run_as` is given, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid field", body = ErrorBody),
        (status = 409, description = "An environment with this name exists, or the project already has a production environment (`production_environment_exists`)", body = ErrorBody),
        (status = 422, description = "`run_as` is not a principal egret manages for this workspace (`run_as_not_allowed`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_environment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateEnvironmentRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtEnvironmentDto>)> {
    need(&st, &ctx, &[DBT_ENVIRONMENT_MANAGE]).await?;
    let Json(req) = body.map_err(body_error)?;
    let created = environments::create(&st, &ctx, id, req).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}",
    summary = "Get dbt environment",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtEnvironmentDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:environment:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_environment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtEnvironmentDto>> {
    need(&st, &ctx, &[DBT_ENVIRONMENT_READ]).await?;
    let mut e = environments::get(&st, &ctx, id, env).await?;
    fill_viewer_can(&st, &ctx, &mut e).await?;
    Ok(Json(e))
}

/// What the caller may do here: `dbt:deploy` narrowed by the environment's access list.
async fn fill_viewer_can(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    e: &mut DbtEnvironmentDto,
) -> DbtResult<()> {
    let holds = egret_core::authz::require(&*st.pdp, ctx, crate::DBT_DEPLOY)
        .await
        .is_ok();
    let standing = crate::env_access::EnvAccessRepo::new(st.projects.db())
        .standing(ctx.workspace_id.0, e.id, ctx.principal.user_id.0)
        .await?;
    let mut can = standing.viewer_can();
    if !holds {
        can = DbtEnvViewerCan {
            request: false,
            approve: false,
            rollback: false,
        };
    }
    e.viewer_can = Some(can);
    Ok(())
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}",
    summary = "Update dbt environment",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtUpdateEnvironmentRequest,
    responses(
        (status = 200, description = "OK", body = DbtEnvironmentDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:environment:manage, or dbt:environment:set_run_as when `run_as` changes, or the dbt module is disabled for this workspace. While the environment has secrets attached (`secret_env`), every update needs the bind right (secret:use in this workspace, or the Platform secret:read): `code: secret_bind_forbidden` when it is missing.", body = ErrorBody),
        (status = 400, description = "Invalid field", body = ErrorBody),
        (status = 409, description = "Name taken, or the project already has a production environment (`production_environment_exists`), or the type changes while it uses an Airflow instance (`airflow_environment_mapped`)", body = ErrorBody),
        (status = 422, description = "`run_as` is not a principal egret manages for this workspace (`run_as_not_allowed`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn update_environment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtUpdateEnvironmentRequest>, JsonRejection>,
) -> DbtResult<Json<DbtEnvironmentDto>> {
    need(&st, &ctx, &[DBT_ENVIRONMENT_MANAGE]).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(environments::update(&st, &ctx, id, env, req).await?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}",
    summary = "Delete dbt environment",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:environment:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "Jobs still run in or defer to the environment (`environment_has_jobs`), or it uses an Airflow instance (`airflow_environment_mapped`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_environment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<StatusCode> {
    need(&st, &ctx, &[DBT_ENVIRONMENT_MANAGE]).await?;
    environments::delete(&st, &ctx, id, env).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs",
    summary = "List dbt jobs",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("environment" = Option<Uuid>, Query, description = "Only the jobs of this environment"),
    ),
    responses(
        (status = 200, description = "OK", body = Vec<DbtJobDto>),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_jobs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<JobsQuery>,
) -> DbtResult<Json<Vec<DbtJobDto>>> {
    need(&st, &ctx, &[DBT_JOB_READ]).await?;
    Ok(Json(jobs::list(&st, &ctx, id, q.environment).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs",
    summary = "Create dbt job",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtCreateJobRequest,
    responses(
        (status = 201, description = "Created", body = DbtJobDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:manage, or the dbt module is disabled for this workspace. A job of an environment that has secrets attached needs the bind right (secret:use in this workspace, or the Platform secret:read): `code: secret_bind_forbidden` when it is missing.", body = ErrorBody),
        (status = 400, description = "Invalid field", body = ErrorBody),
        (status = 409, description = "A job with this name exists in the project, or the job builds models in a safe-publish environment (`wap_build_refused`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_job(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateJobRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtJobDto>)> {
    need(&st, &ctx, &[DBT_JOB_MANAGE]).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok((
        StatusCode::CREATED,
        Json(jobs::create(&st, &ctx, id, req).await?),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs/validate-schedule",
    summary = "Validate a job schedule",
    description = "Checks a 5-field crontab in an IANA time zone and returns the next 5 start times. A schedule that would start a job more often than every 5 minutes is not valid.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtValidateScheduleRequest,
    responses(
        (status = 200, description = "OK (check `valid`)", body = DbtValidateScheduleResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn validate_schedule(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, _id)): Path<(String, Uuid)>,
    body: Result<Json<DbtValidateScheduleRequest>, JsonRejection>,
) -> DbtResult<Json<DbtValidateScheduleResponse>> {
    need(&st, &ctx, &[DBT_JOB_MANAGE]).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(jobs::validate_schedule(&req.cron, &req.timezone)))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs/{job}",
    summary = "Get dbt job",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("job" = Uuid, Path, description = "Job id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtJobDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_job(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, job)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtJobDto>> {
    need(&st, &ctx, &[DBT_JOB_READ]).await?;
    Ok(Json(jobs::get(&st, &ctx, id, job).await?))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs/{job}",
    summary = "Update dbt job",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("job" = Uuid, Path, description = "Job id"),
    ),
    request_body = DbtUpdateJobRequest,
    responses(
        (status = 200, description = "OK", body = DbtJobDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:manage, or the dbt module is disabled for this workspace. A job of an environment that has secrets attached needs the bind right (secret:use in this workspace, or the Platform secret:read): `code: secret_bind_forbidden` when it is missing.", body = ErrorBody),
        (status = 400, description = "Invalid field", body = ErrorBody),
        (status = 409, description = "A job with this name exists in the project, or the job builds models in a safe-publish environment (`wap_build_refused`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn update_job(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, job)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtUpdateJobRequest>, JsonRejection>,
) -> DbtResult<Json<DbtJobDto>> {
    need(&st, &ctx, &[DBT_JOB_MANAGE]).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(jobs::update(&st, &ctx, id, job, req).await?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs/{job}",
    summary = "Delete dbt job",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("job" = Uuid, Path, description = "Job id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "Other jobs defer to this job (`job_is_deferred_to`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_job(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, job)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<StatusCode> {
    need(&st, &ctx, &[DBT_JOB_MANAGE]).await?;
    jobs::delete(&st, &ctx, id, job).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/runs",
    summary = "List dbt runs of a project",
    description = "Newest first, cursor pagination.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("job" = Option<Uuid>, Query, description = "Only runs of this job"),
        ("environment" = Option<Uuid>, Query, description = "Only runs in this environment"),
        ("status" = Option<Vec<DbtRunStatus>>, Query, description = "Repeat to filter by several statuses"),
        ("since" = Option<DateTime<Utc>>, Query, description = "Queued at or after"),
        ("until" = Option<DateTime<Utc>>, Query, description = "Queued before"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRunPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_runs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtRunPage>> {
    need(&st, &ctx, &[DBT_RUN_READ]).await?;
    let mut page = run_ops::list(&st, &ctx, id, None, raw.as_deref()).await?;
    redact(&st, &ctx, &mut page.items).await;
    Ok(Json(page))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs/{job}/runs",
    summary = "List runs of a job",
    description = "Newest first, cursor pagination.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("job" = Uuid, Path, description = "Job id"),
        ("status" = Option<Vec<DbtRunStatus>>, Query, description = "Repeat to filter by several statuses"),
        ("since" = Option<DateTime<Utc>>, Query, description = "Queued at or after"),
        ("until" = Option<DateTime<Utc>>, Query, description = "Queued before"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRunPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_job_runs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, job)): Path<(String, Uuid, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtRunPage>> {
    need(&st, &ctx, &[DBT_RUN_READ]).await?;
    let mut page = run_ops::list(&st, &ctx, id, Some(job), raw.as_deref()).await?;
    redact(&st, &ctx, &mut page.items).await;
    Ok(Json(page))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/jobs/{job}/run",
    summary = "Run a dbt job now",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("job" = Uuid, Path, description = "Job id"),
    ),
    request_body = DbtRunJobRequest,
    responses(
        (status = 202, description = "Queued", body = DbtRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:run (overriding `git_ref` or `steps` needs dbt:job:manage), or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "The job already has an active run and `on_overlap` is `skip` (`job_overlap_skipped`), or the run builds models in a safe-publish environment (`wap_build_refused`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: no job executor is configured on this server (`dbt.job_executor = none`)", body = ErrorBody),
    ),
)]
async fn run_job(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, job)): Path<(String, Uuid, Uuid)>,
    body: Option<Json<DbtRunJobRequest>>,
) -> DbtResult<(StatusCode, Json<DbtRunDto>)> {
    need(&st, &ctx, &[DBT_JOB_RUN]).await?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    if req.git_ref.is_some() || req.steps.is_some() {
        // An override changes what runs as the environment's principal: managing the job.
        need(&st, &ctx, &[DBT_JOB_MANAGE]).await?;
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(run_ops::start(&st, &ctx, id, job, req).await?),
    ))
}

/// Values of a pipeline run's `vars` are shown only to who may run pipelines (`pipeline:manage`
/// and `dbt:job:run`, as Run now needs); everyone else with `dbt:run:read` sees the names with
/// `null` values, since a value can be a secret the pipeline's author was given.
pub(crate) async fn vars_visible(st: &DbtState, ctx: &egret_core::WorkspaceContext) -> bool {
    for perm in [DBT_PIPELINE_MANAGE, DBT_JOB_RUN] {
        if egret_core::authz::require(&*st.pdp, ctx, perm)
            .await
            .is_err()
        {
            return false;
        }
    }
    true
}

/// `build --vars {"a":"x"}` becomes `build --vars {"a":null}`: the step's command carries the
/// values too.
fn hide_vars_in_command(command: &str) -> String {
    let Some((head, arg)) = command.split_once(" --vars ") else {
        return command.to_string();
    };
    let names = match serde_json::from_str::<serde_json::Value>(arg.trim()) {
        Ok(serde_json::Value::Object(m)) => m
            .into_iter()
            .map(|(k, _)| (k, serde_json::Value::Null))
            .collect::<serde_json::Map<_, _>>(),
        _ => serde_json::Map::new(),
    };
    format!("{head} --vars {}", serde_json::Value::Object(names))
}

pub(crate) fn hide_vars(run: &mut DbtRunDto) {
    for step in &mut run.steps {
        step.command = hide_vars_in_command(&step.command);
    }
    if let Some(serde_json::Value::Object(m)) = run.inputs.as_mut().map(|i| &mut i.vars) {
        for v in m.values_mut() {
            *v = serde_json::Value::Null;
        }
    }
}

pub(crate) async fn redact(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    runs: &mut [DbtRunDto],
) {
    if !vars_visible(st, ctx).await {
        runs.iter_mut().for_each(hide_vars);
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/runs/{run}",
    summary = "Get a dbt run",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("run" = Uuid, Path, description = "Run id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_run(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, run)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRunDto>> {
    need(&st, &ctx, &[DBT_RUN_READ]).await?;
    let mut dto = st.jobs.repo.get(ctx.workspace_id.0, id, run).await?;
    redact(&st, &ctx, std::slice::from_mut(&mut dto)).await;
    Ok(Json(dto))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/runs/{run}/cancel",
    summary = "Cancel a dbt run",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("run" = Uuid, Path, description = "Run id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRunDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:job:run, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "The run has already finished", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn cancel_run(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, run)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRunDto>> {
    need(&st, &ctx, &[DBT_JOB_RUN]).await?;
    Ok(Json(run_ops::cancel(&st, &ctx, id, run).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/runs/{run}/steps/{step}/logs",
    summary = "Read the log of a run step",
    description = "Same shape as an invocation's log: `?after=<seq>` resumes. A finished step is replayed in full and the stream closes.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("run" = Uuid, Path, description = "Run id"),
        ("step" = u32, Path, description = "Step index"),
        ("after" = Option<u64>, Query, description = "Resume after this `seq`"),
    ),
    responses(
        (status = 200, description = "A `text/event-stream` of `DbtRunLogLine` while the step runs; with `Accept: application/json` a `DbtRunLogPage`", content_type = "text/event-stream", body = DbtRunLogLine),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn run_step_logs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, run, step)): Path<(String, Uuid, Uuid, u32)>,
    Query(q): Query<RunLogQuery>,
    headers: axum::http::HeaderMap,
) -> DbtResult<axum::response::Response> {
    use axum::response::IntoResponse;
    need(&st, &ctx, &[DBT_RUN_READ]).await?;
    let (ws, after, idx) = (ctx.workspace_id.0, q.after.unwrap_or(0), step as i32);
    // Ownership and existence first; a run of another workspace is a 404 here.
    let page = st.jobs.repo.logs_after(ws, id, run, idx, after).await?;
    let wants_json = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("application/json"));
    if wants_json {
        return Ok(Json(page).into_response());
    }
    Ok(run_ops::log_stream(st.jobs.repo.clone(), ws, id, run, idx, after).into_response())
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/runs/{run}/artifacts/{name}",
    summary = "Download a run artifact",
    description = "The storage key is built by the server from workspace, project and run; a run of another workspace is 404.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("run" = Uuid, Path, description = "Run id"),
        ("name" = String, Path, description = "`manifest.json`, `run_results.json`, `catalog.json`, `sources.json` or `index.html` (the docs site of a job with `generate_docs`, served sandboxed)"),
    ),
    responses(
        (status = 200, description = "The artifact", content_type = "application/json", body = String),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:run:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn run_artifact(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, run, name)): Path<(String, Uuid, Uuid, String)>,
) -> DbtResult<axum::response::Response> {
    use axum::response::IntoResponse;
    need(&st, &ctx, &[DBT_RUN_READ]).await?;
    // Only the four names; the lookup key is (workspace, project, run, name), built here.
    if !crate::job_runner::ARTIFACT_NAMES.contains(&name.as_str()) {
        return Err(Error::NotFound("dbt run artifact".into()).into());
    }
    let bytes = st
        .jobs
        .repo
        .artifact(ctx.workspace_id.0, id, run, &name)
        .await?;
    let mut res = (
        [
            (
                axum::http::header::CONTENT_TYPE,
                crate::job_runner::artifact_content_type(&name),
            ),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response();
    if let Some(csp) = crate::job_runner::artifact_csp(&name) {
        res.headers_mut().insert(
            axum::http::header::CONTENT_SECURITY_POLICY,
            axum::http::HeaderValue::from_static(csp),
        );
    }
    Ok(res)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/state",
    summary = "Get the state environments defer to",
    description = "Metadata of the manifest of the newest successful run of the environment.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtEnvironmentStateDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:environment:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "No successful run yet (`no_deferral_state`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn environment_state(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtEnvironmentStateDto>> {
    need(&st, &ctx, &[DBT_ENVIRONMENT_READ]).await?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    // 404 for an environment of another project or workspace, before anything about its runs.
    environments::get(&st, &ctx, id, env).await?;
    let s = st
        .jobs
        .repo
        .env_state(ws, id, env)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::NoDeferralState))?;
    Ok(Json(DbtEnvironmentStateDto {
        environment_id: env,
        run_id: s.run_id,
        at: s.at,
        git_sha: s.git_sha,
        size: s.size,
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/defer",
    summary = "Defer the session to an environment",
    description = "`dbt:develop` is enough: the session only reads the manifest.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtSessionDeferRequest,
    responses(
        (status = 200, description = "OK", body = DbtSessionDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`no_deferral_state`: the environment has no successful run; or `session_not_ready`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn session_defer(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtSessionDeferRequest>, JsonRejection>,
) -> DbtResult<Json<DbtSessionDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(
        crate::session_defer::set(&st, &ctx, id, req.environment).await?,
    ))
}

// ── Environments ────────────────────────────────────────────────────────────

mod environments {
    use super::*;
    use crate::deploy_store::{DeployRepo, EnvWriteError, NewEnvironment};
    use crate::deploy_validate as v;
    use crate::{validate, DBT_ENVIRONMENT_SET_RUN_AS};

    fn repo(st: &DbtState) -> DeployRepo {
        DeployRepo::new(st.projects.db())
    }

    fn write_err(e: EnvWriteError) -> DbtApiError {
        match e {
            EnvWriteError::ProductionExists => {
                ApiError::Domain(DbtHttpError::ProductionEnvironmentExists)
            }
            EnvWriteError::AirflowMapped => {
                ApiError::Domain(DbtHttpError::AirflowEnvironmentMapped)
            }
            EnvWriteError::Other(e) => e.into(),
        }
    }

    fn audit(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        action: &str,
        id: Uuid,
        detail: serde_json::Value,
    ) {
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ctx.workspace_id.0),
            action,
            "dbt_environment",
            Some(id.to_string()),
            detail,
        ));
    }

    pub async fn list(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
    ) -> DbtResult<Vec<DbtEnvironmentDto>> {
        let ws = ctx.workspace_id.0;
        st.projects.get(ws, project).await?;
        Ok(repo(st).list_environments(ws, project).await?)
    }

    pub async fn get(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        env: Uuid,
    ) -> DbtResult<DbtEnvironmentDto> {
        Ok(repo(st)
            .get_environment(ctx.workspace_id.0, project, env)
            .await?)
    }

    /// The principal an environment runs as. Unset: the one egret derives for it (made distinct
    /// when another project already owns that name). Set: only a principal egret manages for
    /// THIS workspace, and only with `dbt:environment:set_run_as`.
    async fn resolve_principal(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        env_name: &str,
        explicit: Option<&DbtRunAs>,
    ) -> DbtResult<String> {
        let ws = ctx.workspace_id.0;
        let r = repo(st);
        if let Some(a) = explicit {
            egret_core::authz::require(&*st.pdp, ctx, DBT_ENVIRONMENT_SET_RUN_AS).await?;
            let p = a.principal.trim();
            if !p.starts_with(crate::SERVICE_PRINCIPAL_PREFIX)
                || !r.workspace_principals(ws).await?.iter().any(|m| m == p)
            {
                return Err(ApiError::Domain(DbtHttpError::RunAsNotAllowed));
            }
            return Ok(p.to_string());
        }
        let slug = st
            .workspaces
            .get_by_id(ctx.workspace_id)
            .await?
            .map(|w| w.slug)
            .ok_or_else(|| Error::NotFound("workspace".into()))?;
        let derived = v::principal_for(&slug, env_name);
        if r.principal_used_elsewhere(ws, project, &derived).await? {
            // Two workspaces or projects must never share data rights by name.
            let tag: String = project.simple().to_string().chars().take(8).collect();
            return Ok(format!("{derived}_{tag}"));
        }
        Ok(derived)
    }

    pub async fn create(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        req: DbtCreateEnvironmentRequest,
    ) -> DbtResult<DbtEnvironmentDto> {
        let ws = ctx.workspace_id.0;
        let proj = st.projects.get(ws, project).await?;
        let name = v::environment_name(&req.name)?;
        let git_ref = req.git_ref.as_deref().map(v::git_ref).transpose()?;
        let target_catalog = v::identifier("target_catalog", &req.target_catalog)?;
        let target_schema = v::identifier("target_schema", &req.target_schema)?;
        let dbt_version = match req.dbt_version.as_deref() {
            Some(x) => validate::dbt_version(x, &st.supported_dbt_versions)?,
            None => proj.dbt_version.clone(),
        };
        let env_vars = v::env_vars(&req.env_vars.unwrap_or_default())?;
        let secret_env = secret_env_checked(st, ctx, &req.secret_env.unwrap_or_default()).await?;
        let principal = resolve_principal(st, ctx, project, &name, req.run_as.as_ref()).await?;
        repo(st)
            .ensure_run_as_account(ws, &principal, ctx.principal.user_id.0)
            .await?;
        let new = NewEnvironment {
            name,
            deployment_type: req.deployment_type,
            git_ref,
            target_catalog,
            target_schema,
            dbt_version,
            env_vars,
            secret_env,
            run_as_principal: principal,
        };
        let created = repo(st)
            .insert_environment(ws, project, ctx.principal.user_id.0, &new)
            .await
            .map_err(write_err)?;
        audit(
            st,
            ctx,
            "dbt_environment:create",
            created.id,
            serde_json::json!({
                "project_id": project,
                "name": created.name,
                "deployment_type": created.deployment_type,
                "target_catalog": created.target_catalog,
                "target_schema": created.target_schema,
                "env_var_names": created.env_vars.keys().collect::<Vec<_>>(),
                "secret_env_names": created.secret_env.keys().collect::<Vec<_>>(),
                "run_as": created.run_as.principal,
                "run_as_explicit": req.run_as.is_some(),
            }),
        );
        Ok(created)
    }

    /// The right to bind workspace secrets (`secret:use`, else `secret:read`), as 403
    /// `secret_bind_forbidden`.
    async fn require_secret_bind(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
    ) -> DbtResult<()> {
        crate::projects::require_bind(
            st,
            ctx,
            DbtHttpError::design(
                StatusCode::FORBIDDEN,
                "secret_bind_forbidden",
                "forbidden",
                serde_json::json!({}),
            ),
        )
        .await
    }

    /// An environment that has secrets bound is changed only by someone who may bind them:
    /// otherwise a `git_ref`, `env_vars` or job-step edit would run attacker-chosen code with
    /// secrets the editor cannot use.
    pub(super) async fn guard_bound_secrets(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        env: Uuid,
    ) -> DbtResult<()> {
        let cur = repo(st)
            .get_environment(ctx.workspace_id.0, project, env)
            .await?;
        if cur.secret_env.is_empty() {
            return Ok(());
        }
        require_secret_bind(st, ctx).await
    }

    /// `secret_env` as written: the shape, the right to bind secrets when it is not empty,
    /// and that every named secret is in this workspace (422 `secret_not_found`; the name is
    /// never read to a value here).
    async fn secret_env_checked(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        raw: &std::collections::BTreeMap<String, String>,
    ) -> DbtResult<std::collections::BTreeMap<String, String>> {
        let m = v::secret_env(raw)?;
        if m.is_empty() {
            return Ok(m);
        }
        require_secret_bind(st, ctx).await?;
        let names: Vec<String> = m.values().cloned().collect();
        let have = repo(st).secrets_present(ctx.workspace_id.0, &names).await?;
        let missing: Vec<&String> = m
            .iter()
            .filter(|(_, n)| !have.contains(n))
            .map(|(k, _)| k)
            .collect();
        if !missing.is_empty() {
            return Err(ApiError::Domain(DbtHttpError::design(
                StatusCode::UNPROCESSABLE_ENTITY,
                "secret_not_found",
                "a workspace secret named in secret_env does not exist",
                serde_json::json!({"variables": missing}),
            )));
        }
        Ok(m)
    }

    pub async fn update(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        env: Uuid,
        req: DbtUpdateEnvironmentRequest,
    ) -> DbtResult<DbtEnvironmentDto> {
        let ws = ctx.workspace_id.0;
        let r = repo(st);
        let cur = r.get_environment(ws, project, env).await?;
        // Any update of an environment that has secrets bound needs the bind right, not only one
        // that touches `secret_env` itself.
        if !cur.secret_env.is_empty() {
            require_secret_bind(st, ctx).await?;
        }
        let mut changed: Vec<&str> = Vec::new();
        let name = match req.name.as_deref() {
            Some(n) => {
                changed.push("name");
                v::environment_name(n)?
            }
            None => cur.name.clone(),
        };
        let git_ref = if req.clear_git_ref == Some(true) {
            changed.push("git_ref");
            None
        } else if let Some(g) = req.git_ref.as_deref() {
            changed.push("git_ref");
            Some(v::git_ref(g)?)
        } else {
            cur.git_ref.clone()
        };
        let target_catalog = match req.target_catalog.as_deref() {
            Some(x) => {
                changed.push("target_catalog");
                v::identifier("target_catalog", x)?
            }
            None => cur.target_catalog.clone(),
        };
        let target_schema = match req.target_schema.as_deref() {
            Some(x) => {
                changed.push("target_schema");
                v::identifier("target_schema", x)?
            }
            None => cur.target_schema.clone(),
        };
        let dbt_version = match req.dbt_version.as_deref() {
            Some(x) => {
                changed.push("dbt_version");
                validate::dbt_version(x, &st.supported_dbt_versions)?
            }
            None => cur.dbt_version.clone(),
        };
        let env_vars = match &req.env_vars {
            Some(m) => {
                changed.push("env_vars");
                v::env_vars(m)?
            }
            None => cur.env_vars.clone(),
        };
        let secret_env = match &req.secret_env {
            Some(m) => {
                changed.push("secret_env");
                secret_env_checked(st, ctx, m).await?
            }
            None => cur.secret_env.clone(),
        };
        let deployment_type = match req.deployment_type {
            Some(t) => {
                changed.push("deployment_type");
                t
            }
            None => cur.deployment_type,
        };
        let mut run_as_principal = cur.run_as.principal.clone();
        let mut run_as_changed = false;
        if let Some(a) = &req.run_as {
            if a.principal.trim() != cur.run_as.principal {
                run_as_principal = resolve_principal(st, ctx, project, &name, Some(a)).await?;
                run_as_changed = true;
            }
        }
        let new = NewEnvironment {
            name,
            deployment_type,
            git_ref,
            target_catalog,
            target_schema,
            dbt_version,
            env_vars,
            secret_env,
            run_as_principal,
        };
        // Only a real change is written (and audited).
        let engine_runtime = req.engine_runtime.filter(|on| *on != cur.engine_runtime);
        if engine_runtime.is_some() {
            changed.push("engine_runtime");
        }
        let updated = r
            .update_environment(ws, project, env, &new, engine_runtime)
            .await
            .map_err(write_err)?;
        audit(
            st,
            ctx,
            "dbt_environment:update",
            env,
            serde_json::json!({"project_id": project, "changed": changed,
                "engine_runtime": engine_runtime.map(|to| serde_json::json!({
                    "from": cur.engine_runtime, "to": to}))}),
        );
        if run_as_changed {
            audit(
                st,
                ctx,
                "dbt_environment:set_run_as",
                env,
                serde_json::json!({
                    "project_id": project,
                    "from": cur.run_as.principal,
                    "to": updated.run_as.principal,
                }),
            );
        }
        Ok(updated)
    }

    pub async fn delete(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        env: Uuid,
    ) -> DbtResult<()> {
        let ws = ctx.workspace_id.0;
        let r = repo(st);
        let cur = r.get_environment(ws, project, env).await?;
        if r.jobs_using_environment(env).await? > 0 {
            return Err(ApiError::Domain(DbtHttpError::EnvironmentHasJobs));
        }
        r.delete_environment(ws, project, env)
            .await
            .map_err(|e| match e {
                // A job appeared between the check and the delete.
                EnvWriteError::Other(Error::Conflict(_)) => {
                    ApiError::Domain(DbtHttpError::EnvironmentHasJobs)
                }
                e => write_err(e),
            })?;
        audit(
            st,
            ctx,
            "dbt_environment:delete",
            env,
            serde_json::json!({"project_id": project, "name": cur.name}),
        );
        Ok(())
    }
}

// ── Jobs ────────────────────────────────────────────────────────────────────

mod jobs {
    use super::*;
    use crate::deploy_store::{DeployRepo, NewJob};
    use crate::deploy_validate as v;
    use std::str::FromStr;

    /// A schedule that starts a job more often than this is refused: a run is a pod.
    const MIN_INTERVAL_S: i64 = 300;

    fn repo(st: &DbtState) -> DeployRepo {
        DeployRepo::new(st.projects.db())
    }

    fn audit(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        action: &str,
        id: Uuid,
        detail: serde_json::Value,
    ) {
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ctx.workspace_id.0),
            action,
            "dbt_job",
            Some(id.to_string()),
            detail,
        ));
    }

    /// `Ok(next 5 fire times)` or why the schedule is refused.
    fn fire_times(cron: &str, timezone: &str) -> Result<Vec<DateTime<Utc>>, String> {
        use chrono::TimeZone;
        let tz = chrono_tz::Tz::from_str(timezone)
            .map_err(|_| format!("unknown time zone {timezone:?}"))?;
        if cron.split_whitespace().count() != 5 {
            return Err("the schedule must be a 5-field crontab".into());
        }
        let c = croner::Cron::from_str(cron.trim()).map_err(|e| e.to_string())?;
        let mut at = tz.from_utc_datetime(&Utc::now().naive_utc());
        let mut out: Vec<DateTime<Utc>> = Vec::new();
        for _ in 0..100 {
            let n = c
                .find_next_occurrence(&at, false)
                .map_err(|_| "the schedule never fires".to_string())?;
            let n_utc = n.with_timezone(&Utc);
            if let Some(prev) = out.last() {
                if (n_utc - *prev).num_seconds() < MIN_INTERVAL_S {
                    return Err("the schedule fires more often than every 5 minutes".into());
                }
            }
            out.push(n_utc);
            at = n;
        }
        out.truncate(5);
        Ok(out)
    }

    pub fn validate_schedule(cron: &str, timezone: &str) -> DbtValidateScheduleResponse {
        match fire_times(cron, timezone) {
            Ok(t) => DbtValidateScheduleResponse {
                valid: true,
                error: None,
                next_fire_times: t,
            },
            Err(e) => DbtValidateScheduleResponse {
                valid: false,
                error: Some(e),
                next_fire_times: Vec::new(),
            },
        }
    }

    fn check_schedule(s: &DbtJobSchedule) -> Result<DbtJobSchedule, Error> {
        match fire_times(&s.cron, &s.timezone) {
            Ok(_) => Ok(DbtJobSchedule {
                cron: s.cron.trim().to_string(),
                timezone: s.timezone.trim().to_string(),
            }),
            Err(e) => Err(Error::InvalidInput(format!("schedule: {e}"))),
        }
    }

    /// The environment and any defer target must be in THIS project.
    async fn check_refs(
        r: &DeployRepo,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        defer: &Option<DbtDeferTo>,
        self_id: Option<Uuid>,
    ) -> Result<(), Error> {
        r.get_environment(ws, project, env)
            .await
            .map_err(|e| match e {
                Error::NotFound(_) => Error::InvalidInput(
                    "environment_id: no such environment in this project".into(),
                ),
                e => e,
            })?;
        match defer {
            Some(DbtDeferTo::Environment { id }) => {
                r.get_environment(ws, project, *id)
                    .await
                    .map_err(|e| match e {
                        Error::NotFound(_) => Error::InvalidInput(
                            "defer_to: no such environment in this project".into(),
                        ),
                        e => e,
                    })?;
            }
            Some(DbtDeferTo::Job { id }) => {
                if Some(*id) == self_id {
                    return Err(Error::InvalidInput("a job cannot defer to itself".into()));
                }
                r.get_job(ws, project, *id).await.map_err(|e| match e {
                    Error::NotFound(_) => {
                        Error::InvalidInput("defer_to: no such job in this project".into())
                    }
                    e => e,
                })?;
            }
            None => {}
        }
        Ok(())
    }

    pub async fn list(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        environment: Option<Uuid>,
    ) -> DbtResult<Vec<DbtJobDto>> {
        let ws = ctx.workspace_id.0;
        st.projects.get(ws, project).await?;
        Ok(repo(st).list_jobs(ws, project, environment).await?)
    }

    pub async fn get(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        job: Uuid,
    ) -> DbtResult<DbtJobDto> {
        Ok(repo(st).get_job(ctx.workspace_id.0, project, job).await?)
    }

    pub async fn create(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        req: DbtCreateJobRequest,
    ) -> DbtResult<DbtJobDto> {
        let ws = ctx.workspace_id.0;
        st.projects.get(ws, project).await?;
        let r = repo(st);
        let new = NewJob {
            environment_id: req.environment_id,
            name: v::identifier("name", &req.name)?,
            enabled: req.enabled.unwrap_or(true),
            steps: v::steps(&req.steps)?,
            generate_docs: req.generate_docs.unwrap_or(false),
            defer_to: req.defer_to,
            timeout_s: v::job_timeout(req.timeout_s.unwrap_or(3600))?,
            schedule: req.schedule.as_ref().map(check_schedule).transpose()?,
            api_trigger: req.api_trigger.unwrap_or(false),
            on_overlap: req.on_overlap.unwrap_or(DbtOverlap::Skip),
            notifications: v::notifications(&req.notifications.unwrap_or_default())?,
        };
        check_refs(&r, ws, project, new.environment_id, &new.defer_to, None).await?;
        // A job that builds models cannot be switched on in a write-audit-publish environment:
        // its runs would write the published schema without the audit. Existing jobs stay.
        let env = r.get_environment(ws, project, new.environment_id).await?;
        if new.enabled && env.wap.enabled && crate::wap::steps_build_models(&new.steps) {
            return Err(ApiError::Domain(DbtHttpError::WapBuildRefused));
        }
        // A job runs with the environment's bound secrets.
        super::environments::guard_bound_secrets(st, ctx, project, new.environment_id).await?;
        let created = r
            .insert_job(ws, project, ctx.principal.user_id.0, &new)
            .await?;
        crate::job_flows::sync_job(&st.flows, ws, &created, Some(ctx.principal.user_id.0)).await;
        audit(
            st,
            ctx,
            "dbt_job:create",
            created.id,
            serde_json::json!({
                "project_id": project,
                "name": created.name,
                "environment_id": created.environment_id,
                "steps": created.steps,
                "scheduled": created.schedule.is_some(),
                "enabled": created.enabled,
            }),
        );
        Ok(created)
    }

    pub async fn update(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        job: Uuid,
        req: DbtUpdateJobRequest,
    ) -> DbtResult<DbtJobDto> {
        let ws = ctx.workspace_id.0;
        let r = repo(st);
        let cur = r.get_job(ws, project, job).await?;
        let mut changed: Vec<&str> = Vec::new();
        let mut pick = |name: &'static str, present: bool| {
            if present {
                changed.push(name);
            }
        };
        pick("name", req.name.is_some());
        pick("environment_id", req.environment_id.is_some());
        pick("enabled", req.enabled.is_some());
        pick("steps", req.steps.is_some());
        pick("generate_docs", req.generate_docs.is_some());
        pick(
            "defer_to",
            req.defer_to.is_some() || req.clear_defer_to == Some(true),
        );
        pick("timeout_s", req.timeout_s.is_some());
        pick(
            "schedule",
            req.schedule.is_some() || req.clear_schedule == Some(true),
        );
        pick("api_trigger", req.api_trigger.is_some());
        pick("on_overlap", req.on_overlap.is_some());
        pick("notifications", req.notifications.is_some());
        let new = NewJob {
            environment_id: req.environment_id.unwrap_or(cur.environment_id),
            name: match req.name.as_deref() {
                Some(n) => v::identifier("name", n)?,
                None => cur.name.clone(),
            },
            enabled: req.enabled.unwrap_or(cur.enabled),
            steps: match &req.steps {
                Some(s) => v::steps(s)?,
                None => cur.steps.clone(),
            },
            generate_docs: req.generate_docs.unwrap_or(cur.generate_docs),
            defer_to: if req.clear_defer_to == Some(true) {
                None
            } else {
                req.defer_to.clone().or(cur.defer_to.clone())
            },
            timeout_s: match req.timeout_s {
                Some(t) => v::job_timeout(t)?,
                None => cur.timeout_s,
            },
            schedule: if req.clear_schedule == Some(true) {
                None
            } else if let Some(s) = &req.schedule {
                Some(check_schedule(s)?)
            } else {
                cur.schedule.clone()
            },
            api_trigger: req.api_trigger.unwrap_or(cur.api_trigger),
            on_overlap: req.on_overlap.unwrap_or(cur.on_overlap),
            notifications: match &req.notifications {
                Some(n) => v::notifications(n)?,
                None => cur.notifications.clone(),
            },
        };
        check_refs(
            &r,
            ws,
            project,
            new.environment_id,
            &new.defer_to,
            Some(job),
        )
        .await?;
        let env = r.get_environment(ws, project, new.environment_id).await?;
        // Creating a job or switching one on (or moving it here, or changing it to build models)
        // in a write-audit-publish environment is refused; an already-stopped job can still be
        // edited until it is disabled or stops building models.
        if new.enabled
            && env.wap.enabled
            && crate::wap::steps_build_models(&new.steps)
            && (!cur.enabled
                || cur.environment_id != new.environment_id
                || !crate::wap::steps_build_models(&cur.steps))
        {
            return Err(ApiError::Domain(DbtHttpError::WapBuildRefused));
        }
        super::environments::guard_bound_secrets(st, ctx, project, cur.environment_id).await?;
        if new.environment_id != cur.environment_id {
            super::environments::guard_bound_secrets(st, ctx, project, new.environment_id).await?;
        }
        let updated = r.update_job(ws, project, job, &new).await?;
        crate::job_flows::sync_job(&st.flows, ws, &updated, Some(ctx.principal.user_id.0)).await;
        audit(
            st,
            ctx,
            "dbt_job:update",
            job,
            serde_json::json!({"project_id": project, "changed": changed}),
        );
        Ok(updated)
    }

    pub async fn delete(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        job: Uuid,
    ) -> DbtResult<()> {
        let ws = ctx.workspace_id.0;
        let r = repo(st);
        let cur = r.get_job(ws, project, job).await?;
        if r.jobs_deferring_to(job).await? > 0 {
            return Err(ApiError::Domain(DbtHttpError::JobIsDeferredTo));
        }
        r.delete_job(ws, project, job).await.map_err(|e| {
            if matches!(e, Error::Conflict(_)) {
                ApiError::Domain(DbtHttpError::JobIsDeferredTo)
            } else {
                e.into()
            }
        })?;
        crate::job_flows::remove_job(&st.flows, ws, job).await;
        audit(
            st,
            ctx,
            "dbt_job:delete",
            job,
            serde_json::json!({"project_id": project, "name": cur.name}),
        );
        Ok(())
    }
}

// ── OpenAPI ─────────────────────────────────────────────────────────────────

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_environments,
        create_environment,
        get_environment,
        update_environment,
        delete_environment,
        list_jobs,
        create_job,
        validate_schedule,
        get_job,
        update_job,
        delete_job,
        list_runs,
        list_job_runs,
        run_job,
        get_run,
        cancel_run,
        run_step_logs,
        run_artifact,
        environment_state,
        session_defer,
    ),
    components(schemas(
        DbtDeploymentType,
        DbtRunAs,
        DbtEnvironmentState,
        DbtEnvironmentDto,
        DbtCreateEnvironmentRequest,
        DbtUpdateEnvironmentRequest,
        DbtDeferTo,
        DbtJobSchedule,
        DbtOverlap,
        DbtNotifyKind,
        DbtNotifyTarget,
        DbtJobNotifications,
        DbtRunStatus,
        DbtJobLastRun,
        DbtJobDto,
        DbtCreateJobRequest,
        DbtUpdateJobRequest,
        DbtValidateScheduleRequest,
        DbtValidateScheduleResponse,
        DbtTriggerKind,
        DbtTriggeredBy,
        DbtRunStepDto,
        DbtRunArtifactDto,
        DbtRunDto,
        DbtRunPage,
        DbtRunJobRequest,
        DbtRunLogLine,
        DbtRunLogPage,
        DbtEnvironmentStateDto,
        DbtSessionDeferRequest,
        DbtSessionDeferDto,
    ))
)]
pub struct DeployApi;

mod run_ops {
    use super::*;
    use crate::deploy_validate as v;
    use crate::run_store::{Created, RunFilter, Trigger};

    fn audit(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        action: &str,
        run: Uuid,
        d: serde_json::Value,
    ) {
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ctx.workspace_id.0),
            action,
            "dbt_run",
            Some(run.to_string()),
            d,
        ));
    }

    fn parse_status(s: &str) -> Option<DbtRunStatus> {
        serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
    }

    pub async fn list(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        job: Option<Uuid>,
        raw: Option<&str>,
    ) -> DbtResult<DbtRunPage> {
        let bad = |m: &str| -> DbtApiError { Error::InvalidInput(m.into()).into() };
        let mut f = RunFilter {
            job,
            ..Default::default()
        };
        let (mut limit, mut cursor) = (25u32, None);
        for (k, val) in url::form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
            match &*k {
                "job" if job.is_none() => {
                    f.job = Some(val.parse().map_err(|_| bad("job is not a uuid"))?)
                }
                "environment" => {
                    f.environment = Some(val.parse().map_err(|_| bad("environment is not a uuid"))?)
                }
                "status" | "status[]" => f
                    .status
                    .push(parse_status(&val).ok_or_else(|| bad("unknown status"))?),
                "since" => {
                    f.since = Some(val.parse().map_err(|_| bad("since is not a timestamp"))?)
                }
                "until" => {
                    f.until = Some(val.parse().map_err(|_| bad("until is not a timestamp"))?)
                }
                "limit" => {
                    limit = val.parse().map_err(|_| bad("limit is not a number"))?;
                    if !(1..=100).contains(&limit) {
                        return Err(bad("limit must be between 1 and 100"));
                    }
                }
                "cursor" => cursor = Some(val.into_owned()),
                _ => {}
            }
        }
        let ws = ctx.workspace_id.0;
        st.projects.get(ws, project).await?;
        Ok(st
            .jobs
            .repo
            .list(ws, project, &f, cursor.as_deref(), limit)
            .await?)
    }

    pub async fn start(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        job: Uuid,
        req: DbtRunJobRequest,
    ) -> DbtResult<DbtRunDto> {
        let ws = ctx.workspace_id.0;
        st.projects.get(ws, project).await?;
        if !st.jobs.enabled() {
            return Err(ApiError::Domain(DbtHttpError::NotConfigured));
        }
        let version = st
            .jobs
            .repo
            .job_dbt_version(ws, project, job)
            .await?
            .ok_or_else(|| Error::NotFound("dbt job".into()))?;
        if !st.supported_job_dbt_versions.contains(&version.as_str()) {
            return Err(ApiError::Domain(DbtHttpError::DbtVersionUnavailable(
                version,
            )));
        }
        let git_ref = req.git_ref.as_deref().map(v::git_ref).transpose()?;
        let steps = req.steps.as_deref().map(v::steps).transpose()?;
        let created = st
            .jobs
            .repo
            .create(
                ws,
                project,
                job,
                Trigger::User(ctx.principal.user_id.0),
                git_ref.as_deref(),
                steps.as_deref(),
            )
            .await?;
        let id = match created {
            Created::Run(id) => id,
            Created::Overlap | Created::Skipped(_) => {
                return Err(ApiError::Domain(DbtHttpError::JobOverlapSkipped))
            }
        };
        audit(
            st,
            ctx,
            "dbt.job.run",
            id,
            serde_json::json!({"job_id": job, "git_ref": git_ref, "steps_overridden": steps.is_some()}),
        );
        let _ = st.jobs.tick().await;
        Ok(st.jobs.repo.get(ws, project, id).await?)
    }

    pub async fn cancel(
        st: &DbtState,
        ctx: &egret_core::WorkspaceContext,
        project: Uuid,
        run: Uuid,
    ) -> DbtResult<DbtRunDto> {
        let ws = ctx.workspace_id.0;
        st.jobs.repo.get(ws, project, run).await?;
        if !st.jobs.cancel(run).await? {
            return Err(Error::Conflict("the run has already finished".into()).into());
        }
        audit(st, ctx, "dbt.run.cancel", run, serde_json::json!({}));
        let mut dto = st.jobs.repo.get(ws, project, run).await?;
        redact(st, ctx, std::slice::from_mut(&mut dto)).await;
        Ok(dto)
    }

    pub type LogStream = crate::runs::LogStream;

    /// `text/event-stream` of a step's log: like an invocation's, `id` is the `seq`; `event: end`
    /// after the step has ended and every line was sent.
    pub fn log_stream(
        repo: crate::run_store::RunRepo,
        ws: Uuid,
        project: Uuid,
        run: Uuid,
        idx: i32,
        after: u64,
    ) -> LogStream {
        use axum::response::sse::{Event, KeepAlive};
        use futures_util::StreamExt;
        struct S {
            repo: crate::run_store::RunRepo,
            after: u64,
            queue: std::collections::VecDeque<Event>,
            ended: bool,
        }
        let init = S {
            repo,
            after,
            queue: Default::default(),
            ended: false,
        };
        let stream = futures_util::stream::unfold(init, move |mut s| async move {
            loop {
                if let Some(ev) = s.queue.pop_front() {
                    return Some((Ok(ev), s));
                }
                if s.ended {
                    return None;
                }
                match s.repo.logs_after(ws, project, run, idx, s.after).await {
                    Ok(page) if !page.lines.is_empty() => {
                        for l in page.lines {
                            s.after = l.seq;
                            if let Ok(ev) = Event::default().id(l.seq.to_string()).json_data(&l) {
                                s.queue.push_back(ev);
                            }
                        }
                    }
                    // The status is read before the lines, so `complete` plus an empty page
                    // means nothing more will come.
                    Ok(page) if page.complete => {
                        s.ended = true;
                        s.queue.push_back(Event::default().event("end").data("end"));
                    }
                    Ok(_) => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
                    Err(_) => {
                        s.ended = true;
                        s.queue
                            .push_back(Event::default().event("end").data("error"));
                    }
                }
            }
        });
        axum::response::Sse::new(stream.boxed()).keep_alive(KeepAlive::default())
    }
}
