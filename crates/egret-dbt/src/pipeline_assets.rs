//! Assets of pipelines (P4.4 b2b-2, G2): what a successful run publishes, the `wait_asset`
//! step that holds a run until its asset condition is met, and the `asset` trigger that starts
//! the pipelines listening. Everything is scoped to one environment: staging never feeds
//! production.

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::Utc;
use egret_core::Result;
use egret_dbt_api::{AssetCondition, DbtDeploymentType, DbtPipelineSpec, DbtRunPipelineRequest};
use egret_metastore::Db;
use serde_json::{json, Value};
use tokio::time::Instant;
use uuid::Uuid;

use crate::job_runner::JobRunner;
use crate::pipeline_run::{plan, PipelineRunRepo, Refused};
use crate::pipeline_spec::{evaluate, leaves, params_condition, trigger_condition};
use crate::pipeline_state::PipelineStateRepo;
use crate::run_store::{RunPlanRow, RunRepo};
use crate::{AssetPublishHook, AssetPublishOutcome, AssetPublished};

fn db_err(e: sqlx::Error) -> egret_core::Error {
    egret_core::Error::Internal(e.into())
}

/// The leaves of `wanted` that the environment has for `partition`.
///
/// A partition published by an external system has no run (`run_id` NULL, `published_by` set);
/// one a pipeline published counts while its run is a success. A deleted run (its `run_id` set to
/// NULL with no publisher) leaves the partition unpublished.
pub(crate) async fn satisfied_leaves(
    db: &Db,
    env: Uuid,
    partition: &str,
    wanted: &[String],
) -> Result<BTreeSet<String>> {
    if wanted.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT ap.asset FROM dbt.asset_partitions ap \
           LEFT JOIN dbt.job_runs r ON r.id = ap.run_id \
          WHERE ap.environment_id = $1 AND ap.partition_key = $2 AND ap.asset = ANY($3) \
            AND (r.status = 'success' OR (ap.run_id IS NULL AND ap.published_by IS NOT NULL))",
    )
    .bind(env)
    .bind(partition)
    .bind(wanted)
    .fetch_all(&db.pool)
    .await
    .map_err(db_err)?;
    Ok(rows.into_iter().collect())
}

