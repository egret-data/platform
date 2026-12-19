//! The two ports between the workflow engine and dbt (P3 BE#3), so `egret-workflow` and
//! `egret-dbt` never depend on each other: `egret-bin` implements and injects both.
//!
//! * [`DbtJobPort`]: workflow -> dbt. The `io.egret.dbt.RunJob` task starts and follows a run.
//! * [`JobFlowPort`]: dbt -> workflow. A job with a schedule owns a hidden flow (`managed_by =
//!   'dbt'`) holding a `Schedule` trigger and one `io.egret.dbt.RunJob` task.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use egret_core::Result;
use uuid::Uuid;

/// What starting a scheduled run came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledStart {
    /// A run is queued (it starts when the workspace has a free slot).
    Queued(Uuid),
    /// `on_overlap = skip` and the job already has an active run: a run is recorded with
    /// `overlap_skipped = true` and nothing starts.
    OverlapSkipped(Uuid),
    /// The job is gone or disabled; nothing was recorded.
    NotRunnable(String),
}

/// How a run stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunProgress {
    Active,
    /// `status` is the run's final status (`success`, `error`, `cancelled`, `timed_out`).
    Finished {
        status: String,
        error: Option<String>,
    },
}

/// Workflow -> dbt.
#[async_trait]
pub trait DbtJobPort: Send + Sync {
    /// Record a run of `job` triggered by its schedule, for `execution` of the workflow engine.
    ///
    /// Only the hidden flow of `job` (`egret.dbt` / `job-<job>`, managed by dbt) may start it:
    /// any other execution is refused, so no flow of anyone's own can run a job.
    ///
    /// A job that is gone or disabled is `NotRunnable`, quietly. With no job executor on this
    /// server the call fails with `dbt_not_configured`: nothing could ever run it.
    async fn start_scheduled(
        &self,
        workspace: Uuid,
        job: Uuid,
        execution: Uuid,
    ) -> Result<ScheduledStart>;
    async fn progress(&self, workspace: Uuid, run: Uuid) -> Result<RunProgress>;
    /// Cancel a run (a no-op when it already ended).
    async fn cancel(&self, workspace: Uuid, run: Uuid) -> Result<()>;
}

/// What the hidden flow of one job is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFlowSpec {
    pub workspace: Uuid,
    pub job: Uuid,
    pub cron: String,
    pub timezone: String,
    /// A disabled job keeps its flow, with the trigger switched off, so enabling it again
    /// needs no new flow and never catches up on what it missed.
    pub enabled: bool,
    /// Who the version is recorded as made by (a user of the workspace), when known.
    pub by: Option<Uuid>,
}

/// dbt -> workflow.
#[async_trait]
pub trait JobFlowPort: Send + Sync {
    /// Make the job's hidden flow match `spec` (created on first use; untouched when it
    /// already matches).
    async fn sync(&self, spec: &JobFlowSpec) -> Result<()>;
    /// Remove the job's hidden flow and its trigger state; none left is not an error.
    async fn remove(&self, workspace: Uuid, job: Uuid) -> Result<()>;
    /// Every job (workspace, job) that has a hidden flow now.
    async fn existing(&self) -> Result<Vec<(Uuid, Uuid)>>;
}

/// What the hidden flow of one pipeline in one environment is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineFlowSpec {
    pub workspace: Uuid,
    pub environment: Uuid,
    pub pipeline: String,
    /// `(cron, timezone)` of each schedule trigger of the pinned release's file.
    pub schedules: Vec<(String, String)>,
    /// R1.5: compile the flow to StartRun -> RunStep... -> FinishRun (the environment's
    /// `engine_runtime` switch is on) instead of the single `RunPipeline` task. `steps` is then
    /// the pinned file's steps in run order.
    pub engine_runtime: bool,
    pub steps: Vec<PipelineFlowStep>,
    /// A paused pipeline keeps its flow with every trigger switched off, so resuming needs no new
    /// flow and never catches up on what it missed.
    pub enabled: bool,
    pub by: Option<Uuid>,
}

/// Effective retry policy for one step, ready for the engine's per-task `retry:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineFlowRetry {
    /// Total tries, the engine's `maxAttempts`: `attempts + 1`, always >= 2.
    pub max_attempts: u32,
    pub delay_s: u32,
    /// `Some(max_delay_s)` for exponential backoff (factor 2.0), `None` for constant.
    pub exponential_max_s: Option<u32>,
}

