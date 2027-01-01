//! The workspace's `dbt` switch, for work that starts on its own. Routes are gated by
//! `egret_workspace::context::WsContext`; job and pipeline schedules by the workflow scheduler.

use egret_core::ids::WorkspaceId;
use egret_core::Result;
use egret_metastore::Db;
use egret_workspace::workspaces::WorkspaceRepo;
use uuid::Uuid;

/// Whether `dbt` is on for `ws`, with the route gate's rule for a workspace with no row.
pub(crate) async fn is_on(db: &Db, ws: Uuid) -> Result<bool> {
    let off = WorkspaceRepo::new(db.clone())
        .disabled_features(WorkspaceId(ws))
        .await?;
    Ok(!off.contains("dbt"))
}

/// [`is_on`] for the workspace of `project`. A project that is gone is off.
pub(crate) async fn is_on_for_project(db: &Db, project: Uuid) -> Result<bool> {
    let ws: Option<Uuid> =
        sqlx::query_scalar("SELECT workspace_id FROM dbt.projects WHERE id = $1")
            .bind(project)
            .fetch_optional(&db.pool)
            .await
            .map_err(|e| egret_core::Error::Internal(e.into()))?;
    match ws {
        Some(ws) => is_on(db, ws).await,
        None => Ok(false),
    }
}
