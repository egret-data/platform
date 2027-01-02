//! P4.1 Release & Deploy: releases, deployments, promotion policy and the Home inbox.
//!
//! Every handler authorises first (`dbt:read` plus its own permission), then calls
//! [`crate::release_store::ReleaseRepo`], which holds the state machine. Audit lines are emitted
//! here with the caller as the actor.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, RawQuery, State};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::git::InspectError;
use crate::release_store::Viewer;
use crate::release_store::{AuditNote, NewRelease, ReleaseRepo};
use axum::http::StatusCode;
use egret_core::WorkspaceContext;

use crate::deploy_api::need;
use crate::env_access::{EnvAccessRepo, Want};
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{
    DBT_DEPLOY, DBT_POLICY_MANAGE, DBT_READ, DBT_RELEASE_CREATE, DBT_RELEASE_READ, DBT_RUN_READ,
};

pub(crate) fn body_error(e: JsonRejection) -> DbtApiError {
    egret_core::Error::InvalidInput(format!("invalid request body: {}", e.body_text())).into()
}

const REASON_REQUIRED: &str = "A reason is required to reject";

fn validation(msg: &'static str) -> DbtApiError {
    ApiError::Domain(DbtHttpError::Validation(msg))
}

/// `deploy_api::need` for the release routes, with a 403 that says which permission is missing
/// (`what` finishes "You need <permission> to ..."). The body keeps no `code`.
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

fn bad(msg: &str) -> DbtApiError {
    egret_core::Error::InvalidInput(msg.into()).into()
}

/// What the caller may do with deployments, for the `viewer_can` of every one they read.
pub(crate) async fn viewer(st: &DbtState, ctx: &WorkspaceContext) -> Viewer {
    let allowed = |perm| async move {
        egret_core::authz::require(&*st.pdp, ctx, perm)
            .await
            .is_ok()
    };
    Viewer {
        user: ctx.principal.user_id.0,
        deploy: allowed(DBT_DEPLOY).await,
        manage: allowed(DBT_POLICY_MANAGE).await,
    }
}

fn repo(st: &DbtState) -> ReleaseRepo {
    ReleaseRepo::new(st.projects.db())
}

fn page_limit(l: Option<u32>) -> i64 {
    i64::from(l.unwrap_or(25).clamp(1, 100))
}

fn parse_dep_cursor(c: &str) -> DbtResult<(chrono::DateTime<chrono::Utc>, Uuid)> {
    let (micros, id) = c.split_once('_').ok_or_else(|| bad("invalid cursor"))?;
    let at = micros
        .parse::<i64>()
        .ok()
        .and_then(chrono::DateTime::from_timestamp_micros)
        .ok_or_else(|| bad("invalid cursor"))?;
    Ok((at, id.parse().map_err(|_| bad("invalid cursor"))?))
}

fn emit_all(st: &DbtState, ctx: &WorkspaceContext, notes: impl IntoIterator<Item = AuditNote>) {
    for n in notes {
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ctx.workspace_id.0),
            n.action,
            n.resource_type,
            Some(n.id.to_string()),
            n.detail,
        ));
    }
}

pub(crate) fn emit(
    st: &DbtState,
    ctx: &WorkspaceContext,
    notes: impl IntoIterator<Item = AuditNote>,
) {
    emit_all(st, ctx, notes);
}

/// Audit lines of the activation of a waited deployment: nobody requested it, so the actor is
/// the system, whoever's read happened to settle it.
fn emit_system(st: &DbtState, due: Vec<(Uuid, AuditNote)>) {
    for (ws, n) in due {
        st.audit.emit(egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: Some(ws),
            action: n.action.into(),
            resource_type: n.resource_type.into(),
            resource_id: Some(n.id.to_string()),
            detail: n.detail,
        });
    }
}

