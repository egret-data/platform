//! Running a job: one ephemeral pod per run, steps in order, a log and a final status per step,
//! the four dbt artifacts kept, the pod and its Secret removed however the run ends.
//!
//! [`JobExecutor`] is the seam to the pod (the Kubernetes one, or a fake in tests). The runner
//! owns everything egret decides: queueing, the one-running-run-per-job rule (also a unique
//! index), cancel (a queued run never gets a pod), the deadline (`timed_out`), the run-as
//! principal (minted per step, valid for that step's timeout at most, never stored or logged),
//! redaction, retention and the reaper that settles runs a restart left behind.

use async_trait::async_trait;
use egret_core::Result;
use egret_dbt_api::DbtRunStatus;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::engine::{DbtEngineTokens, EngineDirectory, SERVICE_PRINCIPAL_PREFIX};
use crate::run_store::{RunPlanRow, RunRepo};

/// The only artifacts a run keeps.
pub const ARTIFACT_NAMES: [&str; 4] = [
    "manifest.json",
    "run_results.json",
    "catalog.json",
    "sources.json",
];

/// Finished runs kept per job; older ones are deleted with their logs and artifacts.
pub const DEFAULT_KEEP_RUNS: i64 = 30;

/// How a step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepEnd {
    Success,
    /// dbt exited non-zero (or the step could not run): one line, no paths or tracebacks.
    Failed(String),
    /// The deadline passed; the whole process group has been killed.
    TimedOut,
    Cancelled,
}

/// What `start` made.
#[derive(Debug, Clone)]
pub struct Started {
    /// How the pod (and its Secret) is named to `cancel`, `stop` and the reaper.
    pub pod_ref: String,
    /// The commit checked out.
    pub git_sha: String,
}

/// One log line from a step: (level, message).
pub type LogLine = (String, String);

#[async_trait]
pub trait JobExecutor: Send + Sync {
    /// Create the ephemeral pod for the run, check out `git_ref` of the project and report the
    /// commit. The pod is labelled with the run id.
    async fn start(&self, run: &RunPlanRow, git_ref: &str) -> std::result::Result<Started, String>;
    /// Run `dbt <command>` in the pod with `engine` (it carries the run-as token: the executor
    /// must not let dbt's own uid read it) and stream its output into `logs`. Returns when the
    /// command ended, `timeout` passed (killing the whole process group) or `cancel` was called.
    async fn run_step(
        &self,
        pod_ref: &str,
        index: usize,
        command: &str,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd;
    /// One of [`ARTIFACT_NAMES`] from the pod's `target/`, if the step wrote it.
    async fn artifact(&self, pod_ref: &str, name: &str) -> Option<Vec<u8>>;
    /// Kill the process group of the running step. Idempotent.
    async fn cancel(&self, pod_ref: &str);
    /// Delete the pod and its Secret. Idempotent.
    async fn stop(&self, pod_ref: &str);
    /// Pods this install has for runs, for the reaper (orphans with no live run). Only pods old
    /// enough that one still being started (no `pod_ref` recorded yet) is never among them.
    async fn pods(&self) -> Vec<String>;
}

#[derive(Clone)]
pub struct JobRunner {
    pub repo: RunRepo,
    exec: Option<Arc<dyn JobExecutor>>,
    tokens: Arc<dyn DbtEngineTokens>,
    engines: EngineDirectory,
    audit: egret_audit::AuditSink,
    keep: i64,
    /// Operator cap on a run's timeout (below the job's own), if any.
    max_timeout: Option<Duration>,
    /// Only start and reap the runs of this workspace (a runner pool dedicated to one workspace;
    /// tests sharing a database use it so they do not take each other's runs).
    only_workspace: Option<Uuid>,
    /// Runs this process is executing right now (the reaper leaves them alone).
    driven: Arc<std::sync::Mutex<std::collections::HashSet<Uuid>>>,
}

/// Replace `secret` in `text`.
fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "***")
    }
}

impl JobRunner {
    pub fn new(
        repo: RunRepo,
        exec: Option<Arc<dyn JobExecutor>>,
        tokens: Arc<dyn DbtEngineTokens>,
        engines: EngineDirectory,
        audit: egret_audit::AuditSink,
    ) -> Self {
        Self {
            repo,
            exec,
            tokens,
            engines,
            audit,
            keep: DEFAULT_KEEP_RUNS,
            max_timeout: None,
            only_workspace: None,
            driven: Default::default(),
        }
    }

    pub fn for_workspace(mut self, ws: Uuid) -> Self {
        self.only_workspace = Some(ws);
        self
    }

    /// Cap every run's timeout at `cap` (operator setting; also how a test shortens it).
    pub fn with_max_timeout(mut self, cap: Duration) -> Self {
        self.max_timeout = Some(cap);
        self
    }

    pub fn with_retention(mut self, keep: i64) -> Self {
        self.keep = keep.max(1);
        self
    }

    /// Whether runs can start at all (`dbt.launcher = "none"` has no executor).
    pub fn enabled(&self) -> bool {
        self.exec.is_some()
    }

