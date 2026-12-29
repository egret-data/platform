//! A pipeline's schedule as a hidden workflow flow, and the other direction: the flow's task
//! starting runs (P4.4 b2b). Like `job_flows`, the workflow crate is reached only through the
//! ports of `egret-dbt-api`, which `egret-bin` implements.
//!
//! The environment's pinned release decides what exists: a pipeline file with a `schedule`
//! trigger gets one flow per environment that pins it; pausing switches every trigger of that
//! flow off (and `start_scheduled` refuses as well, so a fire already queued does nothing).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use egret_core::Result;
use egret_dbt_api::ports::{
    DbtEngineRunPort, ExecutionEnd, PipelineFlowRetry, PipelineFlowStep, RunStart, StepRequest,
    StepResult, StepStopReason,
};
use egret_dbt_api::ports::{
    DbtPipelinePort, PipelineFlowPort, PipelineFlowSpec, RunProgress, ScheduledStart,
};
use egret_dbt_api::{
    DbtPipelineSpec, DbtPipelineStepDto, DbtPipelineTrigger, DbtRetryBackoff,
    DbtRunPipelineRequest, DbtStepOnFailure, DbtStepType,
};
use egret_metastore::Db;
use uuid::Uuid;

use crate::job_runner::JobRunner;
use crate::pipeline_run::{plan, PipelineRunRepo, Refused, RunBy};
use crate::pipeline_state::PipelineStateRepo;

/// The flow id the workflow crate gives a pipeline's hidden flow.
fn flow_id(env: Uuid, pipeline: &str) -> String {
    format!("pipe-{env}-{pipeline}")
}

fn db_err(e: sqlx::Error) -> egret_core::Error {
    egret_core::Error::Internal(e.into())
}

fn schedules(spec: &DbtPipelineSpec) -> Vec<(String, String)> {
    spec.triggers
        .iter()
        .filter_map(|t| match t {
            DbtPipelineTrigger::Schedule { cron, timezone } => {
                Some((cron.clone(), timezone.clone()))
            }
            DbtPipelineTrigger::Asset { .. } => None,
        })
        .collect()
}

/// The step's own retry policy, else the pipeline default; `attempts: 0` means no retry.
fn effective_retry(spec: &DbtPipelineSpec, step: &DbtPipelineStepDto) -> Option<PipelineFlowRetry> {
    let r = step.retry.as_ref().or(spec.retry.as_ref())?;
    let retries = u32::try_from(r.attempts).ok()?;
    if retries == 0 {
        return None;
    }
    Some(PipelineFlowRetry {
        max_attempts: retries.checked_add(1)?,
        delay_s: r.delay_s,
        exponential_max_s: match r.backoff {
            DbtRetryBackoff::Constant => None,
            DbtRetryBackoff::Exponential => r.max_delay_s,
        },
    })
}

/// The steps of a pinned file in run order, as the engine-compiled flow needs them.
fn flow_steps(spec: &DbtPipelineSpec) -> Vec<PipelineFlowStep> {
    let (order, _cycle) = crate::pipeline_spec::topo_order(&spec.steps);
    order
        .into_iter()
        .map(|i| {
            let s = &spec.steps[i];
            // A soft-fail sensor enforces its own timeout and answers `skipped` (or `timed_out`
            // on a retry's earlier attempt); the engine's task timeout must not race it and
            // write `timed_out` first.
            let timeout_s = if matches!(
                s.step_type,
                DbtStepType::WaitSql
                    | DbtStepType::WaitHttp
                    | DbtStepType::WaitObject
                    | DbtStepType::WaitAsset
            ) && crate::pipeline_soft_fail::requested(&s.params)
            {
                None
            } else {
                s.params
                    .get("timeout_s")
                    .and_then(|v| v.as_u64())
                    .and_then(|v| u32::try_from(v).ok())
            };
            PipelineFlowStep {
                id: s.id.clone(),
                step_type: serde_json::to_value(s.step_type)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                timeout_s,
                continue_on_failure: s.on_failure == DbtStepOnFailure::Continue,
                retry: effective_retry(spec, s),
            }
        })
        .collect()
}

/// What an environment's pin holds for one pipeline.
struct Wanted {
    workspace: Uuid,
    environment: Uuid,
    pipeline: String,
    schedules: Vec<(String, String)>,
    paused: bool,
    engine_runtime: bool,
    steps: Vec<PipelineFlowStep>,
}

