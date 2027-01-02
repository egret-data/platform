//! Route table and OpenAPI fragment. Every route is real, the pools routes and
//! `GET /dbt/runs` included; none answers 501.

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRef, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_auth::session::SessionService;
use egret_core::authz::Pdp;
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;
use std::sync::Arc;

use crate::error::{DbtApiError, DbtResult};
use crate::projects;
use crate::proxy::{self, Call};
use crate::runs;
use crate::sessions_api;
use crate::store::ProjectRepo;
use crate::{DBT_DEVELOP, DBT_MANAGE, DBT_READ};
use axum::extract::Path;
use reqwest::Method;
use uuid::Uuid;

/// State of [`dbt_router`]. Grows (db, launcher, audit) as handlers land.
#[derive(Clone)]
pub struct DbtState {
    /// Signs backfill plan tokens; derived from the server's secret key, never stored.
    pub plan_key: Arc<Vec<u8>>,
    pub sessions: SessionService,
    pub workspaces: WorkspaceRepo,
    pub authz: Authorizer,
    pub pdp: Arc<dyn Pdp>,
    pub projects: ProjectRepo,
    pub secrets: egret_secrets::WorkspaceSecretStore,
    pub audit: egret_audit::AuditSink,
    /// Operator egress policy (`automation.webhook_allow_hosts`) for repository hosts.
    pub egress_policy: egret_egress::SsrfPolicy,
    pub resolver: Arc<dyn egret_egress::Resolver>,
    /// `airflow.enabled`: while false no environment counts as mapped and every write of
    /// Airflow deployments, DAG checks and tries answers 422 `airflow_not_ready`.
    pub airflow_enabled: bool,
    /// Checks a project's default branch on the remote when it is saved.
    pub branches: Arc<dyn crate::git::BranchProbe>,
    /// Checks a project's subdirectory on the configured branch when it is saved.
    pub subdirectories: Arc<dyn crate::git::SubdirectoryProbe>,
    /// Reads the commit a release is made from.
    pub commits: Arc<dyn crate::git::CommitInspector>,
    /// Session launcher state machine; `None` (`dbt.launcher = "none"`) keeps the session
    /// routes at 503 `dbt_not_configured` after their permission check.
    pub studio: Option<Arc<crate::sessions::SessionManager>>,
    /// The dbt minors this server can run in sessions: the configured pod images, or only `1.10`
    /// for the dev subprocess launcher (`DbtConfig::supported_dbt_versions`).
    pub supported_dbt_versions: Vec<&'static str>,
    /// The dbt minors job runs can use: the configured pod images for the Kubernetes executor,
    /// or only `1.10` for the dev process executor
    /// (`DbtConfig::job_supported_dbt_versions`).
    pub supported_job_dbt_versions: Vec<&'static str>,
    /// dbt runs: invocation history, engine lookup and the per-run engine token.
    pub runs: crate::runs::Runs,
    /// Job runs: the ephemeral-pod runner and its store.
    pub jobs: crate::job_runner::JobRunner,
    /// The hidden workflow flows of scheduled jobs; `None` when the workflow engine is not part
    /// of this process (a scheduled job is then stored and never fired).
    pub flows: Option<Arc<dyn egret_dbt_api::ports::JobFlowPort>>,
    /// The hidden flows of scheduled pipelines (`managed_by = 'release'`); `None` as `flows`.
    pub pipeline_flows: Option<Arc<dyn egret_dbt_api::ports::PipelineFlowPort>>,
    /// Git host connection, change requests and CI (P4.2).
    pub changes: crate::change_store::ChangeRepo,
    /// CI runs, settings and the status outbox (P4.2).
    pub ci: crate::ci_store::CiRepo,
    /// `dbt.ci_stale_days`: the default of a project's `stale_days`.
    pub ci_stale_days: i32,
    /// `dbt.preview_enabled`: data preview of a CI schema, off by default.
    pub preview_enabled: bool,
    /// Reads rows of a CI schema for the preview; `None` keeps the preview unavailable.
    /// Set once at start-up by the process that runs CI (`None` elsewhere).
    pub release_hook: Arc<std::sync::OnceLock<Arc<dyn crate::ReleaseHook>>>,
    /// Evaluates asset triggers after an external publish (G2). Set once at start-up; while
    /// empty a publish starts nothing.
    pub asset_hook: Arc<std::sync::OnceLock<Arc<dyn crate::AssetPublishHook>>>,
    /// The container runner of `script.container` steps (R1.5); `None` when this process has
    /// none (`workflow.container_runner = none`), and a file with such a step is then refused.
    pub script: Option<Arc<dyn egret_dbt_api::ports::ScriptRunPort>>,
    pub engine_sql: Option<Arc<dyn crate::engine_sql::EngineSql>>,
    /// Looks at storage locations for `wait.object` steps; `None` skips the location checks
    /// at validate and release (a run still checks).
    pub objects: Option<Arc<dyn crate::pipeline_wait::ObjectProbe>>,
    /// Opens the project's git host with its token (GitHub through egress; a fake in tests).
    pub githosts: Arc<dyn crate::githost::GitHostFactory>,
    /// Base URL a person or a git host reaches this egret on (`automation.browser_url`, else
    /// `automation.public_url`), for the webhook URL and the links in commit statuses.
    pub public_url: String,
    /// The public webhook: kill switch and rate limiter.
    pub hooks: crate::webhook::Hooks,
    /// Slice A10 planning: its database handle and per-person write rate limiters.
    pub planning: crate::planning::Planning,
}

