//! Routes of Airflow deployments, DAG checks and tries.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Error, WorkspaceContext, WorkspacePath};
use egret_dbt_api::{
    codes, DbtCreateDagCheckRequest, DbtCreateTryRequest, DbtDagCheck, DbtRollout, DbtTry,
    DbtTryList, DbtTryOptions,
};
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::deploy_api::need;
use crate::env_access::{EnvAccessRepo, Want};
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::release_api::{body_error, need_to};
use crate::routes::DbtState;
use crate::{git, validate, DBT_DEPLOY, DBT_DEVELOP, DBT_RELEASE_READ};

pub(crate) fn rollout_router() -> Router<DbtState> {
    const P: &str = "/ws/{workspace}/dbt/projects/{id}";
    Router::new()
        .route(
            &format!("{P}/releases/{{release}}/rollout"),
            get(get_rollout),
        )
        .route(&format!("{P}/dag-checks"), post(create_dag_check))
        .route(&format!("{P}/dag-checks/{{check}}"), get(get_dag_check))
        .route(
            &format!("{P}/environments/{{env}}/try-options"),
            get(get_try_options),
        )
        .route(&format!("{P}/environments/{{env}}/tries"), post(create_try))
        .route(&format!("{P}/tries"), get(list_tries))
        .route(&format!("{P}/tries/{{try}}"), get(get_try))
        .route(&format!("{P}/tries/{{try}}/stop"), post(stop_try))
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(
    get_rollout,
    create_dag_check,
    get_dag_check,
    get_try_options,
    create_try,
    list_tries,
    get_try,
    stop_try,
))]
pub(crate) struct RolloutApi;

fn not_ready(why: &str) -> DbtApiError {
    ApiError::Domain(DbtHttpError::Airflow {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code: codes::AIRFLOW_NOT_READY,
        message: "this environment has no running Airflow instance".into(),
        details: Some(serde_json::json!({ "why": why })),
    })
}

/// Why a write is refused while nothing carries it out yet.
fn why_not_ready(st: &DbtState) -> &'static str {
    if st.airflow_enabled {
        "not_mapped"
    } else {
        "disabled"
    }
}

fn not_found(what: &str) -> DbtApiError {
    Error::NotFound(what.into()).into()
}

fn invalid(message: &str) -> DbtApiError {
    Error::InvalidInput(message.into()).into()
}

/// The project is one of this workspace: 404 otherwise.
async fn project(
    st: &DbtState,
    ctx: &WorkspaceContext,
    id: Uuid,
) -> DbtResult<egret_dbt_api::DbtProjectDto> {
    Ok(st.projects.get(ctx.workspace_id.0, id).await?)
}

