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
    /// A paused pipeline keeps its flow with every trigger switched off, so resuming needs no new
    /// flow and never catches up on what it missed.
    pub enabled: bool,
    pub by: Option<Uuid>,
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