impl FromRef<DbtState> for SessionService {
    fn from_ref(s: &DbtState) -> Self {
        s.sessions.clone()
    }
}
impl FromRef<DbtState> for WorkspaceRepo {
    fn from_ref(s: &DbtState) -> Self {
        s.workspaces.clone()
    }
}
impl FromRef<DbtState> for Authorizer {
    fn from_ref(s: &DbtState) -> Self {
        s.authz.clone()
    }
}

fn body_error(e: JsonRejection) -> DbtApiError {
    egret_core::Error::InvalidInput(format!("invalid request body: {}", e.body_text())).into()
}

#[derive(serde::Deserialize)]
struct PathQuery {
    /// Missing is answered by the session server (400) so the query is never rejected before authz.
    #[serde(default)]
    path: String,
}

#[derive(serde::Deserialize)]
struct LimitQuery {
    limit: Option<u32>,
}

#[derive(serde::Deserialize)]
struct AfterQuery {
    after: Option<u64>,
}

#[derive(serde::Deserialize)]
struct SelectQuery {
    select: Option<String>,
}

#[derive(serde::Deserialize)]
struct FilesQuery {
    path: Option<String>,
    recursive: Option<bool>,
}

/// Mounted under `/api` by `egret-server`, behind the CSRF layer.
pub fn dbt_router() -> Router<DbtState> {
    crate::deploy_api::deploy_router()
        .merge(crate::release_api::release_router())
        .merge(crate::rollout::api::rollout_router())
        .merge(crate::wap_schedule::api::schedule_router())
        .merge(crate::change_api::change_router())
        .merge(crate::review_api::review_router())
        .merge(crate::reviewers::reviewer_router())
        .merge(crate::design_api::design_router())
        .merge(crate::pipeline_api::pipeline_router())
        .merge(crate::external_asset_api::external_asset_router())
        .merge(crate::observability_api::observability_router())
        .merge(crate::planning::api::planning_router())
        .merge(project_router())
}

fn project_router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/projects",
            get(list_projects).post(create_project),
        )
        .route(
            "/ws/{workspace}/dbt/git-secrets",
            get(list_git_secrets).post(create_git_secret),
        )
        .route(
            "/ws/{workspace}/dbt/git-secrets/{id}",
            axum::routing::delete(delete_git_secret),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}",
            get(get_project)
                .patch(update_project)
                .delete(delete_project),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/test-connection",
            post(test_project_connection),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session",
            post(start_session).get(get_session).delete(stop_session),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/files",
            get(list_files),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/file",
            get(read_file).put(save_file).delete(delete_file),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/file/move",
            post(move_file),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/status",
            get(git_status),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/diff",
            get(git_diff),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/branches",
            get(git_branches),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/pull",
            post(git_pull),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/commit",
            post(git_commit),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/push",
            post(git_push),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/checkout",
            post(git_checkout),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/branch",
            post(git_create_branch),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/revert",
            post(git_revert),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/git/prune",
            post(git_prune),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/preview",
            post(preview),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/build-upstream",
            post(build_upstream),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/compile",
            post(compile),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/invocations",
            post(start_invocation).get(list_invocations),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/invocations/{invocation_id}",
            get(get_invocation),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/invocations/{invocation_id}/logs",
            get(invocation_logs),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/invocations/{invocation_id}/cancel",
            post(cancel_invocation),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/manifest/lineage",
            get(manifest_lineage),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/manifest/index",
            get(manifest_index),
        )
        .route("/ws/{workspace}/dbt/projects/{id}/session/lint", post(lint))
        .route(
            "/ws/{workspace}/dbt/projects/{id}/session/format",
            post(format),
        )
}

// ── Handlers (contract only) ────────────────────────────────────────────────

