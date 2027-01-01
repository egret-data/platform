//! Label routes of the planning API (spec 9.1 operations 12 to 15).

use axum::extract::rejection::JsonRejection;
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
use crate::planning::labels::{self, LabelPatch};
use crate::planning::{need_read, need_write};
use crate::routes::DbtState;

use super::issues::charge_write;
use super::{body, uuid};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/labels",
            get(list_labels).post(create_label),
        )
        .route(
            "/ws/{workspace}/dbt/plan/labels/{label}",
            axum::routing::patch(update_label).delete(delete_label),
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
        "dbt_plan_label",
        Some(id.to_string()),
        detail,
    ));
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/labels",
    summary = "List labels",
    description = "Labels of the workspace, by name.",
    tag = "dbt",
    params(WorkspacePath),
    responses(
        (status = 200, description = "OK", body = DbtPlanningLabelList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_labels(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
) -> DbtResult<Json<DbtPlanningLabelList>> {
    need_read(&st, &ctx).await?;
    let items = labels::list(&st.planning.db, ctx.workspace_id.0).await?;
    Ok(Json(DbtPlanningLabelList { items }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/labels",
    summary = "Create a label",
    description = "A label name of 1 to 50 characters, unique in the workspace (any case); the default colour is `gray`. Hidden characters anywhere in the name are refused. At most 200 labels per workspace.",
    tag = "dbt",
    params(WorkspacePath),
    request_body = DbtPlanningCreateLabel,
    responses(
        (status = 201, description = "Created", body = DbtPlanningLabel),
        (status = 400, description = "Invalid body (`invalid_input`), including an unknown colour", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 409, description = "`plan_label_exists` or `plan_limit_reached`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_label(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw_body: Result<Json<DbtPlanningCreateLabel>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningLabel>)> {
    need_write(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let label = labels::create(&mut tx, ws, &req.name, req.color).await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_plan_label:create",
        label.id,
        serde_json::json!({"fields": ["name", "color"]}),
    );
    Ok((StatusCode::CREATED, Json(label)))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/labels/{label}",
    summary = "Edit a label",
    description = "Renames or recolours a label; a name equal to another label's in any case is 409 `plan_label_exists`, its own name in another case passes.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("label" = Uuid, Path, description = "Label id"),
    ),
    request_body = DbtPlanningUpdateLabel,
    responses(
        (status = 200, description = "OK", body = DbtPlanningLabel),
        (status = 400, description = "Invalid body (`invalid_input`) or label id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such label in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_label_exists`", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` (`details.field`, `details.max`)", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_label(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, label)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateLabel>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningLabel>> {
    need_write(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let id = uuid(&label, "label id")?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let (label, changed) = labels::update(
        &mut tx,
        ws,
        id,
        LabelPatch {
            name: req.name,
            color: req.color,
        },
    )
    .await?;
    tx.commit().await.map_err(internal)?;
    if !changed.is_empty() {
        audit(
            &st,
            &ctx,
            "dbt_plan_label:update",
            id,
            serde_json::json!({"fields": changed}),
        );
    }
    Ok(Json(label))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/labels/{label}",
    summary = "Delete a label",
    description = "Removes the label from every issue, with an event on each.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("label" = Uuid, Path, description = "Label id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid label id (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such label in this workspace", body = ErrorBody),
        (status = 429, description = "More than 60 planning writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_label(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, label)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    charge_write(&st, ctx.workspace_id.0, ctx.principal.user_id.0)?;
    let id = uuid(&label, "label id")?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    labels::delete(&mut tx, ws, by, id).await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_plan_label:delete",
        id,
        serde_json::json!({}),
    );
    Ok(StatusCode::NO_CONTENT)
}
