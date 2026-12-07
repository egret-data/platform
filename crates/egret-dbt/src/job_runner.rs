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
use crate::run_store::{Deferral, RunPlanRow, RunRepo};

/// The only artifacts a run keeps.
pub const ARTIFACT_NAMES: [&str; 4] = [
    "manifest.json",
    "run_results.json",
    "catalog.json",
    "sources.json",
];

/// Finished runs kept per job; older ones are deleted with their logs and artifacts. The newest
/// successful run of a job is never deleted, whatever its age.
pub const DEFAULT_KEEP_RUNS: i64 = 30;
/// Runs one workspace may have running at once (the rest wait `queued`).
pub const DEFAULT_MAX_CONCURRENT: i64 = 4;

/// Per step: a log keeps at most this many lines and bytes, then one "truncated" line; the rest
/// of the step's output is read and dropped (the step is never slowed or killed for it).
pub const MAX_LOG_LINES: usize = 10_000;
pub const MAX_LOG_BYTES: usize = 10 * 1024 * 1024;
/// One log line is cut at this many bytes.
pub const MAX_LOG_LINE_BYTES: usize = 64 * 1024;
/// One artifact is not kept above this size (`manifest.json` of a big project is a few MiB).
pub const MAX_ARTIFACT_BYTES: u64 = 50 * 1024 * 1024;

/// A run that is `running` keeps its lease by a heartbeat; another replica's reaper only takes a
/// run whose heartbeat is older than this. Three beats fit in a lease.
pub const DEFAULT_LEASE: Duration = Duration::from_secs(60);
/// How often the cancel flag is looked at while a pod is being started.
const START_POLL: Duration = Duration::from_millis(250);

/// Read one artifact of a checked-out project, for an executor that has the checkout on a file
/// system (the Kubernetes executor reads it in the pod the same way). The repository is dbt's
/// to write, so the file is untrusted: the name is one of [`ARTIFACT_NAMES`], `target/` must be a
/// real directory under the checkout (not a link), the file is opened with `O_NOFOLLOW` and
/// `O_NONBLOCK` (a link or a FIFO is never followed or waited for), must be a regular file and
/// is read for at most `max` bytes (over that: `None`).
#[cfg(unix)]
pub fn read_artifact_file(checkout: &std::path::Path, name: &str, max: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    if !ARTIFACT_NAMES.contains(&name) {
        return None;
    }
    let work = checkout.canonicalize().ok()?;
    let target = work.join("target");
    if !std::fs::symlink_metadata(&target).ok()?.is_dir() {
        return None;
    }
    let path = target.join(name);
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    // Belt and braces: the opened file really is inside `target/`.
    if !path.canonicalize().ok()?.starts_with(&target) {
        return None;
    }
    let mut buf = Vec::new();
    f.take(max + 1).read_to_end(&mut buf).ok()?;
    (buf.len() as u64 <= max).then_some(buf)
}

/// Content type of an artifact by its extension.
pub fn artifact_content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, e)| e) {
        Some("json") => "application/json",
        Some("txt" | "log") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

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
    /// The `pod_ref` `start` will return, when it is known before the pod exists (it is derived
    /// from the run id). The runner records it in the database BEFORE calling `start`, so a
    /// reaper in any replica finds the pod owned by a queued or running run from the moment it
    /// is created, not only after `start` returns (a clone can take longer than the reaper's
    /// minimum pod age, and the replica that reaps is rarely the one that is starting).
    fn planned_pod_ref(&self, _run: &RunPlanRow) -> Option<String> {
        None
    }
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
    ///
    /// Contract: the checkout is dbt's to write, so what is read from it is untrusted. An
    /// implementation must never follow a link (the file, or `target/` itself), must only return
    /// a regular file inside `target/`, and must stop reading at [`MAX_ARTIFACT_BYTES`] (return
    /// `None` above it). [`read_artifact_file`] does all of it for a checkout on a file system;
    /// an executor that reads through the pod API applies the same rules there.
    async fn artifact(&self, pod_ref: &str, name: &str) -> Option<Vec<u8>>;
    /// Stage a deferral state (an environment's `manifest.json`) in the pod, read-only to dbt and
    /// outside the checkout, and return the directory to pass as `--state`. An executor that
    /// cannot refuses, so a job that defers fails instead of running bare.
    async fn put_state(
        &self,
        _pod_ref: &str,
        _manifest: &[u8],
    ) -> std::result::Result<String, String> {
        Err("this executor cannot stage a deferral state".into())
    }
    /// Remove whatever `start` made for this run, however far it got (the start was cancelled or
    /// timed out, so no `pod_ref` was recorded). Idempotent; a run that has nothing is fine.
    async fn abandon(&self, run: &RunPlanRow);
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
    /// Names this replica in `claimed_by`: a fresh one per process.
    owner: String,
    lease: Duration,
    limits: Limits,
    /// Runs one workspace may have running at once; the rest wait `queued`.
    max_concurrent: i64,
    /// Where a finished run's notifications go; none means they are not sent.
    notifier: Option<Arc<dyn RunNotifier>>,
}

