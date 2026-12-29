//! `io.egret.sheets.RefreshWorkbook`: the one task of the hidden flow of a workbook's refresh
//! schedule (R5 Sheets S4 B4).
//!
//! It asks [`egret_analytics_api::SheetRefreshPort`], which `egret-bin` installs, to refresh the
//! workbook as its owner. Nothing sheets-side lives here: who the owner is, whether they may
//! still run it, the validation queries and the failure email are `egret-sheets`'.

use std::sync::{Arc, OnceLock};

use egret_analytics_api::SheetRefreshPort;
use serde::Deserialize;
use uuid::Uuid;

use super::super::{Outcome, TaskHandler, TaskInput};

pub const TYPE_ID: &str = "io.egret.sheets.RefreshWorkbook";

static PORT: OnceLock<Arc<dyn SheetRefreshPort>> = OnceLock::new();

/// Install the sheets side. `egret-bin` calls this once; a process without sheets never does,
/// and a task of this type then fails with a plain message.
pub fn install(port: Arc<dyn SheetRefreshPort>) {
    let _ = PORT.set(port);
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Spec {
    /// The workbook's id.
    workbook: Option<String>,
}

#[derive(Default)]
pub struct RefreshWorkbook {
    /// A port of its own, for a test; the process-wide one otherwise.
    port: Option<Arc<dyn SheetRefreshPort>>,
}

impl RefreshWorkbook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_port(port: Arc<dyn SheetRefreshPort>) -> Self {
        Self { port: Some(port) }
    }

    fn port(&self) -> Option<Arc<dyn SheetRefreshPort>> {
        self.port.clone().or_else(|| PORT.get().cloned())
    }
}

#[async_trait::async_trait]
impl TaskHandler for RefreshWorkbook {
    fn type_id(&self) -> &'static str {
        TYPE_ID
    }

    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        let spec: Spec = match serde_json::from_value(task.spec.clone()) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(format!("{TYPE_ID}: {e}"))),
        };
        let Some(workbook) = spec
            .workbook
            .as_deref()
            .and_then(|w| Uuid::parse_str(w).ok())
        else {
            return Ok(Outcome::failed_with(format!(
                "{TYPE_ID}: `workbook` must be a workbook id"
            )));
        };
        let Some(port) = self.port() else {
            return Ok(Outcome::failed_with(format!(
                "{TYPE_ID}: sheets are not available in this deployment"
            )));
        };
        // The scheduler's own date is not in the task's input; the claim time is the nearest
        // thing to "when it fired".
        let attempt = if task.attempt <= 1 { 1 } else { 2 };
        match port
            .run_scheduled(
                task.workspace_id,
                workbook,
                egret_analytics_api::ScheduledRun {
                    fired_at: task.claimed_at,
                    attempt,
                },
            )
            .await
        {
            Ok(o) if o.state == "failed" => Ok(Outcome::failed_with(format!(
                "refresh of workbook {workbook} failed ({} tab(s))",
                o.failed_tabs.len()
            ))),
            Ok(o) => Ok(Outcome::succeeded_with(serde_json::json!({
                "state": o.state, "failed_tabs": o.failed_tabs,
            }))),
            Err(e) => Ok(Outcome::failed_with(format!("{TYPE_ID}: {e}"))),
        }
    }

    /// Nothing to stop **through this method**, as for [`Sleep`](super::sleep::Sleep): the
    /// whole refresh, its 300 s retry wait included, is the `run` future, and both kill sites
    /// (an expired budget in [`cancel::guarded`](super::super::cancel) and a kill of the
    /// execution in `claim::under_lease`) drop that future before they call this. The drop
    /// ends the wait at once and the retry never starts; a validation query in flight is cut
    /// off the same way and is bounded by its own 60 s timeout. `Ok(())` therefore holds only
    /// while `run` keeps the port's work inside its own future (never a detached task), which
    /// `a_kill_during_the_retry_wait_drops_it_at_once` pins.
    async fn cancel(&self, _task: &TaskInput) -> egret_core::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use egret_analytics_api::{AfterRun, RefreshOutcome, ScheduledRun};

    use super::super::testing::input;
    use super::*;
    use crate::executor::RunState;
    use crate::worker::cancel::{guarded, Asked};
    use crate::worker::Handlers;

    /// Sets its flag when it is dropped, so the test sees the retry wait end.
    struct OnDrop<'a>(&'a AtomicBool);
    impl Drop for OnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// `ScheduledRefresh`'s shape, minus the database: one attempt that times out, the
    /// retry wait (`RETRY_AFTER`, 300 s), then a second attempt.
    #[derive(Default)]
    struct RetryingPort {
        attempts: AtomicUsize,
        wait_dropped: AtomicBool,
    }

    #[async_trait::async_trait]
    impl SheetRefreshPort for RetryingPort {
        async fn run_scheduled(
            &self,
            _workspace: Uuid,
            _workbook: Uuid,
            _run: ScheduledRun,
        ) -> Result<RefreshOutcome, String> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            {
                let _wait = OnDrop(&self.wait_dropped);
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Ok(RefreshOutcome {
                state: "ok".into(),
                failed_tabs: Vec::new(),
                after: AfterRun::Next,
            })
        }
    }

    /// QA S3 on S4 B4: a kill while a scheduled refresh waits to retry ends the run at once,
    /// through the worker's own kill path, without waiting out the 300 s.
    #[tokio::test]
    async fn a_kill_during_the_retry_wait_drops_it_at_once() {
        let port = Arc::new(RetryingPort::default());
        let mut reg = Handlers::new();
        reg.add(Arc::new(RefreshWorkbook::with_port(port.clone())));
        let task = input(
            TYPE_ID,
            serde_json::json!({ "workbook": Uuid::new_v4().to_string() }),
        );
        let asked = Asked::default();
        let t0 = Instant::now();
        let out = tokio::time::timeout(
            Duration::from_secs(30),
            guarded(&reg, &task, Some(Duration::from_millis(200)), &asked),
        )
        .await
        .expect("the kill must not wait out the retry")
        .expect("a kill is a task failure, not a worker failure");
        assert!(t0.elapsed() < Duration::from_secs(30), "{:?}", t0.elapsed());
        assert_eq!(out.state, RunState::Failed);
        assert_eq!(out.message.as_deref(), Some("Timeout after 00:00:00.200"));
        assert!(
            port.wait_dropped.load(Ordering::SeqCst),
            "the retry wait must be dropped by the kill, not left running"
        );
        assert_eq!(
            port.attempts.load(Ordering::SeqCst),
            1,
            "the retry must never start after a kill"
        );
        assert!(
            !asked.kill_must_cancel(),
            "the kill asked cancel and it answered"
        );
    }
}
