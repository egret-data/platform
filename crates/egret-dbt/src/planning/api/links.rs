//! Link routes of the planning API (spec 9.1 operations 21 to 23).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::{WorkspaceContext, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtResult};
use crate::planning::errors::StoreError;
use crate::planning::read::{self, Reader};
use crate::planning::{links, need_cr_read, need_link};
use crate::routes::DbtState;

use super::issues::charge_write;
use super::{number, uuid};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}/pull-requests/{project}/{cr}",
            axum::routing::put(link_pull_request).delete(unlink_pull_request),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{cr}/issues",
            get(issues_of_pull_request),
        )
}

fn internal(e: sqlx::Error) -> DbtApiError {
    StoreError::Db(e).into()
}

fn audit(
    st: &DbtState,
    ctx: &WorkspaceContext,
    action: &str,
    issue: Uuid,
    detail: serde_json::Value,
) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_plan_issue",
        Some(issue.to_string()),
        detail,
    ));
}

async fn issue_id(st: &DbtState, ws: Uuid, n: i32) -> DbtResult<Uuid> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(n)
    .fetch_optional(&st.planning.db.pool)
    .await
    .map_err(internal)?;
    id.ok_or_else(|| StoreError::NotFound.into())
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/pull-requests/{project}/{cr}",
    summary = "Link a pull request to an issue",
    description = "Links a pull request of a dbt project of this workspace to an issue; merging the pull request into its default branch then closes the issue. Needs `dbt:plan:write` and `dbt:cr:read`. A link made by a keyword in the description stays and cannot be removed here.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
        ("project" = Uuid, Path, description = "dbt project id"),
        ("cr" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid issue number, project id or pull request number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:write or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue or pull request in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_limit_reached` (10 pull requests per issue)", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn link_pull_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n, project, cr)): Path<(String, String, String, String)>,
) -> DbtResult<Json<DbtPlanningIssueDetail>> {
    need_link(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let n = number(&n, "issue number")?;
    let project = uuid(&project, "project id")?;
    let cr = number(&cr, "pull request number")?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    let id = issue_id(&st, ws, n).await?;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let linked = links::link(&mut tx, ws, project, cr, n, by).await?;
    tx.commit().await.map_err(internal)?;
    if linked {
        audit(
            &st,
            &ctx,
            "dbt_plan_issue:link",
            id,
            serde_json::json!({
                "issue_number": n,
                "project_id": project,
                "change_request": cr,
            }),
        );
    }
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let detail = read::load_detail_by_id(&st.planning.db, ws, id, &reader).await?;
    Ok(Json(detail))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/pull-requests/{project}/{cr}",
    summary = "Unlink a pull request from an issue",
    description = "Removes a link made by a person or a branch. A link that the description makes is 409 `plan_link_from_description` and changes nothing; edit the description instead.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
        ("project" = Uuid, Path, description = "dbt project id"),
        ("cr" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 204, description = "Unlinked"),
        (status = 400, description = "Invalid issue number, project id or pull request number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:write or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue, pull request or link in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_link_from_description`", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn unlink_pull_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n, project, cr)): Path<(String, String, String, String)>,
) -> DbtResult<StatusCode> {
    need_link(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let n = number(&n, "issue number")?;
    let project = uuid(&project, "project id")?;
    let cr = number(&cr, "pull request number")?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    let id = issue_id(&st, ws, n).await?;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    links::unlink(&mut tx, ws, project, cr, n, by).await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_plan_issue:unlink",
        id,
        serde_json::json!({
            "issue_number": n,
            "project_id": project,
            "change_request": cr,
        }),
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{cr}/issues",
    summary = "List the issues a pull request links",
    description = "The issues linked to a pull request of this dbt project, each with whether its link comes from the description (which cannot be unticked). `can_edit` says whether the caller may link or unlink from here. Needs `dbt:plan:read` and `dbt:cr:read`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "dbt project id"),
        ("cr" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueLinkList),
        (status = 400, description = "Invalid project id or pull request number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:plan:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such pull request in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn issues_of_pull_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, cr)): Path<(String, String, String)>,
) -> DbtResult<Json<DbtPlanningIssueLinkList>> {
    need_cr_read(&st, &ctx).await?;
    let project = uuid(&id, "project id")?;
    let cr = number(&cr, "pull request number")?;
    let ws = ctx.workspace_id.0;
    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT cr.id FROM dbt.change_requests cr \
           JOIN dbt.projects p ON p.id = cr.project_id AND p.workspace_id = $1 \
          WHERE cr.project_id = $2 AND cr.number = $3",
    )
    .bind(ws)
    .bind(project)
    .bind(cr)
    .fetch_optional(&st.planning.db.pool)
    .await
    .map_err(internal)?;
    if exists.is_none() {
        return Err(StoreError::NotFound.into());
    }
    let rows: Vec<(i32, bool)> = sqlx::query_as(
        "SELECT i.number, COALESCE(bool_or(l.source = 'description'), false) \
           FROM dbt.plan_links l \
           JOIN dbt.plan_issues i ON i.id = l.issue_id AND i.workspace_id = l.workspace_id \
           JOIN dbt.change_requests c ON c.id = l.change_request_id \
                AND c.project_id = l.project_id \
          WHERE l.workspace_id = $1 AND l.project_id = $2 AND c.number = $3 \
            AND i.deleted_at IS NULL \
          GROUP BY i.number \
          ORDER BY i.number",
    )
    .bind(ws)
    .bind(project)
    .bind(cr)
    .fetch_all(&st.planning.db.pool)
    .await
    .map_err(internal)?;
    let numbers: Vec<i32> = rows.iter().map(|(n, _)| *n).collect();
    let refs = read::load_issue_refs(&st.planning.db, ws, &numbers).await?;
    let items: Vec<DbtPlanningIssueLink> = rows
        .into_iter()
        .filter_map(|(n, from_description)| {
            refs.get(&n).cloned().map(|issue| DbtPlanningIssueLink {
                issue,
                from_description,
            })
        })
        .collect();
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let can_edit = reader.write && reader.cr && reader.github;
    Ok(Json(DbtPlanningIssueLinkList { items, can_edit }))
}
