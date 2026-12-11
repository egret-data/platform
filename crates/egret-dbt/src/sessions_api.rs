//! Route-level glue for the session endpoints: workspace-scoped project lookup, the engine
//! check, the caller's identity and audit. The state machine itself is `sessions`.

use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::sessions::SessionManager;
use std::sync::Arc;

fn manager(st: &DbtState) -> DbtResult<&Arc<SessionManager>> {
    st.studio
        .as_ref()
        .ok_or(ApiError::Domain(DbtHttpError::NotImplemented))
}

fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, s: &DbtSessionDto) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_session",
        Some(s.id.to_string()),
        serde_json::json!({ "project_id": s.project_id, "state": s.state }),
    ));
}

fn no_session() -> Error {
    Error::NotFound("no dbt session for this project".into())
}

pub async fn start(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
) -> DbtResult<DbtSessionDto> {
    let mgr = manager(st)?;
    let ws = ctx.workspace_id.0;
    // Workspace-scoped: a project of another workspace is a 404.
    let p = st.projects.get(ws, project).await?;
    let info = st
        .projects
        .engine_info(ws, p.engine_database_id)
        .await?
        .ok_or_else(|| Error::InvalidInput("the project's engine no longer exists".into()))?;
    if !info.personal_schema_supported() {
        return Err(ApiError::Domain(DbtHttpError::PersonalSchemaUnsupported));
    }
    let user = ctx.principal.user_id.0;
    let before = mgr.current(project, user).await?;
    // A live session is returned as it is; only a NEW one needs the launcher to be able to start.
    if !before
        .as_ref()
        .is_some_and(|b| crate::session_store::is_live(b.state))
    {
        if let Err(why) = mgr.preflight().await {
            tracing::error!(error = %why, "dbt: cannot start a session: mTLS is unavailable");
            return Err(ApiError::Domain(DbtHttpError::SessionTlsFailed));
        }
    }
    let s = mgr.start(ws, &p, user, &ctx.principal.email).await?;
    if before.map(|b| b.id) != Some(s.id) {
        audit(st, ctx, "dbt_session:start", &s);
    }
    Ok(s)
}

pub async fn get(st: &DbtState, ctx: &WorkspaceContext, project: Uuid) -> DbtResult<DbtSessionDto> {
    let mgr = manager(st)?;
    st.projects.get(ctx.workspace_id.0, project).await?;
    let mut s = mgr
        .current(project, ctx.principal.user_id.0)
        .await?
        .ok_or_else(no_session)?;
    crate::proxy::fill_summary(st, ctx, &mut s).await;
    Ok(s)
}

pub async fn stop(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
) -> DbtResult<DbtSessionDto> {
    let mgr = manager(st)?;
    st.projects.get(ctx.workspace_id.0, project).await?;
    let user = ctx.principal.user_id.0;
    // Only a live session is a stop action; stopping a stopped one changes nothing.
    let was_live = mgr
        .current(project, user)
        .await?
        .is_some_and(|c| crate::session_store::is_live(c.state));
    let s = mgr.stop(project, user).await?.ok_or_else(no_session)?;
    if was_live {
        audit(st, ctx, "dbt_session:stop", &s);
    }
    Ok(s)
}