/// One step of the pinned pipeline file, as the compiled flow needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineFlowStep {
    /// The pipeline's own step id (`^[a-z][a-z0-9_]{0,40}$`): also the task id in the flow.
    pub id: String,
    /// `dbt.build`, `sql`, `wait_asset`, ... (informational: RunStep reads the stamped run row).
    pub step_type: String,
    /// The step's `timeout_s`, when its params give one.
    pub timeout_s: Option<u32>,
    /// `on_failure: continue`: the flow goes on after this step fails (`allowFailure`).
    pub continue_on_failure: bool,
    /// Effective retry policy: the step's own, else the pipeline default; `None` when no retry.
    pub retry: Option<PipelineFlowRetry>,
    // TODO(PR 3, G16): templated params; PR 4: pool.
}

/// dbt -> workflow, for pipelines (P4.4). One hidden flow (`managed_by = 'release'`) per
/// pipeline and environment that has a schedule.
#[async_trait]
pub trait PipelineFlowPort: Send + Sync {
    /// Make the flow match `spec` (created on first use; untouched when it already matches).
    /// This is also how pause and resume reach the triggers: `enabled` is false while paused.
    async fn sync(&self, spec: &PipelineFlowSpec) -> Result<()>;
    /// Remove the flow and its trigger state; none left is not an error.
    async fn remove(&self, workspace: Uuid, environment: Uuid, pipeline: &str) -> Result<()>;
    /// Every `(workspace, environment, pipeline)` that has a hidden flow now.
    async fn existing(&self) -> Result<Vec<(Uuid, Uuid, String)>>;
    /// R1.5 PR 5b: start the execution of the pipeline's hidden flow for a run dbt made
    /// beforehand (manual, rerun, backfill, asset), with `run_id` as its input; `StartRun` binds
    /// the run. Returns the execution. `NotFound` when the flow is not there (the environment's
    /// `engine_runtime` is off, or the flow is not in step yet).
    async fn start(
        &self,
        workspace: Uuid,
        environment: Uuid,
        pipeline: &str,
        run: Uuid,
    ) -> Result<Uuid>;
    /// Kill the workflow execution that drives an engine run (a manual cancel). An execution
    /// that already ended is left as it is: ending it is not an error.
    async fn kill_execution(&self, workspace: Uuid, execution: Uuid) -> Result<()>;
}

/// workflow -> dbt, for pipelines: what the `io.egret.dbt.RunPipeline` task calls.
#[async_trait]
pub trait DbtPipelinePort: Send + Sync {
    /// Record a run of the pipeline (`triggered_by.kind = schedule`). `execution` must be one of
    /// the hidden flow egret made for this very environment and pipeline (else `Forbidden`).
    /// A paused pipeline starts nothing: `NotRunnable("paused")`.
    async fn start_scheduled(
        &self,
        ws: Uuid,
        environment: Uuid,
        pipeline: &str,
        execution: Uuid,
    ) -> Result<ScheduledStart>;
    async fn progress(&self, ws: Uuid, run: Uuid) -> Result<RunProgress>;
    async fn cancel(&self, ws: Uuid, run: Uuid) -> Result<()>;
}

// ── Engine-driven runs (R1.5 PR 5a) ─────────────────────────────────────────────────────────

/// How `StartRun` came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStart {
    /// A run is recorded and `running`; the steps follow.
    Started(Uuid),
    /// Nothing runs (paused, overlap skipped, partition already running, pipeline gone...).
    /// `run` is set when a skipped run was recorded.
    Skipped { run: Option<Uuid>, why: String },
}

/// What one `RunStep` attempt asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRequest {
    pub workspace: Uuid,
    pub environment: Uuid,
    pub pipeline: String,
    pub run: Uuid,
    /// The pipeline's step id.
    pub step: String,
    /// The execution (checked to belong to the pipeline's hidden flow and to be the run's).
    pub execution: Uuid,
    /// 1-based attempt of the engine's task retry.
    pub attempt: i32,
    /// Params the engine rendered (`{{ inputs.* }}`, `{{ outputs.* }}`), to merge over what the
    /// plan stamped. TODO(PR 3, G16): consumed once the plan carries templated params; today
    /// empty.
    pub vars: serde_json::Map<String, serde_json::Value>,
}

