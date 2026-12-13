//! CI run, settings and log handlers behind the routes of `change_api`.

use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use uuid::Uuid;

use crate::change_store::{decode_cursor, encode_cursor};
use crate::ci_store::run_dto;
use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;

const DEFAULT_LIMIT: u32 = 25;
const MAX_LIMIT: u32 = 100;

fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, id: Uuid, d: serde_json::Value) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_ci_run",
        Some(id.to_string()),
        d,
    ));
}

async fn known(st: &DbtState, ws: Uuid, project: Uuid, n: i32) -> DbtResult<()> {
    st.projects.get(ws, project).await?;
    st.changes
        .get_cr(ws, project, n)
        .await?
        .map(|_| ())
        .ok_or(ApiError::Domain(DbtHttpError::ChangeRequestNotFound))
}

fn prefix(ctx: &WorkspaceContext, raw: &str) -> String {
    let _ = ctx;
    format!("/api/ws/{raw}")
}

pub async fn list(
    st: &DbtState,
    ctx: &WorkspaceContext,
    raw_ws: &str,
    project: Uuid,
    n: i32,
    limit: Option<u32>,
    cursor: Option<&str>,
) -> DbtResult<DbtCiRunPage> {
    known(st, ctx.workspace_id.0, project, n).await?;
    let limit = i64::from(limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT));
    let after = cursor.map(decode_cursor).transpose()?;
    let mut rows = st.ci.list(project, n, limit + 1, after).await?;
    let next = (rows.len() as i64 > limit).then(|| {
        rows.truncate(limit as usize);
        let l = rows.last().expect("limit >= 1");
        encode_cursor(l.queued_at, l.id)
    });
    let p = prefix(ctx, raw_ws);
    let mut items = Vec::new();
    for r in rows {
        let checks = st.ci.checks(r.id).await?;
        let mut dto = run_dto(&p, r, checks);
        crate::data_diff::fit_check(st, ctx, dto.id, &mut dto.checks).await?;
        items.push(dto);
    }
    Ok(DbtCiRunPage {
        items,
        next_cursor: next,
    })
}

pub async fn get(
    st: &DbtState,
    ctx: &WorkspaceContext,
    raw_ws: &str,
    project: Uuid,
    n: i32,
    run: Uuid,
) -> DbtResult<DbtCiRunDto> {
    known(st, ctx.workspace_id.0, project, n).await?;
    let r = st
        .ci
        .run(project, n, run)
        .await?
        .ok_or_else(|| Error::NotFound("CI run".into()))?;
    let checks = st.ci.checks(r.id).await?;
    let mut dto = run_dto(&prefix(ctx, raw_ws), r, checks);
    crate::data_diff::fit_check(st, ctx, dto.id, &mut dto.checks).await?;
    Ok(dto)
}

pub async fn create(
    st: &DbtState,
    ctx: &WorkspaceContext,
    raw_ws: &str,
    project: Uuid,
    n: i32,
) -> DbtResult<DbtCiRunDto> {
    known(st, ctx.workspace_id.0, project, n).await?;
    let r = st
        .ci
        .enqueue(project, n, "manual", st.ci_stale_days)
        .await?;
    audit(
        st,
        ctx,
        "dbt_ci_run:create",
        r.id,
        serde_json::json!({"project_id": project, "number": n, "head_sha": r.head_sha}),
    );
    let checks = st.ci.checks(r.id).await?;
    let mut dto = run_dto(&prefix(ctx, raw_ws), r, checks);
    crate::data_diff::fit_check(st, ctx, dto.id, &mut dto.checks).await?;
    Ok(dto)
}

pub async fn cancel(
    st: &DbtState,
    ctx: &WorkspaceContext,
    raw_ws: &str,
    project: Uuid,
    n: i32,
    run: Uuid,
) -> DbtResult<DbtCiRunDto> {
    known(st, ctx.workspace_id.0, project, n).await?;
    st.ci
        .run(project, n, run)
        .await?
        .ok_or_else(|| Error::NotFound("CI run".into()))?;
    if st.ci.cancel(run).await? {
        audit(
            st,
            ctx,
            "dbt_ci_run:cancel",
            run,
            serde_json::json!({"project_id": project, "number": n}),
        );
    }
    get(st, ctx, raw_ws, project, n, run).await
}

pub async fn log(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
    run: Uuid,
    check: &str,
) -> DbtResult<String> {
    known(st, ctx.workspace_id.0, project, n).await?;
    if !crate::policy::valid_custom_name(check) {
        return Err(Error::NotFound("check".into()).into());
    }
    st.ci
        .run(project, n, run)
        .await?
        .ok_or_else(|| Error::NotFound("CI run".into()))?;
    st.ci
        .check_log(run, check)
        .await?
        .ok_or_else(|| Error::NotFound("check log".into()).into())
}

pub async fn get_settings(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
) -> DbtResult<DbtCiSettings> {
    st.projects.get(ctx.workspace_id.0, project).await?;
    Ok(st.ci.settings(project, st.ci_stale_days).await?.dto())
}

pub async fn put_settings(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    s: DbtCiSettings,
) -> DbtResult<DbtCiSettings> {
    st.ci.put_settings(ctx.workspace_id.0, project, &s).await?;
    audit(
        st,
        ctx,
        "dbt_ci_settings:update",
        project,
        serde_json::json!({"environment_id": s.environment_id,
            "defer_environment_id": s.defer_environment_id, "stale_days": s.stale_days}),
    );
    get_settings(st, ctx, project).await
}
