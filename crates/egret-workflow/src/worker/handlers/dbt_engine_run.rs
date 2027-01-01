//! R1.5 PR 5a: the three tasks of a dbt pipeline compiled to the engine
//! (`io.egret.dbt.StartRun` -> `io.egret.dbt.RunStep`... -> `io.egret.dbt.FinishRun`, the last in
//! `afterExecution`). Everything dbt-side is `egret-dbt`'s, reached through
//! [`egret_dbt_api::DbtEngineRunPort`], which `egret-bin` installs once dbt is built.
//!
//! The hidden flow is the only place these types may appear (`managed::refuse_managed_only_tasks`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use egret_dbt_api::ports::{DbtEngineRunPort, ExecutionEnd, RunStart, StepRequest, StepStopReason};
use serde::Deserialize;
use uuid::Uuid;

use super::super::{Outcome, TaskHandler, TaskInput};
use crate::runners::render_str;

pub const START_TYPE_ID: &str = "io.egret.dbt.StartRun";
pub const STEP_TYPE_ID: &str = "io.egret.dbt.RunStep";
pub const FINISH_TYPE_ID: &str = "io.egret.dbt.FinishRun";

static PORT: OnceLock<Arc<dyn DbtEngineRunPort>> = OnceLock::new();

/// Install the dbt side (once, after dbt is built).
pub fn install(port: Arc<dyn DbtEngineRunPort>) {
    let _ = PORT.set(port);
}

fn port_of(own: &Option<Arc<dyn DbtEngineRunPort>>) -> Option<Arc<dyn DbtEngineRunPort>> {
    own.clone().or_else(|| PORT.get().cloned())
}

fn render(task: &TaskInput, template: &str) -> Result<String, String> {
    render_str(template, &task.render).map_err(|e| e.to_string())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Spec {
    environment: Option<String>,
    pipeline: Option<String>,
    /// StartRun: a pre-created run to bind (5b). RunStep/FinishRun: the run, usually
    /// `{{ outputs.start.run_id }}`.
    run: Option<String>,
    step: Option<String>,
    /// RunStep: params rendered by the engine and handed over. TODO(PR 3, G16).
    vars: serde_json::Map<String, serde_json::Value>,
    /// FinishRun: `{{ execution.state }}`.
    state: Option<String>,
}

fn spec_of(task: &TaskInput, type_id: &str) -> Result<Spec, String> {
    serde_json::from_value(task.spec.clone()).map_err(|e| format!("{type_id}: {e}"))
}

fn uuid_field(
    task: &TaskInput,
    type_id: &str,
    name: &str,
    raw: Option<&str>,
) -> Result<Uuid, String> {
    let rendered =
        render(task, raw.unwrap_or("")).map_err(|e| format!("{type_id}: `{name}`: {e}"))?;
    Uuid::parse_str(rendered.trim()).map_err(|_| format!("{type_id}: `{name}` must be an id"))
}

fn no_dbt(type_id: &str) -> Outcome {
    Outcome::failed_with(format!(
        "{type_id}: dbt is not available in this deployment"
    ))
}

// ── StartRun ───────────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct StartRun {
    port: Option<Arc<dyn DbtEngineRunPort>>,
}

impl StartRun {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_port(port: Arc<dyn DbtEngineRunPort>) -> Self {
        Self { port: Some(port) }
    }
}