/// While Airflow is off, no answer shows an environment as mapped.
fn shown(st: &DbtState, project: &mut DbtProjectDto) {
    if !st.airflow_enabled {
        project.try_environment_id = None;
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects",
    summary = "List dbt projects",
    description = "Projects of the workspace, newest first.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = Vec<DbtProjectDto>),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_projects(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
) -> DbtResult<Json<Vec<DbtProjectDto>>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_READ).await?;
    let mut projects = st.projects.list(ctx.workspace_id.0).await?;
    projects.iter_mut().for_each(|p| shown(&st, p));
    Ok(Json(projects))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/git-secrets",
    summary = "List git credentials a project can use",
    description = "Workspace secrets of type basic-auth (token) or ssh-auth (deploy key): id, name and kind only, never a value. Needs dbt:develop (not secret:use) so the editor can show a picker; attaching one to a project needs secret:use in this workspace (or the Platform secret:read).",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = Vec<DbtGitSecretDto>),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_git_secrets(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
) -> DbtResult<Json<Vec<DbtGitSecretDto>>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let all = st
        .secrets
        .list(Some(ctx.workspace_id.0))
        .await
        .map_err(|e| egret_core::Error::Internal(e.into()))?;
    Ok(Json(
        all.into_iter()
            .filter(|m| !m.system_managed)
            .filter_map(|m| {
                let kind = if m.r#type == egret_secrets::secret_type::BASIC_AUTH {
                    "token"
                } else if m.r#type == egret_secrets::secret_type::SSH_AUTH {
                    "deploy_key"
                } else {
                    return None;
                };
                Some(DbtGitSecretDto {
                    id: m.id,
                    name: m.name,
                    kind: kind.into(),
                })
            })
            .collect(),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/git-secrets",
    summary = "Create a git credential",
    description = "Seals a token (username + personal access token) or an ssh deploy key as a workspace secret a project can then use. The value is write-only: no response, list or audit line carries it. Needs dbt:manage and the bind right (secret:use in this workspace, or the Platform secret:read).",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    request_body = DbtCreateGitSecretRequest,
    responses(
        (status = 201, description = "Created", body = DbtGitSecretDto),
        (status = 400, description = "Invalid field (unknown kind, missing username or value, bad name)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:manage, or the dbt module is disabled for this workspace; `code: git_secret_bind_forbidden` when only the bind right is missing", body = ErrorBody),
        (status = 409, description = "A secret with this name exists (`code: secret_name_taken`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_git_secret(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    body: Result<Json<DbtCreateGitSecretRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtGitSecretDto>)> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok((
        StatusCode::CREATED,
        Json(projects::create_git_secret(&st, &ctx, req).await?),
    ))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/git-secrets/{id}",
    summary = "Delete a git credential",
    description = "Only a git credential of this workspace; anything else is 404. Blocked while a project uses it.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Secret id"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:manage, or the dbt module is disabled for this workspace; `code: git_secret_bind_forbidden` when only the bind right is missing", body = ErrorBody),
        (status = 404, description = "No such git credential in this workspace", body = ErrorBody),
        (status = 409, description = "Still attached to a project (`code: secret_in_use`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_git_secret(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<StatusCode> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE).await?;
    projects::delete_git_secret(&st, &ctx, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects",
    summary = "Create dbt project",
    description = "A project with this name exists.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    request_body = DbtCreateProjectRequest,
    responses(
        (status = 201, description = "OK", body = DbtProjectDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:manage, or the dbt module is disabled for this workspace. Without the bind right (secret:use in this workspace, or the Platform secret:read), `code` says why: `git_secret_bind_forbidden` when attaching a credential, `git_host_change_requires_bind` when moving a credentialed repository to another host, port or transport", body = ErrorBody),
        (status = 409, description = "A project with this name already exists", body = ErrorBody),
        (status = 400, description = "Invalid field", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 422, description = "The engine cannot enforce a personal schema (`personal_schema_unsupported`), the repository host is internal address space (`repo_host_blocked`), the default branch is not on the remote (`default_branch_not_found`), or the subdirectory is not in the repository on that branch (`subdirectory_not_found`; only checked when the remote is reachable, a save is not blocked by a Git outage)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_project(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    body: Result<Json<DbtCreateProjectRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtProjectDto>)> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE).await?;
    // The body is parsed AFTER authorisation, so a caller without `dbt:manage` gets 403 whatever
    // they send, never a body-shape error.
    let Json(req) = body.map_err(body_error)?;
    let created = projects::create(&st, &ctx, req).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}",
    summary = "Get dbt project",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtProjectDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_project(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtProjectDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_READ).await?;
    let mut project = st.projects.get(ctx.workspace_id.0, id).await?;
    shown(&st, &mut project);
    Ok(Json(project))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/projects/{id}",
    summary = "Update dbt project",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtUpdateProjectRequest,
    responses(
        (status = 200, description = "OK", body = DbtProjectDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:manage, or the dbt module is disabled for this workspace. Without the bind right (secret:use in this workspace, or the Platform secret:read), `code` says why: `git_secret_bind_forbidden` when attaching a credential, `git_host_change_requires_bind` when moving a credentialed repository to another host, port or transport", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "A project with this name already exists, or (`code` `project_repository_in_use`) `repo_url` names another repository and the project already has pull requests. A rename or transfer passes when the git host reports the same repository id for the new name", body = ErrorBody),
        (status = 400, description = "Invalid field", body = ErrorBody),
        (status = 422, description = "The engine cannot enforce a personal schema (`personal_schema_unsupported`), the repository host is internal address space (`repo_host_blocked`), the default branch is not on the remote (`default_branch_not_found`), or the subdirectory is not in the repository on that branch (`subdirectory_not_found`; only checked when the remote is reachable, a save is not blocked by a Git outage)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn update_project(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtUpdateProjectRequest>, JsonRejection>,
) -> DbtResult<Json<DbtProjectDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE).await?;
    let Json(req) = body.map_err(body_error)?;
    let mut project = projects::update(&st, &ctx, id, req).await?;
    shown(&st, &mut project);
    Ok(Json(project))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}",
    summary = "Delete dbt project",
    description = "Sessions of the project are stopped first; working copies are removed.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "An environment of the project uses an Airflow instance (`airflow_environment_mapped`), or the project has running sessions", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_project(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<StatusCode> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE).await?;
    projects::delete(&st, &ctx, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/test-connection",
    summary = "Test dbt project connection",
    description = "Clone dry-run with the project's git credential, and engine reachability as the caller.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtTestConnectionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn test_project_connection(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtTestConnectionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE).await?;
    Ok(Json(projects::test_connection(&st, &ctx, id).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session",
    summary = "Start or resume dbt session",
    description = "Idempotent: returns the caller's existing session when one is live. 422 `personal_schema_unsupported` when the project's engine cannot enforce a personal schema.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtSessionDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 422, description = "`personal_schema_unsupported`: the project's engine cannot enforce a personal schema", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`)", body = ErrorBody),
    ),
)]
async fn start_session(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtSessionDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    Ok(Json(sessions_api::start(&st, &ctx, id).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session",
    summary = "Get dbt session",
    description = "State, branch and git summary of the caller's session. 404 when the caller has none.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtSessionDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "The project does not exist, or the caller has no session", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`)", body = ErrorBody),
    ),
)]
async fn get_session(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtSessionDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    Ok(Json(sessions_api::get(&st, &ctx, id).await?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session",
    summary = "Stop dbt session",
    description = "Stops the pod; the working copy volume stays. Restart is stop then start.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtSessionDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`)", body = ErrorBody),
    ),
)]
async fn stop_session(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtSessionDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    Ok(Json(sessions_api::stop(&st, &ctx, id).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/files",
    summary = "List dbt project files",
    description = "Flat listing with git status flags; the client builds the tree. The repository is cloned when the session becomes ready, so a missing subdirectory or branch fails the session at Start (`error` names them); a call that still reaches the first clone reports `subdirectory_not_found` and `default_branch_not_found`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("path" = Option<String>, Query, description = "Directory to list; empty is the project root"),
        ("recursive" = Option<bool>, Query, description = "List the whole subtree; default false"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtFileTreeDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 422, description = "`subdirectory_not_found` or `default_branch_not_found`: the project subdirectory or default branch is not in the repository (the session is then `failed`; fix the project and start again). The session fails at Start when it becomes ready; a call that reaches the first clone first reports it too", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn list_files(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<FilesQuery>,
) -> DbtResult<Json<DbtFileTreeDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let mut c = Call::get("/fs/list").q("path", q.path.unwrap_or_default());
    if q.recursive == Some(true) {
        c = c.q("recursive", "true");
    }
    Ok(Json(proxy::forward(&st, &ctx, id, c).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/file",
    summary = "Read dbt project file",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("path" = String, Query, description = "File path relative to the project root"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtFileContentDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn read_file(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<PathQuery>,
) -> DbtResult<Json<DbtFileContentDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let c = Call::get("/fs/file").q("path", q.path);
    Ok(Json(proxy::forward(&st, &ctx, id, c).await?))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/file",
    summary = "Save dbt project file",
    description = "Creates the file when it does not exist. 409 `file_changed` when `base_sha256` no longer matches.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("path" = String, Query, description = "File path relative to the project root"),
    ),
    request_body = DbtSaveFileRequest,
    responses(
        (status = 200, description = "OK", body = DbtSaveFileResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`, or `file_changed` when the file changed since `base_sha256`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn save_file(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<PathQuery>,
    body: Result<Json<DbtSaveFileRequest>, JsonRejection>,
) -> DbtResult<Json<DbtSaveFileResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    let c = Call::get("/fs/file")
        .with(Method::PUT)
        .q("path", q.path)
        .body(&req);
    Ok(Json(proxy::forward(&st, &ctx, id, c).await?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/file",
    summary = "Delete dbt project file",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("path" = String, Query, description = "File path relative to the project root"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`, or the target path already exists", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn delete_file(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<PathQuery>,
) -> DbtResult<StatusCode> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let c = Call::get("/fs/file")
        .with(Method::DELETE)
        .q("path", q.path.clone());
    proxy::forward_raw(&st, &ctx, id, c).await?;
    proxy::audit(
        &st,
        &ctx,
        "dbt_file:delete",
        id,
        serde_json::json!({ "path": q.path }),
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/file/move",
    summary = "Rename or move dbt project file",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtMoveFileRequest,
    responses(
        (status = 200, description = "OK", body = DbtFileEntryDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`, or the target path already exists", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn move_file(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtMoveFileRequest>, JsonRejection>,
) -> DbtResult<Json<DbtFileEntryDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    let c = Call::get("/fs/move").with(Method::POST).body(&req);
    let out = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(
        &st,
        &ctx,
        "dbt_file:move",
        id,
        serde_json::json!({ "from": req.from, "to": req.to }),
    );
    Ok(Json(out))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/status",
    summary = "Get git status",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtGitStatusDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_status(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtGitStatusDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    Ok(Json(
        proxy::forward(&st, &ctx, id, Call::get("/git/status")).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/diff",
    summary = "Get git diff of a file",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("path" = String, Query, description = "File path relative to the project root"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtGitDiffDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_diff(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<PathQuery>,
) -> DbtResult<Json<DbtGitDiffDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let c = Call::get("/git/diff").q("path", q.path);
    Ok(Json(proxy::forward(&st, &ctx, id, c).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/branches",
    summary = "List git branches",
    description = "Local and remote-tracking branches.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtGitBranchesDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_branches(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtGitBranchesDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    Ok(Json(
        proxy::forward(&st, &ctx, id, Call::get("/git/branches")).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/pull",
    summary = "Pull from the git remote",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtGitPullRequest,
    responses(
        (status = 200, description = "OK", body = DbtGitActionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_pull(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtGitPullRequest>, JsonRejection>,
) -> DbtResult<Json<DbtGitActionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    let c = Call::get("/git/pull")
        .with(Method::POST)
        .body(&req)
        .remote();
    let out: DbtGitActionResponse = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(&st, &ctx, "dbt_git:pull", id, serde_json::json!({}));
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/commit",
    summary = "Commit changes",
    description = "422 `protected_branch` on the project's default branch: create a branch first.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtGitCommitRequest,
    responses(
        (status = 200, description = "OK", body = DbtGitActionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 422, description = "`protected_branch`: the current branch is the project's protected default branch", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_commit(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtGitCommitRequest>, JsonRejection>,
) -> DbtResult<Json<DbtGitActionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    let c = Call::get("/git/commit").with(Method::POST).body(&req);
    let out: DbtGitActionResponse = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(
        &st,
        &ctx,
        "dbt_git:commit",
        id,
        serde_json::json!({ "sha": out.sha, "paths": req.paths.as_ref().map(|p| p.len()) }),
    );
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/push",
    summary = "Push the current branch",
    description = "422 `protected_branch` on the project's default branch. A project with a git host connection asks the host first which repository is under the name, and pushes nothing when it is another one.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtGitPushRequest,
    responses(
        (status = 200, description = "OK", body = DbtGitActionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned. Or the repository under the project's name is not the one it is connected to", body = ErrorBody),
        (status = 422, description = "`protected_branch`: the current branch is the project's protected default branch. Or `git_host_unauthorized`: the git host connection's token is refused", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 502, description = "The git host connection's host did not answer which repository is under the name; nothing was pushed", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_push(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtGitPushRequest>, JsonRejection>,
) -> DbtResult<Json<DbtGitActionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    // The session pushes with the project's git secret to the repository under the stored name.
    // Only a connected project has a host to ask which repository that is.
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    if st.changes.git_host(ws, id).await?.is_some() {
        let (host, repo, _) = crate::cr_api::open_host(&st, ws, id).await?;
        st.may_write(ws, id, &*host, &repo).await?;
    }
    let c = Call::get("/git/push")
        .with(Method::POST)
        .body(&req)
        .remote();
    let out: DbtGitActionResponse = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(
        &st,
        &ctx,
        "dbt_git:push",
        id,
        serde_json::json!({ "branch": out.status.branch }),
    );
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/checkout",
    summary = "Check out a git branch",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtGitCheckoutRequest,
    responses(
        (status = 200, description = "OK", body = DbtGitActionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`, or the checkout would overwrite uncommitted changes", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_checkout(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtGitCheckoutRequest>, JsonRejection>,
) -> DbtResult<Json<DbtGitActionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    let c = Call::get("/git/checkout").with(Method::POST).body(&req);
    let out: DbtGitActionResponse = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(
        &st,
        &ctx,
        "dbt_git:checkout",
        id,
        serde_json::json!({ "branch": req.branch }),
    );
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/branch",
    summary = "Create and check out a git branch",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtGitCreateBranchRequest,
    responses(
        (status = 200, description = "OK", body = DbtGitActionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_create_branch(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtGitCreateBranchRequest>, JsonRejection>,
) -> DbtResult<Json<DbtGitActionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    let c = Call::get("/git/branch").with(Method::POST).body(&req);
    let out: DbtGitActionResponse = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(
        &st,
        &ctx,
        "dbt_git:create_branch",
        id,
        serde_json::json!({ "name": req.name, "from": req.from }),
    );
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/revert",
    summary = "Discard working-tree changes",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtGitRevertRequest,
    responses(
        (status = 200, description = "OK", body = DbtGitActionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_revert(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtGitRevertRequest>, JsonRejection>,
) -> DbtResult<Json<DbtGitActionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    let c = Call::get("/git/revert").with(Method::POST).body(&req);
    let out: DbtGitActionResponse = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(
        &st,
        &ctx,
        "dbt_git:revert",
        id,
        serde_json::json!({ "paths": req.paths.as_ref().map(|p| p.len()) }),
    );
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/git/prune",
    summary = "Prune merged and stale git branches",
    description = "Removes local branches already merged into the default branch and stale remote-tracking refs.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtGitActionResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn git_prune(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtGitActionResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let c = Call::get("/git/prune").with(Method::POST).remote();
    let out: DbtGitActionResponse = proxy::forward(&st, &ctx, id, c).await?;
    proxy::audit(&st, &ctx, "dbt_git:prune", id, serde_json::json!({}));
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/preview",
    summary = "Preview a model or SQL",
    description = "Compiles and runs the SQL with the caller's engine identity. Upstream models must exist in the personal schema (build them first).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtPreviewRequest,
    responses(
        (status = 200, description = "OK", body = DbtPreviewResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid request", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`upstream_not_built`: the engine reports a relation or schema that does not exist, and `details.missing` lists the upstream models to build (`details.build_select` is the selector; `POST …/session/build-upstream` builds them). `session_not_ready`: the pod is starting or the personal schema is being provisioned. `session_busy`: another command is running", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn preview(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtPreviewRequest>, JsonRejection>,
) -> DbtResult<Json<DbtPreviewResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(runs::preview(&st, &ctx, id, req).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/build-upstream",
    summary = "Build the upstream models a preview needs",
    description = "Starts `dbt build --select +a +b` in the caller's personal schema for the models a preview listed in `upstream_not_built` (`details.missing`). Each name is checked; the answer is the invocation, to follow like any other (`GET …/session/invocations/{inv}`). When it succeeds, preview again.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtBuildUpstreamRequest,
    responses(
        (status = 202, description = "OK", body = DbtInvocationDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid request: no models, more than 50, or a name that is not a model name", body = ErrorBody),
        (status = 404, description = "Project or session not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned. `session_busy`: another command is running", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`)", body = ErrorBody),
    ),
)]
async fn build_upstream(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtBuildUpstreamRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtInvocationDto>)> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(runs::build_upstream(&st, &ctx, id, req).await?),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/compile",
    summary = "Compile a model or SQL",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtCompileRequest,
    responses(
        (status = 200, description = "OK", body = DbtCompileResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid request", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn compile(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCompileRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCompileResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(runs::compile(&st, &ctx, id, req).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/invocations",
    summary = "Run a dbt command",
    description = "argv is built server-side from an allowlist; the run is queued and returned immediately.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtStartInvocationRequest,
    responses(
        (status = 202, description = "OK", body = DbtInvocationDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid request", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn start_invocation(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtStartInvocationRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtInvocationDto>)> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(runs::start(&st, &ctx, id, req).await?),
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/invocations",
    summary = "List dbt invocations",
    description = "Newest first.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("limit" = Option<u32>, Query, description = "Page size, default 50, at most 200"),
    ),
    responses(
        (status = 200, description = "OK", body = Vec<DbtInvocationDto>),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_invocations(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<LimitQuery>,
) -> DbtResult<Json<Vec<DbtInvocationDto>>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    st.projects.get(ctx.workspace_id.0, id).await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let rows = st
        .runs
        .repo
        .list(
            ctx.workspace_id.0,
            id,
            ctx.principal.user_id.0,
            i64::from(limit),
        )
        .await?;
    Ok(Json(rows.into_iter().map(|r| r.dto).collect()))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/invocations/{invocation_id}",
    summary = "Get dbt invocation",
    description = "Summary and per-node results.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("invocation_id" = Uuid, Path, description = "Invocation id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtInvocationDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_invocation(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, inv)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtInvocationDetailDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let rec = st
        .runs
        .repo
        .get(ctx.workspace_id.0, id, ctx.principal.user_id.0, inv)
        .await?;
    Ok(Json(rec.detail()))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/invocations/{invocation_id}/logs",
    summary = "Stream dbt invocation logs",
    description = "`text/event-stream`, one event per log line; after completion the full log is replayed and the stream closes.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("invocation_id" = Uuid, Path, description = "Invocation id"),
        ("after" = Option<u64>, Query, description = "Resume after this `seq`"),
    ),
    responses(
        (status = 200, description = "A `text/event-stream` of log lines (`DbtLogLineDto` as JSON data)", content_type = "text/event-stream", body = DbtLogLineDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn invocation_logs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, inv)): Path<(String, Uuid, Uuid)>,
    Query(q): Query<AfterQuery>,
) -> DbtResult<runs::LogStream> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    // Ownership first; the stream itself only reads the database.
    st.runs
        .repo
        .get(ctx.workspace_id.0, id, ctx.principal.user_id.0, inv)
        .await?;
    Ok(runs::log_stream(
        st.runs.repo.clone(),
        inv,
        q.after.unwrap_or(0),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/invocations/{invocation_id}/cancel",
    summary = "Cancel a dbt invocation",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("invocation_id" = Uuid, Path, description = "Invocation id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtInvocationDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn cancel_invocation(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, inv)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtInvocationDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    Ok(Json(runs::cancel(&st, &ctx, id, inv).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/manifest/lineage",
    summary = "Get dbt lineage graph",
    description = "Nodes and edges from `manifest.json`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("select" = Option<String>, Query, description = "dbt node selection with graph operators, e.g. `2+model+2`"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtLineageDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn manifest_lineage(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<SelectQuery>,
) -> DbtResult<Json<DbtLineageDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let mut c = Call::get("/manifest/lineage");
    if let Some(sel) = q.select.filter(|s| !s.is_empty()) {
        c = c.q("select", sel);
    }
    Ok(Json(proxy::forward(&st, &ctx, id, c).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/manifest/index",
    summary = "Get dbt manifest index",
    description = "Models, sources, macros and columns for editor autocomplete. A session where nothing has been compiled yet answers 200 with empty `nodes` and `macros`, not an error.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtManifestIndexDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn manifest_index(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtManifestIndexDto>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    Ok(Json(
        proxy::forward(&st, &ctx, id, Call::get("/manifest/index")).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/lint",
    summary = "Lint a SQL file",
    description = "sqlfluff (jinja templater, not the dbt templater, so no warehouse connection is needed) on the editor text in `sql`, or on the saved file when `sql` is absent. The project `.sqlfluff` wins over the egret defaults (dialect trino). With `fix` the response also carries `fixed_sql`; `diagnostics` always describe the input text.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtLintRequest,
    responses(
        (status = 200, description = "OK", body = DbtLintResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid request: bad path or body, a path that is not a .sql file, input over 1 MiB, a run over the 30 s deadline, or a tool failure (`lint_failed` / `format_failed`, one line, no traceback)", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned; `session_busy`: two lint or format runs are already in flight", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn lint(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtLintRequest>, JsonRejection>,
) -> DbtResult<Json<DbtLintResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(runs::lint(&st, &ctx, id, req).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/session/format",
    summary = "Format a SQL file",
    description = "sqlfmt on the editor text in `sql`, or on the saved file when `sql` is absent. `unchanged` is true when the text was already formatted. A project `pyproject.toml` `[tool.sqlfmt]` is honoured.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    request_body = DbtFormatRequest,
    responses(
        (status = 200, description = "OK", body = DbtFormatResponse),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:develop, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid request: bad path or body, a path that is not a .sql file, input over 1 MiB, a run over the 30 s deadline, or a tool failure (`lint_failed` / `format_failed`, one line, no traceback)", body = ErrorBody),
        (status = 404, description = "Project, session or path not found", body = ErrorBody),
        (status = 409, description = "`session_not_ready`: the pod is starting or the personal schema is being provisioned; `session_busy`: two lint or format runs are already in flight", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`dbt_not_configured`: dbt Studio is not enabled on this server (`dbt.launcher = none`). Or `session_tls_failed`: egret could not complete the TLS handshake with the session pod (the session is then `failed`; reopen it)", body = ErrorBody),
    ),
)]
async fn format(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtFormatRequest>, JsonRejection>,
) -> DbtResult<Json<DbtFormatResponse>> {
    egret_core::authz::require(&*st.pdp, &ctx, DBT_DEVELOP).await?;
    let Json(req) = body.map_err(body_error)?;
    Ok(Json(runs::format(&st, &ctx, id, req).await?))
}

/// OpenAPI fragment for `/api/ws/{workspace}/dbt…`. Component schemas carry a `Dbt` prefix
/// because component names are global once the fragments merge.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_projects,
        list_git_secrets,
        create_git_secret,
        delete_git_secret,
        create_project,
        get_project,
        update_project,
        delete_project,
        test_project_connection,
        start_session,
        get_session,
        stop_session,
        list_files,
        read_file,
        save_file,
        delete_file,
        move_file,
        git_status,
        git_diff,
        git_branches,
        git_pull,
        git_commit,
        git_push,
        git_checkout,
        git_create_branch,
        git_revert,
        git_prune,
        preview,
        build_upstream,
        compile,
        start_invocation,
        list_invocations,
        get_invocation,
        invocation_logs,
        cancel_invocation,
        manifest_lineage,
        manifest_index,
        lint,
        format,
    ),
    components(schemas(
        DbtProjectDto,
        DbtEngineKind,
        DbtAdapterCapabilities,
        DbtGitSecretDto,
        DbtCreateGitSecretRequest,
        DbtCreateProjectRequest,
        DbtUpdateProjectRequest,
        DbtProbeResult,
        DbtTestConnectionResponse,
        DbtSessionState,
        DbtSessionDto,
        DbtGitSummaryDto,
        DbtFileKind,
        DbtGitStatusFlag,
        DbtFileEntryDto,
        DbtFileTreeDto,
        DbtFileEncoding,
        DbtFileContentDto,
        DbtSaveFileRequest,
        DbtSaveFileResponse,
        DbtMoveFileRequest,
        DbtGitChangeDto,
        DbtGitStatusDto,
        DbtGitDiffDto,
        DbtGitBranchDto,
        DbtGitBranchesDto,
        DbtGitPullRequest,
        DbtGitCommitRequest,
        DbtGitPushRequest,
        DbtGitCheckoutRequest,
        DbtGitCreateBranchRequest,
        DbtGitRevertRequest,
        DbtGitActionResponse,
        DbtPreviewRequest,
        DbtBuildUpstreamRequest,
        DbtPreviewResponse,
        DbtCompileRequest,
        DbtCompileResponse,
        DbtCommand,
        DbtStartInvocationRequest,
        DbtInvocationKind,
        DbtInvocationStatus,
        DbtInvocationSummaryDto,
        DbtInvocationDto,
        DbtNodeResultDto,
        DbtInvocationDetailDto,
        DbtLogLineDto,
        DbtLineageNodeDto,
        DbtLineageEdgeDto,
        DbtLineageDto,
        DbtIndexColumnDto,
        DbtIndexNodeDto,
        DbtIndexMacroDto,
        DbtManifestIndexDto,
        DbtLintRequest,
        DbtLintDiagnosticDto,
        DbtLintResponse,
        DbtFormatRequest,
        DbtFormatResponse,
        egret_core::ColumnMeta,
        ErrorBody,
    )),
    tags((name = "dbt", description = "dbt Studio: projects, per-user sessions, files, git, preview, runs, lineage")),
)]
struct DbtApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    use utoipa::OpenApi;
    let mut api = DbtApi::openapi();
    api.merge(crate::deploy_api::DeployApi::openapi());
    api.merge(crate::release_api::ReleaseApi::openapi());
    api.merge(crate::wap_schedule::api::ScheduleApi::openapi());
    api.merge(crate::change_api::ChangeApi::openapi());
    api.merge(crate::review_api::ReviewApi::openapi());
    api.merge(crate::reviewers::ReviewersApi::openapi());
    api.merge(crate::design_api::DesignApi::openapi());
    api.merge(crate::pipeline_api::PipelineApi::openapi());
    api.merge(crate::external_asset_api::ExternalAssetApi::openapi());
    api.merge(crate::observability_api::ObservabilityApi::openapi());
    api.merge(crate::planning::api::openapi());
    api.merge(crate::rollout::api::RolloutApi::openapi());
    api
}
