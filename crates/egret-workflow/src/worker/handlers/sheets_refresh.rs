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
        match port
            .run_scheduled(task.workspace_id, workbook, task.claimed_at)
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

    /// A refresh is a few bounded validation queries (60 s each); there is nothing to stop.
    async fn cancel(&self, _task: &TaskInput) -> egret_core::Result<()> {
        Ok(())
    }
}
