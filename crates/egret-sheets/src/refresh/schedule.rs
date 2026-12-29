//! The scheduled refresh: what the hidden flow's task calls (spec §4.3, §4.5, §4.6, §10).
//!
//! A run is the workbook owner's: every statement of it executes as the owner, never as the
//! service. When the owner can no longer be built as a principal (removed from the workspace,
//! deactivated) the schedule pauses and **nothing** is queried, not even the snapshot read.

use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use egret_analytics_api::{
    AfterRun, RefreshFlowSpec, RefreshOutcome, ScheduledRun, SheetRefreshPort,
};
use egret_core::WorkspaceContext;
use serde_json::json;
use uuid::Uuid;

use super::point;
use super::policy::{self, PolicyRow};
use crate::dto::{
    RefreshMode, RefreshState, RefreshStatus, RefreshTabStatus, RefreshVia, Workbook,
};
use crate::routes_workbook::SheetsApiState;
use crate::{audit, store};

/// Tells a workbook's owner their refresh failed. `egret-bin` implements it with the
/// workspace's SMTP settings. `Err` carries a **kind** (`no_smtp`, `send_failed`, …), never an
/// address or a message, because it is audited.
#[async_trait]
pub trait SheetNotifier: Send + Sync {
    async fn refresh_failed(
        &self,
        workspace: Uuid,
        owner: Uuid,
        workbook: Uuid,
        name: &str,
        status: &RefreshStatus,
    ) -> Result<(), String>;
}

/// The one retry of a run whose every failure is an engine timeout waits this long.
pub const RETRY_AFTER: Duration = Duration::from_secs(300);

/// The tab code `run_point` records for an engine that did not answer in time.
const ENGINE_TIMEOUT: &str = "engine_timeout";
/// The tab code of a paused schedule whose owner is gone.
pub const OWNER_INACTIVE: &str = "owner_inactive";
/// The tab code of a paused schedule whose owner lost `sheet:write` on the workbook.
pub const OWNER_NO_ACCESS: &str = "owner_no_access";

/// The banner text for both pause kinds.
const PAUSE_MESSAGE: &str = "Paused: the owner can no longer update this workbook. Restore \
their access, or duplicate the workbook and schedule the copy.";

/// Only a timeout is worth a second try: a forbidden source or a missing table will not
/// change in five minutes.
pub fn is_retryable(status: &RefreshStatus) -> bool {
    status.state == RefreshState::Failed
        && !status.tabs.is_empty()
        && status.tabs.iter().all(|t| t.code == ENGINE_TIMEOUT)
}

/// Whether a finished run emails the owner: the schedule's and the owner's own Run now, never
/// an "Update for everyone" by somebody else, whose error goes to the caller (spec §4.3).
pub fn should_notify(via: RefreshVia, status: &RefreshStatus) -> bool {
    status.state == RefreshState::Failed && matches!(via, RefreshVia::Schedule | RefreshVia::RunNow)
}

/// Email the owner once about a failed run, audit `sheet.refresh_notify_failed` when that
/// cannot be done.
pub async fn notify_failure(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    status: &RefreshStatus,
) {
    if !should_notify(status.via, status) {
        return;
    }
    let kind = match st.sheets.notifier.as_ref() {
        None => Some("no_notifier".to_string()),
        Some(n) => n
            .refresh_failed(ctx.workspace_id.0, wb.created_by, wb.id, &wb.name, status)
            .await
            .err(),
    };
    if let Some(kind) = kind {
        audit::emit(
            &st.audit,
            ctx,
            audit::REFRESH_NOTIFY_FAILED,
            wb.id,
            wb.version,
            json!({ "kind": kind }),
        );
    }
}

/// A first timeout's retry will not run: send the failure email that was held back for it.
pub async fn notify_retry_given_up(st: &SheetsApiState, workspace: Uuid, workbook: Uuid) {
    let ws = egret_core::WorkspaceId(workspace);
    let wb = match store::get(&st.db, ws, workbook).await {
        Ok(Some(wb)) => wb,
        _ => return,
    };
    let row = match policy::load_policy(&st.db.pool, workbook).await {
        Ok(Some(row)) => row,
        _ => return,
    };
    let Some(status) = row.status else {
        return;
    };
    if !is_retryable(&status) {
        return;
    }
    let Ok(ctx) = egret_workspace::context::for_user(&st.db, workspace, wb.created_by).await else {
        return;
    };
    notify_failure(st, &ctx, &wb, &status).await;
}

