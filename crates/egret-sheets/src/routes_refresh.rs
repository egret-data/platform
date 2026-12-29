//! S4 refresh routes: a workbook's refresh policy, "Update for everyone" / "Run now", and
//! the admin list of schedules (spec 2026-12-23-r5-sheets-s4-design.md §4, §7.1).
//!
//! B1 froze the contract: every handler answers `501 not_implemented`. B3 builds the
//! policy and the run, B11 the schedules list, each in its own function here.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::Json;
use egret_analytics_api::{RefreshFlowSpec, RefreshVia};
use egret_core::authz::{require, require_object};
use egret_core::http::ErrorBody;
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::dto::{
    RefreshMode, RefreshPolicy, RefreshPolicyUpdate, RefreshSchedule, RefreshState, RefreshStatus,
    SheetSchedule, SheetSchedules, Workbook,
};
use crate::refresh::{point, policy, schedule};
use crate::routes_workbook::{
    domain, object_allowed, parse_body, resolve, SheetsApiState, SheetsHttpError, SheetsResult,
    PERM_MANAGE, PERM_READ, PERM_WRITE,
};
use crate::{audit, store};

fn internal<E: Into<anyhow::Error>>(e: E) -> Error {
    Error::Internal(e.into())
}

/// The owner's workbook for a change: write access, and not in the trash.
async fn writable(st: &SheetsApiState, ctx: &WorkspaceContext, id: Uuid) -> SheetsResult<Workbook> {
    let (obj, wb) = resolve(st, ctx, id).await?;
    require_object(&*st.pdp, ctx, PERM_WRITE, obj).await?;
    if wb.deleted_at.is_some() {
        return Err(Error::NotFound("sheet".into()).into());
    }
    Ok(wb)
}

fn via_for(ctx: &WorkspaceContext, wb: &Workbook) -> RefreshVia {
    if ctx.principal.user_id.0 == wb.created_by {
        RefreshVia::RunNow
    } else {
        RefreshVia::Update
    }
}

async fn run_or_conflict(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
) -> SheetsResult<RefreshStatus> {
    // No policy row = `on_open`: there is no point to move, so a run has nothing to do.
    if policy::load_policy(&st.db.pool, wb.id).await?.is_none() {
        return Ok(RefreshStatus {
            state: RefreshState::Skipped,
            at: chrono::Utc::now(),
            via: via_for(ctx, wb),
            tabs: Vec::new(),
        });
    }
    let status = point::run_point(st, ctx, wb.id, via_for(ctx, wb)).await?;
    if status.state == RefreshState::Skipped {
        return Err(domain(SheetsHttpError::RefreshRunning));
    }
    schedule::notify_failure(st, ctx, wb, &status).await;
    Ok(status)
}

async fn policy_dto(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    can_write: bool,
) -> SheetsResult<RefreshPolicy> {
    let mut row = policy::load_policy(&st.db.pool, wb.id).await?;
    if !can_write {
        if let Some(r) = row.as_mut() {
            r.status = r.status.take().map(policy::without_reasons);
        }
    }
    let is_owner = ctx.principal.user_id.0 == wb.created_by;
    let next = match (st.sheets.refresh_flow.as_ref(), &row) {
        (Some(port), Some(r)) if r.mode == RefreshMode::Scheduled && r.enabled => port
            .next_run(ctx.workspace_id.0, wb.id)
            .await
            .ok()
            .flatten(),
        _ => None,
    };
    Ok(policy::to_dto(wb.created_by, row.as_ref(), is_owner, next))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/refresh",
    summary = "Get a workbook's refresh policy",
    description = "The refresh mode, schedule, current refresh point and last run. Readers see it too, for the status bar and the failure banner.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "The refresh policy", body = RefreshPolicy),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_refresh(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<RefreshPolicy>> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_READ, obj.clone()).await?;
    let can_write = object_allowed(&st, &ctx, PERM_WRITE, obj).await?;
    Ok(Json(policy_dto(&st, &ctx, &wb, can_write).await?))
}