/// What one `RunStep` attempt came to.
#[derive(Debug, Clone, PartialEq)]
pub struct StepResult {
    /// `success`, `error`, `timed_out`, `cancelled` or `skipped` (a `soft_fail` wait or a
    /// dependent of one; the flow goes on).
    pub status: String,
    pub error: Option<String>,
    /// What `{{ outputs.<step> }}` reads in later tasks.
    pub outputs: serde_json::Value,
}

/// The execution's end, as `FinishRun` sees it (`{{ execution.state }}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionEnd {
    Success,
    Failed,
    Killed,
}

/// Why the engine stopped a step that is running: its own `timeout:` budget expired, or the run
/// was cancelled or killed. Passed by the caller rather than inferred from the execution state,
/// so a new cancel path cannot be mis-tagged `timed_out`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStopReason {
    /// The task's `timeout:` budget expired: the running step becomes `timed_out`.
    Timeout,
    /// The run was cancelled or killed: the running step becomes `cancelled`, never `timed_out`.
    Cancel,
}

/// workflow -> dbt, for engine-driven pipeline runs: what `io.egret.dbt.StartRun`, `RunStep` and
/// `FinishRun` call. Every method is idempotent per execution/run, so an engine retry is safe.
#[async_trait]
pub trait DbtEngineRunPort: Send + Sync {
    /// Record the run of this execution (or bind the pre-created `run`, 5b). Checks, as
    /// [`DbtPipelinePort::start_scheduled`] does, that `execution` is the hidden flow of this
    /// pipeline (`Forbidden` otherwise); pause, overlap and partition rules apply.
    async fn start_run(
        &self,
        ws: Uuid,
        environment: Uuid,
        pipeline: &str,
        execution: Uuid,
        run: Option<Uuid>,
    ) -> Result<RunStart>;
    /// Run one step and follow it until it ends. The pod of the run is made by the first step
    /// that needs it and reused by the next (one pod per linear chain of steps).
    async fn run_step(&self, req: &StepRequest) -> Result<StepResult>;
    /// Stop the step an attempt is running (the engine's kill or timeout), for the reason the
    /// caller states. Idempotent.
    async fn cancel_step(&self, ws: Uuid, run: Uuid, reason: StepStopReason) -> Result<()>;
    /// Settle the run from how the execution ended: status, assets, notify steps, pod removal.
    /// Idempotent: a run that already ended is left alone.
    async fn finish_run(
        &self,
        ws: Uuid,
        run: Uuid,
        end: ExecutionEnd,
        error: Option<&str>,
    ) -> Result<()>;
}

/// A port filled in after the processes that need it are built: the workflow runtime starts
/// before dbt does. Until [`Late::set`] it refuses with "not ready".
pub struct Late<T: ?Sized>(OnceLock<Arc<T>>);

impl<T: ?Sized> Default for Late<T> {
    fn default() -> Self {
        Self(OnceLock::new())
    }
}

impl<T: ?Sized> Late<T> {
    pub fn set(&self, inner: Arc<T>) {
        let _ = self.0.set(inner);
    }

    fn get(&self) -> Result<&Arc<T>> {
        self.0
            .get()
            .ok_or_else(|| egret_core::Error::Conflict("dbt is not ready yet".into()))
    }
}

#[async_trait]
impl DbtJobPort for Late<dyn DbtJobPort> {
    async fn start_scheduled(
        &self,
        workspace: Uuid,
        job: Uuid,
        execution: Uuid,
    ) -> Result<ScheduledStart> {
        self.get()?.start_scheduled(workspace, job, execution).await
    }
    async fn progress(&self, workspace: Uuid, run: Uuid) -> Result<RunProgress> {
        self.get()?.progress(workspace, run).await
    }
    async fn cancel(&self, workspace: Uuid, run: Uuid) -> Result<()> {
        self.get()?.cancel(workspace, run).await
    }
}

#[async_trait]
impl DbtEngineRunPort for Late<dyn DbtEngineRunPort> {
    async fn start_run(
        &self,
        ws: Uuid,
        environment: Uuid,
        pipeline: &str,
        execution: Uuid,
        run: Option<Uuid>,
    ) -> Result<RunStart> {
        self.get()?
            .start_run(ws, environment, pipeline, execution, run)
            .await
    }
    async fn run_step(&self, req: &StepRequest) -> Result<StepResult> {
        self.get()?.run_step(req).await
    }
    async fn cancel_step(&self, ws: Uuid, run: Uuid, reason: StepStopReason) -> Result<()> {
        self.get()?.cancel_step(ws, run, reason).await
    }
    async fn finish_run(
        &self,
        ws: Uuid,
        run: Uuid,
        end: ExecutionEnd,
        error: Option<&str>,
    ) -> Result<()> {
        self.get()?.finish_run(ws, run, end, error).await
    }
}