#[async_trait::async_trait]
impl TaskHandler for StartRun {
    fn type_id(&self) -> &'static str {
        START_TYPE_ID
    }

    /// Nothing to stop: the call is short and idempotent.
    async fn cancel(&self, _task: &TaskInput) -> egret_core::Result<()> {
        Ok(())
    }

    /// Outputs `{run_id, skipped, reason}`: `skipped` gates the `Dag` of steps (`runIf`).
    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        let spec = match spec_of(task, START_TYPE_ID) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        let env = match uuid_field(
            task,
            START_TYPE_ID,
            "environment",
            spec.environment.as_deref(),
        ) {
            Ok(e) => e,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        let Some(pipeline) = spec.pipeline.as_deref().filter(|p| !p.is_empty()) else {
            return Ok(Outcome::failed_with(format!(
                "{START_TYPE_ID}: `pipeline` must be a pipeline name"
            )));
        };
        // A pre-created run (manual/backfill, 5b): optional; empty or unrendered means none.
        let bound = spec
            .run
            .as_deref()
            .filter(|r| !r.is_empty())
            .and_then(|raw| render(task, raw).ok())
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let Some(port) = port_of(&self.port) else {
            return Ok(no_dbt(START_TYPE_ID));
        };
        let ws = task.workspace_id;
        match port
            .start_run(ws, env, pipeline, task.execution_id, bound)
            .await
        {
            Ok(RunStart::Started(run)) => Ok(Outcome::succeeded_with(serde_json::json!({
                "run_id": run, "skipped": false,
            }))),
            Ok(RunStart::Skipped { run, why }) => {
                tracing::info!(workspace = %ws, environment = %env, %pipeline, reason = %why, "dbt flow started no run");
                Ok(Outcome::succeeded_with(serde_json::json!({
                    "run_id": run, "skipped": true, "reason": why,
                })))
            }
            Err(e) => {
                tracing::warn!(workspace = %ws, environment = %env, %pipeline, reason = %e, "dbt flow could not start a run");
                Ok(Outcome::failed_with(format!("{START_TYPE_ID}: {e}")))
            }
        }
    }
}

// ── RunStep ────────────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct RunStep {
    /// The run each in-flight attempt works on, so `cancel` (addressed by identity) can stop it.
    runs: Mutex<HashMap<(Uuid, Uuid), Uuid>>,
    port: Option<Arc<dyn DbtEngineRunPort>>,
}

impl RunStep {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_port(port: Arc<dyn DbtEngineRunPort>) -> Self {
        Self {
            port: Some(port),
            ..Self::default()
        }
    }
    fn key(task: &TaskInput) -> (Uuid, Uuid) {
        (task.execution_id, task.run_id)
    }
}

#[async_trait::async_trait]
impl TaskHandler for RunStep {
    fn type_id(&self) -> &'static str {
        STEP_TYPE_ID
    }

    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        let spec = match spec_of(task, STEP_TYPE_ID) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        let env = match uuid_field(
            task,
            STEP_TYPE_ID,
            "environment",
            spec.environment.as_deref(),
        ) {
            Ok(e) => e,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        let run = match uuid_field(task, STEP_TYPE_ID, "run", spec.run.as_deref()) {
            Ok(r) => r,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        let (Some(pipeline), Some(step)) = (
            spec.pipeline.as_deref().filter(|p| !p.is_empty()),
            spec.step.as_deref().filter(|s| !s.is_empty()),
        ) else {
            return Ok(Outcome::failed_with(format!(
                "{STEP_TYPE_ID}: `pipeline` and `step` are required"
            )));
        };
        let mut vars = serde_json::Map::new();
        for (k, v) in &spec.vars {
            let value = match v {
                serde_json::Value::String(s) => match render(task, s) {
                    Ok(r) => serde_json::Value::String(r),
                    Err(e) => {
                        return Ok(Outcome::failed_with(format!(
                            "{STEP_TYPE_ID}: `vars.{k}`: {e}"
                        )))
                    }
                },
                other => other.clone(),
            };
            vars.insert(k.clone(), value);
        }
        let Some(port) = port_of(&self.port) else {
            return Ok(no_dbt(STEP_TYPE_ID));
        };
        let req = StepRequest {
            workspace: task.workspace_id,
            environment: env,
            pipeline: pipeline.to_owned(),
            run,
            step: step.to_owned(),
            execution: task.execution_id,
            attempt: i32::try_from(task.attempt).unwrap_or(i32::MAX),
            vars,
        };
        self.runs.lock().expect("runs").insert(Self::key(task), run);
        let res = port.run_step(&req).await;
        self.runs.lock().expect("runs").remove(&Self::key(task));
        Ok(match res {
            Ok(r) if matches!(r.status.as_str(), "success" | "skipped") => {
                Outcome::succeeded_with(r.outputs)
            }
            Ok(r) => Outcome::failed_with(match r.error {
                Some(e) => format!("step {step} ended {}: {e}", r.status),
                None => format!("step {step} ended {}", r.status),
            }),
            Err(e) => Outcome::failed_with(format!("{STEP_TYPE_ID}: {e}")),
        })
    }

    /// The execution's budget ran out or it was killed: stop the step's command.
    async fn cancel(&self, task: &TaskInput) -> egret_core::Result<()> {
        self.cancel_with_reason(task, crate::worker::CancelReason::Kill)
            .await
    }

    /// Pass the reason the engine gave (`Timeout` vs `Kill`) so the dbt side never has to infer
    /// it from the execution state.
    async fn cancel_with_reason(
        &self,
        task: &TaskInput,
        reason: crate::worker::CancelReason,
    ) -> egret_core::Result<()> {
        let run = self.runs.lock().expect("runs").remove(&Self::key(task));
        if let (Some(run), Some(port)) = (run, port_of(&self.port)) {
            let reason = match reason {
                crate::worker::CancelReason::Timeout => StepStopReason::Timeout,
                crate::worker::CancelReason::Kill => StepStopReason::Cancel,
            };
            port.cancel_step(task.workspace_id, run, reason).await?;
        }
        Ok(())
    }
}