/// Keep a workbook's hidden flow in step with its policy: `enabled` is what the flow's trigger
/// should be (the policy's own switch, unless a lifecycle step forces it off).
pub async fn sync_flow(
    st: &SheetsApiState,
    workspace: Uuid,
    workbook: Uuid,
    row: &PolicyRow,
    enabled: bool,
    by: Uuid,
) -> Result<(), String> {
    let Some(port) = st.sheets.refresh_flow.as_ref() else {
        return Ok(());
    };
    let Some(s) = row
        .schedule
        .as_ref()
        .filter(|_| row.mode == RefreshMode::Scheduled)
    else {
        return port.remove(workspace, workbook).await;
    };
    let cron = policy::schedule_to_cron(s).map_err(|e| e.to_string())?;
    port.sync(RefreshFlowSpec {
        workspace,
        workbook,
        cron,
        timezone: s.timezone.clone(),
        enabled,
        by,
    })
    .await
}

/// A workbook moved to the trash or back: its schedule stops or resumes. A schedule an admin
/// paused stays paused. Errors are the caller's to ignore or report; the run itself skips a
/// trashed workbook either way.
pub async fn on_trash_change(
    st: &SheetsApiState,
    workspace: Uuid,
    workbook: Uuid,
    trashed: bool,
    by: Uuid,
) -> Result<(), String> {
    let row = policy::load_policy(&st.db.pool, workbook)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let Some(row) = row.filter(|r| r.mode == RefreshMode::Scheduled) else {
        return Ok(());
    };
    sync_flow(st, workspace, workbook, &row, row.enabled && !trashed, by).await
}

/// A workbook deleted for good: its flow goes with it.
pub async fn on_delete(st: &SheetsApiState, workspace: Uuid, workbook: Uuid) -> Result<(), String> {
    match st.sheets.refresh_flow.as_ref() {
        Some(port) => port.remove(workspace, workbook).await,
        None => Ok(()),
    }
}

pub struct ScheduledRefresh {
    pub st: SheetsApiState,
    pub retry_after: Duration,
}

impl ScheduledRefresh {
    pub fn new(st: SheetsApiState) -> Self {
        Self {
            st,
            retry_after: RETRY_AFTER,
        }
    }

    pub fn with_retry_after(mut self, d: Duration) -> Self {
        self.retry_after = d;
        self
    }

    /// Pause the schedule and say why on the banner. No query, no email (nobody to send it to).
    async fn pause(
        &self,
        workspace: Uuid,
        wb: &Workbook,
        row: &PolicyRow,
        code: &'static str,
    ) -> Result<RefreshOutcome, String> {
        let status = RefreshStatus {
            state: RefreshState::Failed,
            at: Utc::now(),
            via: RefreshVia::Schedule,
            tabs: vec![RefreshTabStatus {
                key: String::new(),
                code: code.into(),
                message: PAUSE_MESSAGE.into(),
            }],
        };
        let status_json = serde_json::to_value(&status).map_err(|e| e.to_string())?;
        let schedule = row
            .schedule
            .as_ref()
            .map(|s| serde_json::to_value(s).map_err(|e| e.to_string()))
            .transpose()?;
        let mut tx = self.st.db.pool.begin().await.map_err(|e| e.to_string())?;
        store::policy_put(
            &mut tx,
            wb.id,
            policy::mode_str(row.mode),
            schedule.as_ref(),
            false,
            wb.created_by,
        )
        .await
        .map_err(|e| e.to_string())?;
        store::policy_record_run(&mut tx, wb.id, None, &status_json)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        sync_flow(&self.st, workspace, wb.id, row, false, wb.created_by).await?;
        tracing::warn!(workbook = %wb.id, code, "sheets refresh paused");
        Ok(RefreshOutcome {
            state: "failed".into(),
            failed_tabs: vec![code.into()],
            after: AfterRun::Stop,
        })
    }
}

fn outcome(status: &RefreshStatus, after: AfterRun) -> RefreshOutcome {
    RefreshOutcome {
        state: match status.state {
            RefreshState::Ok => "ok",
            RefreshState::Failed => "failed",
            RefreshState::Running | RefreshState::Skipped => "skipped",
        }
        .into(),
        failed_tabs: status.tabs.iter().map(|t| t.key.clone()).collect(),
        after,
    }
}