// ── script.container (R1.5 PR 5) ────────────────────────────────────────────────────────

/// Why the container runner will not run a script step. None of these is retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptRefusal {
    /// The workspace feature `workflow_containers` is off.
    FeatureDisabled,
    /// This deployment has no container runner (`workflow.container_runner = none`).
    NoRunner,
    /// The image is not on the allowlist (`workflow.plugin_configurations`), or not an image
    /// reference at all.
    ImageNotAllowed(String),
    /// The runner cannot cut the container off the network, so it does not run it.
    NetworkNotEnforceable,
}

/// One container to run for a step attempt. The container never gets the run-as principal's
/// token nor a warehouse credential: it gets `env` and `secret_env` and nothing else.
#[derive(Clone)]
pub struct ScriptRun {
    pub workspace: Uuid,
    pub run: Uuid,
    pub step_id: String,
    pub attempt: i32,
    pub image: String,
    pub commands: Vec<String>,
    /// Plain values the author wrote.
    pub env: std::collections::BTreeMap<String, String>,
    /// Values that came from `secret()`: passed through a channel that leaves them out of the
    /// command line and out of the pod spec, and masked in everything the container prints.
    pub secret_env: std::collections::BTreeMap<String, String>,
}

impl std::fmt::Debug for ScriptRun {
    /// Names only: a value never reaches a `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptRun")
            .field("run", &self.run)
            .field("step_id", &self.step_id)
            .field("image", &self.image)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("secret_env", &self.secret_env.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// How the container ended, when it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptResult {
    pub exit_code: i32,
    /// The last lines it printed, secrets masked, at most a few KiB.
    pub log_tail: String,
    pub lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptRunError {
    Refused(ScriptRefusal),
    /// The runner could not run it (the daemon, the image pull, ...): one line, no secret.
    Failed(String),
}

/// dbt -> the workflow engine's container runner.
#[async_trait]
pub trait ScriptRunPort: Send + Sync {
    /// Whether `image` may run in `workspace` now, by the same rules the Workflows script task
    /// follows. `Err` is the platform's own outage, not a refusal.
    async fn gate(
        &self,
        workspace: Uuid,
        image: &str,
    ) -> Result<std::result::Result<(), ScriptRefusal>>;

    /// Runs the container with no network, deletes it afterwards, and waits for it to end.
    /// Dropping the future does not stop the container: call [`kill`](Self::kill).
    async fn run(&self, req: &ScriptRun) -> std::result::Result<ScriptResult, ScriptRunError>;

    /// Kills and removes the container of one attempt. Nothing there is not an error.
    async fn kill(&self, workspace: Uuid, run: Uuid, step_id: &str, attempt: i32);
}

// ── R1.5 PR 7: reading a workspace's own workflows, to report and export them ──────────────────

/// One flow a person wrote, as the report reads it: its source text, nothing run.
#[derive(Debug, Clone)]
pub struct LegacyFlowSource {
    pub id: Uuid,
    pub namespace: String,
    pub flow_id: String,
    /// The folder the flow sits in; a grant or a deny on it reaches the flow.
    pub folder_id: Option<Uuid>,
    /// The draft's YAML.
    pub source: String,
}

/// dbt -> workflow, read only: the flows people wrote (never egret's own, `managed_by` set) and the
/// workspace's connections, so a name in a flow can be told from an id.
#[async_trait]
pub trait LegacyFlowPort: Send + Sync {
    /// At most `limit` flows of the workspace, newest first, trashed ones left out.
    async fn list(&self, workspace: Uuid, limit: i64) -> Result<(Vec<LegacyFlowSource>, bool)>;
    /// One flow; `NotFound` when it is not a flow of this workspace a person wrote.
    async fn get(&self, workspace: Uuid, id: Uuid) -> Result<LegacyFlowSource>;
    /// `(id, name)` of the workspace's connections.
    async fn connections(&self, workspace: Uuid) -> Result<Vec<(Uuid, String)>>;
}