/// What a notification says about a run that ended.
#[derive(Debug, Clone)]
pub struct RunNotice {
    pub run_id: Uuid,
    pub job_id: Uuid,
    pub job_name: String,
    /// `success`, `error` or `timed_out`.
    pub status: String,
    /// The run's one-line error, already scrubbed of secrets.
    pub error: Option<String>,
}

/// Delivers a job's notifications (email, webhook). The binary implements it with the
/// workspace's SMTP settings and the egress policy; the runner only decides who and when.
#[async_trait]
pub trait RunNotifier: Send + Sync {
    /// `Err` is a one-line reason; it is logged and audited, never a failure of the run.
    async fn send(
        &self,
        workspace: Uuid,
        target: &egret_dbt_api::DbtNotifyTarget,
        notice: &RunNotice,
    ) -> std::result::Result<(), String>;
}

/// One notification gets this long.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(20);

/// What a step's output and a run's artifacts may take.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub log_lines: usize,
    pub log_bytes: usize,
    pub artifact_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            log_lines: MAX_LOG_LINES,
            log_bytes: MAX_LOG_BYTES,
            artifact_bytes: MAX_ARTIFACT_BYTES,
        }
    }
}

/// Whether `bytes` is a JSON object (checked without building the value; off the async threads).
pub async fn is_manifest(bytes: &[u8]) -> bool {
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || {
        bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')
            && serde_json::from_slice::<serde::de::IgnoredAny>(&bytes).is_ok()
    })
    .await
    .unwrap_or(false)
}

/// The commands dbt accepts `--defer` for.
pub const DEFER_COMMANDS: [&str; 5] = ["build", "run", "test", "compile", "snapshot"];

