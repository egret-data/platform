//! `io.egret.dbt.RunPipeline`: the one task of the hidden flow of a dbt pipeline schedule (P4.4).
//!
//! It records a run of the pipeline (`triggered_by.kind = schedule`), then follows it until it ends,
//! so the execution's state is the run's: retries, SLAs and monitoring are the engine's own.
//! Everything dbt-side (overlap, the workspace's concurrency cap, the runner) is `egret-dbt`'s,
//! reached through [`egret_dbt_api::DbtPipelinePort`], which `egret-bin` installs once dbt is built.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use egret_dbt_api::ports::{DbtPipelinePort, RunProgress, ScheduledStart};
use serde::Deserialize;
use uuid::Uuid;

use super::super::{Outcome, TaskHandler, TaskInput};

pub const TYPE_ID: &str = "io.egret.dbt.RunPipeline";

/// How often the handler asks how the run stands.
const POLL: Duration = Duration::from_secs(2);

static PORT: OnceLock<Arc<dyn DbtPipelinePort>> = OnceLock::new();

/// Install the dbt side. `egret-bin` calls this once, after dbt is built; a process without
/// dbt never does, and a task of this type then fails with a plain message.
pub fn install(port: Arc<dyn DbtPipelinePort>) {
    let _ = PORT.set(port);
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Spec {
    /// The environment's id.
    environment: Option<String>,
    /// The pipeline's name.
    pipeline: Option<String>,
}

#[derive(Default)]
pub struct RunPipeline {
    /// The run each in-flight attempt started, so `cancel` (addressed by identity) can stop it.
    runs: Mutex<HashMap<(Uuid, Uuid), Uuid>>,
    /// A port of its own, for a test; the process-wide one otherwise.
    port: Option<Arc<dyn DbtPipelinePort>>,
}

impl RunPipeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_port(port: Arc<dyn DbtPipelinePort>) -> Self {
        Self {
            port: Some(port),
            ..Self::default()
        }
    }

    fn port(&self) -> Option<Arc<dyn DbtPipelinePort>> {
        self.port.clone().or_else(|| PORT.get().cloned())
    }

    fn key(task: &TaskInput) -> (Uuid, Uuid) {
        (task.execution_id, task.run_id)
    }
}

#[async_trait::async_trait]
impl TaskHandler for RunPipeline {
    fn type_id(&self) -> &'static str {
        TYPE_ID
    }

    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        let spec: Spec = match serde_json::from_value(task.spec.clone()) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(format!("{TYPE_ID}: {e}"))),
        };
        let Some(env) = spec
            .environment
            .as_deref()
            .and_then(|j| Uuid::parse_str(j).ok())
        else {
            return Ok(Outcome::failed_with(format!(
                "{TYPE_ID}: `environment` must be an environment id"
            )));
        };
        let Some(pipeline) = spec.pipeline.as_deref().filter(|p| !p.is_empty()) else {
            return Ok(Outcome::failed_with(format!(
                "{TYPE_ID}: `pipeline` must be a pipeline name"
            )));
        };
        let Some(port) = self.port() else {
            return Ok(Outcome::failed_with(format!(
                "{TYPE_ID}: dbt is not available in this deployment"
            )));
        };
        let ws = task.workspace_id;
        let run = match port
            .start_scheduled(ws, env, pipeline, task.execution_id)
            .await
        {
            Ok(ScheduledStart::Queued(run)) => run,
            Ok(ScheduledStart::OverlapSkipped(run)) => {
                tracing::info!(workspace = %ws, environment = %env, pipeline = %pipeline, reason = "overlap_skipped", "dbt flow started no run");
                return Ok(Outcome::succeeded_with(serde_json::json!({
                    "run_id": run, "overlap_skipped": true,
                })));
            }
            Ok(ScheduledStart::NotRunnable(why)) => {
                tracing::info!(workspace = %ws, environment = %env, pipeline = %pipeline, reason = %why, "dbt flow started no run");
                return Ok(Outcome::succeeded_with(serde_json::json!({
                    "skipped": why,
                })));
            }
            Err(e) => {
                tracing::warn!(workspace = %ws, environment = %env, pipeline = %pipeline, reason = %e, "dbt flow could not start a run");
                return Ok(Outcome::failed_with(format!("{TYPE_ID}: {e}")));
            }
        };
        self.runs.lock().expect("runs").insert(Self::key(task), run);
        let outcome = loop {
            match port.progress(ws, run).await {
                Ok(RunProgress::Active) => tokio::time::sleep(POLL).await,
                Ok(RunProgress::Finished { status, error }) => {
                    let outputs = serde_json::json!({ "run_id": run, "status": status });
                    break if status == "success" {
                        Outcome::succeeded_with(outputs)
                    } else {
                        Outcome::failed_with(match error {
                            Some(e) => format!("dbt run {run} ended {status}: {e}"),
                            None => format!("dbt run {run} ended {status}"),
                        })
                    };
                }
                Err(e) => break Outcome::failed_with(format!("{TYPE_ID}: {e}")),
            }
        };
        self.runs.lock().expect("runs").remove(&Self::key(task));
        Ok(outcome)
    }

    /// Stops the run this attempt started: the execution's budget ran out or it was killed.
    async fn cancel(&self, task: &TaskInput) -> egret_core::Result<()> {
        let run = self.runs.lock().expect("runs").remove(&Self::key(task));
        if let (Some(run), Some(port)) = (run, self.port()) {
            port.cancel(task.workspace_id, run).await?;
        }
        Ok(())
    }
}