// ── FinishRun ──────────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct FinishRun {
    port: Option<Arc<dyn DbtEngineRunPort>>,
}

impl FinishRun {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_port(port: Arc<dyn DbtEngineRunPort>) -> Self {
        Self { port: Some(port) }
    }
}

/// `{{ execution.state }}` -> how the run ends.
pub fn end_of(state: &str) -> ExecutionEnd {
    match state.trim().to_ascii_uppercase().as_str() {
        "SUCCESS" | "WARNING" => ExecutionEnd::Success,
        "KILLED" | "CANCELLED" | "KILLING" => ExecutionEnd::Killed,
        _ => ExecutionEnd::Failed,
    }
}

#[async_trait::async_trait]
impl TaskHandler for FinishRun {
    fn type_id(&self) -> &'static str {
        FINISH_TYPE_ID
    }

    /// Nothing to stop: the call is short and idempotent.
    async fn cancel(&self, _task: &TaskInput) -> egret_core::Result<()> {
        Ok(())
    }

    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        let spec = match spec_of(task, FINISH_TYPE_ID) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        // No run (StartRun failed or was skipped without a record): nothing to settle.
        let Ok(run) = uuid_field(task, FINISH_TYPE_ID, "run", spec.run.as_deref()) else {
            return Ok(Outcome::succeeded_with(
                serde_json::json!({ "settled": false }),
            ));
        };
        let state = spec
            .state
            .as_deref()
            .map(|s| render(task, s).unwrap_or_default())
            .unwrap_or_default();
        let Some(port) = port_of(&self.port) else {
            return Ok(no_dbt(FINISH_TYPE_ID));
        };
        match port
            .finish_run(task.workspace_id, run, end_of(&state), None)
            .await
        {
            Ok(()) => Ok(Outcome::succeeded_with(
                serde_json::json!({ "settled": true }),
            )),
            Err(e) => Ok(Outcome::failed_with(format!("{FINISH_TYPE_ID}: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_states_map_to_run_ends() {
        assert_eq!(end_of("SUCCESS"), ExecutionEnd::Success);
        assert_eq!(end_of("WARNING"), ExecutionEnd::Success);
        assert_eq!(end_of("KILLED"), ExecutionEnd::Killed);
        assert_eq!(end_of("FAILED"), ExecutionEnd::Failed);
        assert_eq!(end_of(""), ExecutionEnd::Failed);
    }
}
