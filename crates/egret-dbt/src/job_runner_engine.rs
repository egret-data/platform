//! R1.5 PR 5a: what the JobRunner does for a run a workflow execution drives
//! (`dbt.job_runs.executor = 'engine'`): one `RunStep` after another in the same pod, and a
//! `FinishRun` that settles the run. The queue, claim, heartbeat and reaper never touch such a
//! run (`run_store`), so the only things that move it are the methods here and
//! [`JobRunner::sweep_engine_runs`].
//!
//! A child module of `job_runner` so it reaches the runner's private fields.
//!
//! TODO(refactor): the per-step body (token, profile, drain, `run_step`, nodes) is repeated from
//! `drive`; once 5b settles the shape, cut both over to one `exec_step`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egret_core::Result;
use egret_dbt_api::ports::{
    ExecutionEnd, PipelineFlowPort, StepRequest, StepResult, StepStopReason,
};
use egret_dbt_api::DbtRunStatus;
use serde_json::json;
use uuid::Uuid;

use super::{
    one_line, redact_all, JobRunner, StepEnd, ARTIFACT_NAMES, ASSET_POLL, SERVICE_PRINCIPAL_PREFIX,
};
use crate::run_store::Deferral;

/// How often a run that waits for a pool slot looks again.
const POOL_POLL: Duration = Duration::from_secs(2);

fn result(status: &str, error: Option<String>, outputs: serde_json::Value) -> Result<StepResult> {
    Ok(StepResult {
        status: status.into(),
        error,
        outputs,
    })
}

/// How a wait for a pool slot ended.
enum PoolWait {
    Held,
    Cancelled,
    TimedOut,
}

impl JobRunner {
    /// Take the slot of the run's pool, polling while it is full: the run is `waiting` (a
    /// `run_waits` row) for as long, and gives up when it is stopped or `budget` is spent.
    async fn engine_pool_slot(&self, run: Uuid, ws: Uuid, budget: Duration) -> Result<PoolWait> {
        let pools = crate::pool_store::PoolRepo::new(self.repo.db());
        let until = Instant::now() + budget;
        loop {
            // A failed ask rolls its transaction back, so it leaves no wait row behind.
            if pools.acquire(run).await? == crate::pool_store::Admission::Granted {
                return Ok(PoolWait::Held);
            }
            if self.stopped(ws, run).await {
                let _ = pools.forget(run).await;
                return Ok(PoolWait::Cancelled);
            }
            if Instant::now() >= until {
                let _ = pools.forget(run).await;
                return Ok(PoolWait::TimedOut);
            }
            tokio::time::sleep(POOL_POLL).await;
        }
    }

    /// Let runs made beforehand (manual, rerun, backfill, asset) start on the engine in the
    /// environments that switched `engine_runtime` on. Once; later calls are ignored.
    pub fn set_pipeline_flows(&self, flows: Arc<dyn PipelineFlowPort>) {
        let _ = self.engine_flows.set(flows);
    }

    /// The workspace of `env` when a run of `pipeline` there goes through the engine: the
    /// environment's switch is on and the workflow side is wired. The hidden flow is brought in
    /// step first (cheap when it already is), so a switch flipped a minute ago does not strand
    /// the run. `None`: the JobRunner runs it, as before.
    pub async fn engine_route(&self, env: Uuid, pipeline: &str) -> Option<Uuid> {
        let flows = self.engine_flows.get()?;
        let (ws, on): (Uuid, bool) = sqlx::query_as(
            "SELECT p.workspace_id, e.engine_runtime FROM dbt.environments e \
               JOIN dbt.projects p ON p.id = e.project_id WHERE e.id = $1",
        )
        .bind(env)
        .fetch_optional(&self.repo.db().pool)
        .await
        .ok()
        .flatten()?;
        if !on {
            return None;
        }
        crate::pipeline_flows::sync_pipeline(
            &Some(flows.clone()),
            &self.repo.db(),
            ws,
            env,
            pipeline,
        )
        .await;
        Some(ws)
    }