type WantedRow = (
    Uuid,
    Uuid,
    String,
    serde_json::Value,
    Option<bool>,
    Option<Uuid>,
    bool,
);

async fn wanted(db: &Db, only: Option<(Uuid, &str)>) -> Result<Vec<Wanted>> {
    let rows: Vec<WantedRow> = sqlx::query_as(
        "SELECT p.workspace_id, e.id, rp.name, rp.spec, st.paused, p.created_by, e.engine_runtime \
           FROM dbt.environments e \
           JOIN dbt.projects p ON p.id = e.project_id \
           JOIN dbt.release_pipelines rp ON rp.release_id = e.release_id AND rp.project_id = e.project_id \
           LEFT JOIN dbt.pipeline_env_state st \
             ON st.environment_id = e.id AND st.pipeline = rp.name \
          WHERE rp.spec IS NOT NULL AND rp.errors = '[]'::jsonb \
            AND ($1::uuid IS NULL OR e.id = $1) AND ($2::text IS NULL OR rp.name = $2)",
    )
    .bind(only.map(|o| o.0))
    .bind(only.map(|o| o.1.to_string()))
    .fetch_all(&db.pool)
    .await
    .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .filter_map(
            |(workspace, environment, pipeline, spec, paused, _by, engine_runtime)| {
                let spec: DbtPipelineSpec = serde_json::from_value(spec).ok()?;
                Some(Wanted {
                    workspace,
                    environment,
                    pipeline,
                    schedules: schedules(&spec),
                    paused: paused.unwrap_or(false),
                    engine_runtime,
                    steps: flow_steps(&spec),
                })
            },
        )
        .collect())
}

async fn push(flows: &dyn PipelineFlowPort, w: &Wanted) -> Result<()> {
    flows
        .sync(&PipelineFlowSpec {
            workspace: w.workspace,
            environment: w.environment,
            pipeline: w.pipeline.clone(),
            schedules: w.schedules.clone(),
            engine_runtime: w.engine_runtime,
            steps: w.steps.clone(),
            enabled: !w.paused,
            by: None,
        })
        .await
}

/// Make the flow of one pipeline in one environment match what the environment pins and the
/// pause switch says. Never fails the caller: the state is saved already, and [`reconcile`]
/// repairs a flow this could not.
pub async fn sync_pipeline(
    flows: &Option<Arc<dyn PipelineFlowPort>>,
    db: &Db,
    workspace: Uuid,
    env: Uuid,
    pipeline: &str,
) {
    let Some(flows) = flows else { return };
    let out = match wanted(db, Some((env, pipeline))).await {
        Ok(w) => match w.first() {
            Some(w) => push(&**flows, w).await,
            None => flows.remove(workspace, env, pipeline).await,
        },
        Err(e) => Err(e),
    };
    if let Err(e) = out {
        tracing::warn!(%env, pipeline, error = %e, "dbt pipeline schedule: the hidden flow was not updated; the reconciler retries");
    }
}

/// Bring every hidden pipeline flow in line with the pinned releases: create the missing,
/// update the changed (a deploy, a pause, a resume), remove those whose pipeline is gone from the
/// pin or no longer has a schedule. Returns how many it touched. A failure of one is logged and
/// skipped.
pub async fn reconcile(db: &Db, flows: &dyn PipelineFlowPort) -> Result<usize> {
    let all = wanted(db, None).await?;
    let mut touched = 0;
    let mut keep = std::collections::HashSet::new();
    for w in all
        .iter()
        .filter(|w| !w.schedules.is_empty() || (w.engine_runtime && !w.steps.is_empty()))
    {
        keep.insert((w.workspace, w.environment, w.pipeline.clone()));
        match push(flows, w).await {
            Ok(()) => touched += 1,
            Err(e) => {
                tracing::warn!(env = %w.environment, pipeline = %w.pipeline, error = %e, "dbt pipeline schedules: a hidden flow could not be synced; going on")
            }
        }
    }
    for (ws, env, name) in flows.existing().await? {
        if !keep.contains(&(ws, env, name.clone())) {
            match flows.remove(ws, env, &name).await {
                Ok(()) => touched += 1,
                Err(e) => {
                    tracing::warn!(%env, pipeline = %name, error = %e, "dbt pipeline schedules: a stale hidden flow could not be removed; going on")
                }
            }
        }
    }
    Ok(touched)
}