    fn system_audit(&self, ws: Option<Uuid>, action: &str, run: Uuid, detail: Value) {
        self.audit.emit(egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: ws,
            action: action.into(),
            resource_type: "dbt_run".into(),
            resource_id: Some(run.to_string()),
            detail,
        });
    }

    /// Start every queued run that can start now. Cheap; call it after a run is created or ends,
    /// and from a timer.
    pub fn tick(&self) -> futures_util::future::BoxFuture<'static, Result<()>> {
        let this = self.clone();
        Box::pin(async move { this.tick_inner().await })
    }

    async fn tick_inner(&self) -> Result<()> {
        if self.exec.is_none() {
            return Ok(());
        }
        for id in self.repo.queued(50, self.only_workspace).await? {
            self.driven.lock().expect("driven").insert(id);
            if self.repo.claim(id).await? {
                let me = self.clone();
                tokio::spawn(async move { me.execute(id).await });
            } else {
                self.driven.lock().expect("driven").remove(&id);
            }
        }
        Ok(())
    }

    /// Start queued runs and settle orphans every `every`, until the process ends. The reaper
    /// runs once first: whatever a previous process left behind is settled before new runs start.
    pub fn spawn_maintenance(&self, every: Duration) {
        if self.exec.is_none() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = me.reap().await {
                    tracing::warn!(error = %e, "dbt run reaper failed");
                }
                if let Err(e) = me.tick().await {
                    tracing::warn!(error = %e, "dbt run queue failed");
                }
                tokio::time::sleep(every).await;
            }
        });
    }

    /// Cancel a queued run (no pod is ever made) or a running one (kill the step, then clean
    /// up). `Ok(false)` when the run had already finished.
    pub async fn cancel(&self, run: Uuid) -> Result<bool> {
        let pod = self.repo.pod_of(run).await?;
        self.repo.request_cancel(run).await?;
        let ended = self.repo.finish(run, DbtRunStatus::Cancelled, None).await?;
        if !ended {
            return Ok(false);
        }
        if let (Some(exec), Some(pod)) = (&self.exec, pod) {
            exec.cancel(&pod).await;
        }
        // A driver that is mid-start sees `cancel_requested` and removes its pod itself.
        Ok(true)
    }

    async fn end(&self, plan: &RunPlanRow, status: DbtRunStatus, error: Option<&str>) {
        let changed = self
            .repo
            .finish(plan.id, status, error)
            .await
            .unwrap_or(false);
        if changed {
            self.system_audit(
                Some(plan.workspace_id),
                "dbt.run.finish",
                plan.id,
                json!({"job_id": plan.job_id, "status": crate::run_store::status_str(status), "error": error}),
            );
        }
    }

    async fn cleanup(&self, run: Uuid) {
        if let (Some(exec), Ok(Some(pod))) = (&self.exec, self.repo.pod_of(run).await) {
            exec.stop(&pod).await;
        }
        let _ = self.repo.set_pod(run, None, None).await;
    }

    /// Drive one claimed run to a final status. Never panics the caller: every failure is a
    /// one-line `error` on the run.
    pub async fn execute(&self, run: Uuid) {
        let Some(exec) = self.exec.clone() else {
            return;
        };
        let Ok(Some(plan)) = self.repo.plan(run).await else {
            return;
        };
        self.driven.lock().expect("driven").insert(run);
        let (status, error) = self.drive(&exec, &plan).await;
        self.end(&plan, status, error.as_deref()).await;
        self.cleanup(run).await;
        self.driven.lock().expect("driven").remove(&run);
        if let Err(e) = self.repo.retain(plan.job_id, self.keep).await {
            tracing::warn!(error = %e, "dbt run retention failed");
        }
        // Whatever was waiting behind this run may start now.
        let _ = self.tick().await;
    }

    async fn drive(
        &self,
        exec: &Arc<dyn JobExecutor>,
        plan: &RunPlanRow,
    ) -> (DbtRunStatus, Option<String>) {
        let mut budget = Duration::from_secs(plan.timeout_s.max(1) as u64);
        if let Some(cap) = self.max_timeout {
            budget = budget.min(cap);
        }
        let deadline = Instant::now() + budget;
        if !plan.run_as_principal.starts_with(SERVICE_PRINCIPAL_PREFIX) {
            return (
                DbtRunStatus::Error,
                Some("the run-as principal is not valid".into()),
            );
        }
        let git_ref = plan
            .git_ref
            .clone()
            .or_else(|| plan.env_git_ref.clone())
            .unwrap_or_default();
        let started = match exec.start(plan, &git_ref).await {
            Ok(s) => s,
            Err(e) => return (DbtRunStatus::Error, Some(one_line(&e))),
        };
        if self
            .repo
            .set_pod(plan.id, Some(&started.pod_ref), Some(&started.git_sha))
            .await
            .is_err()
        {
            exec.stop(&started.pod_ref).await;
            return (
                DbtRunStatus::Error,
                Some("egret could not record the run".into()),
            );
        }
        // A cancel that arrived while the pod was starting.
        if self.repo.cancel_requested(plan.id).await.unwrap_or(false) {
            return (DbtRunStatus::Cancelled, None);
        }
        self.system_audit(
            Some(plan.workspace_id),
            "dbt.run.start",
            plan.id,
            json!({"job_id": plan.job_id, "git_sha": started.git_sha}),
        );
        for (i, command) in plan.steps.iter().enumerate() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return (DbtRunStatus::TimedOut, Some("the run timed out".into()));
            }
            // The principal is checked and its token minted for this step only, so a principal
            // disabled in between fails the next step, and the token dies with the step.
            let ident = match self
                .tokens
                .mint_service(&plan.run_as_principal, remaining.as_secs().max(1))
                .await
            {
                Ok(i) => i,
                Err(_) => {
                    return (
                        DbtRunStatus::Error,
                        Some("principal_inactive: the run-as principal cannot be used".into()),
                    )
                }
            };
            let engine = match self
                .engines
                .profile(
                    plan.workspace_id,
                    plan.engine_database_id,
                    &plan.target_catalog,
                    &plan.target_schema,
                    &ident,
                )
                .await
            {
                Ok(e) => e,
                Err(_) => {
                    return (
                        DbtRunStatus::Error,
                        Some("the project's engine was not found".into()),
                    )
                }
            };
            let idx = i as i32;
            let _ = self.repo.step_start(plan.id, idx).await;
            let (tx, mut rx) = mpsc::unbounded_channel::<LogLine>();
            let repo = self.repo.clone();
            let run = plan.id;
            let token = ident.token.clone();
            let token2 = token.clone();
            let drain = tokio::spawn(async move {
                let mut batch: Vec<LogLine> = Vec::new();
                while let Some(l) = rx.recv().await {
                    batch.push((redact(&l.0, &token), redact(&l.1, &token)));
                    while let Ok(l) = rx.try_recv() {
                        batch.push((redact(&l.0, &token), redact(&l.1, &token)));
                    }
                    let _ = repo
                        .append_logs(run, idx, &std::mem::take(&mut batch))
                        .await;
                }
            });
            let end = exec
                .run_step(&started.pod_ref, i, command, &engine, remaining, tx)
                .await;
            let _ = drain.await;
            drop(ident);
            let step_status = match &end {
                StepEnd::Success => DbtRunStatus::Success,
                StepEnd::Failed(_) => DbtRunStatus::Error,
                StepEnd::TimedOut => DbtRunStatus::TimedOut,
                StepEnd::Cancelled => DbtRunStatus::Cancelled,
            };
            let _ = self.repo.step_finish(plan.id, idx, step_status).await;
            match end {
                StepEnd::Success => {}
                StepEnd::Failed(why) => {
                    return (DbtRunStatus::Error, Some(one_line(&redact(&why, &token2))))
                }
                StepEnd::TimedOut => {
                    return (DbtRunStatus::TimedOut, Some("the run timed out".into()))
                }
                StepEnd::Cancelled => return (DbtRunStatus::Cancelled, None),
            }
            if self.repo.cancel_requested(plan.id).await.unwrap_or(false) {
                return (DbtRunStatus::Cancelled, None);
            }
        }
        // Artifacts are kept only from a run that succeeded: a half-run's `manifest.json` must
        // never become something another environment defers to.
        for name in ARTIFACT_NAMES {
            if let Some(bytes) = exec.artifact(&started.pod_ref, name).await {
                let _ = self.repo.put_artifact(plan.id, name, &bytes).await;
            }
        }
        (DbtRunStatus::Success, None)
    }

    /// Settle runs a restart (or a lost task) left behind, and remove pods nobody drives. A
    /// `running` run with no driver in this process becomes `error`; its pod is stopped. Returns
    /// how many runs were settled.
    pub async fn reap(&self) -> Result<usize> {
        let driven: Vec<Uuid> = self
            .driven
            .lock()
            .expect("driven")
            .iter()
            .copied()
            .collect();
        let Some(exec) = self.exec.clone() else {
            return Ok(0);
        };
        let mut n = 0;
        let mut live: Vec<String> = Vec::new();
        for (id, pod) in self.repo.unfinished(self.only_workspace).await? {
            if driven.contains(&id) {
                if let Some(p) = pod {
                    live.push(p);
                }
                continue;
            }
            if let Some(p) = &pod {
                exec.cancel(p).await;
                exec.stop(p).await;
            }
            if self
                .repo
                .finish(
                    id,
                    DbtRunStatus::Error,
                    Some("egret restarted while the run was in progress"),
                )
                .await?
            {
                n += 1;
                self.system_audit(None, "dbt.run.reaped", id, json!({}));
            }
            let _ = self.repo.set_pod(id, None, None).await;
        }
        for pod in exec.pods().await {
            if !live.contains(&pod) {
                let still_owned = self
                    .repo
                    .unfinished(None)
                    .await?
                    .iter()
                    .any(|(_, p)| p.as_deref() == Some(pod.as_str()));
                if !still_owned {
                    exec.stop(&pod).await;
                }
            }
        }
        Ok(n)
    }
}

/// First line only, bounded: nothing a traceback or a path would add.
fn one_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or("").trim();
    l.chars().take(300).collect()
}
