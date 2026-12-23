//! KI-394: a trashed (soft-deleted) dataset, chart or dashboard is visible only to a caller who
//! may manage it — the `:manage` permission that trash/restore requires. A caller who may read
//! the object but cannot restore it gets 404 (indistinguishable from an object that is gone),
//! not a 200 that would confirm it still exists. Managers (owners/admins) keep reading trashed
//! objects so they can inspect and restore them through the trash endpoints.

use crate::error::BiApiError;
use crate::routes::BiState;
use egret_core::authz::ObjectRef;
use egret_core::{Error, WorkspaceContext};
use uuid::Uuid;

/// The visibility gate for one trashed object: its `manage` action allows the read; a reader
/// without it gets `NotFound(kind)`. A caller denied the read itself is refused (403) before
/// this runs, so this only hides a trashed object from a reader who may not see the trash.
pub(crate) async fn require_visible_when_trashed(
    st: &BiState,
    ctx: &WorkspaceContext,
    kind: &str,
    manage: &str,
    obj: &ObjectRef,
    trashed: bool,
) -> Result<(), BiApiError> {
    if !trashed {
        return Ok(());
    }
    match egret_core::authz::require_object(&*st.pdp, ctx, manage, obj.clone()).await {
        Ok(()) => Ok(()),
        Err(Error::Forbidden) => Err(Error::NotFound(kind.to_string()).into()),
        Err(e) => Err(BiApiError::from(e)),
    }
}

/// [`require_visible_when_trashed`] for a dataset reached through another object (a chart's
/// dataset, a dashboard card's dataset, or the dataset a `charts/run` spec names). The dataset
/// must live in the caller's workspace; a missing or foreign id is `NotFound` as before.
pub(crate) async fn require_dataset_visible_when_trashed(
    st: &BiState,
    ctx: &WorkspaceContext,
    dataset_id: Uuid,
) -> Result<(), BiApiError> {
    let Some(ds) = st
        .datasets
        .get(dataset_id)
        .await
        .map_err(BiApiError::from)?
    else {
        return Err(Error::NotFound("dataset".into()).into());
    };
    if ds.workspace_id != ctx.workspace_id.0 {
        return Err(Error::NotFound("dataset".into()).into());
    }
    if ds.deleted_at.is_none() {
        return Ok(());
    }
    let obj = crate::shares::resolve(st, ctx, "dataset", dataset_id).await?;
    require_visible_when_trashed(st, ctx, "dataset", "dataset:manage", &obj, true).await
}

/// Whether `(kind, id)` is in the trash, for the BI object kinds that have one. Kinds with no
/// `deleted_at` (saved queries, folders) have no trash and answer `false`. The workspace predicate is the
/// caller's; the id was already resolved in that workspace by the handler.
pub(crate) async fn object_trashed(
    st: &BiState,
    kind: &str,
    id: Uuid,
    workspace_id: Uuid,
) -> Result<bool, BiApiError> {
    match kind {
        "dataset" => Ok(st
            .datasets
            .get(id)
            .await
            .map_err(BiApiError::from)?
            .filter(|d| d.workspace_id == workspace_id)
            .and_then(|d| d.deleted_at)
            .is_some()),
        "chart" => Ok(st
            .charts
            .get(id, workspace_id)
            .await
            .map_err(BiApiError::from)?
            .and_then(|c| c.deleted_at)
            .is_some()),
        "dashboard" => Ok(st
            .dashboards
            .get(id, workspace_id)
            .await
            .map_err(BiApiError::from)?
            .and_then(|d| d.deleted_at)
            .is_some()),
        "sheet" => Ok(sqlx::query_scalar::<_, bool>(
            "SELECT deleted_at IS NOT NULL FROM sheets.workbooks \
             WHERE id = $1 AND workspace_id = $2",
        )
        .bind(id)
        .bind(workspace_id)
        .fetch_optional(&st.db.pool)
        .await
        .map_err(|e| BiApiError::from(crate::BiError::Db(e)))?
        .unwrap_or(false)),
        "app" => trashed_flag("analytics.apps", st, id, workspace_id).await,
        "workflow" => trashed_flag("workflow.flows", st, id, workspace_id).await,
        "alert" => trashed_flag("automation.schedules", st, id, workspace_id).await,
        // `saved_query` and `folder` have no `deleted_at`: they cannot be trashed. Any other
        // kind is not a shareable object.
        _ => Ok(false),
    }
}

/// `deleted_at IS NOT NULL` for `id` in `table` (a fixed, trusted table name), scoped to the
/// workspace; a missing row is "not trashed".
async fn trashed_flag(
    table: &'static str,
    st: &BiState,
    id: Uuid,
    workspace_id: Uuid,
) -> Result<bool, BiApiError> {
    Ok(sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
        "SELECT deleted_at IS NOT NULL FROM {table} WHERE id = $1 AND workspace_id = $2"
    )))
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(&st.db.pool)
    .await
    .map_err(|e| BiApiError::from(crate::BiError::Db(e)))?
    .unwrap_or(false))
}
