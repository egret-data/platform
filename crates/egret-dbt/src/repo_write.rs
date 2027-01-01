//! Whether Egret may write to the repository under a project's stored name. The repository can
//! be deleted and made again, or the name taken by another one, so every write to the host asks
//! here first: one call to the host, comparing its repository id with the one the project holds.

use egret_core::Result;
use uuid::Uuid;

use crate::change_store::ChangeRepo;
use crate::githost::{GitHost, GitHostError};

/// Why a write is not made.
pub(crate) enum NoWrite {
    /// The host did not answer the check. The mark stays as it was.
    Host(GitHostError),
    /// Another repository, or a marked connection that the answer could not clear.
    OtherRepository(&'static str),
    Failed(egret_core::Error),
}

/// Marks the connection when `seen` is another repository than the held one, and records it
/// once. `true`: it is another one, and nothing of the answer may be used.
pub(crate) async fn other_repository(
    changes: &ChangeRepo,
    audit: &egret_audit::AuditSink,
    ws: Uuid,
    project: Uuid,
    seen: Option<i64>,
) -> Result<bool> {
    let Some(seen) = seen else { return Ok(false) };
    if !changes.is_other_repository(ws, project, seen).await? {
        return Ok(false);
    }
    if changes.mark_other_repository(ws, project, seen).await? {
        audit.emit(egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: Some(ws),
            action: "dbt_git_host:repository_changed".into(),
            resource_type: "dbt_git_host".into(),
            resource_id: Some(project.to_string()),
            detail: serde_json::json!({"actor": "system", "repository_id": seen}),
        });
    }
    Ok(true)
}

/// Compares the id the host just answered with, marking or clearing the connection.
/// `false`: nothing may be written.
pub(crate) async fn answered(
    changes: &ChangeRepo,
    audit: &egret_audit::AuditSink,
    ws: Uuid,
    project: Uuid,
    seen: Option<i64>,
) -> Result<bool> {
    if other_repository(changes, audit, ws, project, seen).await? {
        return Ok(false);
    }
    if let Some(seen) = seen {
        changes.clear_other_repository(ws, project, seen).await?;
    }
    // An answer without an id proves nothing: a mark stays.
    Ok(!changes.is_marked(ws, project).await?)
}

/// Asked before every write to the host.
pub(crate) async fn may_write(
    changes: &ChangeRepo,
    audit: &egret_audit::AuditSink,
    ws: Uuid,
    project: Uuid,
    host: &dyn GitHost,
    repo: &str,
) -> std::result::Result<(), NoWrite> {
    let info = host.check(repo).await.map_err(NoWrite::Host)?;
    if answered(changes, audit, ws, project, info.repository_id)
        .await
        .map_err(NoWrite::Failed)?
    {
        return Ok(());
    }
    let why = changes
        .repository_changed(ws, project)
        .await
        .map_err(NoWrite::Failed)?;
    Err(NoWrite::OtherRepository(why))
}
