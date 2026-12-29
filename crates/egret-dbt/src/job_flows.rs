//! A dbt job's schedule as a hidden workflow flow, and the other direction: the flow's task
//! starting runs (P3 BE#3). The workflow crate is reached only through the ports of
//! `egret-dbt-api`, which `egret-bin` implements.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use egret_core::Result;
use egret_dbt_api::ports::{DbtJobPort, JobFlowPort, JobFlowSpec, RunProgress, ScheduledStart};
use egret_dbt_api::DbtJobDto;
use uuid::Uuid;

use crate::job_runner::JobRunner;
use crate::run_store::{Created, Trigger};

/// Make the hidden flow of `job` match it: a scheduled job has one, any other has none. Never
/// fails the caller: the job is saved already, and [`reconcile`] repairs a flow this could not.
pub async fn sync_job(
    flows: &Option<Arc<dyn JobFlowPort>>,
    ws: Uuid,
    job: &DbtJobDto,
    by: Option<Uuid>,
) {
    let Some(flows) = flows else { return };
    let out = match &job.schedule {
        Some(s) => {
            flows
                .sync(&JobFlowSpec {
                    workspace: ws,
                    job: job.id,
                    cron: s.cron.clone(),
                    timezone: s.timezone.clone(),
                    enabled: job.enabled,
                    by,
                })
                .await
        }
        None => flows.remove(ws, job.id).await,
    };
    if let Err(e) = out {
        tracing::warn!(job = %job.id, error = %e, "dbt job schedule: the hidden flow was not updated; the reconciler retries");
    }
}

/// Remove the flow of a deleted job.
pub async fn remove_job(flows: &Option<Arc<dyn JobFlowPort>>, ws: Uuid, job: Uuid) {
    let Some(flows) = flows else { return };
    if let Err(e) = flows.remove(ws, job).await {
        tracing::warn!(%job, error = %e, "dbt job schedule: the hidden flow was not removed; the reconciler retries");
    }
}

/// Bring every hidden flow in line with the jobs: create the missing, update the changed, and
/// remove those whose job is gone or no longer scheduled. Returns how many it touched.
///
/// One replica at a time (an advisory lock; a replica that does not get it does nothing this
/// pass), and one job's failure is logged and skipped: it never stops the others.
pub async fn reconcile(runner: &JobRunner, flows: &dyn JobFlowPort) -> Result<usize> {
    let Some(lock) = runner.repo.try_reconcile_lock().await? else {
        return Ok(0);
    };
    let out = reconcile_locked(runner, flows).await;
    // Give the lock back now: dropping the transaction only queues a rollback for the
    // connection's next use, and the next pass (of this replica or another) must find it free.
    if let Err(e) = lock.rollback().await {
        tracing::warn!(error = %e, "dbt job schedules: the reconcile lock could not be released");
    }
    out
}

async fn reconcile_locked(runner: &JobRunner, flows: &dyn JobFlowPort) -> Result<usize> {
    let jobs = runner.repo.scheduled_jobs().await?;
    let mut touched = 0;
    for (workspace, job, cron, timezone, enabled, by) in &jobs {
        let out = flows
            .sync(&JobFlowSpec {
                workspace: *workspace,
                job: *job,
                cron: cron.clone(),
                timezone: timezone.clone(),
                enabled: *enabled,
                by: *by,
            })
            .await;
        match out {
            Ok(()) => touched += 1,
            Err(e) => {
                tracing::warn!(%job, error = %e, "dbt job schedules: the hidden flow of this job could not be synced; going on with the others");
            }
        }
    }
    let wanted: std::collections::HashSet<(Uuid, Uuid)> = jobs.iter().map(|j| (j.0, j.1)).collect();
    for (ws, job) in flows.existing().await? {
        if !wanted.contains(&(ws, job)) {
            match flows.remove(ws, job).await {
                Ok(()) => touched += 1,
                Err(e) => {
                    tracing::warn!(%job, error = %e, "dbt job schedules: a stale hidden flow could not be removed; going on");
                }
            }
        }
    }
    Ok(touched)
}

/// [`reconcile`] once now and then every `every`.
pub fn spawn_reconciler(runner: JobRunner, flows: Arc<dyn JobFlowPort>, every: Duration) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = reconcile(&runner, &*flows).await {
                tracing::warn!(error = %e, "dbt job schedules: reconcile failed");
            }
            tokio::time::sleep(every).await;
        }
    });
}

/// What the `io.egret.dbt.RunJob` task calls.
pub struct ScheduledJobs {
    runner: JobRunner,
}

impl ScheduledJobs {
    pub fn new(runner: JobRunner) -> Self {
        Self { runner }
    }
}

#[async_trait]
impl DbtJobPort for ScheduledJobs {
    async fn start_scheduled(
        &self,
        ws: Uuid,
        job: Uuid,
        execution: Uuid,
    ) -> Result<ScheduledStart> {
        let repo = &self.runner.repo;
        // The task that asks is the one egret put in this job's hidden flow, and nothing else:
        // a flow anyone wrote, or the hidden flow of another job, runs no job of this one.
        if !repo.is_job_flow_execution(ws, job, execution).await? {
            return Err(egret_core::Error::Forbidden);
        }
        // A job that is gone or switched off has nothing to run: skipped quietly.
        let Some(project) = repo.runnable_job(ws, job).await? else {
            return Ok(ScheduledStart::NotRunnable(
                "the job is gone or disabled".into(),
            ));
        };
        // With no executor (`dbt.job_executor = none`) a queued run would wait for ever and hold
        // its slot against the overlap check and the workspace's cap: record nothing. The fire
        // fails (the same `dbt_not_configured` as Run now) so the task does not end green as if
        // the job had run.
        if !self.runner.enabled() {
            return Err(egret_core::Error::Internal(anyhow::anyhow!(
                "{}: no job executor is configured on this server",
                egret_dbt_api::codes::DBT_NOT_CONFIGURED
            )));
        }
        let created = match repo
            .create(ws, project, job, Trigger::Schedule, None, None)
            .await
        {
            Ok(c) => c,
            Err(e) if crate::error::is_wap_build_refused(&e) => {
                return Err(egret_core::Error::Internal(anyhow::anyhow!(
                    "{}",
                    crate::wap::build_refused_error()
                )))
            }
            Err(_) => {
                return Err(egret_core::Error::Internal(anyhow::anyhow!(
                    "creating the run failed"
                )))
            }
        };
        let start = match created {
            Created::Run(id) => ScheduledStart::Queued(id),
            Created::Skipped(id) => ScheduledStart::OverlapSkipped(id),
            // Only a manual trigger gets `Overlap`.
            Created::Overlap => ScheduledStart::NotRunnable("job_overlap_skipped".into()),
        };
        if matches!(start, ScheduledStart::Queued(_)) {
            let _ = self.runner.tick().await;
        }
        Ok(start)
    }

    async fn progress(&self, ws: Uuid, run: Uuid) -> Result<RunProgress> {
        match self.runner.repo.progress_of(ws, run).await? {
            Some((status, error)) if !matches!(status.as_str(), "queued" | "running") => {
                Ok(RunProgress::Finished { status, error })
            }
            Some(_) => Ok(RunProgress::Active),
            None => Ok(RunProgress::Finished {
                status: "cancelled".into(),
                error: Some("the run is gone".into()),
            }),
        }
    }

    async fn cancel(&self, ws: Uuid, run: Uuid) -> Result<()> {
        if self.runner.repo.progress_of(ws, run).await?.is_some() {
            self.runner.cancel(run).await?;
        }
        Ok(())
    }
}
