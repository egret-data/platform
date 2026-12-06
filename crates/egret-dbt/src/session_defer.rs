//! A session that defers: its commands run with `--defer --state <dir>`, where `<dir>` holds the
//! manifest of an environment's newest successful run (its state), staged in the pod by
//! `PUT /defer-state`. The manifest is read from egret's own store, scoped to the workspace and
//! project of the route, so an environment of another project or workspace is a 404 and no
//! manifest of one ever reaches this pod.

use axum::http::Method;
use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::proxy::{self, Target};
use crate::routes::DbtState;
use crate::run_store::StateRow;
use egret_core::http::ApiError;

/// The session server takes a 12 MiB body; the manifest travels inside one.
const MAX_SESSION_MANIFEST: i64 = 11 * 1024 * 1024;

/// Put the environment's current state in the session's pod. 409 `no_deferral_state` when it
/// has none (nothing is staged, nothing runs bare).
pub(crate) async fn stage(
    st: &DbtState,
    t: &Target,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
) -> DbtResult<StateRow> {
    let repo = &st.jobs.repo;
    let row = repo
        .env_state(ws, project, env)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::NoDeferralState))?;
    if row.size > MAX_SESSION_MANIFEST {
        return Err(Error::InvalidInput(
            "the environment's manifest is too large to defer a session to (limit 11 MiB)".into(),
        )
        .into());
    }
    let manifest: Value = repo
        .state_manifest(row.run_id)
        .await?
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or(ApiError::Domain(DbtHttpError::NoDeferralState))?;
    t.send(
        Method::PUT,
        "/defer-state",
        &[],
        Some(json!({"manifest": manifest, "run_id": row.run_id})),
        false,
    )
    .await?;
    Ok(row)
}

/// `POST .../session/defer`: defer to `env`, or (`None`) stop deferring.
pub async fn set(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    env: Option<Uuid>,
) -> DbtResult<DbtSessionDto> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    if let Some(env) = env {
        // 404 for an environment of another project or workspace, before the session is looked
        // at and before anything about its runs.
        crate::deploy_store::DeployRepo::new(st.projects.db())
            .get_environment(ws, project, env)
            .await?;
    }
    let t = proxy::resolve(st, ctx, project, true).await?;
    match env {
        Some(env) => {
            let row = stage(st, &t, ws, project, env).await?;
            t.set_defer(Some(env), Some(row.run_id), Some(row.at))
                .await?;
            proxy::audit(
                st,
                ctx,
                "dbt.session.defer",
                project,
                json!({"environment": env, "state_run_id": row.run_id}),
            );
        }
        None => {
            t.send(Method::DELETE, "/defer-state", &[], None, false)
                .await?;
            t.set_defer(None, None, None).await?;
            proxy::audit(
                st,
                ctx,
                "dbt.session.defer",
                project,
                json!({"environment": null}),
            );
        }
    }
    let mgr = st
        .studio
        .as_ref()
        .ok_or(ApiError::Domain(DbtHttpError::NotImplemented))?;
    let mut s = mgr
        .current(project, ctx.principal.user_id.0)
        .await?
        .ok_or_else(|| Error::NotFound("no dbt session for this project".into()))?;
    proxy::fill_summary(st, ctx, &mut s).await;
    Ok(s)
}