/// The name of an environment of the project: 404 otherwise.
async fn environment(
    st: &DbtState,
    ctx: &WorkspaceContext,
    id: Uuid,
    env: Uuid,
) -> DbtResult<String> {
    EnvAccessRepo::new(st.projects.db())
        .env_name(ctx.workspace_id.0, id, env)
        .await
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/releases/{release}/rollout",
    operation_id = "dbt_get_rollout",
    summary = "Where a release is, per environment, and its DAGs",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("release" = Uuid, Path, description = "Release id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtRollout),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or release not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_rollout(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, release)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtRollout>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "read a release").await?;
    project(&st, &ctx, id).await?;
    let found: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dbt.releases WHERE id = $1 AND project_id = $2)",
    )
    .bind(release)
    .bind(id)
    .fetch_one(&st.projects.db().pool)
    .await
    .map_err(|e| ApiError::from(Error::Internal(e.into())))?;
    if !found {
        return Err(not_found("dbt release"));
    }
    Ok(Json(DbtRollout {
        release_id: release,
        previous_release: None,
        dag_check: None,
        environments: Vec::new(),
        dags: Vec::new(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/dag-checks",
    operation_id = "dbt_create_dag_check",
    summary = "Check the DAG files of a commit",
    description = "Takes the pushed tip of a branch, or a commit: exactly one.",
    tag = "dbt",
    params(WorkspacePath, ("id" = Uuid, Path, description = "Project id")),
    request_body = DbtCreateDagCheckRequest,
    responses(
        (status = 202, description = "Queued", body = DbtDagCheck),
        (status = 400, description = "`validation`: not exactly one of a branch and a full commit id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 422, description = "`branch_not_on_remote`, `git_clone_failed` or `airflow_not_ready`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_dag_check(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateDagCheckRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtDagCheck>)> {
    need_to(&st, &ctx, DBT_DEVELOP, "check DAG files").await?;
    let Json(req) = body.map_err(body_error)?;
    let branch = match (&req.branch, &req.commit) {
        (Some(b), None) => Some(validate::branch(b)?),
        (None, Some(c)) if c.len() == 40 && c.bytes().all(|b| b.is_ascii_hexdigit()) => None,
        (None, Some(_)) => return Err(invalid("commit must be a full commit id")),
        _ => return Err(invalid("give a branch or a commit, one of the two")),
    };
    let found = project(&st, &ctx, id).await?;
    // Off: nothing leaves this server.
    if let (true, Some(branch)) = (st.airflow_enabled, branch) {
        branch_tip(&st, ctx.workspace_id.0, &found, &branch).await?;
    }
    Err(not_ready(why_not_ready(&st)))
}

/// The commit the branch points at on the project's remote.
async fn branch_tip(
    st: &DbtState,
    ws: Uuid,
    project: &egret_dbt_api::DbtProjectDto,
    branch: &str,
) -> DbtResult<String> {
    let unreadable = |e: String| {
        tracing::warn!(error = %e, "the branch could not be read from the remote");
        ApiError::Domain(DbtHttpError::CloneFailed(
            "the repository could not be read",
        ))
    };
    let cred: Option<git::GitCredential> = match project.git_secret_id {
        Some(secret) => crate::projects::credential(st, ws, secret)
            .await
            .map_err(unreadable)?,
        None => None,
    };
    st.branches
        .tip(
            &project.repo_url,
            branch,
            cred.as_ref(),
            &st.egress_policy,
            &*st.resolver,
        )
        .await
        .map_err(unreadable)?
        .ok_or(ApiError::Domain(DbtHttpError::BranchNotOnRemote))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/dag-checks/{check}",
    operation_id = "dbt_get_dag_check",
    summary = "Result of a DAG check",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("check" = Uuid, Path, description = "DAG check id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDagCheck),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or DAG check not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_dag_check(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, _check)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDagCheck>> {
    need(&st, &ctx, &[]).await?;
    project(&st, &ctx, id).await?;
    Err(not_found("DAG check"))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/try-options",
    operation_id = "dbt_get_try_options",
    summary = "Whether a try can start on an environment now",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
        ("dag_id" = Option<String>, Query, description = "The DAG to be run"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtTryOptions),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or environment not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_try_options(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtTryOptions>> {
    need(&st, &ctx, &[]).await?;
    let environment_name = environment(&st, &ctx, id, env).await?;
    Ok(Json(DbtTryOptions {
        allowed: false,
        refusal: Some(egret_dbt_api::DbtTryRefusal {
            code: codes::AIRFLOW_NOT_READY.into(),
            message: "this environment has no running Airflow instance".into(),
            details: Some(serde_json::json!({ "why": why_not_ready(&st) })),
        }),
        environment_name,
        release_now: None,
        scheduled_jobs: 0,
        active_runs: Vec::new(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/tries",
    operation_id = "dbt_create_try",
    summary = "Run one DAG of a checked commit on an environment",
    description = "Needs `dbt:deploy` and \"request\" on the environment's access list. The first refusal that applies is answered, in the order: production, Airflow not ready, access, approval, freeze window, another try, an open deployment, a run of the DAG, the check, the DAG.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtCreateTryRequest,
    responses(
        (status = 202, description = "Started", body = DbtTry),
        (status = 400, description = "`validation`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`deploy_not_allowed_in_env`, missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or environment not found", body = ErrorBody),
        (status = 409, description = "`airflow_needs_approval`, `airflow_try_running`, `airflow_deploy_open` or `airflow_dag_busy`", body = ErrorBody),
        (status = 422, description = "`airflow_production_try`, `airflow_not_ready`, `airflow_check_not_passed` or `airflow_dag_unknown`", body = ErrorBody),
        (status = 423, description = "`freeze_window`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_try(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtCreateTryRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtTry>)> {
    need(&st, &ctx, &[]).await?;
    let may_deploy = match egret_core::authz::require(&*st.pdp, &ctx, DBT_DEPLOY).await {
        Ok(()) => true,
        Err(Error::Forbidden) => false,
        Err(e) => return Err(e.into()),
    };
    let Json(_) = body.map_err(body_error)?;
    let name = environment(&st, &ctx, id, env).await?;
    if !st.airflow_enabled {
        return Err(not_ready("disabled"));
    }
    may_request(&st, &ctx, env, name, may_deploy).await?;
    Err(not_ready("not_mapped"))
}

/// `dbt:deploy` and "request" on the environment's access list: 403
/// `deploy_not_allowed_in_env` otherwise.
async fn may_request(
    st: &DbtState,
    ctx: &WorkspaceContext,
    env: Uuid,
    name: String,
    may_deploy: bool,
) -> DbtResult<()> {
    let standing = EnvAccessRepo::new(st.projects.db())
        .standing(ctx.workspace_id.0, env, ctx.principal.user_id.0)
        .await?;
    if may_deploy && standing.allows(Want::Request) {
        Ok(())
    } else {
        Err(ApiError::Domain(DbtHttpError::DeployNotAllowedInEnv(name)))
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/tries",
    operation_id = "dbt_list_tries",
    summary = "Tries of a project, newest first",
    description = "At most 50.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("environment" = Option<Uuid>, Query, description = "Only this environment"),
        ("commit" = Option<String>, Query, description = "Only this commit"),
        ("limit" = Option<u32>, Query, description = "1 to 50 (default 50)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtTryList),
        (status = 400, description = "Invalid query", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_tries(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtTryList>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "list tries").await?;
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "environment" => {
                value
                    .parse::<Uuid>()
                    .map_err(|_| invalid("invalid environment"))?;
            }
            "limit" => {
                value.parse::<u32>().map_err(|_| invalid("invalid limit"))?;
            }
            _ => {}
        }
    }
    project(&st, &ctx, id).await?;
    Ok(Json(DbtTryList { items: Vec::new() }))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/tries/{try}",
    operation_id = "dbt_get_try",
    summary = "One try",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("try" = Uuid, Path, description = "Try id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtTry),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or try not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_try(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, _try)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtTry>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "read a try").await?;
    project(&st, &ctx, id).await?;
    Err(not_found("try"))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/tries/{try}/stop",
    operation_id = "dbt_stop_try",
    summary = "Stop a try",
    description = "For the person who started it, or with `dbt:deploy` and \"request\" on the environment. Asking again, or after the end, answers the same.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("try" = Uuid, Path, description = "Try id"),
    ),
    responses(
        (status = 202, description = "Stopping", body = DbtTry),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "`deploy_not_allowed_in_env`, missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or try not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn stop_try(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, _try)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<(StatusCode, Json<DbtTry>)> {
    need(&st, &ctx, &[]).await?;
    project(&st, &ctx, id).await?;
    Err(not_found("try"))
}