#[async_trait]
impl SheetRefreshPort for ScheduledRefresh {
    async fn run_scheduled(
        &self,
        workspace: Uuid,
        workbook: Uuid,
        run: ScheduledRun,
    ) -> Result<RefreshOutcome, String> {
        let skipped = |after: AfterRun| RefreshOutcome {
            state: "skipped".into(),
            failed_tabs: Vec::new(),
            after,
        };
        let ws = egret_core::WorkspaceId(workspace);
        let Some(wb) = store::get(&self.st.db, ws, workbook)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(skipped(AfterRun::Stop));
        };
        if wb.deleted_at.is_some() {
            return Ok(skipped(AfterRun::Stop));
        }
        let row = policy::load_policy(&self.st.db.pool, workbook)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let Some(row) = row.filter(|r| r.mode == RefreshMode::Scheduled && r.enabled) else {
            return Ok(skipped(AfterRun::Stop));
        };
        // `sheets` switched off: no query, schedule kept (D11).
        let disabled = egret_workspace::workspaces::WorkspaceRepo::new(self.st.db.clone())
            .disabled_features(ws)
            .await
            .map_err(|e| e.to_string())?;
        if disabled.contains("sheets") {
            return Ok(skipped(AfterRun::Next));
        }
        // The owner, and only the owner. There is no fallback identity: when the principal
        // cannot be built, nothing is queried.
        let ctx =
            match egret_workspace::context::for_user(&self.st.db, workspace, wb.created_by).await {
                Ok(ctx) => ctx,
                Err(egret_workspace::context::ContextError::Lookup(e)) => return Err(e.to_string()),
                Err(_) => {
                    let status: Option<String> =
                        sqlx::query_scalar("SELECT status FROM workspaces WHERE id = $1")
                            .bind(workspace)
                            .fetch_optional(&self.st.db.pool)
                            .await
                            .map_err(|e| e.to_string())?;
                    if status.as_deref() != Some("active") {
                        return Ok(skipped(AfterRun::Next));
                    }
                    return self.pause(workspace, &wb, &row, OWNER_INACTIVE).await;
                }
            };
        // The scheduled run does what "Update for everyone" does, so the owner needs `sheet:write`.
        let obj = crate::routes_workbook::object_ref_for(&ctx, &wb);
        match crate::routes_workbook::object_allowed(
            &self.st,
            &ctx,
            crate::routes_workbook::PERM_WRITE,
            obj,
        )
        .await
        {
            Ok(true) => {}
            Ok(false) => {
                let outcome = self.pause(workspace, &wb, &row, OWNER_NO_ACCESS).await?;
                audit::emit(
                    &self.st.audit,
                    &ctx,
                    audit::REFRESH_PAUSED,
                    wb.id,
                    wb.version,
                    json!({ "code": OWNER_NO_ACCESS }),
                );
                return Ok(outcome);
            }
            Err(e) => return Err(format!("{e:?}")),
        }
        let status = point::run_point(&self.st, &ctx, workbook, RefreshVia::Schedule)
            .await
            .map_err(|e| format!("{e:?}"))?;
        if is_retryable(&status) && run.attempt == 1 {
            return Ok(outcome(&status, AfterRun::RetryAfter(self.retry_after)));
        }
        notify_failure(&self.st, &ctx, &wb, &status).await;
        Ok(outcome(&status, AfterRun::Next))
    }

    async fn retry_given_up(&self, workspace: Uuid, workbook: Uuid) -> Result<(), String> {
        notify_retry_given_up(&self.st, workspace, workbook).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(codes: &[&str]) -> RefreshStatus {
        RefreshStatus {
            state: RefreshState::Failed,
            at: Utc::now(),
            via: RefreshVia::Schedule,
            tabs: codes
                .iter()
                .map(|c| RefreshTabStatus {
                    key: "t".into(),
                    code: (*c).into(),
                    message: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn only_a_run_of_nothing_but_timeouts_is_retried() {
        assert!(is_retryable(&failed(&["engine_timeout"])));
        assert!(is_retryable(&failed(&["engine_timeout", "engine_timeout"])));
        assert!(!is_retryable(&failed(&[
            "engine_timeout",
            "source_forbidden"
        ])));
        assert!(!is_retryable(&failed(&["source_missing"])));
        assert!(!is_retryable(&failed(&[])));
    }

    #[test]
    fn the_schedule_and_run_now_email_but_update_does_not() {
        let s = failed(&["source_forbidden"]);
        assert!(should_notify(RefreshVia::Schedule, &s));
        assert!(should_notify(RefreshVia::RunNow, &s));
        assert!(!should_notify(RefreshVia::Update, &s));
    }
}
