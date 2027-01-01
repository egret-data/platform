//! Milestone routes of the planning API (spec 9.1 operations 16 to 19).

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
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
use crate::planning::milestones::{self, MilestonePatch, NewMilestone};
use crate::planning::{need_read, need_write};
use crate::routes::DbtState;

use super::issues::charge_write;
use super::{body, milestone_state, uuid};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/milestones",
            get(list_milestones).post(create_milestone),
        )
        .route(
            "/ws/{workspace}/dbt/plan/milestones/{milestone}",
            axum::routing::patch(update_milestone).delete(delete_milestone),
        )
}

fn internal(e: sqlx::Error) -> DbtApiError {
    StoreError::Db(e).into()
}

fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, id: Uuid, detail: serde_json::Value) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_plan_milestone",
        Some(id.to_string()),
        detail,
    ));
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/milestones",
    summary = "List milestones",
    description = "Ordered by due date, those without one last, then by title. `state` is `open` (default), `closed` or `all`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("state" = Option<DbtPlanningMilestoneState>, Query, description = "open (default), closed or all"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningMilestoneList),
        (status = 400, description = "`invalid_input` (state)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_milestones(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningMilestoneList>> {
    need_read(&st, &ctx).await?;
    let state = milestone_state(raw.0)?;
    let (items, open, closed) =
        milestones::list(&st.planning.db, ctx.workspace_id.0, state).await?;
    Ok(Json(DbtPlanningMilestoneList {
        items,
        open,
        closed,
    }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/milestones",
    summary = "Create a milestone",
    description = "A title of 1 to 100 characters, unique in the workspace (any case). A due date in the past passes. At most 200 milestones per workspace.",
    tag = "dbt",
    params(WorkspacePath),
    request_body = DbtPlanningCreateMilestone,
    responses(
        (status = 201, description = "Created", body = DbtPlanningMilestone),
        (status = 400, description = "Invalid body (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`plan_milestone_exists` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_milestone(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw_body: Result<Json<DbtPlanningCreateMilestone>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningMilestone>)> {
    need_write(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let milestone = milestones::create(
        &mut tx,
        ws,
        by,
        NewMilestone {
            title: req.title,
            description: req.description.unwrap_or_default(),
            due_date: req.due_date,
        },
    )
    .await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_plan_milestone:create",
        milestone.r#ref.id,
        serde_json::json!({"fields": ["title", "description", "due_date"]}),
    );
    Ok((StatusCode::CREATED, Json(milestone)))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/milestones/{milestone}",
    summary = "Edit a milestone",
    description = "Fields that are absent stay unchanged; `due_date: null` clears it. Closing a milestone keeps its issues and takes it out of the picker.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("milestone" = Uuid, Path, description = "Milestone id"),
    ),
    request_body = DbtPlanningUpdateMilestone,
    responses(
        (status = 200, description = "OK", body = DbtPlanningMilestone),
        (status = 400, description = "Invalid body (`invalid_input`) or milestone id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such milestone in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_milestone_exists`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_milestone(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, milestone)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateMilestone>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningMilestone>> {
    need_write(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let id = uuid(&milestone, "milestone id")?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let (milestone, changed) = milestones::update(
        &mut tx,
        ws,
        id,
        MilestonePatch {
            title: req.title,
            description: req.description,
            due_date: req.due_date,
            closed: req.closed,
        },
    )
    .await?;
    tx.commit().await.map_err(internal)?;
    if !changed.is_empty() {
        audit(
            &st,
            &ctx,
            "dbt_plan_milestone:update",
            id,
            serde_json::json!({"fields": changed}),
        );
    }
    Ok(Json(milestone))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/milestones/{milestone}",
    summary = "Delete a milestone",
    description = "Its issues stay, without a milestone, with an event on each.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("milestone" = Uuid, Path, description = "Milestone id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid milestone id (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such milestone in this workspace", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_milestone(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, milestone)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let id = uuid(&milestone, "milestone id")?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    milestones::delete(&mut tx, ws, by, id).await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_plan_milestone:delete",
        id,
        serde_json::json!({}),
    );
    Ok(StatusCode::NO_CONTENT)
}
