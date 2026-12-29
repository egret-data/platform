//! The sheet-refresh seams (R5 Sheets S4 spec §4.2–§4.3).
//!
//! A workbook schedule is a hidden managed Workflow flow (`egret.sheets`,
//! `refresh-<workbook uuid>`). `egret-sheets` keeps the flow in step through
//! [`SheetRefreshFlowPort`] and the flow's task calls back through
//! [`SheetRefreshPort`]; `egret-bin` implements and installs both, so neither
//! `egret-sheets` nor `egret-workflow` depends on the other.
//!
//! B1 froze the shapes; B3/B4 implement and wire the ports.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// What the schedule's hidden flow should look like for one workbook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshFlowSpec {
    pub workspace: Uuid,
    pub workbook: Uuid,
    /// Five-field cron built from the workbook's `RefreshSchedule`.
    pub cron: String,
    /// IANA zone the cron is read in.
    pub timezone: String,
    /// `false` = paused: the flow is kept with its trigger off, no catch-up.
    pub enabled: bool,
    /// The user who changed the schedule (for the flow's audit trail).
    pub by: Uuid,
}

/// Keeps a workbook's hidden refresh flow in step with its schedule.
#[async_trait]
pub trait SheetRefreshFlowPort: Send + Sync {
    /// Creates or updates the flow (idempotent).
    async fn sync(&self, spec: RefreshFlowSpec) -> Result<(), String>;
    /// Removes the flow; removing a missing flow is not an error.
    async fn remove(&self, workspace: Uuid, workbook: Uuid) -> Result<(), String>;
    /// The next time the flow's trigger fires; `None` when paused or absent.
    async fn next_run(
        &self,
        workspace: Uuid,
        workbook: Uuid,
    ) -> Result<Option<DateTime<Utc>>, String>;
    /// Whether a first failure is waiting for its retry (`attempt = 2` with `retry_at` set).
    async fn pending_retry(&self, workspace: Uuid, workbook: Uuid) -> Result<bool, String> {
        let _ = (workspace, workbook);
        Ok(false)
    }
}

/// What moved a workbook's refresh point: the schedule (as the owner), a writer's
/// "Update for everyone", or the owner's "Run now". Wire spelling as spec §7.2 `via`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefreshVia {
    Schedule,
    Update,
    RunNow,
}

/// What a scheduled run was asked to do: the firing time and the attempt number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledRun {
    pub fired_at: DateTime<Utc>,
    /// 1 or 2.
    pub attempt: u8,
}

/// What the scheduler should do after a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterRun {
    /// Move on to the next time.
    Next,
    /// Retry once after the delay, keeping the firing time.
    RetryAfter(std::time::Duration),
    /// Pause the schedule.
    Stop,
}

/// The result of one refresh run, for the flow task's execution state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshOutcome {
    /// `ok`, `failed` or `skipped`.
    pub state: String,
    /// Keys of the tabs whose validation failed (never engine text).
    pub failed_tabs: Vec<String>,
    /// What the schedule does next.
    pub after: AfterRun,
}

/// Called by the schedule's flow task: runs one refresh of `workbook` as its owner.
#[async_trait]
pub trait SheetRefreshPort: Send + Sync {
    async fn run_scheduled(
        &self,
        workspace: Uuid,
        workbook: Uuid,
        run: ScheduledRun,
    ) -> Result<RefreshOutcome, String>;
    /// A first timeout's retry will not run (skipped as late or cancelled by an edit): send the
    /// failure email that was held back for the retry.
    async fn retry_given_up(&self, workspace: Uuid, workbook: Uuid) -> Result<(), String> {
        let _ = (workspace, workbook);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_via_wire_spelling() {
        for (via, text) in [
            (RefreshVia::Schedule, "schedule"),
            (RefreshVia::Update, "update"),
            (RefreshVia::RunNow, "run_now"),
        ] {
            assert_eq!(serde_json::to_value(via).unwrap(), serde_json::json!(text));
            assert_eq!(
                serde_json::from_value::<RefreshVia>(serde_json::json!(text)).unwrap(),
                via
            );
        }
    }
}