/// `command` with `--defer --state <dir>` when it is one that defers and does not already say so.
pub fn with_defer(command: &str, dir: &str) -> String {
    let mut words = command.split_whitespace();
    let first = words.next().unwrap_or("");
    if !DEFER_COMMANDS.contains(&first)
        || command
            .split_whitespace()
            .any(|w| w == "--defer" || w == "--no-defer" || w.starts_with("--state"))
    {
        return command.to_string();
    }
    format!("{command} --defer --state {dir}")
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
            owner: format!("replica-{}", Uuid::new_v4()),
            lease: DEFAULT_LEASE,
            limits: Limits::default(),
            max_concurrent: DEFAULT_MAX_CONCURRENT,
            notifier: None,
        }
    }

    /// Send the job's `on_success` / `on_failure` notifications when a run ends.
    pub fn with_notifier(mut self, notifier: Arc<dyn RunNotifier>) -> Self {
        self.notifier = Some(notifier);
        self
    }

    /// How many runs one workspace may have running at once (default 4, at least 1).
    pub fn with_max_concurrent(mut self, n: usize) -> Self {
        self.max_concurrent = (n as i64).max(1);
        self
    }

    /// How long a `running` run may go without a heartbeat before any replica's reaper may
    /// settle it. The driver beats three times per lease.
    pub fn with_lease(mut self, lease: Duration) -> Self {
        self.lease = lease.max(Duration::from_millis(30));
        self
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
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
        for id in self
            .repo
            .queued(50, self.only_workspace, self.max_concurrent)
            .await?
        {
            self.driven.lock().expect("driven").insert(id);
            if self
                .repo
                .claim(id, &self.owner, self.max_concurrent)
                .await?
            {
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
            self.notify(plan, status, error).await;
        }
    }

    /// Tell the job's targets how the run ended: success → `on_success`, error or timeout →
    /// `on_failure`, a cancel nobody. A target that fails is logged and audited (kind only: the
    /// address is personal data) and the others are still tried.
    async fn notify(&self, plan: &RunPlanRow, status: DbtRunStatus, error: Option<&str>) {
        let Some(notifier) = &self.notifier else {
            return;
        };
        let Ok(Some((job_name, n))) = self.repo.job_notifications(plan.id).await else {
            return;
        };
        let targets = match status {
            DbtRunStatus::Success => n.on_success,
            DbtRunStatus::Error | DbtRunStatus::TimedOut => n.on_failure,
            _ => return,
        };
        let notice = RunNotice {
            run_id: plan.id,
            job_id: plan.job_id,
            job_name,
            status: crate::run_store::status_str(status).to_string(),
            error: error.map(str::to_string),
        };
        for t in targets {
            let sent = match tokio::time::timeout(
                NOTIFY_TIMEOUT,
                notifier.send(plan.workspace_id, &t, &notice),
            )
            .await
            {
                Ok(r) => r,
                Err(_) => Err("timed out".to_string()),
            };
            if let Err(why) = sent {
                tracing::warn!(run = %plan.id, kind = ?t.kind, %why, "dbt run notification failed");
                self.system_audit(
                    Some(plan.workspace_id),
                    "dbt.run.notify_failed",
                    plan.id,
                    json!({"job_id": plan.job_id, "kind": format!("{:?}", t.kind).to_lowercase(), "error": why}),
                );
            }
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
        // The lease: while this task lives, the run's heartbeat is fresh and no replica's reaper
        // may take it. A crashed process stops beating, so its runs become reapable.
        let beat = self.lease / 3;
        let me = self.clone();
        let heart = tokio::spawn(async move {
            loop {
                tokio::time::sleep(beat).await;
                // Ok(false): ended (cancelled, reaped) or taken, nothing left to keep.
                if let Ok(false) = me.repo.heartbeat(run, &me.owner).await {
                    break;
                }
            }
        });
        let (status, error) = self.drive(&exec, &plan).await;
        heart.abort();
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
        // A job that defers needs the state it defers to before anything runs: no state fails
        // the run here, in one line, so dbt never runs bare (it would rebuild everything).
        let deferral = match self.repo.deferral_for(plan).await {
            Ok(d) => d,
            Err(_) => {
                return (
                    DbtRunStatus::Error,
                    Some("egret could not read the deferral state".into()),
                )
            }
        };
        if matches!(deferral, Deferral::Missing) {
            return (
                DbtRunStatus::Error,
                Some(
                    "no_deferral_state: what the job defers to has no successful run with a \
                     manifest yet; run it first"
                        .into(),
                ),
            );
        }
        let git_ref = plan
            .git_ref
            .clone()
            .or_else(|| plan.env_git_ref.clone())
            .unwrap_or_default();
        // Claim the pod's name in the database first: from here on every replica's reaper sees it
        // owned by this run, even while `start` is still cloning.
        if let Some(planned) = exec.planned_pod_ref(plan) {
            if self
                .repo
                .set_pod(plan.id, Some(&planned), None)
                .await
                .is_err()
            {
                return (
                    DbtRunStatus::Error,
                    Some("egret could not record the run".into()),
                );
            }
        }
        // The clone is part of the run: it counts against the deadline and a cancel interrupts it.
        let started = {
            let start = exec.start(plan, &git_ref);
            tokio::pin!(start);
            let out = loop {
                tokio::select! {
                    r = &mut start => break Ok(r),
                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => break Err(true),
                    _ = tokio::time::sleep(START_POLL) => {
                        if self.repo.cancel_requested(plan.id).await.unwrap_or(false) {
                            break Err(false);
                        }
                    }
                }
            };
            match out {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    exec.abandon(plan).await;
                    return (DbtRunStatus::Error, Some(one_line(&e)));
                }
                Err(timed_out) => {
                    // The start future is dropped with this scope (the clone stops); what it
                    // made is removed below.
                    exec.abandon(plan).await;
                    return if timed_out {
                        (DbtRunStatus::TimedOut, Some("the run timed out".into()))
                    } else {
                        (DbtRunStatus::Cancelled, None)
                    };
                }
            }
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
            json!({"job_id": plan.job_id, "git_sha": started.git_sha,
                   "run_as": plan.run_as_principal}),
        );
        let state_dir = match &deferral {
            Deferral::State(manifest) => match exec.put_state(&started.pod_ref, manifest).await {
                Ok(dir) => Some(dir),
                Err(e) => return (DbtRunStatus::Error, Some(one_line(&e))),
            },
            _ => None,
        };
        for (i, command) in plan.steps.iter().enumerate() {
            let command = &match &state_dir {
                Some(dir) => with_defer(command, dir),
                None => command.clone(),
            };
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
            let limits = self.limits;
            let drain = tokio::spawn(async move {
                let mut denied = false;
                let mut lines = 0usize;
                let mut bytes = 0usize;
                let mut truncated = false;
                while let Some(l) = rx.recv().await {
                    let mut batch: Vec<LogLine> = Vec::new();
                    let mut next = Some(l);
                    while let Some(l) = next.take().or_else(|| rx.try_recv().ok()) {
                        denied |= l.1.to_ascii_lowercase().contains("access denied");
                        if truncated {
                            continue; // read and dropped: the step is never held up for its log
                        }
                        let msg = cut(&redact(&l.1, &token), MAX_LOG_LINE_BYTES);
                        if lines >= limits.log_lines || bytes + msg.len() > limits.log_bytes {
                            truncated = true;
                            batch.push((
                                "warn".into(),
                                format!(
                                    "log truncated: a step keeps at most {} lines and {} bytes",
                                    limits.log_lines, limits.log_bytes
                                ),
                            ));
                            continue;
                        }
                        lines += 1;
                        bytes += msg.len();
                        batch.push((redact(&l.0, &token), msg));
                    }
                    let _ = repo.append_logs(run, idx, &batch).await;
                }
                denied
            });
            let end = exec
                .run_step(&started.pod_ref, i, command, &engine, remaining, tx)
                .await;
            let denied = drain.await.unwrap_or(false);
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
                    let mut msg = one_line(&redact(&why, &token2));
                    if denied {
                        msg.push_str(&format!(
                            " (access denied: the run-as principal {} has no rights on the \
                             data it reads; an administrator must grant it catalog access \
                             under Service accounts, then a policy)",
                            plan.run_as_principal
                        ));
                    }
                    return (DbtRunStatus::Error, Some(msg));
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
                if bytes.len() as u64 > self.limits.artifact_bytes {
                    continue;
                }
                // The manifest is what other runs and sessions defer to: one that is not a JSON
                // object (a half-written file, something dbt did not write) is not kept, so it
                // can never become state.
                if name == "manifest.json" && !is_manifest(&bytes).await {
                    tracing::warn!(run = %plan.id, "dbt manifest.json is not valid JSON: not kept");
                    continue;
                }
                let _ = self.repo.put_artifact(plan.id, name, &bytes).await;
            }
        }
        (DbtRunStatus::Success, None)
    }

    /// Settle runs whose driver is gone, and remove pods nobody owns. A run is taken only when
    /// it is `running` with a heartbeat older than the lease (so a run another replica is driving
    /// is left alone, however many replicas share the database), and the rows are claimed with
    /// `FOR UPDATE SKIP LOCKED`, so replicas reaping at once settle each run once. Returns how
    /// many runs were settled.
    pub async fn reap(&self) -> Result<usize> {
        let Some(exec) = self.exec.clone() else {
            return Ok(0);
        };
        let driven: Vec<Uuid> = self
            .driven
            .lock()
            .expect("driven")
            .iter()
            .copied()
            .collect();
        let ended = self
            .repo
            .reap_stale(
                self.only_workspace,
                self.lease,
                "egret restarted while the run was in progress",
                &driven,
            )
            .await?;
        for (id, pod) in &ended {
            if let Some(p) = pod {
                exec.cancel(p).await;
                exec.stop(p).await;
            }
            self.system_audit(None, "dbt.run.reaped", *id, json!({}));
            let _ = self.repo.set_pod(*id, None, None).await;
        }
        // A pod no queued or running run of any replica names (and old enough not to be one
        // still being started).
        let owned = self.repo.owned_pods().await?;
        for pod in orphan_pods(exec.pods().await, &owned) {
            exec.stop(&pod).await;
        }
        Ok(ended.len())
    }
}