/// Activates the approved deployments of the project whose wait has elapsed (best effort: a
/// read must not fail because of it).
async fn settle(st: &DbtState, ctx: &WorkspaceContext, project: Uuid) {
    match repo(st)
        .settle_due(Some(ctx.workspace_id.0), Some(project))
        .await
    {
        Ok(due) => emit_system(st, due),
        Err(e) => tracing::warn!(error = ?e, "settling due deployments failed"),
    }
}

/// Pagination of the releases list.
#[derive(serde::Deserialize)]
struct PageQuery {
    limit: Option<u32>,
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
        .route(&format!("{P}/environments/{{env}}/wap"), put(set_wap))
        .route(
            &format!("{P}/environments/{{env}}/access"),
            get(get_env_access).put(put_env_access),
        )
        .route(
            &format!("{P}/releases/{{release}}/deploy-gate"),
            get(get_deploy_gate),
        )
        .route(
            &format!("{P}/environments/{{env}}/deployments"),
            post(create_deployment),
        )
        .route(
            &format!("{P}/environments/{{env}}/redeploy"),
            post(create_redeploy),
        )
        .route(&format!("{P}/deployments"), get(list_deployments))
        .route(&format!("{P}/deployments/{{dep}}"), get(get_deployment))
        .route(
            &format!("{P}/deployments/{{dep}}/issues"),
            get(get_deployment_issues),
        )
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
    ),
)]
async fn list_releases(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    Query(q): Query<PageQuery>,
) -> DbtResult<Json<DbtReleasePage>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "list releases").await?;
    let cursor = match q.cursor.as_deref() {
        None => None,
        Some(c) => Some(c.parse::<i32>().map_err(|_| bad("invalid cursor"))?),
    };
    Ok(Json(
        repo(&st)
            .list_releases(ctx.workspace_id.0, id, page_limit(q.limit), cursor)
            .await?,
    ))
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
        (status = 422, description = "`commit_not_on_default_branch`: the commit is not on the default branch, or the repository does not have it (\"Commit <sha7> is not on the default branch <branch>\")", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_release(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateReleaseRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtReleaseDto>)> {
    need_to(&st, &ctx, DBT_RELEASE_CREATE, "create releases").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    let sha = req.sha.trim().to_ascii_lowercase();
    if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("sha must be a full 40-character commit hash"));
    }
    let project = st.projects.get(ws, id).await?;
    let releases = repo(&st);
    let cred = match project.git_secret_id {
        Some(sid) => crate::projects::credential(&st, ws, sid)
            .await
            .map_err(|_| {
                ApiError::Domain(DbtHttpError::CloneFailed(
                    "the git credential secret cannot be read",
                ))
            })?,
        None => None,
    };
    let since = releases.latest_sha(ws, id).await?;
    let report = st
        .commits
        .inspect(
            &project.repo_url,
            &project.default_branch,
            cred.as_ref(),
            &sha,
            since.as_deref(),
            &st.egress_policy,
            &*st.resolver,
        )
        .await
        .map_err(|e| match e {
            InspectError::NotOnDefaultBranch => {
                ApiError::Domain(DbtHttpError::CommitNotOnDefaultBranch {
                    sha7: sha.chars().take(7).collect(),
                    branch: project.default_branch.clone(),
                })
            }
            InspectError::Failed(why) => {
                tracing::warn!(error = %why, "release commit could not be read");
                ApiError::Domain(DbtHttpError::CloneFailed(
                    "the repository could not be read",
                ))
            }
        })?;
    let subjects: Vec<&str> = report.log.iter().map(|c| c.subject.as_str()).collect();
    let change_requests = crate::git::change_requests(&[report.head.subject.as_str()]);
    let changelog = report
        .log
        .iter()
        .zip(&subjects)
        .map(|(c, s)| DbtChangelogEntry {
            sha: c.sha.clone(),
            subject: c.subject.clone(),
            author: c.author_name.clone().or_else(|| c.author_email.clone()),
            committed_at: c.committed_at,
            change_request: crate::git::change_requests(&[s]).first().copied(),
        })
        .collect();
    let declared_external: std::collections::BTreeSet<String> =
        crate::external_asset_store::ExternalAssetRepo::new(st.projects.db())
            .names(id)
            .await?
            .into_iter()
            .collect();
    let mut pipelines =
        crate::pipeline_store::prepare_with_external(&report.pipelines, &declared_external);
    let may_query = egret_core::authz::require(&*st.pdp, &ctx, "query:run")
        .await
        .is_ok();
    let may_read_storage =
        egret_core::authz::require(&*st.pdp, &ctx.principal, crate::step_exec::STORAGE_READ)
            .await
            .is_ok();
    for p in &mut pipelines {
        if let Some(spec) = &p.spec {
            p.errors
                .extend(crate::pipeline_notify::member_issues(&st.jobs.repo, ws, spec).await);
            p.errors
                .extend(crate::step_issues::kind_issues(&st, &ctx, spec).await);
            p.errors.extend(
                crate::pipeline_sql::connection_issues(&st.jobs.repo.db(), ws, spec, may_query)
                    .await,
            );
            if let Some(probe) = &st.objects {
                p.errors.extend(
                    crate::pipeline_wait::location_issues(&**probe, ws, spec, may_read_storage)
                        .await,
                );
            }
            p.errors
                .extend(crate::step_script::script_issues(&st, &ctx, spec).await);
            p.errors
                .extend(crate::step_run_operation::permission_issues(&st, &ctx, spec).await);
        }
    }
    let new = NewRelease {
        sha,
        commit_author: report.head.author_email.as_ref().map(|e| e.to_lowercase()),
        dbt_version: project.dbt_version.clone(),
        image_digest: None,
        change_requests,
        changelog,
        pipelines,
        history: report.history,
    };
    let (dto, ev) = releases
        .create_release(ws, id, ctx.principal.user_id.0, &new)
        .await?;
    emit(&st, &ctx, [ev]);
    // The baseline manifest is prepared off the request; a failure only leaves it to the first
    // change request run that needs it.
    if let Some(hook) = st.release_hook.get().cloned() {
        let (release, project) = (dto.id, id);
        tokio::spawn(async move { hook.release_created(project, release).await });
    }
    Ok((StatusCode::CREATED, Json(dto)))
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
    ),
)]
async fn get_release(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, release)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtReleaseDetailDto>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "read releases").await?;
    Ok(Json(
        repo(&st)
            .get_release(ctx.workspace_id.0, id, release)
            .await?,
    ))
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
    ),
)]
async fn update_promotion_policy(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtPromotionPolicy>, JsonRejection>,
) -> DbtResult<Json<DbtEnvironmentDto>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "change a promotion policy").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    let notes = repo(&st).update_policy(ws, id, env, &req).await?;
    emit(&st, &ctx, notes);
    Ok(Json(
        crate::deploy_store::DeployRepo::new(st.projects.db())
            .get_environment(ws, id, env)
            .await?,
    ))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/wap",
    summary = "Turn write-audit-publish on or off for an environment",
    description = "With WAP on, a deployment builds into `<schema>__r<release number>` and publishes `SECURITY DEFINER` views in `<schema>`; the release schemas are denied to everyone but the environment's service account and platform admins. The first deployment after turning it on needs `confirm_adopt` (409 `wap_adoption_required`). Jobs that build models are stopped while it is on (`wap_build_refused`): turning it on returns them in `wap_stopped_jobs`. While a run that builds models is running it cannot be turned on (409 `wap_build_running`). Setting the value it already has is a no-op.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtSetWapRequest,
    responses(
        (status = 200, description = "OK", body = DbtEnvironmentDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "Invalid body", body = ErrorBody),
        (status = 409, description = "`wap_build_running`, or `airflow_environment_mapped`: the environment uses an Airflow instance", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn set_wap(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtSetWapRequest>, JsonRejection>,
) -> DbtResult<Json<DbtEnvironmentDto>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "change write-audit-publish").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    let notes = repo(&st).set_wap(ws, id, env, req.enabled).await?;
    emit(&st, &ctx, notes);
    let mut dto = crate::deploy_store::DeployRepo::new(st.projects.db())
        .get_environment(ws, id, env)
        .await?;
    if req.enabled {
        // Turning safe publish on lists the enabled jobs it will stop.
        dto.wap_stopped_jobs = crate::deploy_store::DeployRepo::new(st.projects.db())
            .list_jobs(ws, id, Some(env))
            .await?
            .into_iter()
            .filter(|j| j.enabled && crate::wap::steps_build_models(&j.steps))
            .map(|j| DbtWapStoppedJob {
                id: j.id,
                name: j.name,
            })
            .collect();
    }
    Ok(Json(dto))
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
    ),
)]
async fn list_deployments(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtDeploymentPage>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "list deployments").await?;
    let ws = ctx.workspace_id.0;
    let mut env = None;
    let mut statuses = Vec::new();
    let mut limit = None;
    let mut cursor = None;
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "environment" => env = Some(v.parse::<Uuid>().map_err(|_| bad("invalid environment"))?),
            "status" => statuses.push(
                serde_json::from_value::<DbtDeploymentStatus>(serde_json::Value::String(
                    v.into_owned(),
                ))
                .map_err(|_| bad("invalid status"))?,
            ),
            "limit" => limit = Some(v.parse::<u32>().map_err(|_| bad("invalid limit"))?),
            "cursor" => cursor = Some(parse_dep_cursor(&v)?),
            _ => {}
        }
    }
    let releases = repo(&st);
    settle(&st, &ctx, id).await;
    Ok(Json(
        releases
            .list_deployments(
                ws,
                id,
                env,
                &statuses,
                page_limit(limit),
                cursor,
                viewer(&st, &ctx).await,
            )
            .await?,
    ))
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
    ),
)]
async fn get_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, dep)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "read deployments").await?;
    settle(&st, &ctx, id).await;
    Ok(Json(
        repo(&st)
            .get_deployment(ctx.workspace_id.0, id, dep, viewer(&st, &ctx).await)
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/issues",
    summary = "List the issues of a dbt deployment",
    description = "The issues linked to a pull request whose change the deployment's release has and the previous release of the environment has not (`brings`), or the reverse (`takes_back`). A first deployment brings everything its release has. Needs `dbt:plan:read` and `dbt:release:read`. No pull request is named.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("dep" = Uuid, Path, description = "Deployment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDeploymentIssues),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_deployment_issues(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, dep)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDeploymentIssues>> {
    const WHAT: &str = "list the issues of a deployment";
    need_to(&st, &ctx, crate::DBT_PLAN_READ, WHAT).await?;
    need_to(&st, &ctx, DBT_RELEASE_READ, WHAT).await?;
    let found = crate::delivery::deployment_issues::issues(
        &st.projects.db(),
        ctx.workspace_id.0,
        id,
        dep,
        chrono::Utc::now(),
    )
    .await?;
    let found = found.ok_or_else(|| egret_core::Error::NotFound("dbt deployment".into()))?;
    Ok(Json(found))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/deployments",
    summary = "Deploy a release to an environment",
    description = "Promote a release, or roll back to an earlier one. A `manual` policy makes the deployment `pending_approval`; a rollback skips approval. One open deployment per environment (`deploy_in_progress`): a promotion behind a `pending_approval` or `approved` one is refused, and the message of an `approved` one says when it activates and that it must be cancelled first. A rollback instead cancels such waiting deployments (reason `Cancelled by rollback to r<N>`) and goes ahead; only a `deploying` one refuses it. A promotion inside a freeze window is refused (`freeze_window`); a rollback is not. Once active, the environment's jobs run on the release's commit from their next run, without cutting a run that is already running.",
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
        (status = 409, description = "The environment already has a deployment `deploying`, `pending_approval` or `approved` and waiting (`deploy_in_progress`); a rollback is refused only for `deploying`", body = ErrorBody),
        (status = 423, description = "The environment is in a freeze window (`freeze_window`)", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtCreateDeploymentRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtDeploymentDetailDto>)> {
    need_to(&st, &ctx, DBT_DEPLOY, "request deployments").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    let want = match req.kind {
        DbtDeploymentKind::Promote | DbtDeploymentKind::Redeploy => Want::Request,
        DbtDeploymentKind::Rollback => Want::Rollback,
    };
    require_env_access(&st, &ctx, id, env, want).await?;
    settle(&st, &ctx, id).await;
    let releases = repo(&st);
    let out = releases
        .create_deployment(ws, id, env, ctx.principal.user_id.0, &req)
        .await?;
    emit(&st, &ctx, out.notes);
    Ok((
        StatusCode::CREATED,
        Json(
            releases
                .get_deployment(ws, id, out.deployment, viewer(&st, &ctx).await)
                .await?,
        ),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/redeploy",
    summary = "Run the current release again through write-audit-publish",
    description = "A `redeploy` deployment of the environment's current release: it builds every model into a fresh `<schema>__r<number>_<build>` schema, audits it and only then points the published views at it. Readers keep seeing the previous data until the audit passes. Same permission, gate, approvals and one-open-deployment rule as a promotion; the deployment says `kind: redeploy` and the release it reruns in `release_id`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtRedeployRequest,
    responses(
        (status = 201, description = "Created", body = DbtDeploymentDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:deploy, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "The environment does not use write-audit-publish (`wap_not_enabled`), has no current release (`wap_no_current_release`), needs `confirm_adopt` (`wap_adoption_required`) or already has an open deployment (`deploy_in_progress`)", body = ErrorBody),
        (status = 404, description = "Project or environment not found", body = ErrorBody),
        (status = 423, description = "The environment is in a freeze window (`freeze_window`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_redeploy(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRedeployRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtDeploymentDetailDto>)> {
    need_to(&st, &ctx, DBT_DEPLOY, "request deployments").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    require_env_access(&st, &ctx, id, env, Want::Request).await?;
    settle(&st, &ctx, id).await;
    let releases = repo(&st);
    let out = releases
        .create_redeploy(ws, id, env, ctx.principal.user_id.0, &req)
        .await?;
    emit(&st, &ctx, out.notes);
    Ok((
        StatusCode::CREATED,
        Json(
            releases
                .get_deployment(ws, id, out.deployment, viewer(&st, &ctx).await)
                .await?,
        ),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/approve",
    summary = "Approve a dbt deployment",
    description = "403 `self_approval` when the caller requested the deployment, or authored a commit of the release (\"You authored a commit in this release, so you cannot approve it\").",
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
    ),
)]
async fn approve_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, dep)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need_to(&st, &ctx, DBT_DEPLOY, "approve deployments").await?;
    let ws = ctx.workspace_id.0;
    let env = EnvAccessRepo::new(st.projects.db())
        .deployment_env(id, dep)
        .await?;
    require_env_access(&st, &ctx, id, env, Want::Approve).await?;
    let releases = repo(&st);
    let out = releases
        .approve(ws, id, dep, ctx.principal.user_id.0)
        .await?;
    emit(&st, &ctx, out.notes);
    Ok(Json(
        releases
            .get_deployment(ws, id, dep, viewer(&st, &ctx).await)
            .await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/reject",
    summary = "Reject a dbt deployment",
    description = "A `reason` is required: without one the answer is 400 `validation` (\"A reason is required to reject\"). 403 `self_approval` as for approving.",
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
    ),
)]
async fn reject_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, dep)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtRejectDeploymentRequest>, JsonRejection>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    need_to(&st, &ctx, DBT_DEPLOY, "reject deployments").await?;
    // Whatever is wrong with the body, the caller is told what to add, not what serde saw.
    let Json(req) = body.map_err(|_| validation(REASON_REQUIRED))?;
    let reason = req.reason.trim();
    if reason.is_empty() {
        return Err(validation(REASON_REQUIRED));
    }
    if reason.chars().count() > 1000 {
        return Err(validation("The reason must be at most 1000 characters"));
    }
    let ws = ctx.workspace_id.0;
    let env = EnvAccessRepo::new(st.projects.db())
        .deployment_env(id, dep)
        .await?;
    require_env_access(&st, &ctx, id, env, Want::Approve).await?;
    let releases = repo(&st);
    let out = releases
        .reject(ws, id, dep, ctx.principal.user_id.0, reason)
        .await?;
    emit(&st, &ctx, out.notes);
    Ok(Json(
        releases
            .get_deployment(ws, id, dep, viewer(&st, &ctx).await)
            .await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/cancel",
    summary = "Cancel a dbt deployment",
    description = "While the deployment is `pending_approval` or `approved` (waiting for its `wait_minutes`), not once it is `deploying`. Allowed for the requester and for whoever holds `dbt:policy:manage`. A rollback cancels the deployments waiting in its environment the same way.",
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
        (status = 409, description = "The deployment has already started, finished or been decided: it is not `pending_approval` or `approved`", body = ErrorBody),
        (status = 404, description = "Project or object not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn cancel_deployment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, dep)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtDeploymentDetailDto>> {
    // The requester (who holds `dbt:deploy`) or whoever manages the promotion policy.
    need_to(&st, &ctx, DBT_READ, "cancel deployments").await?;
    let manager = egret_core::authz::require(&*st.pdp, &ctx, DBT_POLICY_MANAGE)
        .await
        .is_ok();
    if !manager {
        need_to(
            &st,
            &ctx,
            DBT_DEPLOY,
            "cancel deployments, unless you hold dbt:policy:manage",
        )
        .await?;
    }
    let ws = ctx.workspace_id.0;
    let releases = repo(&st);
    let out = releases
        .cancel(ws, id, dep, ctx.principal.user_id.0, manager)
        .await?;
    emit(&st, &ctx, out.notes);
    Ok(Json(
        releases
            .get_deployment(ws, id, dep, viewer(&st, &ctx).await)
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/inbox",
    summary = "Home inbox",
    description = "What needs the caller: deployments waiting for their approval and failed runs of jobs they own (both need `dbt:release:read`), and pull requests (`dbt:read` and `dbt:cr:read`; `kind: change_request`, `status`: `changes_requested`, `approved`, `merge_blocked_by_host`, and `needs_review`, where a review someone asked for also needs `dbt:review`). `override_used` and `policy_invalid` need `dbt:policy:manage`; `override_used` names the pull request's title only to someone who also holds `dbt:cr:read`. Also the caller's unread mentions and assignments (`kind: plan_notice`, `status`: `mentioned` or `assigned`; one item per issue or pull request).",
    tag = "dbt",
    params(WorkspacePath),
    responses(
        (status = 200, description = "OK", body = DbtInboxPage),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn inbox(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(slug): Path<String>,
) -> DbtResult<Json<DbtInboxPage>> {
    need_to(&st, &ctx, DBT_READ, "read the inbox").await?;
    let ws = ctx.workspace_id.0;
    let user = ctx.principal.user_id.0;
    let releases = repo(&st);
    let mut items = Vec::new();
    // Deployments and failed runs need `dbt:release:read`; change requests only `dbt:read`, so
    // an editor who opens change requests hears about them without any release permission.
    if egret_core::authz::require(&*st.pdp, &ctx, DBT_RELEASE_READ)
        .await
        .is_ok()
    {
        if let Ok(due) = releases.settle_due(Some(ws), None).await {
            emit_system(&st, due);
        }
        if egret_core::authz::require(&*st.pdp, &ctx, DBT_DEPLOY)
            .await
            .is_ok()
        {
            items.extend(releases.approvals_waiting(ws, user, &slug).await?);
        }
        items.extend(releases.failed_runs(ws, user, &slug).await?);
    }
    let manages_policy = egret_core::authz::require(&*st.pdp, &ctx, DBT_POLICY_MANAGE)
        .await
        .is_ok();
    let reads_crs = egret_core::authz::require(&*st.pdp, &ctx, crate::DBT_CR_READ)
        .await
        .is_ok();
    let can_review = reads_crs
        && egret_core::authz::require(&*st.pdp, &ctx, crate::DBT_REVIEW)
            .await
            .is_ok();
    items.extend(
        crate::change_inbox::items(
            &st.projects.db().pool,
            ws,
            &slug,
            user,
            manages_policy,
            reads_crs,
            can_review,
        )
        .await?,
    );
    // Mentions and assignments: each side only for somebody who may open it now, so a failed
    // check leaves those items out.
    let reads_plans = egret_core::authz::require(&*st.pdp, &ctx, crate::DBT_PLAN_READ)
        .await
        .is_ok();
    items.extend(
        crate::planning::notices::inbox_items(
            &st.projects.db().pool,
            ws,
            &slug,
            user,
            reads_plans,
            reads_crs,
        )
        .await
        .map_err(|e| egret_core::http::ApiError::from(egret_core::Error::Internal(e.into())))?,
    );
    // Lateness of a source is shown to whoever can read the runs (the Health page it opens).
    if egret_core::authz::require(&*st.pdp, &ctx, DBT_RUN_READ)
        .await
        .is_ok()
    {
        items.extend(crate::freshness::inbox_items(&st.jobs.repo.freshness(), ws, &slug).await?);
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    Ok(Json(DbtInboxPage { items }))
}

/// The environment's access list narrows `dbt:deploy`: 403 `deploy_not_allowed_in_env` when it
/// lists somebody and the caller is not on it with the right flag.
pub(crate) async fn require_env_access(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    env: Uuid,
    want: Want,
) -> DbtResult<()> {
    let ws = ctx.workspace_id.0;
    let access = EnvAccessRepo::new(st.projects.db());
    let name = access.env_name(ws, project, env).await?;
    let standing = access.standing(ws, env, ctx.principal.user_id.0).await?;
    if standing.allows(want) {
        Ok(())
    } else {
        Err(ApiError::Domain(DbtHttpError::DeployNotAllowedInEnv(name)))
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/access",
    summary = "Who may deploy to an environment",
    description = "The access list narrows `dbt:deploy` for one environment. An empty list (`restricted: false`) keeps the old behaviour: everyone with `dbt:deploy` may request, approve and roll back. A non-empty list restricts each action to the principals whose row has the matching flag; a user matches by id, a group or role by name. Reading needs `dbt:read` and `dbt:release:read` (ws_admin by default), not `dbt:environment:read`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtEnvAccess),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or environment not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_env_access(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
) -> DbtResult<Json<DbtEnvAccess>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "read environment access").await?;
    let access = EnvAccessRepo::new(st.projects.db());
    access.env_name(ctx.workspace_id.0, id, env).await?;
    Ok(Json(access.list(env).await?))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/environments/{env}/access",
    summary = "Replace the access list of an environment",
    description = "Replaces the whole list. An empty `items` lifts the restriction. 400 for a duplicate principal, a row with no right, an unknown user, role or group, or more than 200 rows. Audited as `dbt_environment:access_set`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("env" = Uuid, Path, description = "Environment id"),
    ),
    request_body = DbtPutEnvAccessRequest,
    responses(
        (status = 200, description = "OK", body = DbtEnvAccess),
        (status = 400, description = "Invalid body", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or environment not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn put_env_access(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, env)): Path<(String, Uuid, Uuid)>,
    body: Result<Json<DbtPutEnvAccessRequest>, JsonRejection>,
) -> DbtResult<Json<DbtEnvAccess>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "change environment access").await?;
    let Json(req) = body.map_err(body_error)?;
    let ws = ctx.workspace_id.0;
    let access = EnvAccessRepo::new(st.projects.db());
    let note = access
        .replace(ws, id, env, ctx.principal.user_id.0, &req)
        .await?;
    emit(&st, &ctx, note);
    Ok(Json(access.list(env).await?))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
struct DeployGateQuery {
    /// The environment to deploy to.
    environment: Uuid,
    /// `promote` (default), `rollback` or `redeploy`.
    kind: Option<DbtDeployGateKind>,
    /// First daily partition of a backfill. The server counts the partitions from
    /// `backfill_from` and `backfill_to` (both included).
    backfill_from: Option<chrono::NaiveDate>,
    /// Last daily partition of a backfill.
    backfill_to: Option<chrono::NaiveDate>,
    /// Only says "this is a backfill". The number is not trusted: without a range the server
    /// treats it as a backfill over many partitions.
    partitions: Option<u32>,
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/releases/{release}/deploy-gate",
    summary = "Why a release cannot go to an environment yet",
    description = "The deploy gate, in the requirement shape of the merge gate. `POST .../deployments` and `approve` apply the same rules (environment access, approvals needed, freeze window, open deployment). A production backfill over more than one partition always needs an approval; the server counts the partitions from `backfill_from` and `backfill_to`, and a backfill it cannot count counts as many. A range that ends before it starts is 400 `validation`. A mapped Airflow environment also has `airflow_ready`, `dags_load`, `dag_ids_free` and `removed_dag_running`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("release" = Uuid, Path, description = "Release id"),
        DeployGateQuery,
    ),
    responses(
        (status = 200, description = "OK", body = DbtDeployGate),
        (status = 400, description = "The backfill range ends before it starts", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:release:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, release or environment not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_deploy_gate(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, release)): Path<(String, Uuid, Uuid)>,
    Query(q): Query<DeployGateQuery>,
) -> DbtResult<Json<DbtDeployGate>> {
    need_to(&st, &ctx, DBT_RELEASE_READ, "read the deploy gate").await?;
    let holds = egret_core::authz::require(&*st.pdp, &ctx, DBT_DEPLOY)
        .await
        .is_ok();
    let partitions =
        crate::deploy_gate::count_partitions(q.partitions, q.backfill_from.zip(q.backfill_to))
            .map_err(|e| ApiError::Domain(DbtHttpError::Validation(e)))?;
    let facts = crate::deploy_gate::gather(
        &st.projects.db(),
        ctx.workspace_id.0,
        id,
        release,
        q.environment,
        q.kind.unwrap_or(DbtDeployGateKind::Promote),
        partitions,
        ctx.principal.user_id.0,
        holds,
    )
    .await?;
    Ok(Json(crate::deploy_gate::evaluate_deploy_gate(&facts)))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_releases,
        create_release,
        get_release,
        update_promotion_policy,
        set_wap,
        get_env_access,
        put_env_access,
        get_deploy_gate,
        list_deployments,
        get_deployment,
        get_deployment_issues,
        create_deployment,
        create_redeploy,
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
        DbtSetWapRequest,
        DbtWapState,
        DbtWapStoppedJob,
        DbtDeploymentStatus,
        DbtDeploymentKind,
        DbtApprovalDecision,
        DbtDeploymentApprovalDto,
        DbtUserRef,
        DbtDeploymentViewerCan,
        DbtDeploymentEvent,
        DbtDeploymentTimeline,
        DbtDeploymentPhaseEvent,
        DbtDeploymentPhase,
        DbtDeploymentWap,
        DbtWapAudit,
        DbtWapAuditTest,
        DbtWapPublish,
        DbtWapGcState,
        DbtDeploymentDto,
        DbtDeploymentDetailDto,
        DbtDeploymentPage,
        DbtDeploymentIssuesState,
        DbtDeploymentIssues,
        DbtCreateDeploymentRequest,
        DbtRedeployRequest,
        DbtRejectDeploymentRequest,
        DbtInboxKind,
        DbtInboxItem,
        DbtInboxPage,
        DbtAccessPrincipalKind,
        DbtEnvAccessItem,
        DbtEnvAccess,
        DbtEnvAccessPut,
        DbtPutEnvAccessRequest,
        DbtEnvViewerCan,
        DbtDeployGateKind,
        DbtDeployGateViewer,
        DbtDeployGate,
    ))
)]
pub struct ReleaseApi;