/// [`reconcile`] once now and then every `every`.
pub fn spawn_reconciler(db: Db, flows: Arc<dyn PipelineFlowPort>, every: Duration) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = reconcile(&db, &*flows).await {
                tracing::warn!(error = %e, "dbt pipeline schedules: reconcile failed");
            }
            tokio::time::sleep(every).await;
        }
    });
}

/// What the `io.egret.dbt.RunPipeline` task calls.
pub struct ScheduledPipelines {
    runner: JobRunner,
    db: Db,
}

impl ScheduledPipelines {
    pub fn new(runner: JobRunner, db: Db) -> Self {
        Self { runner, db }
    }

    /// Whether `execution` belongs to the hidden flow egret made for this pipeline here.
    async fn is_pipeline_flow_execution(
        &self,
        ws: Uuid,
        env: Uuid,
        pipeline: &str,
        execution: Uuid,
    ) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM workflow.executions e \
               JOIN workflow.flows f ON f.id = e.flow_id AND f.workspace_id = e.workspace_id \
              WHERE e.id = $1 AND e.workspace_id = $2 \
                AND f.namespace = 'egret.dbt.pipeline' AND f.flow_id = $3 \
                AND f.managed_by = 'release')",
        )
        .bind(execution)
        .bind(ws)
        .bind(flow_id(env, pipeline))
        .fetch_one(&self.db.pool)
        .await
        .map_err(db_err)
    }
}

/// What a start needs once the checks passed.
struct Prepared {
    project: Uuid,
    spec: DbtPipelineSpec,
    plan: crate::pipeline_run::Plan,
}

impl ScheduledPipelines {
    /// The checks both starts share (the execution is the pipeline's hidden flow, a runner is
    /// there, not paused, still deployed with a schedule, valid) and the plan of today's run.
    /// `Ok(Err(why))`: nothing runs, and why.
    async fn prepare(
        &self,
        ws: Uuid,
        env: Uuid,
        pipeline: &str,
        execution: Uuid,
    ) -> Result<std::result::Result<Prepared, String>> {
        if !self
            .is_pipeline_flow_execution(ws, env, pipeline, execution)
            .await?
        {
            return Err(egret_core::Error::Forbidden);
        }
        if !self.runner.enabled() {
            return Ok(Err("no job executor".into()));
        }
        let skip = |why: &str| Ok(Err(why.to_string()));
        // A pause that came after the fire (or before the flow was switched) still stops it.
        let state = PipelineStateRepo::new(self.db.clone());
        if state
            .state(env, pipeline)
            .await
            .map_err(|_| egret_core::Error::Internal(anyhow::anyhow!("pipeline state")))?
            .paused
        {
            return skip("paused");
        }
        let Some(w) = wanted(&self.db, Some((env, pipeline)))
            .await?
            .into_iter()
            .find(|w| w.workspace == ws)
        else {
            return skip("the pipeline is not deployed in this environment");
        };
        if w.schedules.is_empty() {
            return skip("the pinned pipeline has no schedule");
        }
        let (project, spec, kind): (Uuid, serde_json::Value, String) = sqlx::query_as(
            "SELECT e.project_id, rp.spec, e.deployment_type FROM dbt.environments e \
               JOIN dbt.release_pipelines rp ON rp.release_id = e.release_id AND rp.name = $2 \
              WHERE e.id = $1",
        )
        .bind(env)
        .bind(pipeline)
        .fetch_one(&self.db.pool)
        .await
        .map_err(db_err)?;
        let Ok(spec) = serde_json::from_value::<DbtPipelineSpec>(spec) else {
            return skip("the pinned pipeline is invalid");
        };
        // A partitioned pipeline runs today's partition of its own time zone.
        let partition = spec.partition.as_ref().and_then(|p| {
            let tz: chrono_tz::Tz = p.timezone.parse().ok()?;
            Some(
                Utc::now()
                    .with_timezone(&tz)
                    .date_naive()
                    .format("%Y-%m-%d")
                    .to_string(),
            )
        });
        let req = DbtRunPipelineRequest {
            partition,
            ..Default::default()
        };
        let deployment = if kind == "production" {
            egret_dbt_api::DbtDeploymentType::Production
        } else {
            egret_dbt_api::DbtDeploymentType::Staging
        };
        let plan = match plan(&spec, &req, deployment, Utc::now()) {
            Ok(p) => p,
            Err(_) => return skip("the pipeline cannot run as written"),
        };
        // The list in `egret.yml` is read now: a macro removed since the release is not run.
        match crate::pipeline_run::allow_macros(&self.db, project, &plan).await {
            Ok(()) => {}
            Err(egret_core::http::ApiError::Domain(_)) => {
                return skip(
                    "macro_not_allowed: a macro of the pipeline is not listed in egret.yml",
                )
            }
            Err(_) => {
                return Err(egret_core::Error::Internal(anyhow::anyhow!(
                    "reading the policy"
                )))
            }
        }
        Ok(Ok(Prepared {
            project,
            spec,
            plan,
        }))
    }
}

