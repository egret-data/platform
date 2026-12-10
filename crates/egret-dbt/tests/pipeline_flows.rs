//! P4.4 b2b: the hidden flows of pipeline schedules, pause that reaches them, and the port the
//! `io.egret.dbt.RunPipeline` task calls.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
use egret_dbt_api::ports::{
    DbtPipelinePort as _, PipelineFlowPort, PipelineFlowSpec, ScheduledStart,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

/// A pod that is a counter: a command containing `slow` waits for its deadline.
#[derive(Default)]
struct Exec {
    commands: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl JobExecutor for Exec {
    async fn start(&self, run: &RunPlanRow, _git_ref: &str) -> Result<Started, String> {
        Ok(Started {
            pod_ref: format!("pod-{}", run.id),
            git_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        })
    }
    async fn run_step(
        &self,
        _pod: &str,
        _i: usize,
        command: &str,
        _engine: &Value,
        timeout: Duration,
        _logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.commands.lock().unwrap().push(command.to_string());
        if command.contains("boom") {
            return StepEnd::Failed("model orders failed".into());
        }
        if command.contains("slow") {
            tokio::time::sleep(timeout.min(Duration::from_secs(30))).await;
            return StepEnd::TimedOut;
        }
        StepEnd::Success
    }
    async fn artifact(&self, _pod: &str, _name: &str) -> Option<Vec<u8>> {
        None
    }
    async fn abandon(&self, _run: &RunPlanRow) {}
    async fn cancel(&self, _pod: &str) {}
    async fn stop(&self, _pod: &str) {}
    async fn pods(&self) -> Vec<String> {
        Vec::new()
    }
}

const NIGHTLY: &str = "name: nightly\ntriggers:\n  - kind: schedule\n    cron: \"0 2 * * *\"\n    timezone: UTC\n  - kind: schedule\n    cron: \"0 14 * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n";
const MANUAL: &str = "name: manual\nsteps:\n  - id: a\n    type: dbt.build\n";
const DAYPART: &str = "name: daypart\ntriggers:\n  - kind: schedule\n    cron: \"0 3 * * *\"\n    timezone: UTC\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";

const RAW: &str = "name: raw\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    publish_assets: [raw.orders]\n";
const RAWBAD: &str = "name: rawbad\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n    publish_assets: [bad.orders]\n";
const MART: &str = "name: mart\ntriggers:\n  - kind: asset\n    asset: raw.orders\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const WAITER: &str = "name: waiter\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n  - id: b\n    type: dbt.build\n    after: [w]\n";

/// A flow port that only remembers what it was told.
#[derive(Default)]
struct Rec {
    synced: Mutex<Vec<PipelineFlowSpec>>,
    removed: Mutex<Vec<(Uuid, String)>>,
    stale: Mutex<Vec<(Uuid, Uuid, String)>>,
}

#[async_trait::async_trait]
impl PipelineFlowPort for Rec {
    async fn sync(&self, s: &PipelineFlowSpec) -> egret_core::Result<()> {
        self.synced.lock().unwrap().push(s.clone());
        Ok(())
    }
    async fn remove(&self, _ws: Uuid, env: Uuid, p: &str) -> egret_core::Result<()> {
        self.removed.lock().unwrap().push((env, p.to_string()));
        Ok(())
    }
    async fn existing(&self) -> egret_core::Result<Vec<(Uuid, Uuid, String)>> {
        Ok(self.stale.lock().unwrap().clone())
    }
}

impl Rec {
    /// The last thing said about this pipeline in this environment.
    fn last(&self, env: Uuid, name: &str) -> Option<PipelineFlowSpec> {
        self.synced
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|s| s.environment == env && s.pipeline == name)
            .cloned()
    }
}

struct W {
    fx: Fixture,
    admin: User,
    project: Uuid,
    release: Uuid,
    staging: Uuid,
    production: Uuid,
}

async fn world() -> (W, Arc<Rec>) {
    let exec = Arc::new(Exec::default());
    let rec = Arc::new(Rec::default());
    let fx = Fixture::with_pipeline_flows(exec.clone(), rec.clone()).await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let sha = "c".repeat(40);
    set_pipelines(
        &sha,
        &[
            ("nightly.yml", NIGHTLY),
            ("manual.yml", MANUAL),
            ("daypart.yml", DAYPART),
            ("raw.yml", RAW),
            ("rawbad.yml", RAWBAD),
            ("mart.yml", MART),
            ("waiter.yml", WAITER),
        ],
    );
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/releases"),
            Some(&admin),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let mut w = W {
        fx,
        admin,
        project,
        release,
        staging: Uuid::nil(),
        production: Uuid::nil(),
    };
    w.staging = w.env("staging", "staging", true).await;
    w.production = w.env("prod", "production", true).await;
    (w, rec)
}

impl W {
    async fn env(&self, name: &str, kind: &str, pin: bool) -> Uuid {
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.project),
                Some(&self.admin),
                true,
                &json!({"name": name, "deployment_type": kind,
                        "target_catalog": "analytics", "target_schema": name})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        if pin {
            sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
                .bind(self.release)
                .bind(id)
                .execute(&self.fx.db.pool)
                .await
                .unwrap();
        }
        id
    }
}

