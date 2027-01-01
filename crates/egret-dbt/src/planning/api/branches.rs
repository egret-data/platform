//! "Create a branch" on an issue (slice A10, T7).

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::WorkspacePath;
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::cr_api::open_host;
use crate::error::{DbtApiError, DbtResult};
use crate::planning::branches::{self, NewBranch};
use crate::planning::errors::{PlanError, StoreError};
use crate::planning::{need_cr_read, need_write};
use crate::routes::DbtState;
use crate::DBT_DEVELOP;

use super::{body, issues::charge_write, number};

pub(crate) fn router() -> Router<DbtState> {
    Router::new().route(
        "/ws/{workspace}/dbt/plan/issues/{n}/branches",
        post(create_branch).delete(remove_branch),
    )
}

/// The id and title of the live issue with this number.
async fn issue_of(st: &DbtState, ws: Uuid, n: i32) -> DbtResult<(Uuid, String)> {
    let issue: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, title FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(n)
    .fetch_optional(&st.planning.db.pool)
    .await
    .map_err(|e| DbtApiError::from(StoreError::Db(e)))?;
    Ok(issue.ok_or(StoreError::NotFound)?)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/branches",
    summary = "Create a branch for an issue",
    description = "Creates a branch at the head of the project's default branch on GitHub and ties it to the issue: the first pull request opened from it is linked to the issue. `project_id` may be left out when exactly one dbt project has a GitHub connection; a name left out is `<number>-<title>` in lower-case ASCII. Needs `dbt:plan:write`, `dbt:develop` and `dbt:cr:read`.",
    tag = "dbt",
    params(WorkspacePath, ("n" = i32, Path, description = "Issue number (shown as EG-<n>)")),
    request_body = DbtPlanningCreateBranch,
    responses(
        (status = 201, description = "Created", body = DbtPlanningBranch),
        (status = 400, description = "Invalid body or name, or several projects and no `project_id` (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:write, dbt:develop or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue or project in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_branch_exists`", body = ErrorBody),
        (status = 422, description = "`plan_no_git_host`, `git_host_not_connected` or `git_host_unauthorized`", body = ErrorBody),
        (status = 429, description = "More than 60 issue writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 502, description = "`git_host_error` or `git_host_unreachable`; no branch was created", body = ErrorBody),
        (status = 503, description = "`git_host_unreachable`: GitHub did not say whether the branch was created", body = ErrorBody),
    ),
)]
pub(crate) async fn create_branch(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningCreateBranch>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningBranch>)> {
    need_write(&st, &ctx).await?;
    need_cr_read(&st, &ctx).await?;
    need_to(&st, &ctx, DBT_DEVELOP, "create a branch").await?;
    let n = number(&n, "issue number")?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    charge_write(&st, ws, by)?;
    let (issue, title) = issue_of(&st, ws, n).await?;
    let connected = branches::connected_projects(&st.planning.db, ws).await?;
    let project = match req.project_id {
        Some(id) => {
            st.projects.get(ws, id).await?;
            if !connected.iter().any(|p| p.id == id) {
                return Err(PlanError::NoGitHost.into());
            }
            id
        }
        None => match connected.as_slice() {
            [] => return Err(PlanError::NoGitHost.into()),
            [only] => only.id,
            _ => {
                return Err(PlanError::Invalid(
                    "choose a dbt project: more than one has a GitHub connection".into(),
                )
                .into())
            }
        },
    };
    let name = req
        .name
        .unwrap_or_else(|| branches::default_name(n, &title));
    let (host, repo, dto) = open_host(&st, ws, project).await?;
    branches::check_name(&name, &dto.default_branch)
        .map_err(|why| PlanError::Invalid(why.into()))?;
    st.may_write(ws, project, &*host, &repo).await?;
    let new = NewBranch {
        ws,
        user: by,
        issue,
        project,
        default_branch: dto.default_branch,
        repo,
        name: name.clone(),
        host,
    };
    // On its own task: a client that goes away must not stop it halfway.
    let task = tokio::spawn(async move {
        let mut unknown = false;
        let done = branches::create(&st.planning.db, new, &mut unknown).await;
        if done.is_ok() || unknown {
            let mut detail = serde_json::json!({"issue_number": n, "project_id": project});
            if unknown {
                detail["outcome"] = "unknown".into();
            }
            st.audit.emit(egret_audit::mutation_for(
                &ctx.principal,
                Some(ws),
                "dbt_plan_issue:create_branch",
                "dbt_plan_issue",
                Some(issue.to_string()),
                detail,
            ));
        }
        done
    });
    task.await
        .map_err(|e| egret_core::Error::Internal(e.into()))??;
    let project = DbtPlanningProjectRef {
        id: project,
        name: dto.name,
    };
    Ok((
        StatusCode::CREATED,
        Json(branches::branch_of(project, name)),
    ))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/branches",
    summary = "Remove a branch from an issue",
    description = "Removes Egret's record that ties a listed branch to the issue, so a pull request opened from it is no longer linked. The branch on GitHub is not touched. Needs `dbt:plan:write`, `dbt:develop` and `dbt:cr:read`.",
    tag = "dbt",
    params(WorkspacePath, ("n" = i32, Path, description = "Issue number (shown as EG-<n>)")),
    request_body = DbtPlanningRemoveBranch,
    responses(
        (status = 204, description = "Removed from the issue"),
        (status = 400, description = "Invalid body (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:write, dbt:develop or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue, or the issue lists no such branch", body = ErrorBody),
        (status = 429, description = "More than 60 issue writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn remove_branch(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningRemoveBranch>, JsonRejection>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    need_cr_read(&st, &ctx).await?;
    need_to(&st, &ctx, DBT_DEVELOP, "remove a branch from an issue").await?;
    let n = number(&n, "issue number")?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    charge_write(&st, ws, by)?;
    let issue = issue_of(&st, ws, n).await?.0;
    branches::remove(&st.planning.db, ws, by, issue, req.project_id, &req.name).await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt_plan_issue:remove_branch",
        "dbt_plan_issue",
        Some(issue.to_string()),
        serde_json::json!({"issue_number": n, "project_id": req.project_id, "name": req.name}),
    ));
    Ok(StatusCode::NO_CONTENT)
}