/// The listed pods that no queued or running run names: the only ones the reaper may stop. A
/// pod of a live run is in `owned` and is never returned.
pub fn orphan_pods(listed: Vec<String>, owned: &[String]) -> Vec<String> {
    listed.into_iter().filter(|p| !owned.contains(p)).collect()
}

/// `s` cut to at most `max` bytes on a character boundary.
fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… (line truncated)", &s[..end])
}

/// First line only, bounded: nothing a traceback or a path would add.
fn one_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or("").trim();
    l.chars().take(300).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn tmp() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("egret-art-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(d.join("work/target")).unwrap();
        d
    }

    #[test]
    fn a_regular_file_in_target_is_read() {
        let d = tmp();
        std::fs::write(d.join("work/target/manifest.json"), b"{}").unwrap();
        assert_eq!(
            read_artifact_file(&d.join("work"), "manifest.json", 10),
            Some(b"{}".to_vec())
        );
        assert_eq!(
            read_artifact_file(&d.join("work"), "catalog.json", 10),
            None,
            "absent"
        );
        assert_eq!(
            read_artifact_file(&d.join("work"), "other.json", 10),
            None,
            "not a known name"
        );
        assert_eq!(
            read_artifact_file(&d.join("work"), "manifest.json", 1),
            None,
            "over the cap"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn links_fifos_and_directories_are_never_read() {
        use std::os::unix::fs::symlink;
        let d = tmp();
        let secret = d.join("secret");
        std::fs::write(&secret, "SECRET").unwrap();
        let t = d.join("work/target");
        symlink(&secret, t.join("manifest.json")).unwrap();
        std::fs::create_dir(t.join("catalog.json")).unwrap();
        let fifo = std::ffi::CString::new(t.join("sources.json").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        for n in ["manifest.json", "catalog.json", "sources.json"] {
            assert_eq!(read_artifact_file(&d.join("work"), n, 100), None, "{n}");
        }
        // `target` itself a link to a directory outside the checkout
        std::fs::remove_dir_all(&t).unwrap();
        let outside = d.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("run_results.json"), "OUT").unwrap();
        symlink(&outside, &t).unwrap();
        assert_eq!(
            read_artifact_file(&d.join("work"), "run_results.json", 100),
            None
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn content_type_follows_the_extension() {
        assert_eq!(artifact_content_type("manifest.json"), "application/json");
        assert_eq!(artifact_content_type("x.txt"), "text/plain; charset=utf-8");
        assert_eq!(artifact_content_type("x.bin"), "application/octet-stream");
        assert_eq!(artifact_content_type("noext"), "application/octet-stream");
    }

    #[test]
    fn a_long_line_is_cut_on_a_char_boundary() {
        let s = "é".repeat(100);
        let c = cut(&s, 11);
        assert!(
            c.starts_with("ééééé") && c.contains("line truncated"),
            "{c}"
        );
        assert_eq!(cut("short", 10), "short");
    }
}