    /// Start the execution that drives `run` (made by `create_on(true, ..)`). A start that fails
    /// ends the run with the reason: nobody else would pick a `queued` engine run up.
    pub async fn engine_launch(&self, ws: Uuid, env: Uuid, pipeline: &str, run: Uuid) {
        let Some(flows) = self.engine_flows.get() else {
            return;
        };
        if let Err(e) = flows.start(ws, env, pipeline, run).await {
            tracing::warn!(%run, error = %e, "dbt pipeline: the engine execution did not start");
            // Boxed: ending a run can publish assets, which can start runs (this function).
            let _ = Box::pin(self.engine_finish(
                run,
                ExecutionEnd::Failed,
                Some("the run could not be started on the Workflows engine"),
            ))
            .await;
        }
    }

    /// Run one step of an engine-driven run and follow it until it ends. The first step makes the
    /// pod; the next ones reuse it. A retry (`attempt` > 1) runs the step again in the same pod.
    pub async fn engine_step(&self, req: &StepRequest) -> Result<StepResult> {
        let Some(exec) = self.exec.clone() else {
            return result("error", Some("no job executor".into()), json!({}));
        };
        let Some(plan) = self.repo.plan(req.run).await? else {
            return result("error", Some("the run is gone".into()), json!({}));
        };
        if plan.workspace_id != req.workspace {
            return Err(egret_core::Error::Forbidden);
        }
        // The run is driven by one execution: a step asked for by another is not its step.
        if self.repo.engine_execution(req.run).await? != Some(req.execution) {
            return Err(egret_core::Error::Forbidden);
        }
        let Some((idx, command, step_type, params)) =
            self.repo.step_by_id(req.run, &req.step).await?
        else {
            // A rerun from the failed step keeps only the steps that did not succeed: the flow
            // still lists the others, and they have nothing to do.
            if self.repo.is_rerun(req.run).await? {
                return result(
                    "success",
                    None,
                    json!({"skipped": "not part of this rerun"}),
                );
            }
            return result(
                "error",
                Some(format!("step {} is not in the run", req.step)),
                json!({}),
            );
        };
        // A run settled already (killed, swept) takes no more steps.
        if self.stopped(req.workspace, req.run).await {
            return result("cancelled", None, json!({}));
        }
        if crate::wap::pipeline_step_builds_models(step_type.as_deref(), &command)
            && self
                .repo
                .environment_wap_enabled(plan.environment_id)
                .await
                .unwrap_or(false)
        {
            return result("error", Some(crate::wap::build_refused_error()), json!({}));
        }
        // `notify` steps are settled when the run ends (`notify_steps`), not run.
        if step_type.as_deref() == Some("notify") {
            return result(
                "success",
                None,
                json!({"skipped": "settled at the end of the run"}),
            );
        }
        // A dependent of a soft-failed wait was marked skipped when that wait ended.
        if self.repo.step_status_by_id(req.run, &req.step).await? == Some("skipped".into()) {
            return result(
                "skipped",
                Some(crate::pipeline_soft_fail::UPSTREAM_SKIPPED.into()),
                json!({}),
            );
        }
        let mut budget = Duration::from_secs(plan.timeout_s.max(1) as u64);
        if let Some(cap) = self.max_timeout {
            budget = budget.min(cap);
        }
        // TODO(PR 5a follow-up): the deadline is the run's whole budget from this step's start;
        // the engine's own task `timeout:` is what bounds a step (it calls `cancel_step`).
        let deadline = Instant::now() + budget;
        let _ = self
            .repo
            .step_attempt_start(req.run, idx, req.attempt)
            .await;
        // The slot of the pipeline's pool, taken once for the run (a later step finds it held).
        // Until it is free the run shows `waiting` with its place in the queue (#1139).
        match self.engine_pool_slot(req.run, req.workspace, budget).await {
            Ok(PoolWait::Held) => {}
            Ok(PoolWait::Cancelled) => {
                let _ = self
                    .repo
                    .step_attempt_end(req.run, idx, DbtRunStatus::Cancelled, None, None)
                    .await;
                return result("cancelled", None, json!({}));
            }
            Ok(PoolWait::TimedOut) => {
                let why =
                    "pool_wait_timeout: no slot of the pool came free within the run's timeout"
                        .to_string();
                let _ = self
                    .repo
                    .step_attempt_end(req.run, idx, DbtRunStatus::TimedOut, None, Some(&why))
                    .await;
                return result("timed_out", Some(why), json!({}));
            }
            Err(e) => {
                tracing::warn!(run = %req.run, error = %e, "dbt pool: taking a slot failed");
                return self
                    .engine_step_failed(req, idx, "egret could not take a slot of the pool".into())
                    .await;
            }
        }
        if step_type.as_deref() == Some("wait_asset") {
            let end = match &params {
                Some(p) => {
                    crate::pipeline_assets::wait(&self.repo, &plan, p, deadline, ASSET_POLL).await
                }
                None => crate::pipeline_assets::WaitEnd::Published,
            };
            if self.stopped(req.workspace, req.run).await {
                let _ = self
                    .repo
                    .step_attempt_end(req.run, idx, DbtRunStatus::Cancelled, None, None)
                    .await;
                return result("cancelled", None, json!({}));
            }
            return match end {
                crate::pipeline_assets::WaitEnd::Published => {
                    let _ = self
                        .repo
                        .step_attempt_end(req.run, idx, DbtRunStatus::Success, None, None)
                        .await;
                    result("success", None, json!({}))
                }
                crate::pipeline_assets::WaitEnd::Cancelled => {
                    let _ = self
                        .repo
                        .step_attempt_end(req.run, idx, DbtRunStatus::Cancelled, None, None)
                        .await;
                    result("cancelled", None, json!({}))
                }
                crate::pipeline_assets::WaitEnd::Failed(why) => {
                    let _ = self
                        .repo
                        .step_attempt_end(req.run, idx, DbtRunStatus::Error, None, Some(&why))
                        .await;
                    result("error", Some(why), json!({}))
                }
                crate::pipeline_assets::WaitEnd::TimedOut {
                    why,
                    polls,
                    waited_s,
                    own,
                } => {
                    let soft = params.as_ref().and_then(|p| {
                        crate::pipeline_soft_fail::soft_outputs(p, own, polls, waited_s)
                    });
                    if let Some(outputs) = soft {
                        if crate::pipeline_soft_fail::is_last_attempt(
                            &self.repo,
                            req.run,
                            &req.step,
                            req.attempt,
                        )
                        .await
                        {
                            let _ = self
                                .repo
                                .step_attempt_end_skipped(
                                    req.run,
                                    idx,
                                    &outputs,
                                    Some(crate::pipeline_soft_fail::WAIT_TIMED_OUT),
                                )
                                .await;
                            let _ = crate::pipeline_soft_fail::skip_dependents(
                                &self.repo, req.run, &req.step,
                            )
                            .await;
                            return result(
                                "skipped",
                                Some(crate::pipeline_soft_fail::WAIT_TIMED_OUT.into()),
                                outputs,
                            );
                        }
                    }
                    let _ = self
                        .repo
                        .step_attempt_end(req.run, idx, DbtRunStatus::TimedOut, None, Some(&why))
                        .await;
                    result("timed_out", Some(why), json!({}))
                }
            };
        }
        if let Some(t) = step_type
            .as_deref()
            .and_then(egret_dbt_api::DbtStepType::from_name)
            .filter(|t| t.is_engine_kind())
        {
            return self
                .engine_kind_step(req, idx, t, &plan, params, deadline)
                .await;
        }
        // A macro is run only while `egret.yml` lists it, read now as the legacy runner does.
        if let Some(why) = self.macro_refusal(&plan, &command).await {
            return self.engine_step_failed(req, idx, why).await;
        }
        if !plan.run_as_principal.starts_with(SERVICE_PRINCIPAL_PREFIX) {
            return self
                .engine_step_failed(req, idx, "the run-as principal is not valid".into())
                .await;
        }
        let deferral = match self.repo.deferral_for(&plan).await {
            Ok(d) => d,
            Err(_) => {
                return self
                    .engine_step_failed(req, idx, "egret could not read the deferral state".into())
                    .await
            }
        };
        if matches!(deferral, Deferral::Missing) {
            return self
                .engine_step_failed(
                    req,
                    idx,
                    "no_deferral_state: what the pipeline defers to has no successful run with a \
                     manifest yet; run it first"
                        .into(),
                )
                .await;
        }
        let pod = match self.repo.pod_of(req.run).await? {
            Some(p) => p,
            None => {
                let git_ref = plan
                    .pinned_sha
                    .clone()
                    .or_else(|| plan.git_ref.clone())
                    .or_else(|| plan.env_git_ref.clone())
                    .unwrap_or_default();
                if let Some(planned) = exec.planned_pod_ref(&plan) {
                    self.repo.set_pod(req.run, Some(&planned), None).await?;
                }
                match exec.start(&plan, &git_ref).await {
                    Ok(s) => {
                        self.repo
                            .set_pod(req.run, Some(&s.pod_ref), Some(&s.git_sha))
                            .await?;
                        // A cancel that came while the pod was starting found no pod to stop
                        // (`JobRunner::cancel`): remove it here, as `drive` does.
                        if self.stopped(req.workspace, req.run).await {
                            exec.abandon(&plan).await;
                            let _ = self.repo.set_pod(req.run, None, None).await;
                            return self.engine_step_cancelled(req, idx).await;
                        }
                        self.system_audit(
                            Some(plan.workspace_id),
                            "dbt.run.start",
                            req.run,
                            json!({"git_sha": s.git_sha, "run_as": plan.run_as_principal,
                                   "executor": "engine"}),
                        );
                        s.pod_ref
                    }
                    Err(e) => {
                        exec.abandon(&plan).await;
                        let _ = self.repo.set_pod(req.run, None, None).await;
                        return self.engine_step_failed(req, idx, one_line(&e)).await;
                    }
                }
            }
        };
        // TODO(PR 5a follow-up): the state dir is put again for each step; keep it per run.
        let state_dir = match &deferral {
            Deferral::State(manifest) => match exec.put_state(&pod, manifest).await {
                Ok(d) => Some(d),
                Err(e) => return self.engine_step_failed(req, idx, one_line(&e)).await,
            },
            _ => None,
        };
        let command = match &state_dir {
            Some(dir) => super::with_defer(&command, dir),
            None => command,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        let ident = match self
            .tokens
            .mint_service(&plan.run_as_principal, remaining.as_secs().max(1))
            .await
        {
            Ok(i) => i,
            Err(_) => {
                return self
                    .engine_step_failed(
                        req,
                        idx,
                        "principal_inactive: the run-as principal cannot be used".into(),
                    )
                    .await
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
                return self
                    .engine_step_failed(req, idx, "the project's engine was not found".into())
                    .await
            }
        };
        let token: Vec<String> = std::iter::once(ident.token.clone())
            .chain(plan.secret_values.values().cloned())
            .collect();
        // The last look before the command starts: the setup above (state, token, profile) takes
        // time too, and a cancel in it has no command to stop.
        if self.stopped(req.workspace, req.run).await {
            return self.engine_step_cancelled(req, idx).await;
        }
        let progress = Arc::new(std::sync::Mutex::new(crate::run_progress::Tally::default()));
        let (tx, drain) = self.spawn_drain(req.run, idx, token.clone(), progress);
        let end = exec
            .run_step(&pod, idx as usize, &command, &engine, remaining, tx)
            .await;
        let denied = drain.await.unwrap_or(None);
        drop(ident);
        if !matches!(end, StepEnd::Cancelled) {
            self.record_nodes(&exec, &pod, &plan).await;
        }
        let (status, why) = match end {
            StepEnd::Success => (DbtRunStatus::Success, None),
            StepEnd::Failed(why) => {
                let mut msg = one_line(&redact_all(&why, &token));
                if let Some(line) = denied {
                    msg.push_str(&super::denial_hint(
                        &plan.run_as_principal,
                        &redact_all(&line, &token),
                    ));
                }
                (DbtRunStatus::Error, Some(msg))
            }
            StepEnd::TimedOut => (DbtRunStatus::TimedOut, Some("the step timed out".into())),
            StepEnd::Cancelled => (DbtRunStatus::Cancelled, None),
        };
        // The engine's budget for the step ran out: `engine_cancel_step` has already written it
        // `timed_out`, and this write (a no-op then) must not say otherwise.
        let outputs = json!({ "step": req.step, "attempt": req.attempt });
        let _ = self
            .repo
            .step_attempt_end(req.run, idx, status, Some(&outputs), why.as_deref())
            .await;
        result(crate::run_store::status_str(status), why, outputs)
    }

    /// A step of a kind that is not dbt: its executor runs it as the run-as principal. A type
    /// with no executor in this build fails with `kind_not_supported`.
    async fn engine_kind_step(
        &self,
        req: &StepRequest,
        idx: i32,
        t: egret_dbt_api::DbtStepType,
        plan: &crate::run_store::RunPlanRow,
        params: Option<serde_json::Value>,
        deadline: Instant,
    ) -> Result<StepResult> {
        use crate::step_exec::{bounded, StepCtx, StepOutput};
        let Some(exec) = self.step_registry.find(t) else {
            return self
                .engine_step_failed(req, idx, "kind_not_supported".into())
                .await;
        };
        if !plan.run_as_principal.starts_with(SERVICE_PRINCIPAL_PREFIX) {
            return self
                .engine_step_failed(req, idx, "the run-as principal is not valid".into())
                .await;
        }
        let params = params.unwrap_or_else(|| json!({}));
        let own_budget = step_budget(&params);
        let remaining = deadline.saturating_duration_since(Instant::now());
        let own_wins = crate::pipeline_soft_fail::own_timeout_wins(own_budget, remaining);
        // The step's own budget, inside what is left of the run's.
        let timeout = match own_budget {
            Some(own) => remaining.min(own),
            None => remaining,
        };
        let ctx = StepCtx {
            workspace: req.workspace,
            environment: plan.environment_id,
            release: plan.release_id,
            run: req.run,
            step_id: req.step.clone(),
            attempt: req.attempt,
            principal: plan.run_as_principal.clone(),
            params: params.clone(),
            timeout,
        };
        let cancel = self.wait_stopped(req.workspace, req.run);
        tokio::pin!(cancel);
        let out = tokio::select! {
            biased;
            o = exec.run(&ctx) => Some(o),
            _ = tokio::time::sleep(timeout) => Some(StepOutput::TimedOut),
            _ = &mut cancel => None,
        };
        let Some(out) = out else {
            let _ = self
                .repo
                .step_attempt_end(req.run, idx, DbtRunStatus::Cancelled, None, None)
                .await;
            self.system_audit(
                Some(plan.workspace_id),
                &format!("dbt.pipeline.step.{}", t.kind().as_str()),
                req.run,
                json!({"step": req.step, "type": t.as_str(), "status": "cancelled"}),
            );
            return result("cancelled", None, json!({}));
        };
        if self.stopped(req.workspace, req.run).await {
            let _ = self
                .repo
                .step_attempt_end(req.run, idx, DbtRunStatus::Cancelled, None, None)
                .await;
            self.system_audit(
                Some(plan.workspace_id),
                &format!("dbt.pipeline.step.{}", t.kind().as_str()),
                req.run,
                json!({"step": req.step, "type": t.as_str(), "status": "cancelled"}),
            );
            return result("cancelled", None, json!({}));
        }
        let timeout_counts = match &out {
            StepOutput::TimedOutWith { polls, waited_s } => Some((*polls, *waited_s)),
            StepOutput::TimedOut => Some((0, 0)),
            _ => None,
        };
        if let Some((polls, waited_s)) = timeout_counts {
            if let Some(outputs) =
                crate::pipeline_soft_fail::soft_outputs(&params, own_wins, polls, waited_s)
            {
                if crate::pipeline_soft_fail::is_last_attempt(
                    &self.repo,
                    req.run,
                    &req.step,
                    req.attempt,
                )
                .await
                {
                    let _ = self
                        .repo
                        .step_attempt_end_skipped(
                            req.run,
                            idx,
                            &outputs,
                            Some(crate::pipeline_soft_fail::WAIT_TIMED_OUT),
                        )
                        .await;
                    let _ =
                        crate::pipeline_soft_fail::skip_dependents(&self.repo, req.run, &req.step)
                            .await;
                    self.system_audit(
                        Some(plan.workspace_id),
                        &format!("dbt.pipeline.step.{}", t.kind().as_str()),
                        req.run,
                        json!({"step": req.step, "type": t.as_str(), "status": "skipped"}),
                    );
                    return result(
                        "skipped",
                        Some(crate::pipeline_soft_fail::WAIT_TIMED_OUT.into()),
                        outputs,
                    );
                }
            }
        }
        let (status, outputs, why) = match out {
            StepOutput::Success(v) => (DbtRunStatus::Success, bounded(v), None),
            StepOutput::Failed(w) => (DbtRunStatus::Error, json!({}), Some(bounded_why(w))),
            StepOutput::TimedOut | StepOutput::TimedOutWith { .. } => {
                (DbtRunStatus::TimedOut, json!({}), None)
            }
            StepOutput::Cancelled => (DbtRunStatus::Cancelled, json!({}), None),
        };
        let _ = self
            .repo
            .step_attempt_end(req.run, idx, status, Some(&outputs), why.as_deref())
            .await;
        self.system_audit(
            Some(plan.workspace_id),
            &format!("dbt.pipeline.step.{}", t.kind().as_str()),
            req.run,
            json!({"step": req.step, "type": t.as_str(), "status": crate::run_store::status_str(status)}),
        );
        result(crate::run_store::status_str(status), why, outputs)
    }

    async fn engine_step_failed(
        &self,
        req: &StepRequest,
        idx: i32,
        why: String,
    ) -> Result<StepResult> {
        let why = bounded_why(why);
        let _ = self
            .repo
            .step_attempt_end(req.run, idx, DbtRunStatus::Error, None, Some(&why))
            .await;
        result("error", Some(why), json!({}))
    }

    /// Whether the run takes no more work: a cancel was asked for, or it is settled.
    async fn stopped(&self, ws: Uuid, run: Uuid) -> bool {
        if self.repo.cancel_requested(run).await.unwrap_or(false) {
            return true;
        }
        matches!(
            self.repo.progress_of(ws, run).await,
            Ok(Some((s, _))) if !matches!(s.as_str(), "queued" | "running")
        )
    }

    /// Resolves once the run is stopped (a cancel or a kill); polled while an engine-kind sensor
    /// waits so dropping the wait ends the step `cancelled`.
    async fn wait_stopped(&self, ws: Uuid, run: Uuid) {
        const CANCEL_POLL: Duration = Duration::from_millis(250);
        loop {
            if self.stopped(ws, run).await {
                return;
            }
            tokio::time::sleep(CANCEL_POLL).await;
        }
    }

    async fn engine_step_cancelled(&self, req: &StepRequest, idx: i32) -> Result<StepResult> {
        let _ = self
            .repo
            .step_attempt_end(req.run, idx, DbtRunStatus::Cancelled, None, None)
            .await;
        result("cancelled", None, json!({}))
    }

    /// The engine stopped a step: its budget ran out (`timeout:` on the task) or the execution
    /// was killed. Either way stop its command in the pod. Only a caller that says `Timeout` marks
    /// the running step `timed_out` (and so the run, see `engine_finish`); a `Cancel` never does,
    /// even while the execution is still `RUNNING` and nobody set the cancel flag.
    ///
    /// The steps of a run also go one after the other (the Workflows flow is sequential), so the
    /// only step that is `running` is the one whose budget ran out and `steps_timed_out` marks
    /// just that one. A future third caller (for example the engine cancelling the sibling
    /// branches of a parallel flow when one branch fails) must pass `Cancel`; it cannot be
    /// mis-tagged from the execution state.
    pub async fn engine_cancel_step(&self, run: Uuid, reason: StepStopReason) -> Result<()> {
        let asked = self.repo.cancel_requested(run).await.unwrap_or(false);
        if reason == StepStopReason::Timeout
            && !asked
            && self.repo.engine_execution_state(run).await?.as_deref() == Some("RUNNING")
        {
            self.repo.steps_timed_out(run).await?;
        }
        if let (Some(exec), Some(pod)) = (&self.exec, self.repo.pod_of(run).await?) {
            exec.cancel(&pod).await;
        }
        Ok(())
    }

    /// Settle an engine-driven run from how its execution ended. Idempotent: `finish` only moves
    /// a run that is still active, and the follow-ups run only when it did.
    pub async fn engine_finish(
        &self,
        run: Uuid,
        end: ExecutionEnd,
        error: Option<&str>,
    ) -> Result<()> {
        let Some(plan) = self.repo.plan(run).await? else {
            return Ok(());
        };
        let mut status = match end {
            ExecutionEnd::Success => DbtRunStatus::Success,
            ExecutionEnd::Killed => DbtRunStatus::Cancelled,
            ExecutionEnd::Failed => DbtRunStatus::Error,
        };
        // A failed run says why: the first failed step's own error, and `timed_out` when that step timed out.
        let mut failed_why: Option<String> = None;
        if status == DbtRunStatus::Error {
            if let Ok(Some((step_status, step_error))) = self.repo.first_failed_step(run).await {
                if step_status == "timed_out" {
                    status = DbtRunStatus::TimedOut;
                }
                failed_why = step_error;
            }
        }
        let why = match (status, error) {
            (DbtRunStatus::Error | DbtRunStatus::TimedOut, None) => Some(
                failed_why
                    .as_deref()
                    .unwrap_or("a step failed: see the steps"),
            ),
            (_, e) => e,
        };
        // Artifacts are kept from a run that succeeded only (see `drive`).
        if status == DbtRunStatus::Success {
            if let (Some(exec), Ok(Some(pod))) = (&self.exec, self.repo.pod_of(run).await) {
                for name in ARTIFACT_NAMES {
                    let Some(bytes) = exec.artifact(&pod, name).await else {
                        continue;
                    };
                    if bytes.len() as u64 > self.limits.artifact_bytes {
                        continue;
                    }
                    if name == "manifest.json" && !super::is_manifest(&bytes).await {
                        continue;
                    }
                    let _ = self.repo.put_artifact(run, name, &bytes).await;
                }
            }
        }
        self.end(&plan, status, why).await;
        if status == DbtRunStatus::Success && !plan.freshness {
            if let Err(e) = crate::pipeline_assets::published(self, run).await {
                tracing::warn!(%run, error = %e, "dbt pipeline: publishing assets failed");
            }
        }
        self.cleanup(run).await;
        Ok(())
    }

    /// Settle engine runs whose execution ended without `FinishRun` having done it (a worker
    /// died, or a kill landed while the after phase ran). Called by `reap`.
    pub async fn sweep_engine_runs(&self, grace: Duration) -> Result<usize> {
        let orphans = self
            .repo
            .engine_runs_orphaned(grace, self.only_workspace)
            .await?;
        for (run, state) in &orphans {
            let end = crate::job_runner::end_of_state(state);
            self.engine_finish(
                *run,
                end,
                Some("the execution ended before the run was settled"),
            )
            .await?;
            self.system_audit(None, "dbt.run.swept", *run, json!({"state": state}));
        }
        let unstarted = self
            .repo
            .engine_runs_unstarted(Duration::from_secs(300), self.only_workspace)
            .await?;
        let mut swept = 0;
        for run in &unstarted {
            let Some(plan) = self.repo.plan(*run).await? else {
                continue;
            };
            let why = "the run was never started on the Workflows engine";
            // Guarded in the statement itself: a run bound since the list was read stays `running`.
            if !self
                .repo
                .finish_unstarted(*run, DbtRunStatus::Error, Some(why))
                .await?
            {
                continue;
            }
            swept += 1;
            self.run_ended(&plan, DbtRunStatus::Error, Some(why)).await;
            self.system_audit(
                None,
                "dbt.run.swept",
                *run,
                json!({"state": "never started"}),
            );
        }
        Ok(orphans.len() + swept)
    }
}

/// The longest reason a failed engine step keeps, in characters.
const MAX_WHY_CHARS: usize = 1000;

/// A failure reason on one line and at most `MAX_WHY_CHARS` long: an executor may hand back an
/// engine's whole error text, and it is stored, listed and returned as is.
fn bounded_why(why: String) -> String {
    let one: String = why.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= MAX_WHY_CHARS {
        return one;
    }
    let mut cut: String = one.chars().take(MAX_WHY_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// `params.timeout_s` of an engine step, if it is a positive whole number of seconds.
fn step_budget(params: &serde_json::Value) -> Option<Duration> {
    params
        .get("timeout_s")
        .and_then(serde_json::Value::as_u64)
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
}

#[cfg(test)]
mod budget_tests {
    use super::{bounded_why, step_budget, MAX_WHY_CHARS};
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn a_step_is_bounded_by_its_own_timeout_s() {
        assert_eq!(
            step_budget(&json!({"timeout_s": 7})),
            Some(Duration::from_secs(7))
        );
        assert_eq!(step_budget(&json!({"timeout_s": 0})), None);
        assert_eq!(step_budget(&json!({"timeout_s": "7"})), None);
        assert_eq!(step_budget(&json!({})), None);
    }

    #[test]
    fn a_failure_reason_is_one_line_and_bounded() {
        assert_eq!(bounded_why("a\n  b\tc".into()), "a b c");
        let long = "é".repeat(5000);
        let got = bounded_why(long);
        assert_eq!(got.chars().count(), MAX_WHY_CHARS);
        assert!(got.ends_with('…'));
        assert_eq!(
            bounded_why("x".repeat(MAX_WHY_CHARS)).chars().count(),
            MAX_WHY_CHARS
        );
    }
}
