//! Issue routes of the planning API (spec 9.1 operations 2 to 5): create, get, update, delete.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_core::http::ErrorBody;
use egret_core::{WorkspaceContext, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtResult};
use crate::planning::errors::{PlanError, StoreError};
use crate::planning::people;
use crate::planning::read::{self, Reader};
use crate::planning::store::{self, IssuePatch, NewIssue};
use crate::planning::{mentioning, rules};
use crate::planning::{need_read, need_write};
use crate::routes::DbtState;
use crate::DBT_MANAGE;

use super::{body, number};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route("/ws/{workspace}/dbt/plan/issues", post(create_issue))
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}",
            get(get_issue).patch(update_issue).delete(delete_issue),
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

/// Counts this write against the person's 60 issue writes a minute.
pub(crate) fn charge_write(st: &DbtState, ws: Uuid, user: Uuid) -> DbtResult<()> {
    if st.planning.issue_writes.admit(ws, user) {
        Ok(())
    } else {
        Err(egret_core::Error::TooManyRequests.into())
    }
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/issues",
    summary = "Create an issue",
    description = "Creates an issue numbered `EG-<n>`; the title is the only required field. `status: \"done\"` creates a closed issue (as \"Add item\" in the Done column does). A sub-issue starts at level 1 below its parent; the parent keeps its status.",
    tag = "dbt",
    params(WorkspacePath),
    request_body = DbtPlanningCreateIssue,
    responses(
        (status = 201, description = "Created", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid body (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`plan_parent_cycle`, `plan_depth_limit`, `plan_children_limit` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_parent_not_found`, `plan_label_not_found`, `plan_milestone_not_found`, `plan_person_not_allowed`, `plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 issue writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw_body: Result<Json<DbtPlanningCreateIssue>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningIssueDetail>)> {
    need_write(&st, &ctx).await?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    charge_write(&st, ws, by)?;
    let assignees = store::distinct(&req.assignees.unwrap_or_default());
    if assignees.len() > store::MAX_ASSIGNEES {
        return Err(PlanError::TooMany {
            field: "assignees",
            max: store::MAX_ASSIGNEES as u32,
        }
        .into());
    }
    // Checked before the transaction opens: the transaction holds a connection of the pool
    // for its locks, and checking a person takes connections of its own.
    for uid in &assignees {
        if !people::can_read_plans(&st, ws, *uid).await? {
            return Err(PlanError::PersonNotAllowed.into());
        }
    }
    let description = req.description.unwrap_or_default();
    rules::check_description(&description)?;
    let mut checked = assignees.clone();
    mentioning::check_readers(&st, ws, by, "", &description, &mut checked).await?;
    let new = NewIssue {
        title: req.title,
        description,
        r#type: req.r#type,
        status: req.status.unwrap_or(DbtPlanningStatus::Todo),
        parent: req.parent,
        milestone: req.milestone,
        assignees: assignees.clone(),
        labels: req.labels.unwrap_or_default(),
    };
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let written = store::create(&mut tx, ws, by, new, &checked).await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_plan_issue:create",
        written.id,
        serde_json::json!({ "number": written.number }),
    );
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let detail = read::load_detail_by_id(&st.planning.db, ws, written.id, &reader).await?;
    Ok((StatusCode::CREATED, Json(detail)))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}",
    summary = "Get an issue",
    description = "The issue, its description, parent, children and viewer flags. Unknown, deleted and in another workspace are the same 404. `pull_requests` is `null` for a reader without `dbt:cr:read` (`pull_requests_count` stays); `branches` lists the branches created here that no pull request has been opened from and pull request events are left out.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid issue number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn get_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
) -> DbtResult<Json<DbtPlanningIssueDetail>> {
    need_read(&st, &ctx).await?;
    let n = number(&n, "issue number")?;
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let detail =
        read::load_detail_by_number(&st.planning.db, ctx.workspace_id.0, n, &reader).await?;
    Ok(Json(detail))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}",
    summary = "Update an issue",
    description = "Fields that are absent stay unchanged; `type`, `parent` and `milestone` given as `null` are cleared. `assignees` and `labels` replace the whole set. `text_version` is required with `title` or `description`; an old one is 409 `plan_issue_stale` with `details.current`. `status: \"done\"` without `close_reason` closes as completed; a status other than done on a closed issue reopens it.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    request_body = DbtPlanningUpdateIssue,
    responses(
        (status = 200, description = "OK", body = DbtPlanningIssueDetail),
        (status = 400, description = "Invalid body (`invalid_input`) or issue number", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_issue_stale` (`details.current` has title, description and version), `plan_parent_cycle`, `plan_depth_limit`, `plan_children_limit` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_parent_not_found`, `plan_label_not_found`, `plan_milestone_not_found`, `plan_person_not_allowed`, `plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 issue writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateIssue>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningIssueDetail>> {
    need_write(&st, &ctx).await?;
    let n = number(&n, "issue number")?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    charge_write(&st, ws, by)?;
    let patch = IssuePatch {
        title: req.title,
        description: req.description,
        text_version: req.text_version,
        r#type: req.r#type,
        status: req.status,
        close_reason: req.close_reason,
        parent: req.parent,
        milestone: req.milestone,
        assignees: req.assignees.map(|want| store::distinct(&want)),
        labels: req.labels,
    };
    // The assignees this patch would add are checked before the transaction opens: the
    // transaction holds a connection of the pool for its locks, and checking a person takes
    // connections of its own. Under the lock the store verifies nothing else was added.
    let mut checked: Vec<Uuid> = Vec::new();
    if let Some(want) = &patch.assignees {
        if want.len() > store::MAX_ASSIGNEES {
            return Err(PlanError::TooMany {
                field: "assignees",
                max: store::MAX_ASSIGNEES as u32,
            }
            .into());
        }
        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.plan_issues \
             WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
        )
        .bind(ws)
        .bind(n)
        .fetch_optional(&st.planning.db.pool)
        .await
        .map_err(internal)?;
        if let Some(issue_id) = exists {
            let have: Vec<Uuid> = sqlx::query_scalar(
                "SELECT user_id FROM dbt.plan_assignees WHERE workspace_id = $1 AND issue_id = $2",
            )
            .bind(ws)
            .bind(issue_id)
            .fetch_all(&st.planning.db.pool)
            .await
            .map_err(internal)?;
            for uid in want {
                if !have.contains(uid) {
                    if !people::can_read_plans(&st, ws, *uid).await? {
                        return Err(PlanError::PersonNotAllowed.into());
                    }
                    checked.push(*uid);
                }
            }
        }
    }
    if let Some(description) = &patch.description {
        rules::check_description(description)?;
        let old: Option<String> = sqlx::query_scalar(
            "SELECT description FROM dbt.plan_issues \
             WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
        )
        .bind(ws)
        .bind(n)
        .fetch_optional(&st.planning.db.pool)
        .await
        .map_err(internal)?;
        if let Some(old) = old {
            mentioning::check_readers(&st, ws, by, &old, description, &mut checked).await?;
        }
    }
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let written = store::update(&mut tx, ws, by, n, patch, &checked).await?;
    tx.commit().await.map_err(internal)?;
    if !written.changed.is_empty() {
        audit(
            &st,
            &ctx,
            "dbt_plan_issue:update",
            written.id,
            serde_json::json!({ "number": written.number, "fields": written.changed }),
        );
    }
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let detail = read::load_detail_by_id(&st.planning.db, ws, written.id, &reader).await?;
    Ok(Json(detail))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}",
    summary = "Delete an issue",
    description = "Soft delete; the sub-issues become top issues, with an event on each. Only the creator or someone with `dbt:manage`. A deleted issue answers 404 on every route and its number is not used again.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid issue number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    let n = number(&n, "issue number")?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    charge_write(&st, ws, by)?;
    let row: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, created_by FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(n)
    .fetch_optional(&st.planning.db.pool)
    .await
    .map_err(internal)?;
    let Some((id, created_by)) = row else {
        return Err(StoreError::NotFound.into());
    };
    let manages = egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE)
        .await
        .is_ok();
    if created_by != Some(by) && !manages {
        return Err(PlanError::NotAuthor.into());
    }
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    store::delete(&mut tx, ws, by, n).await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_plan_issue:delete",
        id,
        serde_json::json!({ "number": n }),
    );
    Ok(StatusCode::NO_CONTENT)
}