#[async_trait]
impl DbtPipelinePort for ScheduledPipelines {
    async fn start_scheduled(
        &self,
        ws: Uuid,
        env: Uuid,
        pipeline: &str,
        execution: Uuid,
    ) -> Result<ScheduledStart> {
        let Prepared {
            project,
            spec,
            plan,
        } = match self.prepare(ws, env, pipeline, execution).await? {
            Ok(p) => p,
            Err(why) => return Ok(ScheduledStart::NotRunnable(why)),
        };
        let created = match PipelineRunRepo::new(self.db.clone())
            .create(
                project,
                env,
                pipeline,
                spec.on_overlap,
                &plan,
                RunBy::Schedule,
                None,
                None,
            )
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
                    "creating the run"
                )))
            }
        };
        match created {
            Ok(run) => {
                let _ = self.runner.tick().await;
                Ok(ScheduledStart::Queued(run))
            }
            Err(Refused::Overlap) => Ok(ScheduledStart::NotRunnable(
                "pipeline_overlap_skipped".into(),
            )),
            Err(Refused::PartitionRunning) => {
                Ok(ScheduledStart::NotRunnable("partition_running".into()))
            }
            Err(Refused::AlreadyTriggered) => {
                Ok(ScheduledStart::NotRunnable("partition_running".into()))
            }
        }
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

// ── Engine-driven runs (R1.5 PR 5a) ─────────────────────────────────────────────────────────

impl ScheduledPipelines {
    /// `StartRun` of an execution that was started for a run dbt had made already (5b).
    async fn bind_run(
        &self,
        ws: Uuid,
        env: Uuid,
        pipeline: &str,
        execution: Uuid,
        run: Uuid,
    ) -> Result<RunStart> {
        if !self
            .is_pipeline_flow_execution(ws, env, pipeline, execution)
            .await?
        {
            return Err(egret_core::Error::Forbidden);
        }
        match self
            .runner
            .repo
            .engine_bind(ws, env, pipeline, run, execution)
            .await?
        {
            crate::run_store::Bound::Yes => Ok(RunStart::Started(run)),
            // The run was cancelled (or swept) between its creation and the start: nothing runs.
            crate::run_store::Bound::Ended => Ok(RunStart::Skipped {
                run: None,
                why: "the run ended before it started".into(),
            }),
            // Not a run of this pipeline, or driven by another execution.
            crate::run_store::Bound::No => Err(egret_core::Error::Forbidden),
        }
    }
}