async fn post(w: &W, env: Uuid, name: &str, verb: &str) -> StatusCode {
    w.fx.send_json(
        "POST",
        &format!(
            "/projects/{}/environments/{env}/pipelines/{name}/{verb}",
            w.project
        ),
        Some(&w.admin),
        true,
        "{}",
    )
    .await
    .0
}

async fn execution_of(
    w: &W,
    env: Uuid,
    name: &str,
    namespace: &str,
    managed_by: Option<&str>,
) -> Uuid {
    let flow: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, managed_by) \
         VALUES ($1, $2, $3, 'x', '{}', $4) RETURNING id",
    )
    .bind(w.fx.ws.0)
    .bind(namespace)
    .bind(format!("pipe-{env}-{name}"))
    .bind(managed_by)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO workflow.executions (workspace_id, flow_id, namespace, flow_key, source, state, history) \
         VALUES ($1, $2, $3, $4, 'x', 'CREATED', '[]') RETURNING id",
    )
    .bind(w.fx.ws.0)
    .bind(flow)
    .bind(namespace)
    .bind(format!("pipe-{env}-{name}"))
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_reconciler_makes_a_flow_per_scheduled_pipeline_and_pause_reaches_it() {
    let (w, rec) = world().await;
    w.fx.state
        .pipeline_flows
        .as_ref()
        .expect("recorder mounted");
    // A flow of a pipeline that is no longer pinned.
    let gone = (w.fx.ws.0, w.staging, "retired".to_string());
    rec.stale.lock().unwrap().push(gone);
    let n = egret_dbt::pipeline_flows::reconcile(&w.fx.db, &*rec)
        .await
        .unwrap();
    assert!(n >= 3, "nightly twice and daypart, plus the stale one: {n}");
    let s = rec.last(w.staging, "nightly").expect("nightly in staging");
    assert_eq!(s.schedules.len(), 2);
    assert!(s.enabled);
    assert_eq!(s.workspace, w.fx.ws.0);
    assert!(rec.last(w.production, "nightly").is_some());
    assert!(
        rec.last(w.staging, "manual").is_none(),
        "no schedule, no flow"
    );
    assert_eq!(
        *rec.removed.lock().unwrap(),
        [(w.staging, "retired".to_string())]
    );

    // Pause switches the flow of that environment off and no other.
    assert_eq!(
        post(&w, w.staging, "nightly", "pause").await,
        StatusCode::OK
    );
    assert!(!rec.last(w.staging, "nightly").unwrap().enabled);
    assert!(rec.last(w.production, "nightly").unwrap().enabled);
    // Resume turns it back on; the reconciler keeps a pause it finds.
    assert_eq!(
        post(&w, w.staging, "nightly", "pause").await,
        StatusCode::OK
    );
    egret_dbt::pipeline_flows::reconcile(&w.fx.db, &*rec)
        .await
        .unwrap();
    assert!(!rec.last(w.staging, "nightly").unwrap().enabled);
    assert_eq!(
        post(&w, w.staging, "nightly", "resume").await,
        StatusCode::OK
    );
    assert!(rec.last(w.staging, "nightly").unwrap().enabled);
}