/// The partition a `wait_asset` step waits for: its planned `params.partition`, which already
/// resolved the run's partition and `previous`, or `""` when the pipeline is not partitioned.
pub(crate) fn wait_partition(params: &Value) -> &str {
    params
        .get("partition")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// How a `wait_asset` wait ended.
pub(crate) enum WaitEnd {
    Published,
    Cancelled,
    Failed(String),
    /// `own`: the step's own `timeout_s` passed, not the run's remaining budget (or a tie).
    TimedOut {
        why: String,
        polls: u64,
        waited_s: u64,
        own: bool,
    },
}

/// Hold the run until the asset condition is met for the partition, the step's timeout passes,
/// the run is cancelled or its own deadline comes. While it waits the partition says
/// `waiting_asset`.
pub(crate) async fn wait(
    repo: &RunRepo,
    run: &RunPlanRow,
    params: &Value,
    deadline: std::time::Instant,
    poll: Duration,
) -> WaitEnd {
    let single = params
        .get("asset")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let cond = params_condition(params).unwrap_or_else(|| AssetCondition::Asset(single.clone()));
    let wanted = leaves(&cond);
    let key = wait_partition(params);
    let secs = params
        .get("timeout_s")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    let label = if single.is_empty() {
        wanted.join(", ")
    } else {
        single
    };
    let started = Instant::now();
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let own_budget = Duration::from_secs(secs);
    let own = crate::pipeline_soft_fail::own_timeout_wins(Some(own_budget), remaining);
    let end = (started + own_budget).min(started + remaining);
    let db = repo.db();
    let _ = repo.set_waiting(run.id, Some(label.as_str())).await;
    let mut polls = 0u64;
    let out = loop {
        polls += 1;
        match satisfied_leaves(&db, run.environment_id, key, &wanted).await {
            Ok(satisfied) if evaluate(&cond, &satisfied) => break WaitEnd::Published,
            Ok(_) => {}
            Err(e) => break WaitEnd::Failed(format!("asset check failed: {e}")),
        }
        if repo.cancel_requested(run.id).await.unwrap_or(false) {
            break WaitEnd::Cancelled;
        }
        let now = Instant::now();
        if now >= end {
            let why = if key.is_empty() {
                format!("asset {label} was not published in time")
            } else {
                format!("asset {label} for {key} was not published in time")
            };
            break WaitEnd::TimedOut {
                why,
                polls,
                waited_s: started.elapsed().as_secs(),
                own,
            };
        }
        tokio::time::sleep(poll.min(end - now)).await;
    };
    let _ = repo.set_waiting(run.id, None).await;
    out
}

/// What one listener did when its condition was evaluated.
enum Triggered {
    /// A run the JobRunner drives; it needs a `tick` to start.
    Legacy(Uuid),
    /// A run the engine already launched.
    Engine(Uuid),
    /// Nothing to start: paused, already triggered, or an active run holds the partition.
    Skipped,
}

/// Evaluates one pipeline's asset triggers for `asset` at `key`. An error belongs to this
/// pipeline alone; the caller keeps evaluating the other listeners and aggregates them.
#[allow(clippy::too_many_arguments)]
async fn evaluate_listener(
    runner: &JobRunner,
    project: Uuid,
    env: Uuid,
    name: &str,
    spec: &DbtPipelineSpec,
    kind: &str,
    asset: &str,
    key: &str,
) -> std::result::Result<Triggered, String> {
    let db = runner.repo.db();
    let mut matched = None;
    for trigger in &spec.triggers {
        let Some(cond) = trigger_condition(trigger) else {
            continue;
        };
        let cond_leaves = leaves(&cond);
        if !cond_leaves.iter().any(|l| l == asset) {
            continue;
        }
        let satisfied = satisfied_leaves(&db, env, key, &cond_leaves)
            .await
            .map_err(|e| format!("asset satisfaction failed: {e}"))?;
        if evaluate(&cond, &satisfied) {
            matched = Some(satisfied);
            break;
        }
    }
    let Some(satisfied) = matched else {
        return Ok(Triggered::Skipped);
    };
    let paused = PipelineStateRepo::new(db.clone())
        .state(env, name)
        .await
        .map(|s| s.paused)
        .unwrap_or(true);
    if paused {
        return Ok(Triggered::Skipped);
    }
    let req = DbtRunPipelineRequest {
        partition: Some(key.to_string()),
        ..Default::default()
    };
    let deployment = if kind == "production" {
        DbtDeploymentType::Production
    } else {
        DbtDeploymentType::Staging
    };
    let p = match plan(spec, &req, deployment, Utc::now()) {
        Ok(p) => p,
        Err(why) => {
            ::metrics::counter!("egret_dbt_asset_trigger_plan_failed_total").increment(1);
            tracing::warn!(%env, pipeline = %name, %asset, error = ?why, "dbt asset trigger: plan failed, run not created");
            return Err(format!("plan failed: {why:?}"));
        }
    };
    if let Err(why) = crate::pipeline_run::allow_macros(&db, project, &p).await {
        ::metrics::counter!("egret_dbt_asset_trigger_plan_failed_total").increment(1);
        tracing::warn!(%env, pipeline = %name, %asset, error = ?why, "dbt asset trigger: macro not allowed, run not created");
        return Err(format!("macro not allowed: {why:?}"));
    }
    let snapshot = json!({
        "satisfied": satisfied.iter().cloned().collect::<Vec<_>>()
    });
    let engine = runner.engine_route(env, name).await;
    match PipelineRunRepo::new(db.clone())
        .create_asset_triggered(
            engine.is_some(),
            project,
            env,
            name,
            spec.on_overlap,
            &p,
            asset,
            &snapshot,
        )
        .await
    {
        Ok(Ok(run)) => match engine {
            Some(ws) => {
                runner.engine_launch(ws, env, name, run).await;
                Ok(Triggered::Engine(run))
            }
            None => Ok(Triggered::Legacy(run)),
        },
        Ok(Err(Refused::AlreadyTriggered)) => {
            tracing::debug!(%env, pipeline = %name, partition = %key, "dbt asset trigger: already triggered for this partition");
            Ok(Triggered::Skipped)
        }
        Ok(Err(Refused::Overlap | Refused::PartitionRunning)) => {
            tracing::info!(%env, pipeline = %name, partition = %key, "dbt asset trigger: an active run holds the partition");
            Ok(Triggered::Skipped)
        }
        Err(why) if crate::error::is_wap_build_refused(&why) => {
            tracing::info!(%env, pipeline = %name, %asset, "dbt asset trigger: builds models in a write-audit-publish environment, run not created");
            Ok(Triggered::Skipped)
        }
        Err(why) => {
            ::metrics::counter!("egret_dbt_asset_trigger_plan_failed_total").increment(1);
            tracing::warn!(%env, pipeline = %name, %asset, error = ?why, "dbt asset trigger: run not created");
            Err(format!("creating the run failed: {why:?}"))
        }
    }
}

/// Evaluates the `asset` triggers of an environment for one publication of `asset` at `key` and
/// starts the pipelines whose condition becomes true. Used by both the external publish hook and
/// the pipeline-run publication path.
///
/// Each (pipeline, partition) starts at most one run, for both the `condition:` and the single
/// `asset:` form: the insert carries the satisfied-leaf snapshot in `triggered_condition` and
/// relies on `dbt_job_runs_one_asset_trigger_per_partition` with `ON CONFLICT DO NOTHING`.
///
/// A partition key of `""` triggers nothing: an asset-trigger pipeline is always partitioned, so
/// `plan` refuses an empty key, and the dedupe index does not cover it either.
async fn evaluate_triggers(
    runner: &JobRunner,
    project: Uuid,
    env: Uuid,
    asset: &str,
    key: &str,
    source_pipeline: Option<&str>,
) -> AssetPublishOutcome {
    if key.is_empty() {
        return AssetPublishOutcome::default();
    }
    let db = runner.repo.db();
    // The `dbt` switch: off, the event is dropped. Nothing keeps it for later.
    match crate::switch::is_on_for_project(&db, project).await {
        Ok(true) => {}
        Ok(false) => return AssetPublishOutcome::default(),
        Err(e) => {
            return AssetPublishOutcome {
                started_runs: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    }
    let listeners: Vec<(String, Value, String)> = match sqlx::query_as(
        "SELECT rp.name, rp.spec, e.deployment_type FROM dbt.environments e \
           JOIN dbt.release_pipelines rp ON rp.release_id = e.release_id AND rp.project_id = e.project_id \
          WHERE e.id = $1 AND e.project_id = $2 AND rp.spec IS NOT NULL AND rp.errors = '[]'::jsonb \
          ORDER BY rp.name",
    )
    .bind(env)
    .bind(project)
    .fetch_all(&db.pool)
    .await
    {
        Ok(listeners) => listeners,
        Err(e) => {
            return AssetPublishOutcome {
                started_runs: Vec::new(),
                error: Some(db_err(e).to_string()),
            };
        }
    };
    let mut started = Vec::new();
    let mut errors = Vec::new();
    let mut tick_me = false;
    for (name, spec, kind) in listeners {
        if source_pipeline == Some(name.as_str()) {
            continue;
        }
        let Ok(spec) = serde_json::from_value::<DbtPipelineSpec>(spec) else {
            continue;
        };
        if spec.partition.is_none() {
            continue;
        }
        match evaluate_listener(runner, project, env, &name, &spec, &kind, asset, key).await {
            Ok(Triggered::Legacy(run)) => {
                started.push(run);
                tick_me = true;
            }
            Ok(Triggered::Engine(run)) => started.push(run),
            Ok(Triggered::Skipped) => {}
            Err(why) => errors.push(format!("{name}: {why}")),
        }
    }
    if tick_me {
        let _ = runner.tick().await;
    }
    AssetPublishOutcome {
        started_runs: started,
        error: (!errors.is_empty())
            .then(|| format!("dbt asset trigger evaluation failed: {}", errors.join("; "))),
    }
}

/// A run succeeded: record the assets its steps publish, then start every pipeline of the
/// environment that listens to one of them, for the same partition. A failed or cancelled run
/// publishes nothing. Asset runs are not audited (nobody asked for them).
pub(crate) async fn published(runner: &JobRunner, run: Uuid) -> Result<()> {
    let db = runner.repo.db();
    let rows: Vec<(Uuid, Uuid, String, String, Option<String>)> = sqlx::query_as(
        "WITH ins AS ( \
           INSERT INTO dbt.asset_partitions (environment_id, project_id, asset, partition_key, run_id) \
           SELECT DISTINCT r.environment_id, r.project_id, a, COALESCE(r.partition_key, ''), r.id \
             FROM dbt.job_runs r JOIN dbt.job_run_steps s ON s.run_id = r.id \
             CROSS JOIN LATERAL jsonb_array_elements_text(COALESCE(s.params->'publish', '[]'::jsonb)) a \
            WHERE r.id = $1 AND r.status = 'success' AND r.pipeline_name IS NOT NULL \
              AND s.status = 'success' \
           ON CONFLICT (environment_id, asset, partition_key) \
             DO UPDATE SET run_id = EXCLUDED.run_id, published_at = now() \
           RETURNING environment_id, project_id, asset, partition_key) \
         SELECT ins.environment_id, ins.project_id, ins.asset, ins.partition_key, r.pipeline_name \
           FROM ins JOIN dbt.job_runs r ON r.id = $1",
    )
    .bind(run)
    .fetch_all(&db.pool)
    .await
    .map_err(db_err)?;
    for (env, project, asset, key, source) in rows {
        if key.is_empty() {
            continue; // no partition to hand on
        }
        let outcome =
            evaluate_triggers(runner, project, env, &asset, &key, source.as_deref()).await;
        if let Some(e) = outcome.error {
            tracing::warn!(%env, %asset, error = %e, "dbt asset trigger: evaluation failed");
        }
    }
    Ok(())
}

/// The evaluator behind [`DbtState::asset_hook`](crate::DbtState) (G2): external publishes call
/// it after the partition row commits.
#[derive(Clone)]
pub struct AssetTriggerEvaluator {
    runner: JobRunner,
}

impl AssetTriggerEvaluator {
    pub fn new(runner: JobRunner) -> Self {
        Self { runner }
    }
}

#[async_trait::async_trait]
impl AssetPublishHook for AssetTriggerEvaluator {
    async fn published(&self, event: &AssetPublished) -> AssetPublishOutcome {
        evaluate_triggers(
            &self.runner,
            event.project_id,
            event.environment_id,
            &event.asset,
            &event.partition_key,
            None,
        )
        .await
    }
}