#[async_trait]
impl DbtEngineRunPort for ScheduledPipelines {
    async fn start_run(
        &self,
        ws: Uuid,
        env: Uuid,
        pipeline: &str,
        execution: Uuid,
        run: Option<Uuid>,
    ) -> Result<RunStart> {
        // A run made beforehand (manual, rerun, backfill, asset): dbt made the row and the steps
        // and checked pause and overlap where it made them; here it is bound to this execution.
        if let Some(run) = run {
            return self.bind_run(ws, env, pipeline, execution, run).await;
        }
        let Prepared {
            project,
            spec,
            plan,
        } = match self.prepare(ws, env, pipeline, execution).await? {
            Ok(p) => p,
            Err(why) => return Ok(RunStart::Skipped { run: None, why }),
        };
        let created = match PipelineRunRepo::new(self.db.clone())
            .create_for_engine(
                project,
                env,
                pipeline,
                spec.on_overlap,
                &plan,
                RunBy::Schedule,
                execution,
            )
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
                    "creating the run"
                )))
            }
        };
        match created {
            Ok(run) => Ok(RunStart::Started(run)),
            Err(Refused::Overlap) => Ok(RunStart::Skipped {
                run: None,
                why: "pipeline_overlap_skipped".into(),
            }),
            Err(Refused::PartitionRunning) => Ok(RunStart::Skipped {
                run: None,
                why: "partition_running".into(),
            }),
            Err(Refused::AlreadyTriggered) => Ok(RunStart::Skipped {
                run: None,
                why: "partition_running".into(),
            }),
        }
    }

    async fn run_step(&self, req: &StepRequest) -> Result<StepResult> {
        self.runner.engine_step(req).await
    }

    async fn cancel_step(&self, _ws: Uuid, run: Uuid, reason: StepStopReason) -> Result<()> {
        self.runner.engine_cancel_step(run, reason).await
    }

    async fn finish_run(
        &self,
        ws: Uuid,
        run: Uuid,
        end: ExecutionEnd,
        error: Option<&str>,
    ) -> Result<()> {
        if self.runner.repo.progress_of(ws, run).await?.is_none() {
            return Ok(());
        }
        self.runner.engine_finish(run, end, error).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_dbt_api::ports::PipelineFlowRetry;

    #[test]
    fn effective_retry_prefers_the_step_and_zero_means_none() {
        let yaml = "\
name: retry_flow
retry:
  attempts: 2
  delay_s: 60
steps:
  - id: a
    type: dbt.build
  - id: b
    type: dbt.build
    retry:
      attempts: 0
  - id: c
    type: dbt.build
    retry:
      attempts: 1
      delay_s: 10
      backoff: exponential
      max_delay_s: 100
";
        let mut spec = crate::pipeline_spec::parse_yaml(yaml).ok().unwrap().spec;
        assert_eq!(
            effective_retry(&spec, &spec.steps[0]),
            Some(PipelineFlowRetry {
                max_attempts: 3,
                delay_s: 60,
                exponential_max_s: None,
            })
        );
        // Review Focus 1: the step's retry: {attempts: 0} replaces the pipeline default.
        assert_eq!(effective_retry(&spec, &spec.steps[1]), None);
        assert_eq!(
            effective_retry(&spec, &spec.steps[2]),
            Some(PipelineFlowRetry {
                max_attempts: 2,
                delay_s: 10,
                exponential_max_s: Some(100),
            })
        );
        spec.retry = None;
        spec.steps[0].retry = None;
        assert_eq!(effective_retry(&spec, &spec.steps[0]), None);
    }

    #[test]
    fn flow_steps_omit_the_task_timeout_for_soft_fail_sensors() {
        let sensor = |ty: &str, params: &str| {
            let y = format!(
                "name: sensors\nsteps:\n  - id: w\n    type: {ty}\n    params:\n{params}\n"
            );
            crate::pipeline_spec::parse_yaml(&y).ok().unwrap().spec
        };
        let base = [
            (
                "wait.sql",
                "      connection: c\n      catalog: hive\n      sql: \"select 1\"\n      interval_s: 30\n      timeout_s: 3600",
                3600,
            ),
            (
                "wait.http",
                "      url: \"https://example.com/x\"\n      interval_s: 30\n      timeout_s: 3600",
                3600,
            ),
            (
                "wait.object",
                "      location: raw\n      key: a/b\n      interval_s: 30\n      timeout_s: 3600",
                3600,
            ),
            (
                "wait_asset",
                "      asset: raw.orders\n      timeout_s: 60",
                60,
            ),
        ];
        for (ty, params, timeout) in base {
            let absent = sensor(ty, params);
            assert_eq!(
                flow_steps(&absent)[0].timeout_s,
                Some(timeout),
                "{ty} without soft_fail"
            );
            let off = sensor(ty, &format!("{params}\n      soft_fail: false"));
            assert_eq!(
                flow_steps(&off)[0].timeout_s,
                Some(timeout),
                "{ty} soft_fail false"
            );
            let soft = sensor(ty, &format!("{params}\n      soft_fail: true"));
            assert_eq!(flow_steps(&soft)[0].timeout_s, None, "{ty} soft_fail true");
        }
    }
}