#[utoipa::path(
    put,
    path = "/api/v1/ws/{ws}/sheets/{id}/refresh",
    summary = "Change a workbook's refresh mode or schedule",
    description = "Needs write on the workbook. Only the owner sets or changes a schedule; a workspace admin may only pause it (`enabled: false`). Switching to `scheduled` or `manual` takes a refresh point at once; switching to `on_open` removes the point and the schedule.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = RefreshPolicyUpdate,
    responses(
        (status = 200, description = "The refresh policy as stored", body = RefreshPolicy),
        (status = 400, description = "`invalid_input`: a schedule that does not fit its cadence, an unknown time zone, or `scheduled` without a schedule", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access; `not_owner`: only the owner of this workbook can change its schedule; `schedules_blocked`: a workspace admin has turned off refresh schedules", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn put_refresh(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<RefreshPolicy>> {
    let wb = writable(&st, &ctx, id).await?;
    let req: RefreshPolicyUpdate = parse_body(body)?;
    let req = policy::check_update(&req).map_err(|e| domain(SheetsHttpError::Validation(e)))?;
    // The stored policy is read under its row lock: two changes at once (the owner's schedule
    // and an admin's pause) take turns, the second one deciding on what the first stored.
    let mut tx = st.db.pool.begin().await.map_err(internal)?;
    let stored = policy::load_policy_locked(&mut tx, wb.id).await?;
    let is_owner = ctx.principal.user_id.0 == wb.created_by;
    let (obj, _) = resolve(&st, &ctx, id).await?;
    let is_admin = object_allowed(&st, &ctx, PERM_MANAGE, obj).await?;
    policy::authorize_update(is_owner, is_admin, stored.as_ref(), &req).map_err(domain)?;
    // `refresh_schedules = block`: no new schedule and no new timing, but a schedule that
    // exists can still be paused, resumed or removed.
    if req.mode == RefreshMode::Scheduled
        && !crate::settings::load(&st.db, ctx.workspace_id)
            .await?
            .schedules_allowed()
        && !stored
            .as_ref()
            .is_some_and(|p| p.mode == RefreshMode::Scheduled && p.schedule == req.schedule)
    {
        return Err(domain(SheetsHttpError::SchedulesBlocked));
    }

    let cron = match &req.schedule {
        Some(s) => {
            Some(policy::schedule_to_cron(s).map_err(|e| domain(SheetsHttpError::Validation(e)))?)
        }
        None => None,
    };
    if req.mode == RefreshMode::OnOpen {
        store::policy_delete(&mut tx, wb.id).await?;
    } else {
        let schedule = req
            .schedule
            .as_ref()
            .map(|s| serde_json::to_value(s).map_err(internal))
            .transpose()?;
        store::policy_put(
            &mut tx,
            wb.id,
            policy::mode_str(req.mode),
            schedule.as_ref(),
            req.enabled,
            ctx.principal.user_id.0,
        )
        .await?;
    }
    // The hidden flow follows the policy (B4 installs the real port; none is a no-op).
    let mut retry_abandoned = false;
    if let Some(port) = st.sheets.refresh_flow.as_ref() {
        let pending = port
            .pending_retry(ctx.workspace_id.0, wb.id)
            .await
            .unwrap_or(false);
        let synced = match (&req.schedule, cron) {
            (Some(s), Some(cron)) => {
                port.sync(RefreshFlowSpec {
                    workspace: ctx.workspace_id.0,
                    workbook: wb.id,
                    cron,
                    timezone: s.timezone.clone(),
                    enabled: req.enabled,
                    // The flow runs as the workbook's owner, whoever last changed the policy
                    // (an admin's pause must not hand the schedule to the admin).
                    by: wb.created_by,
                })
                .await
            }
            _ => port.remove(ctx.workspace_id.0, wb.id).await,
        };
        synced.map_err(|e| internal(anyhow::anyhow!("refresh flow: {e}")))?;
        if pending {
            retry_abandoned = !port
                .pending_retry(ctx.workspace_id.0, wb.id)
                .await
                .unwrap_or(false);
        }
    }
    tx.commit().await.map_err(internal)?;

    if retry_abandoned {
        if let Some(status) = stored.as_ref().and_then(|p| p.status.as_ref()) {
            if schedule::is_retryable(status) {
                schedule::notify_failure(&st, &ctx, &wb, status).await;
            }
        }
    }

    audit::emit(
        &st.audit,
        &ctx,
        audit::REFRESH_SETTINGS,
        wb.id,
        wb.version,
        json!({ "mode": policy::mode_str(req.mode), "cadence": req.schedule.as_ref().map(|s| s.cadence), "enabled": req.enabled }),
    );

    // A new mode takes its first point at once, so readers are never between modes.
    let needs_point = req.mode != RefreshMode::OnOpen
        && stored
            .as_ref()
            .is_none_or(|p| p.mode != req.mode || p.point.is_none());
    if needs_point {
        // A run already in flight (skipped) will store the point, so its outcome is not an error.
        point::run_point(&st, &ctx, wb.id, via_for(&ctx, &wb)).await?;
    }
    Ok(Json(policy_dto(&st, &ctx, &wb, true).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/refresh/run",
    summary = "Update the workbook's data for everyone",
    description = "Needs write on the workbook. Validates every data tab as the caller (the owner's run is `run_now`, anyone else's `update`) and, when all pass, moves the shared refresh point. Runs inline, at most 60 seconds per tab.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    responses(
        (status = 200, description = "The run's result; a failed run keeps the old point and lists each failed tab's reason", body = RefreshStatus),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 409, description = "`refresh_running`: a refresh of this workbook is already running", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn run_refresh(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
) -> SheetsResult<Json<RefreshStatus>> {
    let wb = writable(&st, &ctx, id).await?;
    Ok(Json(run_or_conflict(&st, &ctx, &wb).await?))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/schedules",
    summary = "List the workspace's workbook schedules",
    description = "For workspace admins (`sheet:manage`): every scheduled workbook with its owner, next run and last status, including paused ones.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
    ),
    responses(
        (status = 200, description = "Scheduled workbooks", body = SheetSchedules),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing `sheet:manage`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 501, description = "Not built yet (`not_implemented`)", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_schedules(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path(_workspace): Path<String>,
) -> SheetsResult<Json<SheetSchedules>> {
    require(&*st.pdp, &ctx, PERM_MANAGE).await?;
    let rows = store::scheduled_in_workspace(&st.db, ctx.workspace_id.0).await?;
    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let schedule: RefreshSchedule = serde_json::from_value(r.schedule)
            .map_err(|e| internal(anyhow::anyhow!("stored refresh schedule: {e}")))?;
        // Tab reasons are for people who can write that workbook (spec §4.5); the list keeps
        // the state and each tab's code.
        let status = r
            .status
            .map(serde_json::from_value::<RefreshStatus>)
            .transpose()
            .map_err(|e| internal(anyhow::anyhow!("stored refresh status: {e}")))?
            .map(policy::without_reasons);
        let next_run_at = match st.sheets.refresh_flow.as_ref() {
            Some(port) if r.enabled => port
                .next_run(ctx.workspace_id.0, r.workbook_id)
                .await
                .ok()
                .flatten(),
            _ => None,
        };
        items.push(SheetSchedule {
            workbook_id: r.workbook_id,
            workbook_name: r.workbook_name,
            owner_id: r.owner_id,
            owner_name: r.owner_name.unwrap_or_else(|| FORMER_MEMBER.to_string()),
            schedule,
            enabled: r.enabled,
            next_run_at,
            status,
        });
    }
    Ok(Json(SheetSchedules { items }))
}

/// `owner_name` of a schedule whose owner's account is gone.
const FORMER_MEMBER: &str = "Former member";