#[tokio::test]
async fn a_scheduled_run_is_recorded_as_a_schedule_and_never_for_a_paused_pipeline() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let ws = w.fx.ws.0;
    let _ = w.fx.drain_audit().await;

    // Only the hidden flow egret made for this very pipeline may ask.
    let mine = execution_of(
        &w,
        w.staging,
        "nightly",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    let author = execution_of(&w, w.staging, "manual", "mine", None).await;
    let wrong_env = execution_of(
        &w,
        w.production,
        "nightly",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    for bad in [author, wrong_env] {
        let e = port
            .start_scheduled(ws, w.staging, "nightly", bad)
            .await
            .unwrap_err();
        assert!(matches!(e, egret_core::Error::Forbidden), "{e:?}");
    }
    let e = port
        .start_scheduled(ws, w.staging, "manual", mine)
        .await
        .unwrap_err();
    assert!(matches!(e, egret_core::Error::Forbidden), "{e:?}");

    let ScheduledStart::Queued(run) = port
        .start_scheduled(ws, w.staging, "nightly", mine)
        .await
        .unwrap()
    else {
        panic!("not queued")
    };
    let (kind, user, env): (String, Option<Uuid>, Uuid) = sqlx::query_as(
        "SELECT triggered_kind, triggered_user, environment_id FROM dbt.job_runs WHERE id = $1",
    )
    .bind(run)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!((kind.as_str(), user, env), ("schedule", None, w.staging));
    assert!(
        w.fx.drain_audit()
            .await
            .iter()
            .all(|e| !format!("{e:?}").contains("dbt.pipeline.run")),
        "scheduled runs are not audited"
    );

    // Paused: the fire that is already on its way starts nothing.
    assert_eq!(
        post(&w, w.staging, "nightly", "pause").await,
        StatusCode::OK
    );
    let before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE environment_id = $1")
            .bind(w.staging)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    let out = port
        .start_scheduled(ws, w.staging, "nightly", mine)
        .await
        .unwrap();
    assert_eq!(out, ScheduledStart::NotRunnable("paused".into()));
    let after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE environment_id = $1")
            .bind(w.staging)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_partitioned_pipeline_runs_todays_partition_of_its_zone() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let ex = execution_of(
        &w,
        w.staging,
        "daypart",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    let ScheduledStart::Queued(run) = port
        .start_scheduled(w.fx.ws.0, w.staging, "daypart", ex)
        .await
        .unwrap()
    else {
        panic!("not queued")
    };
    let key: Option<String> =
        sqlx::query_scalar("SELECT partition_key FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        key.unwrap(),
        chrono::Utc::now().format("%Y-%m-%d").to_string()
    );
    // The fake pod finishes instantly, so by now the run may already be over: wait until it
    // has settled, then make it active again, so that "while it is active" does not depend on
    // how fast the runner is.
    for _ in 0..100 {
        let status: String = sqlx::query_scalar("SELECT status FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
        if !matches!(status.as_str(), "queued" | "running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sqlx::query("UPDATE dbt.job_runs SET status = 'running', finished_at = NULL WHERE id = $1")
        .bind(run)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    // The same partition again while it is active is refused quietly.
    let again = port
        .start_scheduled(w.fx.ws.0, w.staging, "daypart", ex)
        .await
        .unwrap();
    assert_eq!(
        again,
        ScheduledStart::NotRunnable("partition_running".into())
    );
}

async fn run_now(w: &W, env: Uuid, name: &str, partition: &str) -> Uuid {
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!(
                "/projects/{}/environments/{env}/pipelines/{name}/runs",
                w.project
            ),
            Some(&w.admin),
            true,
            &json!({ "partition": partition }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    r["id"].as_str().unwrap().parse().unwrap()
}

async fn status(w: &W, run: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

/// Waits for a run to leave `queued` and `running`.
async fn finished(w: &W, run: Uuid) -> String {
    for _ in 0..200 {
        let s = status(w, run).await;
        if s != "queued" && s != "running" {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("run {run} did not finish")
}

async fn asset_runs(
    w: &W,
    env: Uuid,
    pipeline: &str,
) -> Vec<(Uuid, String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT id, triggered_kind, triggered_asset, partition_key FROM dbt.job_runs \
          WHERE environment_id = $1 AND pipeline_name = $2 ORDER BY queued_at",
    )
    .bind(env)
    .bind(pipeline)
    .fetch_all(&w.fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_run_that_publishes_an_asset_starts_the_pipelines_that_listen() {
    let (w, _rec) = world().await;
    let _ = w.fx.drain_audit().await;
    // A failed run publishes nothing and starts nothing.
    let bad = run_now(&w, w.staging, "rawbad", "2026-03-01").await;
    assert_eq!(finished(&w, bad).await, "error");
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.asset_partitions WHERE environment_id = $1")
            .bind(w.staging)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 0);

    let raw = run_now(&w, w.staging, "raw", "2026-03-01").await;
    assert_eq!(finished(&w, raw).await, "success");
    let mut got = Vec::new();
    for _ in 0..100 {
        got = asset_runs(&w, w.staging, "mart").await;
        if !got.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(got.len(), 1, "{got:?}");
    let (id, kind, asset, partition) = got[0].clone();
    assert_eq!(kind, "asset");
    assert_eq!(asset.as_deref(), Some("raw.orders"));
    assert_eq!(partition.as_deref(), Some("2026-03-01"));
    assert_eq!(finished(&w, id).await, "success");
    // Same asset in another environment starts nothing there.
    assert!(asset_runs(&w, w.production, "mart").await.is_empty());
    assert!(
        w.fx.drain_audit().await.iter().all(|e| {
            let t = format!("{e:?}");
            !(t.contains(&id.to_string()) && t.contains("dbt.pipeline.run"))
        }),
        "an asset run is not audited as a run someone asked for"
    );
}

#[tokio::test]
async fn wait_asset_holds_the_run_until_the_partition_is_published() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "waiter", "2026-03-02").await;
    let mut waiting = None;
    for _ in 0..100 {
        waiting = sqlx::query_scalar::<_, Option<String>>(
            "SELECT asset_key FROM dbt.partition_state \
              WHERE environment_id = $1 AND pipeline = 'waiter' AND status = 'waiting_asset'",
        )
        .bind(w.staging)
        .fetch_optional(&w.fx.db.pool)
        .await
        .unwrap()
        .flatten();
        if waiting.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(waiting.as_deref(), Some("raw.orders"));
    assert_eq!(status(&w, run).await, "running");
    // Another day's partition does not release it.
    let other = run_now(&w, w.staging, "raw", "2026-03-01").await;
    assert_eq!(finished(&w, other).await, "success");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(status(&w, run).await, "running");
    let raw = run_now(&w, w.staging, "raw", "2026-03-02").await;
    assert_eq!(finished(&w, raw).await, "success");
    assert_eq!(finished(&w, run).await, "success");
    let steps: Vec<(String, String)> = sqlx::query_as(
        "SELECT step_id, status FROM dbt.job_run_steps WHERE run_id = $1 ORDER BY idx",
    )
    .bind(run)
    .fetch_all(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(
        steps,
        [
            ("w".to_string(), "success".to_string()),
            ("b".to_string(), "success".to_string())
        ]
    );
}

#[tokio::test]
async fn a_pipeline_of_the_same_name_takes_over_the_job_schedule() {
    let (w, _rec) = world().await;
    let jobs = &w.fx.state.jobs;
    let (s, j) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/jobs", w.project),
            Some(&w.admin),
            true,
            &json!({"name": "nightly", "environment_id": w.staging, "steps": ["build"],
                    "schedule": {"cron": "0 2 * * *", "timezone": "UTC"}})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let rows = jobs.repo.scheduled_jobs().await.unwrap();
    let id: Uuid = j["id"].as_str().unwrap().parse().unwrap();
    let mine = rows.iter().find(|r| r.1 == id).expect("scheduled");
    assert!(
        !mine.4,
        "the pinned pipeline `nightly` replaces the job's schedule"
    );
    assert!(jobs
        .repo
        .runnable_job(w.fx.ws.0, id)
        .await
        .unwrap()
        .is_none());
}
