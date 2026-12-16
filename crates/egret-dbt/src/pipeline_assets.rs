//! Assets of pipelines (P4.4 b2b-2): what a successful run publishes, the `wait_asset` step that
//! holds a run until a partition is there, and the `asset` trigger that starts the pipelines
//! listening. Everything is scoped to one environment: staging never feeds production.

use std::time::Duration;

use chrono::Utc;
use egret_core::Result;
use egret_dbt_api::{
    DbtDeploymentType, DbtPipelineSpec, DbtPipelineTrigger, DbtRunPipelineRequest,
};
use serde_json::Value;
use tokio::time::Instant;
use uuid::Uuid;

use crate::job_runner::JobRunner;
use crate::pipeline_run::{plan, PipelineRunRepo, RunBy};
use crate::pipeline_state::PipelineStateRepo;
use crate::run_store::{RunPlanRow, RunRepo};

fn db_err(e: sqlx::Error) -> egret_core::Error {
    egret_core::Error::Internal(e.into())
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

/// Hold the run until the asset's partition is published, the step's timeout passes, the run is
/// cancelled or its own deadline comes. While it waits the partition says `waiting_asset`.
pub(crate) async fn wait(
    repo: &RunRepo,
    run: &RunPlanRow,
    params: &Value,
    deadline: std::time::Instant,
    poll: Duration,
) -> WaitEnd {
    let asset = params
        .get("asset")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let key = params
        .get("partition")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let secs = params
        .get("timeout_s")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    let started = Instant::now();
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let own_budget = Duration::from_secs(secs);
    let own = crate::pipeline_soft_fail::own_timeout_wins(Some(own_budget), remaining);
    let end = (started + own_budget).min(started + remaining);
    let _ = repo.set_waiting(run.id, Some(asset)).await;
    let mut polls = 0u64;
    let out = loop {
        polls += 1;
        match repo.asset_published(run.environment_id, asset, key).await {
            Ok(true) => break WaitEnd::Published,
            Ok(false) => {}
            Err(e) => break WaitEnd::Failed(format!("asset check failed: {e}")),
        }
        if repo.cancel_requested(run.id).await.unwrap_or(false) {
            break WaitEnd::Cancelled;
        }
        let now = Instant::now();
        if now >= end {
            let why = if key.is_empty() {
                format!("asset {asset} was not published in time")
            } else {
                format!("asset {asset} for {key} was not published in time")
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
    let mut started = false;
    for (env, project, asset, key, source) in rows {
        if key.is_empty() {
            continue; // no partition to hand on
        }
        let listeners: Vec<(String, Value, String)> = sqlx::query_as(
            "SELECT rp.name, rp.spec, e.deployment_type FROM dbt.environments e \
               JOIN dbt.release_pipelines rp ON rp.release_id = e.release_id AND rp.project_id = e.project_id \
              WHERE e.id = $1 AND rp.spec IS NOT NULL AND rp.errors = '[]'::jsonb",
        )
        .bind(env)
        .fetch_all(&db.pool)
        .await
        .map_err(db_err)?;
        for (name, spec, kind) in listeners {
            let Ok(spec) = serde_json::from_value::<DbtPipelineSpec>(spec) else {
                continue;
            };
            let listens = spec.partition.is_some()
                && spec
                    .triggers
                    .iter()
                    .any(|t| matches!(t, DbtPipelineTrigger::Asset { asset: Some(a), .. } if *a == asset));
            if !listens || source.as_deref() == Some(name.as_str()) {
                continue;
            }
            let paused = PipelineStateRepo::new(db.clone())
                .state(env, &name)
                .await
                .map(|s| s.paused)
                .unwrap_or(true);
            if paused {
                continue;
            }
            let req = DbtRunPipelineRequest {
                partition: Some(key.clone()),
                ..Default::default()
            };
            let deployment = if kind == "production" {
                DbtDeploymentType::Production
            } else {
                DbtDeploymentType::Staging
            };
            let p = match plan(&spec, &req, deployment, Utc::now()) {
                Ok(p) => p,
                Err(why) => {
                    ::metrics::counter!("egret_dbt_asset_trigger_plan_failed_total").increment(1);
                    tracing::warn!(%env, pipeline = %name, %asset, error = ?why, "dbt asset trigger: plan failed, run not created");
                    continue;
                }
            };
            if let Err(why) = crate::pipeline_run::allow_macros(&db, project, &p).await {
                ::metrics::counter!("egret_dbt_asset_trigger_plan_failed_total").increment(1);
                tracing::warn!(%env, pipeline = %name, %asset, error = ?why, "dbt asset trigger: macro not allowed, run not created");
                continue;
            }
            let engine = runner.engine_route(env, &name).await;
            match PipelineRunRepo::new(db.clone())
                .create_on(
                    engine.is_some(),
                    project,
                    env,
                    &name,
                    spec.on_overlap,
                    &p,
                    RunBy::Asset,
                    None,
                    Some(&asset),
                )
                .await
            {
                Ok(Ok(run)) => match engine {
                    Some(ws) => runner.engine_launch(ws, env, &name, run).await,
                    None => started = true,
                },
                Ok(Err(why)) => {
                    tracing::info!(%env, pipeline = %name, ?why, "dbt asset trigger: run not started")
                }
                Err(_) => {
                    ::metrics::counter!("egret_dbt_asset_trigger_plan_failed_total").increment(1);
                    tracing::warn!(%env, pipeline = %name, "dbt asset trigger: run not created")
                }
            }
        }
    }
    if started {
        let _ = runner.tick().await;
    }
    Ok(())
}
