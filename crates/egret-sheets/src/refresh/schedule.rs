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

    /// The owner can no longer run it: pause the schedule and say why on the banner. No query,
    /// no email (nobody to send it to).
    async fn pause_for_gone_owner(
        &self,
        workspace: Uuid,
        wb: &Workbook,
        row: &PolicyRow,
    ) -> Result<RefreshOutcome, String> {
        let status = RefreshStatus {
            state: RefreshState::Failed,
            at: Utc::now(),
            via: RefreshVia::Schedule,
            tabs: vec![RefreshTabStatus {
                key: String::new(),
                code: OWNER_INACTIVE.into(),
                message: "Paused: the owner can no longer run it. Another editor can take over \
                          the workbook and set the schedule again."
                    .into(),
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
        tracing::warn!(workbook = %wb.id, "sheets refresh paused: the owner can no longer run it");
        Ok(RefreshOutcome {
            state: "failed".into(),
            failed_tabs: vec![OWNER_INACTIVE.into()],
            after: AfterRun::Stop,
        })
    }
}

fn outcome(status: &RefreshStatus) -> RefreshOutcome {
    RefreshOutcome {
        state: match status.state {
            RefreshState::Ok => "ok",
            RefreshState::Failed => "failed",
            RefreshState::Running | RefreshState::Skipped => "skipped",
        }
        .into(),
        failed_tabs: status.tabs.iter().map(|t| t.key.clone()).collect(),
        after: AfterRun::Next,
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
        let skipped = || RefreshOutcome {
            state: "skipped".into(),
            failed_tabs: Vec::new(),
            after: AfterRun::Next,
        };
        let ws = egret_core::WorkspaceId(workspace);
        let Some(wb) = store::get(&self.st.db, ws, workbook)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(skipped());
        };
        if wb.deleted_at.is_some() {
            return Ok(skipped());
        }
        let row = policy::load_policy(&self.st.db.pool, workbook)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let Some(row) = row.filter(|r| r.mode == RefreshMode::Scheduled && r.enabled) else {
            return Ok(skipped());
        };
        // The owner, and only the owner. There is no fallback identity: when the principal
        // cannot be built, nothing is queried.
        let ctx =
            match egret_workspace::context::for_user(&self.st.db, workspace, wb.created_by).await {
                Ok(ctx) => ctx,
                Err(egret_workspace::context::ContextError::Lookup(e)) => return Err(e.to_string()),
                Err(_) => return self.pause_for_gone_owner(workspace, &wb, &row).await,
            };
        let mut status = point::run_point(&self.st, &ctx, workbook, RefreshVia::Schedule)
            .await
            .map_err(|e| format!("{e:?}"))?;
        if is_retryable(&status) && run.attempt <= 1 {
            tokio::time::sleep(self.retry_after).await;
            status = point::run_point(&self.st, &ctx, workbook, RefreshVia::Schedule)
                .await
                .map_err(|e| format!("{e:?}"))?;
        }
        notify_failure(&self.st, &ctx, &wb, &status).await;
        Ok(outcome(&status))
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
