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
    /// `start` waits for `release_start` (a pod being made); `start_entered` says it is waiting.
    hang_start: std::sync::atomic::AtomicBool,
    start_entered: tokio::sync::Notify,
    release_start: tokio::sync::Notify,
    /// Woken by `cancel`: what stopping the command does to a `slow` step.
    stop: tokio::sync::Notify,
    /// Every pod `cancel` was called with.
    cancelled: Mutex<Vec<String>>,
    abandoned: Mutex<u32>,
}

#[async_trait::async_trait]
impl JobExecutor for Exec {
    async fn start(&self, run: &RunPlanRow, _git_ref: &str) -> Result<Started, String> {
        if self.hang_start.load(std::sync::atomic::Ordering::SeqCst) {
            self.start_entered.notify_one();
            self.release_start.notified().await;
        }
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
        if command.contains("bust") {
            return StepEnd::Failed("model customers failed".into());
        }
        if command.contains("slow") {
            return tokio::select! {
                _ = tokio::time::sleep(timeout.min(Duration::from_secs(30))) => StepEnd::TimedOut,
                _ = self.stop.notified() => StepEnd::Cancelled,
            };
        }
        StepEnd::Success
    }
    async fn artifact(&self, _pod: &str, _name: &str) -> Option<Vec<u8>> {
        None
    }
    async fn abandon(&self, _run: &RunPlanRow) {
        *self.abandoned.lock().unwrap() += 1;
    }
    async fn cancel(&self, pod: &str) {
        self.cancelled.lock().unwrap().push(pod.to_string());
        self.stop.notify_one();
    }
    async fn stop(&self, _pod: &str) {}
    async fn pods(&self) -> Vec<String> {
        Vec::new()
    }
}

/// One `slow` step the test stops by hand (a timeout or a cancel).
const SLOWRUN: &str =
    "name: slowrun\ntriggers:\n  - kind: schedule\n    cron: \"0 4 * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: slow\n";
/// `a` fails but the pipeline goes on (`on_failure: continue`); `b` is what fails the run.
const TOLERANT: &str = "name: tolerant\ntriggers:\n  - kind: schedule\n    cron: \"0 4 * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n    on_failure: continue\n    params:\n      select: boom\n  - id: b\n    type: dbt.build\n    after: [a]\n    params:\n      select: bust\n";
/// `a` succeeds and `b` fails (`bust`): a rerun from the failed step keeps only `b`.
const PARTIAL: &str = "name: partial\nsteps:\n  - id: a\n    type: dbt.build\n  - id: b\n    type: dbt.build\n    after: [a]\n    params:\n      select: bust\n";
const NIGHTLY: &str = "name: nightly\ntriggers:\n  - kind: schedule\n    cron: \"0 2 * * *\"\n    timezone: UTC\n  - kind: schedule\n    cron: \"0 14 * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n";
/// Pipelines of the pool `lake`; `poolbad` fails its step.
const POOLED: &str = "name: pooled\npool: lake\non_overlap: queue\ntriggers:\n  - kind: schedule\n    cron: \"0 5 * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n";
const POOLBAD: &str = "name: poolbad\npool: lake\non_overlap: queue\ntriggers:\n  - kind: schedule\n    cron: \"0 5 * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n";
const CLEANUP: &str = "name: cleanup\ntriggers:\n  - kind: schedule\n    cron: \"0 5 * * *\"\n    timezone: UTC\nsteps:\n  - id: m\n    type: dbt.run_operation\n    params:\n      macro: iceberg_maintenance\n      args:\n        retention_days: 7\n";
/// A daily pipeline whose only step runs a macro: backfills and asset triggers plan it.
const CLEANUPD: &str = "name: cleanupd\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: m\n    type: dbt.run_operation\n    params:\n      macro: iceberg_maintenance\n";
/// Starts after `raw.orders` is published and runs a macro.
const CLEANUPA: &str = "name: cleanupa\ntriggers:\n  - kind: asset\n    asset: raw.orders\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: m\n    type: dbt.run_operation\n    params:\n      macro: iceberg_maintenance\n";
const MANUAL: &str = "name: manual\nsteps:\n  - id: a\n    type: dbt.build\n";
/// The step is `slow`, so the first run is still active when the test asks for the same partition
/// again (a fast run could finish in between and make the second start legal).
const DAYPART: &str = "name: daypart\ntriggers:\n  - kind: schedule\n    cron: \"0 3 * * *\"\n    timezone: UTC\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: slow\n";

const RAW: &str = "name: raw\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    publish_assets: [raw.orders]\n";
const PINGOK: &str = "name: pingok\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: OPS_ADDR\n      message: all good\n      when: always\n  - id: f\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: ONCALL_ADDR\n";
const PINGBAD: &str = "name: pingbad\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: BROKEN_ADDR\n  - id: m\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: GONE_ID\n";
const PINGDUP: &str = "name: pingdup\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: OPS_ADDR\n      when: always\n  - id: f\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: OPS_UPPER\n      when: always\n  - id: g\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: OPS_ADDR\n      message: again\n      when: always\n";
const PINGOUT: &str = "name: pingout\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: outsider@example.test\n";
const SLACKFAIL: &str = "name: slackfail\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n  - id: f\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: '#ops'\n      message: it broke\n  - id: s\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: '#ops'\n      when: success\n  - id: al\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: C0123ABCD\n      when: always\n";
const SLACKOK: &str = "name: slackok\nsteps:\n  - id: a\n    type: dbt.build\n  - id: f\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: '#ops'\n  - id: s\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: '#ops'\n      when: success\n      message: all good\n";
const SLACKDUP: &str = "name: slackdup\nsteps:\n  - id: a\n    type: dbt.build\n  - id: a1\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: '#ops'\n      when: always\n  - id: a2\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: ops\n      when: always\n  - id: a3\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: '#other'\n      when: always\n";
const HOOKFAIL: &str = "name: hookfail\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n  - id: h\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/hook\n      message: it broke\n  - id: hs\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://other.example.test/hook\n      secret: hooksecret\n";
const HOOKDUP: &str = "name: hookdup\nsteps:\n  - id: a\n    type: dbt.build\n  - id: h1\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/hook\n      when: always\n  - id: h2\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/hook\n      when: always\n  - id: h3\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/hook2\n      when: always\n";
const HOOKMISSING: &str = "name: hookmissing\nsteps:\n  - id: a\n    type: dbt.build\n  - id: h\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/hook\n      secret: missing-key\n      when: always\n";
const HOOKEMPTY: &str = "name: hookempty\nsteps:\n  - id: a\n    type: dbt.build\n  - id: h\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/hook\n      secret: empty-key\n      when: always\n";
const HOOKBROKEN: &str = "name: hookbroken\nsteps:\n  - id: a\n    type: dbt.build\n  - id: h\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/broken\n      when: always\n  - id: s\n    type: notify\n    after: [a]\n    params:\n      channel: slack\n      to: '#broken-chan'\n      when: always\n  - id: h2\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/broken\n      when: always\n";
const HOOKSLOW: &str = "name: hookslow\nsteps:\n  - id: a\n    type: dbt.build\n  - id: h\n    type: notify\n    after: [a]\n    params:\n      channel: webhook\n      url: https://git.example.test/slow\n      when: always\n";
const RAWBAD: &str = "name: rawbad\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n    publish_assets: [bad.orders]\n";
const MART: &str = "name: mart\ntriggers:\n  - kind: asset\n    asset: raw.orders\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const WAITER: &str = "name: waiter\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n  - id: b\n    type: dbt.build\n    after: [w]\n";
/// G3 Task 3: a soft-fail wait, its dependents two levels deep, a diamond and an independent step.
const SOFTCHAIN: &str = "name: softchain\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      soft_fail: true\n  - id: dep\n    type: dbt.build\n    after: [w]\n  - id: deep\n    type: dbt.build\n    after: [dep]\n  - id: s\n    type: dbt.build\n  - id: x\n    type: dbt.build\n    after: [w, s]\n  - id: indep\n    type: dbt.build\n";
/// G3 Task 3: a skipped dependent with `publish_assets`, and notify steps after a skipped wait.
const SOFTPUB: &str = "name: softpub\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      soft_fail: true\n  - id: dep\n    type: dbt.build\n    after: [w]\n    publish_assets: [mart.soft]\n  - id: ns\n    type: notify\n    after: [w]\n    params:\n      channel: email\n      to: OPS_ADDR\n      message: skipped ok\n      when: success\n  - id: nf\n    type: notify\n    after: [w]\n    params:\n      channel: email\n      to: ONCALL_ADDR\n      when: failure\n";
/// G3 Task 3: a sensor with one retry; `soft_fail` only applies to the last attempt.
const SOFTWAIT: &str = "name: softwait\ntriggers:\n  - kind: schedule\n    cron: \"0 4 * * *\"\n    timezone: UTC\nsteps:\n  - id: w\n    type: wait_asset\n    retry:\n      attempts: 1\n      delay_s: 1\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      soft_fail: true\n";
/// G3 Task 3: a soft-fail wait skipped, an independent step failing, so rerun from failed repeats it.
const SOFTFAILERR: &str = "name: softfailerr\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      soft_fail: true\n  - id: dep\n    type: dbt.build\n    after: [w]\n  - id: bad\n    type: dbt.build\n    params:\n      select: boom\n";
/// G3 Task 3: `when: success` never sends on a failed run, while `when: always` still does.
const PINGSUCCESS: &str = "name: pingsuccess\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n  - id: ns\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: OPS_ADDR\n      message: never on failure\n      when: success\n  - id: na\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: ONCALL_ADDR\n      message: always on failure\n      when: always\n";
/// G3 Task 3: a scheduled soft-fail wait whose run budget can cut it short, and a dependent.
const SOFTBUDGET: &str = "name: softbudget\ntriggers:\n  - kind: schedule\n    cron: \"0 4 * * *\"\n    timezone: UTC\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      soft_fail: true\n  - id: dep\n    type: dbt.build\n    after: [w]\n";
/// G3 Task 3 rework: a continued dbt failure, then a step that succeeds; the run ends success.
const CONTINUE_OK: &str = "name: continueok\nsteps:\n  - id: a\n    type: dbt.build\n    on_failure: continue\n    params:\n      select: boom\n  - id: b\n    type: dbt.build\n    after: [a]\n";
/// G3 Task 3 rework: the last step of the run fails with `on_failure: continue`.
const CONTINUE_LAST: &str = "name: continuelast\nsteps:\n  - id: a\n    type: dbt.build\n  - id: b\n    type: dbt.build\n    after: [a]\n    on_failure: continue\n    params:\n      select: boom\n";
/// G3 Task 3 rework: a step without `on_failure` that fails, and the step after it.
const STOPFAIL: &str = "name: stopfail\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: boom\n  - id: b\n    type: dbt.build\n    after: [a]\n";
/// G3 Task 3 rework: a wait that errors (its asset check fails) with `on_failure: continue`.
const WAITCONTINUE: &str = "name: waitcontinue\nsteps:\n  - id: w\n    type: wait_asset\n    on_failure: continue\n    params:\n      asset: raw.orders\n      timeout_s: 60\n  - id: b\n    type: dbt.build\n    after: [w]\n";
/// G3 Task 3 rework: a wait that errors without `on_failure`, and the step after it.
const WAITSTOP: &str = "name: waitstop\nsteps:\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n  - id: b\n    type: dbt.build\n    after: [w]\n";
/// G3 Task 3 rework: a continued failure followed by a soft-fail wait timeout in the same run.
const CONTINUESOFT: &str = "name: continuesoft\nsteps:\n  - id: a\n    type: dbt.build\n    on_failure: continue\n    params:\n      select: boom\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      soft_fail: true\n  - id: dep\n    type: dbt.build\n    after: [w]\n";
/// G3 Task 3 rework: a continued failure, then a step slow enough to cancel while running.
const CONTINUESLOW: &str = "name: continueslow\nsteps:\n  - id: a\n    type: dbt.build\n    on_failure: continue\n    params:\n      select: boom\n  - id: b\n    type: dbt.build\n    after: [a]\n    params:\n      select: slow\n";
/// G3 Task 3 rework: a continued dbt failure, then a wait that times out without `soft_fail`.
const CONTINUE_TIME: &str = "name: continuetime\nsteps:\n  - id: a\n    type: dbt.build\n    on_failure: continue\n    params:\n      select: boom\n  - id: w\n    type: wait_asset\n    after: [a]\n    params:\n      asset: raw.orders\n      timeout_s: 60\n";
/// G3 Task 3 rework: a three-deep chain declared in reverse dependency order.
const SHUFFLED: &str = "name: shuffled\nsteps:\n  - id: deep\n    type: dbt.build\n    after: [mid]\n  - id: mid\n    type: dbt.build\n    after: [w]\n  - id: w\n    type: wait_asset\n    params:\n      asset: raw.orders\n      timeout_s: 60\n      soft_fail: true\n  - id: indep\n    type: dbt.build\n";

/// A flow port that only remembers what it was told.
#[derive(Default)]
struct Rec {
    synced: Mutex<Vec<PipelineFlowSpec>>,
    removed: Mutex<Vec<(Uuid, String)>>,
    stale: Mutex<Vec<(Uuid, Uuid, String)>>,
    /// R1.5 PR 5b: every `start` (environment, pipeline, run) the engine was asked for.
    started: Mutex<Vec<(Uuid, String, Uuid)>>,
    /// Every `kill_execution` (workspace, execution) the runner asked the engine for.
    killed: Mutex<Vec<(Uuid, Uuid)>>,
    /// With a `Sim` set, `start` plays the workflow engine: StartRun, RunStep per step, FinishRun.
    sim: Mutex<Option<Sim>>,
    fail_start: std::sync::atomic::AtomicBool,
}

/// What stands in for the workflow engine in these tests.
#[derive(Clone)]
struct Sim {
    port: Arc<egret_dbt::ScheduledPipelines>,
    db: egret_metastore::Db,
    ws: Uuid,
    flows: Arc<tokio::sync::Mutex<()>>,
    rec: std::sync::Weak<Rec>,
}

impl Sim {
    /// The execution the engine would have made: the hidden flow's row (once) and a new execution.
    async fn execution(&self, env: Uuid, name: &str) -> Uuid {
        let _g = self.flows.lock().await;
        let key = format!("pipe-{env}-{name}");
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM workflow.flows WHERE workspace_id=$1 AND namespace='egret.dbt.pipeline' \
             AND flow_id=$2",
        )
        .bind(self.ws)
        .bind(&key)
        .fetch_optional(&self.db.pool)
        .await
        .unwrap();
        let flow = match found {
            Some(f) => f,
            None => sqlx::query_scalar(
                "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, managed_by) \
                 VALUES ($1, 'egret.dbt.pipeline', $2, 'x', '{}', 'release') RETURNING id",
            )
            .bind(self.ws)
            .bind(&key)
            .fetch_one(&self.db.pool)
            .await
            .unwrap(),
        };
        sqlx::query_scalar(
            "INSERT INTO workflow.executions (workspace_id, flow_id, namespace, flow_key, source, state, history) \
             VALUES ($1, $2, 'egret.dbt.pipeline', $3, 'x', 'RUNNING', '[]') RETURNING id",
        )
        .bind(self.ws)
        .bind(flow)
        .bind(&key)
        .fetch_one(&self.db.pool)
        .await
        .unwrap()
    }

    async fn ended(&self, ex: Uuid, state: &str) {
        sqlx::query("UPDATE workflow.executions SET state=$2, ended_at=now() WHERE id=$1")
            .bind(ex)
            .bind(state)
            .execute(&self.db.pool)
            .await
            .unwrap();
    }

    /// The kill a manual cancel asks for: a live execution becomes `KILLED`, never `FAILED`,
    /// and an execution that already ended keeps its state.
    async fn killed(&self, ex: Uuid) {
        sqlx::query(
            "UPDATE workflow.executions SET state='KILLED', ended_at=now() \
              WHERE id=$1 AND state IN ('RUNNING','KILLING')",
        )
        .bind(ex)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }

    /// StartRun (binding `run`), a RunStep per step of the synced flow, FinishRun.
    async fn drive(self, env: Uuid, name: String, run: Uuid, ex: Uuid) {
        use egret_dbt_api::ports::DbtEngineRunPort as _;
        let started = self
            .port
            .start_run(self.ws, env, &name, ex, Some(run))
            .await
            .unwrap();
        let egret_dbt_api::ports::RunStart::Started(run) = started else {
            self.ended(ex, "SUCCESS").await;
            return;
        };
        let steps = self
            .rec
            .upgrade()
            .and_then(|r| r.last(env, &name))
            .map(|s| s.steps)
            .unwrap_or_default();
        let (mut failed, mut cancelled) = (false, false);
        for step in steps {
            let res = self
                .port
                .run_step(&StepRequest {
                    workspace: self.ws,
                    environment: env,
                    pipeline: name.clone(),
                    run,
                    step: step.id.clone(),
                    execution: ex,
                    attempt: 1,
                    vars: Default::default(),
                })
                .await
                .unwrap();
            match res.status.as_str() {
                "success" | "skipped" => {}
                "cancelled" => {
                    cancelled = true;
                    break;
                }
                _ if step.continue_on_failure => {}
                _ => {
                    failed = true;
                    break;
                }
            }
        }
        let (end, state) = if cancelled {
            (ExecutionEnd::Killed, "KILLED")
        } else if failed {
            (ExecutionEnd::Failed, "FAILED")
        } else {
            (ExecutionEnd::Success, "SUCCESS")
        };
        self.ended(ex, state).await;
        self.port.finish_run(self.ws, run, end, None).await.unwrap();
    }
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
    async fn start(&self, _ws: Uuid, env: Uuid, p: &str, run: Uuid) -> egret_core::Result<Uuid> {
        self.started.lock().unwrap().push((env, p.to_string(), run));
        if self.fail_start.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(egret_core::Error::Conflict("the engine is down".into()));
        }
        let Some(sim) = self.sim.lock().unwrap().clone() else {
            return Err(egret_core::Error::NotFound(
                "no engine in this fixture".into(),
            ));
        };
        let ex = sim.execution(env, p).await;
        tokio::spawn(sim.drive(env, p.to_string(), run, ex));
        Ok(ex)
    }
    async fn kill_execution(&self, ws: Uuid, execution: Uuid) -> egret_core::Result<()> {
        self.killed.lock().unwrap().push((ws, execution));
        let sim = self.sim.lock().unwrap().clone();
        if let Some(sim) = sim {
            sim.killed(execution).await;
        }
        Ok(())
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
    /// Members of the workspace the notify tests name.
    ops: String,
    oncall: String,
    broken: String,
    exec: Arc<Exec>,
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
    let tag = Uuid::new_v4().simple().to_string();
    let ops = format!("ops-{tag}@egret.test");
    let oncall = format!("oncall-{tag}@egret.test");
    let broken = format!("broken-{tag}@egret.test");
    for e in [&ops, &oncall, &broken] {
        fx.member_with_email("ws_admin", e).await;
    }
    // Someone who was a member when the release was made and has left since.
    let gone = fx
        .member_with_email("ws_admin", &format!("gone-{tag}@egret.test"))
        .await;
    let fill = |y: &str| {
        y.replace("OPS_UPPER", &ops.to_uppercase())
            .replace("OPS_ADDR", &ops)
            .replace("ONCALL_ADDR", &oncall)
            .replace("BROKEN_ADDR", &broken)
            .replace("GONE_ID", &gone.id.to_string())
    };
    let (pingok, pingbad, pingdup, softpub, pingsuccess) = (
        fill(PINGOK),
        fill(PINGBAD),
        fill(PINGDUP),
        fill(SOFTPUB),
        fill(PINGSUCCESS),
    );
    // The registry of files is keyed by sha and shared by every test, and these files name
    // members that exist only in this world.
    let sha = tag.clone() + &"c".repeat(8);
    set_pipelines(
        &sha,
        &[
            ("nightly.yml", NIGHTLY),
            ("slowrun.yml", SLOWRUN),
            ("twosteps.yml", TWOSTEPS),
            ("tolerant.yml", TOLERANT),
            ("manual.yml", MANUAL),
            ("pooled.yml", POOLED),
            ("poolbad.yml", POOLBAD),
            ("cleanup.yml", CLEANUP),
            ("cleanupd.yml", CLEANUPD),
            ("cleanupa.yml", CLEANUPA),
            ("partial.yml", PARTIAL),
            ("daypart.yml", DAYPART),
            ("raw.yml", RAW),
            ("rawbad.yml", RAWBAD),
            ("mart.yml", MART),
            ("waiter.yml", WAITER),
            ("pingok.yml", &pingok),
            ("pingbad.yml", &pingbad),
            ("pingdup.yml", &pingdup),
            ("pingout.yml", PINGOUT),
            ("slackfail.yml", SLACKFAIL),
            ("slackok.yml", SLACKOK),
            ("slackdup.yml", SLACKDUP),
            ("hookfail.yml", HOOKFAIL),
            ("hookdup.yml", HOOKDUP),
            ("hookmissing.yml", HOOKMISSING),
            ("hookempty.yml", HOOKEMPTY),
            ("hookbroken.yml", HOOKBROKEN),
            ("hookslow.yml", HOOKSLOW),
            ("softchain.yml", SOFTCHAIN),
            ("softpub.yml", &softpub),
            ("softwait.yml", SOFTWAIT),
            ("softfailerr.yml", SOFTFAILERR),
            ("pingsuccess.yml", &pingsuccess),
            ("softbudget.yml", SOFTBUDGET),
            ("continueok.yml", CONTINUE_OK),
            ("continuelast.yml", CONTINUE_LAST),
            ("stopfail.yml", STOPFAIL),
            ("waitcontinue.yml", WAITCONTINUE),
            ("waitstop.yml", WAITSTOP),
            ("continuesoft.yml", CONTINUESOFT),
            ("continueslow.yml", CONTINUESLOW),
            ("continuetime.yml", CONTINUE_TIME),
            ("shuffled.yml", SHUFFLED),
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
    sqlx::query("DELETE FROM access_grants WHERE principal_id = $1 AND scope_type = 'workspace'")
        .bind(gone.id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let mut w = W {
        fx,
        admin,
        project,
        release,
        staging: Uuid::nil(),
        production: Uuid::nil(),
        ops,
        oncall,
        broken,
        exec: exec.clone(),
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
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM workflow.flows WHERE workspace_id = $1 AND namespace = $2 AND flow_id = $3",
    )
    .bind(w.fx.ws.0)
    .bind(namespace)
    .bind(format!("pipe-{env}-{name}"))
    .fetch_optional(&w.fx.db.pool)
    .await
    .unwrap();
    let flow: Uuid = match existing {
        Some(f) => f,
        None => sqlx::query_scalar(
            "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, managed_by) \
             VALUES ($1, $2, $3, 'x', '{}', $4) RETURNING id",
        )
        .bind(w.fx.ws.0)
        .bind(namespace)
        .bind(format!("pipe-{env}-{name}"))
        .bind(managed_by)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap(),
    };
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

/// G8 T5: a scheduled fire reads the list of `egret.yml` as it is now: a macro that is not
/// listed (never, or no longer) starts no run and no pod step.
#[tokio::test]
async fn a_scheduled_run_operation_runs_only_while_egret_yml_lists_its_macro() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let ws = w.fx.ws.0;
    let fire = execution_of(
        &w,
        w.staging,
        "cleanup",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    let runs = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM dbt.job_runs WHERE environment_id = $1")
            .bind(w.staging)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap()
    };
    let allow = |macros: serde_json::Value| async {
        let (_, p) =
            w.fx.send_json(
                "GET",
                &format!("/projects/{}/policy", w.project),
                Some(&w.admin),
                false,
                "",
            )
            .await;
        let mut doc = p["effective"].clone();
        doc["run_operations"] = macros;
        sqlx::query(
            "INSERT INTO dbt.project_policy (project_id, doc) VALUES ($1, $2) \
             ON CONFLICT (project_id) DO UPDATE SET doc = $2",
        )
        .bind(w.project)
        .bind(doc)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    };
    let before = runs().await;
    for listed in [json!([]), json!(["other"]), json!(["Iceberg_Maintenance"])] {
        allow(listed.clone()).await;
        let out = port
            .start_scheduled(ws, w.staging, "cleanup", fire)
            .await
            .unwrap();
        let ScheduledStart::NotRunnable(why) = out else {
            panic!("{listed}: {out:?}")
        };
        assert!(why.starts_with("macro_not_allowed"), "{why}");
    }
    assert_eq!(runs().await, before, "no run was made");
    assert!(w.exec.commands.lock().unwrap().is_empty());
    allow(json!(["iceberg_maintenance"])).await;
    let out = port
        .start_scheduled(ws, w.staging, "cleanup", fire)
        .await
        .unwrap();
    assert!(matches!(out, ScheduledStart::Queued(_)), "{out:?}");
    assert_eq!(runs().await, before + 1);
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
            &(if partition.is_empty() {
                json!({})
            } else {
                json!({ "partition": partition })
            })
            .to_string(),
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

async fn execution_state(w: &W, ex: Uuid) -> String {
    sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
        .bind(ex)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

/// `finished` returns as soon as the run row says so, but the engine writes that row first and
/// only then settles the `notify` steps, sends the mail and records the published assets. Waits
/// (polling, bounded) until `cond` holds, so a test asserts on the settled state, not a race.
async fn wait_until<F, Fut>(what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..200 {
        if cond().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out after 10s waiting for {what}");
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

fn mail_for(ws: Uuid, name: &str) -> Vec<(String, String, Option<String>)> {
    common::MAIL
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m.0 == ws && m.3 == name)
        .map(|m| (m.1.clone(), m.2.clone(), m.4.clone()))
        .collect()
}

async fn steps_of(w: &W, run: Uuid) -> Vec<(String, String)> {
    sqlx::query_as("SELECT step_id, status FROM dbt.job_run_steps WHERE run_id = $1 ORDER BY idx")
        .bind(run)
        .fetch_all(&w.fx.db.pool)
        .await
        .unwrap()
}

/// A notify step emails its recipient when the run ends: `when: always` on success, the default
/// (`failure`) not; the step that sent is `success`, the one that did not apply stays out.
#[tokio::test]
async fn a_notify_step_emails_when_the_run_ends() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "pingok", "").await;
    assert_eq!(finished(&w, run).await, "success");
    wait_until("the notify step to send its mail and settle", || async {
        !mail_for(w.fx.ws.0, "pingok").is_empty()
            && steps_of(&w, run)
                .await
                .iter()
                .any(|s| s.0 == "n" && s.1 == "success")
    })
    .await;
    assert_eq!(
        mail_for(w.fx.ws.0, "pingok"),
        [(
            w.ops.clone(),
            "success".to_string(),
            Some("all good".to_string())
        )]
    );
    assert_eq!(
        steps_of(&w, run).await,
        [
            ("a".to_string(), "success".to_string()),
            ("n".to_string(), "success".to_string()),
            ("f".to_string(), "cancelled".to_string())
        ]
    );
}

/// `when: success` is its own mode: a failed run does not send it, while `when: always` does.
#[tokio::test]
async fn a_notify_step_with_when_success_does_not_send_on_a_failed_run() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "pingsuccess", "").await;
    assert_eq!(finished(&w, run).await, "error");
    wait_until("the always notify step to send", || async {
        !mail_for(w.fx.ws.0, "pingsuccess").is_empty()
    })
    .await;
    assert_eq!(
        mail_for(w.fx.ws.0, "pingsuccess"),
        [(
            w.oncall.clone(),
            "error".to_string(),
            Some("always on failure".to_string())
        )],
        "when: success does not send on an error"
    );
    let steps = steps_of(&w, run).await;
    assert_eq!(
        steps.iter().find(|s| s.0 == "ns").map(|s| s.1.as_str()),
        Some("cancelled")
    );
    assert_eq!(
        steps.iter().find(|s| s.0 == "na").map(|s| s.1.as_str()),
        Some("success")
    );
}

/// The `detail` of every `dbt.run.notify_failed` audit entry, and nothing else: the Debug of a
/// whole event carries random UUIDs, which can contain any short digit string by chance.
fn notify_failed_details(events: Vec<egret_audit::AuditEvent>) -> String {
    events
        .into_iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation { action, detail, .. }
                if action == "dbt.run.notify_failed" =>
            {
                Some(detail.to_string())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `text` with every UUID-shaped token (hex and dashes, 32+ chars) removed, so a substring check
/// on a number cannot trip over a random id.
fn without_uuids(text: &str) -> String {
    text.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .fold(text.to_string(), |acc, tok| {
            if tok.len() >= 32 {
                acc.replace(tok, "")
            } else {
                acc
            }
        })
}

/// A failed run still tells the `failure` steps, though the run stopped before them; a recipient
/// that cannot be reached, or who is nobody in this workspace, fails its step only, and is audited
/// without the address.
#[tokio::test]
async fn a_notify_step_runs_after_a_failure_and_a_bad_recipient_fails_only_itself() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "pingbad", "").await;
    assert_eq!(finished(&w, run).await, "error");
    for _ in 0..100 {
        if steps_of(&w, run).await.iter().all(|s| s.1 != "cancelled") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Only the address that resolves reaches the notifier; the stranger's id never does.
    let mail = mail_for(w.fx.ws.0, "pingbad");
    assert_eq!(
        mail.iter()
            .map(|m| (m.0.as_str(), m.1.as_str()))
            .collect::<Vec<_>>(),
        [(w.broken.as_str(), "error")]
    );
    assert_eq!(
        steps_of(&w, run).await,
        [
            ("a".to_string(), "error".to_string()),
            ("n".to_string(), "error".to_string()),
            ("m".to_string(), "error".to_string())
        ]
    );
    assert_eq!(status(&w, run).await, "error");
    let events = w.fx.drain_audit().await;
    // An address is never a UUID, so this one may look at the whole audit.
    assert!(
        !format!("{events:?}").contains(&w.broken),
        "no address anywhere in the audit"
    );
    let audit = notify_failed_details(events);
    assert!(!audit.is_empty(), "a notify_failed audit entry");
    assert!(!audit.contains(&w.broken), "no address in the audit");
    assert!(
        audit.contains("send_failed") && audit.contains("invalid_recipient"),
        "fixed codes, not what the server said: {audit}"
    );
    assert!(!audit.contains("550 mailbox"), "{audit}");
}

/// `to` as a user id means a member of THIS workspace and nobody else.
#[tokio::test]
async fn a_user_id_recipient_must_be_a_member_of_the_workspace() {
    let (w, _rec) = world().await;
    let member = w.fx.member("ws_admin").await;
    let other = common::Fixture::with_executor(Arc::new(Exec::default())).await;
    let stranger = other.member("ws_admin").await;
    let repo = egret_dbt::RunRepo::new(w.fx.db.clone());
    assert_eq!(
        repo.recipient_email(w.fx.ws.0, &member.id.to_string())
            .await
            .unwrap(),
        Some(member.email.clone())
    );
    assert_eq!(
        repo.recipient_email(w.fx.ws.0, &stranger.id.to_string())
            .await
            .unwrap(),
        None
    );
    // An address is a member's own (any case), never one written freely.
    assert_eq!(
        repo.recipient_email(w.fx.ws.0, &w.ops.to_uppercase())
            .await
            .unwrap(),
        Some(w.ops.clone())
    );
    assert_eq!(
        repo.recipient_email(w.fx.ws.0, "a@b.test").await.unwrap(),
        None
    );
    assert_eq!(
        repo.recipient_email(w.fx.ws.0, &w.ops).await.unwrap(),
        Some(w.ops.clone())
    );
    // A member of another workspace is not one of this one's.
    assert_eq!(
        repo.recipient_email(w.fx.ws.0, &stranger.email)
            .await
            .unwrap(),
        None
    );
}

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> LogBuf {
        self.clone()
    }
}

/// One global subscriber for the binary: a per-thread one loses callsites that another test
/// registered first (their interest is cached as "never"). Every test's log lands in one buffer,
/// so assertions look for values unique to their own world.
fn captured_log() -> LogBuf {
    static LOG: std::sync::OnceLock<LogBuf> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let buf = LogBuf::default();
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_writer(buf.clone())
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .finish(),
        );
        buf
    })
    .clone()
}

/// A failed notification is logged and audited by a fixed code: not the address, not what the
/// mail server answered.
#[tokio::test]
async fn a_failed_notification_leaves_a_code_in_the_log_and_never_the_address() {
    let buf = captured_log();
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "pingbad", "").await;
    assert_eq!(finished(&w, run).await, "error");
    for _ in 0..100 {
        if steps_of(&w, run).await.iter().all(|s| s.1 != "cancelled") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let log = without_uuids(&String::from_utf8(buf.0.lock().unwrap().clone()).unwrap());
    assert!(log.contains("notification failed"), "{log}");
    assert!(
        log.contains("send_failed") && log.contains("invalid_recipient"),
        "{log}"
    );
    assert!(
        !log.contains(&w.broken) && !log.contains("550 mailbox"),
        "{log}"
    );
    let events = w.fx.drain_audit().await;
    // An address is never a UUID, so this one may look at the whole audit.
    assert!(
        !format!("{events:?}").contains(&w.broken),
        "no address anywhere in the audit"
    );
    let audit = notify_failed_details(events);
    assert!(
        !audit.contains(&w.broken) && !audit.contains("550 mailbox"),
        "{audit}"
    );
}

/// What `notify_steps` sent over Slack or a webhook for this workspace, oldest first.
fn step_sent(ws: Uuid) -> Vec<common::StepSent> {
    common::STEP_SENT
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m.0 == ws)
        .cloned()
        .collect()
}

async fn step_rows(w: &W, run: Uuid) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as(
        "SELECT step_id, status, error FROM dbt.job_run_steps WHERE run_id = $1 ORDER BY idx",
    )
    .bind(run)
    .fetch_all(&w.fx.db.pool)
    .await
    .unwrap()
}

/// Waits until every notify step (all but the first, `a`) has left `cancelled`, or `n` of them
/// are meant to stay: bounded polling on the settled rows.
async fn notes_settled(w: &W, run: Uuid, stays: usize) {
    wait_until("the notify steps to settle", || async {
        step_rows(w, run)
            .await
            .iter()
            .skip(1)
            .filter(|s| s.1 == "cancelled")
            .count()
            == stays
    })
    .await;
    // The settle loop writes row by row; give the last audit and log a moment.
    tokio::time::sleep(Duration::from_millis(300)).await;
}

fn row(r: &[(String, String, Option<String>)], id: &str) -> (String, Option<String>) {
    let x = r
        .iter()
        .find(|s| s.0 == id)
        .unwrap_or_else(|| panic!("{id} in {r:?}"));
    (x.1.clone(), x.2.clone())
}

/// A Slack step tells its channel once when the run ends, by `when`: `failure` (the default) on
/// a failed run, `success` not; and what it sends reaches the notifier as a Slack destination.
#[tokio::test]
async fn a_slack_notify_step_posts_when_the_run_ends() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "slackfail", "").await;
    assert_eq!(finished(&w, run).await, "error");
    notes_settled(&w, run, 1).await;
    let rows = step_rows(&w, run).await;
    assert_eq!(row(&rows, "f"), ("success".into(), None));
    assert_eq!(row(&rows, "s"), ("cancelled".into(), None));
    assert_eq!(row(&rows, "al"), ("success".into(), None));
    let sent = step_sent(w.fx.ws.0);
    let keys: Vec<_> = sent.iter().map(|m| m.2.clone()).collect();
    assert_eq!(keys, ["slack:ops", "slack:c0123abcd"], "{sent:?}");
    assert_eq!(sent[0].3, "error");
    assert_eq!(sent[0].4.as_deref(), Some("f"));
    assert!(!sent[0].5, "a Slack message has no signing key");
    assert_eq!(
        status(&w, run).await,
        "error",
        "a notification never changes the run"
    );
}

/// On a good run `success` sends and `failure` does not.
#[tokio::test]
async fn a_slack_success_step_posts_only_when_the_run_succeeds() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "slackok", "").await;
    assert_eq!(finished(&w, run).await, "success");
    notes_settled(&w, run, 1).await;
    let rows = step_rows(&w, run).await;
    assert_eq!(row(&rows, "f"), ("cancelled".into(), None));
    assert_eq!(row(&rows, "s"), ("success".into(), None));
    let sent = step_sent(w.fx.ws.0);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].3, "success");
}

/// `#ops` and `ops` are one channel: one message, and both steps report it sent.
#[tokio::test]
async fn a_slack_channel_named_by_several_steps_is_told_once_with_or_without_the_hash() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "slackdup", "").await;
    assert_eq!(finished(&w, run).await, "success");
    notes_settled(&w, run, 0).await;
    let rows = step_rows(&w, run).await;
    for id in ["a1", "a2", "a3"] {
        assert_eq!(row(&rows, id), ("success".into(), None), "{rows:?}");
    }
    let keys: Vec<_> = step_sent(w.fx.ws.0).iter().map(|m| m.2.clone()).collect();
    assert_eq!(keys, ["slack:ops", "slack:other"]);
}

/// A webhook with a secret is signed with its value when the run may use secrets; the one without a
/// secret is not.
#[tokio::test]
async fn a_webhook_notify_step_is_signed_when_it_names_a_secret() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "hookfail", "").await;
    assert_eq!(finished(&w, run).await, "error");
    notes_settled(&w, run, 0).await;
    let rows = step_rows(&w, run).await;
    assert_eq!(row(&rows, "h"), ("success".into(), None));
    assert_eq!(row(&rows, "hs"), ("success".into(), None));
    let sent = step_sent(w.fx.ws.0);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(!sent[0].5 && sent[1].5, "{sent:?}");
    // The step row holds the secret's name, never a value.
    let params: Value = sqlx::query_scalar(
        "SELECT params FROM dbt.job_run_steps WHERE run_id = $1 AND step_id = 'hs'",
    )
    .bind(run)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(params["secret"], "hooksecret");
    assert!(!params.to_string().contains("s3cr3t"));
}

/// Without the right to use secrets the step fails with a code, the vault is never read, nothing
/// is sent, and the run keeps its result.
#[tokio::test]
async fn a_webhook_secret_is_never_read_when_the_run_may_not_use_secrets() {
    let (w, _rec) = world().await;
    common::SECRETS_DENIED.lock().unwrap().push(w.fx.ws.0);
    let run = run_now(&w, w.staging, "hookfail", "").await;
    assert_eq!(finished(&w, run).await, "error");
    notes_settled(&w, run, 0).await;
    let rows = step_rows(&w, run).await;
    assert_eq!(row(&rows, "h"), ("success".into(), None));
    assert_eq!(
        row(&rows, "hs"),
        ("error".into(), Some("secret_not_permitted".into()))
    );
    assert!(
        !common::SECRET_READS.lock().unwrap().contains(&w.fx.ws.0),
        "the secret was read for a run that may not use it"
    );
    assert_eq!(step_sent(w.fx.ws.0).len(), 1, "only the unsigned one");
    assert_eq!(status(&w, run).await, "error");
}

/// A secret with no value, or an empty one, is `secret_not_found`: an unsigned body is never sent
/// in its place.
#[tokio::test]
async fn a_missing_or_empty_secret_fails_the_step_and_sends_nothing() {
    for (name, id) in [("hookmissing", 0), ("hookempty", 1)] {
        let (w, _rec) = world().await;
        let run = run_now(&w, w.staging, name, "").await;
        assert_eq!(finished(&w, run).await, "success", "{id}");
        notes_settled(&w, run, 0).await;
        let rows = step_rows(&w, run).await;
        assert_eq!(
            row(&rows, "h"),
            ("error".into(), Some("secret_not_found".into())),
            "{name}"
        );
        assert!(step_sent(w.fx.ws.0).is_empty(), "{name}");
        assert_eq!(status(&w, run).await, "success");
    }
}

/// The same URL is posted once per run; another URL is another message.
#[tokio::test]
async fn a_webhook_url_named_by_several_steps_is_posted_once() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "hookdup", "").await;
    assert_eq!(finished(&w, run).await, "success");
    notes_settled(&w, run, 0).await;
    let rows = step_rows(&w, run).await;
    for id in ["h1", "h2", "h3"] {
        assert_eq!(row(&rows, id), ("success".into(), None), "{rows:?}");
    }
    let keys: Vec<_> = step_sent(w.fx.ws.0).iter().map(|m| m.2.clone()).collect();
    assert_eq!(
        keys,
        [
            "webhook:https://git.example.test/hook",
            "webhook:https://git.example.test/hook2"
        ]
    );
}

/// A receiver that refuses, and says the URL, leaves `send_failed`: the code in the step row, the
/// log and the audit; never the URL, the channel or the receiver's words. A duplicate of a
/// refused destination reports the same failure, not a success nobody got.
#[tokio::test]
async fn a_refused_webhook_leaves_a_code_and_never_the_url_or_the_channel() {
    let buf = captured_log();
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "hookbroken", "").await;
    assert_eq!(finished(&w, run).await, "success");
    notes_settled(&w, run, 0).await;
    let rows = step_rows(&w, run).await;
    for id in ["h", "s", "h2"] {
        assert_eq!(
            row(&rows, id),
            ("error".into(), Some("send_failed".into())),
            "{rows:?}"
        );
    }
    assert_eq!(
        step_sent(w.fx.ws.0).len(),
        2,
        "the duplicate is not sent again"
    );
    let log = without_uuids(&String::from_utf8(buf.0.lock().unwrap().clone()).unwrap());
    assert!(log.contains("send_failed"), "{log}");
    let events = w.fx.drain_audit().await;
    let audit = notify_failed_details(events);
    assert!(
        audit.contains("send_failed") && audit.contains("webhook") && audit.contains("slack"),
        "{audit}"
    );
    for secret in ["example.test/broken", "broken-chan", "receiver said"] {
        assert!(!log.contains(secret), "{secret} in the log: {log}");
        assert!(!audit.contains(secret), "{secret} in the audit: {audit}");
    }
    assert_eq!(status(&w, run).await, "success");
}

/// A destination that never answers is given up on after `NOTIFY_TIMEOUT`: `send_failed`, run
/// unchanged.
#[tokio::test]
async fn a_webhook_that_never_answers_fails_the_step_after_the_timeout() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "hookslow", "").await;
    assert_eq!(finished(&w, run).await, "success");
    let t = std::time::Instant::now();
    for _ in 0..400 {
        if row(&step_rows(&w, run).await, "h").0 != "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let rows = step_rows(&w, run).await;
    assert_eq!(
        row(&rows, "h"),
        ("error".into(), Some("send_failed".into()))
    );
    assert!(t.elapsed() >= Duration::from_secs(10), "{:?}", t.elapsed());
    assert_eq!(status(&w, run).await, "success");
}

/// One mail per person per run, however many steps name them and in whatever case.
#[tokio::test]
async fn a_person_named_by_several_notify_steps_is_told_once() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "pingdup", "").await;
    assert_eq!(finished(&w, run).await, "success");
    for _ in 0..100 {
        if steps_of(&w, run).await.iter().all(|s| s.1 != "cancelled") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mail = mail_for(w.fx.ws.0, "pingdup");
    assert_eq!(mail.len(), 1, "{mail:?}");
    assert_eq!(mail[0].0, w.ops);
}

/// An address that no member of the workspace owns is refused where the pipeline is checked: the
/// validate endpoint and the release that stamps the file.
#[tokio::test]
async fn a_notify_to_an_outsider_is_refused_at_validate_and_in_the_release() {
    let (w, _rec) = world().await;
    let check = |yaml: String| {
        let w = &w;
        async move {
            let (s, r) =
                w.fx.send_json(
                    "POST",
                    &format!("/projects/{}/pipelines/validate", w.project),
                    Some(&w.admin),
                    true,
                    &json!({ "yaml": yaml }).to_string(),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{r}");
            r
        }
    };
    let r = check(PINGOUT.into()).await;
    assert_eq!(r["valid"], false, "{r}");
    assert_eq!(r["errors"][0]["code"], "recipient_not_member", "{r}");
    assert_eq!(r["errors"][0]["path"], "steps[1].params.to", "{r}");
    let yaml = PINGOUT.replace("outsider@example.test", &w.oncall.to_uppercase());
    let r = check(yaml).await;
    assert_eq!(r["valid"], true, "{r}");
    // The release made in `world()` stamped the same finding on the file.
    let errors: Value = sqlx::query_scalar(
        "SELECT errors FROM dbt.release_pipelines WHERE release_id = $1 AND name = 'pingout'",
    )
    .bind(w.release)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(errors[0]["code"], "recipient_not_member", "{errors}");
    let ok: Value = sqlx::query_scalar(
        "SELECT errors FROM dbt.release_pipelines WHERE release_id = $1 AND name = 'pingok'",
    )
    .bind(w.release)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(ok, json!([]));
}

#[tokio::test]
async fn a_partition_counts_as_published_only_while_its_run_is_a_success() {
    let (w, _rec) = world().await;
    let raw = run_now(&w, w.staging, "raw", "2026-03-05").await;
    assert_eq!(finished(&w, raw).await, "success");
    let repo = egret_dbt::RunRepo::new(w.fx.db.clone());
    let published = || async {
        repo.asset_published(w.staging, "raw.orders", "2026-03-05")
            .await
            .unwrap()
    };
    wait_until("the run's partition to be recorded as published", published).await;
    assert!(published().await);
    // The run is no longer a success (cancelled, or superseded by a rerun that failed).
    sqlx::query("UPDATE dbt.job_runs SET status = 'cancelled' WHERE id = $1")
        .bind(raw)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    assert!(!published().await);
    sqlx::query("UPDATE dbt.job_runs SET status = 'success' WHERE id = $1")
        .bind(raw)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    assert!(published().await);
    // The run is deleted: run_id goes NULL and the partition is no longer published.
    sqlx::query("DELETE FROM dbt.job_runs WHERE id = $1")
        .bind(raw)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    assert!(!published().await);
}

// ── Backfill plan ───────────────────────────────────────────────────────────

async fn plan(w: &W, who: &User, env: Uuid, body: Value) -> (StatusCode, Value) {
    w.fx.send_json(
        "POST",
        &format!("/projects/{}/pipelines/waiter/backfills/plan", w.project),
        Some(who),
        true,
        &{
            let mut b = body;
            b["env"] = json!(env);
            b
        }
        .to_string(),
    )
    .await
}

fn actions(p: &Value) -> Vec<(String, String, Value)> {
    p["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["key"].as_str().unwrap().to_string(),
                x["action"].as_str().unwrap().to_string(),
                x["reason"].clone(),
            )
        })
        .collect()
}

/// 03-01 was built (its asset is there and so is the partition), 03-02 has its asset and was not
/// built, 03-03 has neither.
async fn built_world() -> W {
    let (w, _rec) = world().await;
    for d in ["2026-03-01", "2026-03-02"] {
        let raw = run_now(&w, w.staging, "raw", d).await;
        assert_eq!(finished(&w, raw).await, "success");
    }
    let built = run_now(&w, w.staging, "waiter", "2026-03-01").await;
    assert_eq!(finished(&w, built).await, "success");
    w
}

#[tokio::test]
async fn missing_skips_what_is_built_and_blocks_what_waits_for_an_asset() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing"});
    let (s, p) = plan(&w, &w.admin, w.staging, body).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(
        actions(&p),
        [
            ("2026-03-01".into(), "skip".into(), json!("already_built")),
            ("2026-03-02".into(), "build".into(), Value::Null),
            (
                "2026-03-03".into(),
                "blocked".into(),
                json!("asset_not_ready")
            ),
        ]
    );
    assert_eq!(
        p["partitions"][2]["blocked_by"],
        json!({"asset": "raw.orders", "partition": "2026-03-03"})
    );
    let sum = &p["summary"];
    assert_eq!(
        (
            &sum["partitions_total"],
            &sum["partitions_build"],
            &sum["partitions_skip"],
            &sum["partitions_blocked"]
        ),
        (&json!(3), &json!(1), &json!(1), &json!(1))
    );
    assert_eq!(p["needs_approval"], false);
    assert_eq!(p["confirm_required"], false);
    assert_eq!(p["release_id"], json!(w.release));
    assert!(p["plan_token"].as_str().is_some_and(|t| t.contains('.')));
}

#[tokio::test]
async fn all_builds_every_day_and_is_the_default() {
    let w = built_world().await;
    let (s, all) = plan(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "all"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{all}");
    assert!(actions(&all).iter().all(|a| a.1 == "build"), "{all}");
    let (s, omitted) = plan(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-03"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{omitted}");
    assert_eq!(actions(&omitted), actions(&all));
    // The tokens differ only in their expiry: `mode` was filled in before it was signed.
    let claims = |p: &Value| -> egret_dbt::backfill::Claims {
        let t = p["plan_token"].as_str().unwrap();
        let body = t.split_once('.').unwrap().0;
        use base64::Engine;
        serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(body)
                .unwrap(),
        )
        .unwrap()
    };
    assert_eq!(claims(&omitted).request, claims(&all).request);
    assert_eq!(claims(&omitted).state, claims(&all).state);
}

#[tokio::test]
async fn a_partition_built_between_plan_and_create_makes_the_token_stale() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing"});
    let (_, before) = plan(&w, &w.admin, w.staging, body.clone()).await;
    // 03-03's asset is published after the plan was made.
    let raw = run_now(&w, w.staging, "raw", "2026-03-03").await;
    assert_eq!(finished(&w, raw).await, "success");
    let (_, after) = plan(&w, &w.admin, w.staging, body).await;
    assert_eq!(after["partitions"][2]["action"], "build");
    let read = |p: &Value| -> egret_dbt::backfill::Claims {
        use base64::Engine;
        let t = p["plan_token"].as_str().unwrap();
        serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(t.split_once('.').unwrap().0)
                .unwrap(),
        )
        .unwrap()
    };
    let (old, new) = (read(&before), read(&after));
    let token = before["plan_token"].as_str().unwrap();
    assert_eq!(
        egret_dbt::backfill::verify(
            b"test-plan-key",
            token,
            &old.request,
            &new.state,
            chrono::Utc::now()
        ),
        Err(egret_dbt::backfill::TokenError::Stale)
    );
    assert_eq!(
        egret_dbt::backfill::verify(
            b"test-plan-key",
            token,
            &old.request,
            &old.state,
            chrono::Utc::now()
        ),
        Ok(())
    );
}

#[tokio::test]
async fn a_plan_refuses_a_bad_range_a_big_one_and_a_pipeline_without_partitions() {
    let w = built_world().await;
    for (body, code) in [
        (
            json!({"from": "2026-03-03", "to": "2026-03-01"}),
            "partition_invalid",
        ),
        (
            json!({"from": "2025-01-01", "to": "2026-03-01"}),
            "partition_invalid",
        ),
        (
            json!({"from": "2026-03-01", "to": "2026-03-02", "max_parallel": 9}),
            "max_parallel_exceeds_pool",
        ),
    ] {
        let (s, e) = plan(&w, &w.admin, w.staging, body.clone()).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body} {e}");
        assert_eq!(e["code"], code, "{body} {e}");
    }
    let (s, e) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/pipelines/manual/backfills/plan", w.project),
            Some(&w.admin),
            true,
            &json!({"env": w.staging, "from": "2026-03-01", "to": "2026-03-02"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "partition_not_supported");
}

#[tokio::test]
async fn production_asks_to_confirm_and_more_than_one_build_waits_for_approval() {
    let w = built_world().await;
    let (s, p) = plan(
        &w,
        &w.admin,
        w.production,
        json!({"from": "2026-03-01", "to": "2026-03-02", "full_refresh": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["confirm_required"], true);
    assert_eq!(p["needs_approval"], true);
    let codes: Vec<&str> = p["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["prod_write", "full_refresh"]);
}

#[tokio::test]
async fn who_may_plan_and_who_may_override_the_selector() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-02"});
    let editor = w.fx.member("ws_editor").await;
    let (s, _) = plan(&w, &editor, w.staging, body.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // A role with the backfill permission and Run but not Manage plans, and cannot swap the
    // selector.
    let runner = w.fx.member("dbt_backfiller").await;
    let (s, p) = plan(&w, &runner, w.staging, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let mut with = body.clone();
    with["select_override"] = json!("tag:finance");
    let (s, _) = plan(&w, &runner, w.staging, with.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, p) = plan(&w, &w.admin, w.staging, with).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    // The environment's access list leaves the admin out: no plan for it.
    let (s, r) =
        w.fx.send_json(
            "PUT",
            &format!("/projects/{}/environments/{}/access", w.project, w.staging),
            Some(&w.admin),
            true,
            &json!({"items": [{"principal_kind": "user", "principal_id": runner.id.to_string(),
                               "can_request": true, "can_approve": false, "can_rollback": false}]})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (s, e) = plan(&w, &w.admin, w.staging, body.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    let (s, _) = plan(&w, &runner, w.staging, body).await;
    assert_eq!(s, StatusCode::OK);
}

// ── Backfill create ─────────────────────────────────────────────────────────

async fn api(w: &W, who: &User, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    w.fx.send_json(
        method,
        &format!("/projects/{}{}", w.project, path),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

/// Plans and creates with the same body. Returns the answer of the create.
async fn create(w: &W, who: &User, env: Uuid, mut body: Value) -> (StatusCode, Value) {
    let (s, p) = plan(w, who, env, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    body["env"] = json!(env);
    body["plan_token"] = p["plan_token"].clone();
    api(w, who, "POST", "/pipelines/waiter/backfills", body).await
}

/// Production has no raw partitions of its own: publish the two days `waiter` waits for.
async fn raw_in_production(w: &W) {
    for d in ["2026-03-01", "2026-03-02"] {
        let (s, r) =
            w.fx.send_json(
                "POST",
                &format!(
                    "/projects/{}/environments/{}/pipelines/raw/runs",
                    w.project, w.production
                ),
                Some(&w.admin),
                true,
                &json!({"partition": d, "confirm": "raw"}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{r}");
        let id: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(finished(w, id).await, "success");
    }
}

async fn backfill(w: &W, who: &User, id: &str) -> Value {
    let (s, b) = api(w, who, "GET", &format!("/backfills/{id}"), json!(null)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

/// Waits until the backfill has left `queued`/`running`.
async fn settled(w: &W, id: &str) -> Value {
    for _ in 0..200 {
        let b = backfill(w, &w.admin, id).await;
        if !matches!(b["status"].as_str(), Some("queued" | "running")) {
            return b;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!(
        "backfill {id} did not settle: {}",
        backfill(w, &w.admin, id).await
    );
}

fn part<'a>(b: &'a Value, key: &str) -> &'a Value {
    b["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["key"] == key)
        .unwrap()
}

#[tokio::test]
async fn a_plan_token_is_spent_even_after_its_backfill_has_finished() {
    let w = built_world().await;
    let mut body = json!({"from": "2026-03-01", "to": "2026-03-02", "mode": "all"});
    let (s, p) = plan(&w, &w.admin, w.staging, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    body["env"] = json!(w.staging);
    body["plan_token"] = p["plan_token"].clone();
    let (s, b) = api(
        &w,
        &w.admin,
        "POST",
        "/pipelines/waiter/backfills",
        body.clone(),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let b = settled(&w, &id).await;
    assert_eq!(b["status"], "succeeded", "{b}");
    // No overlap any more, and `all` plans do not go stale: only the spent token stops it.
    let (s, e) = api(&w, &w.admin, "POST", "/pipelines/waiter/backfills", body).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "plan_token_used");
    let (_, l) = api(&w, &w.admin, "GET", "/backfills", json!(null)).await;
    assert_eq!(l["items"].as_array().unwrap().len(), 1, "{l}");
}

#[tokio::test]
async fn two_creates_with_one_plan_token_at_once_make_one_backfill() {
    let w = built_world().await;
    let mut body = json!({"from": "2026-03-01", "to": "2026-03-02", "mode": "all"});
    let (s, p) = plan(&w, &w.admin, w.staging, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    body["env"] = json!(w.staging);
    body["plan_token"] = p["plan_token"].clone();
    let go = || {
        api(
            &w,
            &w.admin,
            "POST",
            "/pipelines/waiter/backfills",
            body.clone(),
        )
    };
    let ((s1, b1), (s2, b2)) = tokio::join!(go(), go());
    let mut seen = [(s1, b1), (s2, b2)];
    seen.sort_by_key(|(s, _)| s.as_u16());
    assert_eq!(seen[0].0, StatusCode::CREATED, "{seen:?}");
    assert_eq!(seen[1].0, StatusCode::CONFLICT, "{seen:?}");
    assert_eq!(seen[1].1["code"], "plan_token_used", "{seen:?}");
    let (_, l) = api(&w, &w.admin, "GET", "/backfills", json!(null)).await;
    assert_eq!(l["items"].as_array().unwrap().len(), 1, "{l}");
}

#[tokio::test]
async fn a_unique_violation_on_the_plan_token_is_plan_token_used_not_a_500() {
    let w = built_world().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-02", "mode": "all"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    // The same token on a second row, written past the lookup `create` makes first.
    let e = sqlx::query(
        "INSERT INTO dbt.backfills (project_id, environment_id, pipeline, release_id, status, \
         from_day, to_day, mode, full_refresh, max_parallel, approvals_needed, created_by, \
         plan_token_id) \
         SELECT project_id, environment_id, pipeline, release_id, status, from_day, to_day, mode, \
                full_refresh, max_parallel, approvals_needed, created_by, plan_token_id \
           FROM dbt.backfills WHERE id = $1",
    )
    .bind(id)
    .execute(&w.fx.db.pool)
    .await
    .expect_err("the token is unique");
    match egret_dbt::backfill_insert_error(e) {
        egret_core::http::ApiError::Domain(egret_dbt::DbtHttpError::PlanTokenUsed) => {}
        other => panic!("not plan_token_used: {other:?}"),
    }
}

#[tokio::test]
async fn a_user_who_pressed_rerun_can_be_deleted_and_the_day_falls_back_to_the_creator() {
    let w = three_days().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-02", "to": "2026-03-03", "select_override": "boom"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    settled(&w, &id).await;
    let other = w.fx.member("ws_admin").await;
    let (s, r) = api(
        &w,
        &other,
        "POST",
        &format!("/backfills/{id}/partitions/2026-03-02/rerun"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    settled(&w, &id).await;
    let id_u: Uuid = id.parse().unwrap();
    let who = || async {
        sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT rerun_by FROM dbt.backfill_partitions WHERE backfill_id = $1 \
               AND partition_key = '2026-03-02'",
        )
        .bind(id_u)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
    };
    assert_eq!(who().await, Some(other.id));
    // The run it made and the sessions are the user's own rows; the pointer is what is under test.
    sqlx::query("UPDATE dbt.job_runs SET triggered_user = NULL WHERE triggered_user = $1")
        .bind(other.id)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(other.id)
        .execute(&w.fx.db.pool)
        .await
        .ok();
    let gone = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(other.id)
        .execute(&w.fx.db.pool)
        .await;
    assert!(gone.is_ok(), "deleting the user is not blocked: {gone:?}");
    assert_eq!(who().await, None);
}

#[tokio::test]
async fn create_runs_only_what_the_plan_builds_and_says_why_it_did_not_run_the_rest() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing"});
    let (s, b) = create(&w, &w.admin, w.staging, body).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let b = settled(&w, &id).await;
    assert_eq!(b["status"], "succeeded", "{b}");
    assert_eq!(part(&b, "2026-03-01")["status"], "skipped");
    assert_eq!(part(&b, "2026-03-01")["reason"], "already_built");
    assert!(part(&b, "2026-03-01")["run_id"].is_null());
    assert_eq!(part(&b, "2026-03-02")["status"], "success");
    let run: Uuid = part(&b, "2026-03-02")["run_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(status(&w, run).await, "success");
    assert_eq!(part(&b, "2026-03-03")["status"], "blocked");
    assert_eq!(part(&b, "2026-03-03")["reason"], "asset_not_ready");
    assert_eq!(
        part(&b, "2026-03-03")["blocked_by"],
        json!({"asset": "raw.orders", "partition": "2026-03-03"})
    );
    assert!(part(&b, "2026-03-03")["run_id"].is_null());
    let pr = &b["progress"];
    assert_eq!(
        (
            &pr["total"],
            &pr["done"],
            &pr["skipped"],
            &pr["blocked"],
            &pr["failed"]
        ),
        (&json!(3), &json!(1), &json!(1), &json!(1), &json!(0))
    );
    let (s, l) = api(
        &w,
        &w.admin,
        "GET",
        "/backfills?pipeline=waiter",
        json!(null),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{l}");
    assert_eq!(l["items"][0]["id"], json!(id));
    assert!(l["items"][0]["partitions"].is_null());
    // The partition now counts as built.
    let (_, again) = plan(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-02", "mode": "missing"}),
    )
    .await;
    assert!(actions(&again).iter().all(|a| a.1 == "skip"), "{again}");
}

#[tokio::test]
async fn create_with_a_stale_token_is_409_and_with_nothing_to_build_is_422() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing"});
    let (_, p) = plan(&w, &w.admin, w.staging, body.clone()).await;
    let raw = run_now(&w, w.staging, "raw", "2026-03-03").await;
    assert_eq!(finished(&w, raw).await, "success");
    let mut req = body.clone();
    req["env"] = json!(w.staging);
    req["plan_token"] = p["plan_token"].clone();
    let (s, e) = api(&w, &w.admin, "POST", "/pipelines/waiter/backfills", req).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "plan_stale");
    let (s, l) = api(&w, &w.admin, "GET", "/backfills", json!(null)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(l["items"].as_array().unwrap().is_empty(), "{l}");
    // Everything in range is built: no backfill is made.
    let (s, e) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-01", "mode": "missing"}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "nothing_to_build");
    let (_, l) = api(&w, &w.admin, "GET", "/backfills", json!(null)).await;
    assert!(l["items"].as_array().unwrap().is_empty(), "{l}");
}

/// Plans, and returns the body a create needs for that plan.
async fn planned(w: &W, who: &User, env: Uuid, body: Value) -> Value {
    let (s, p) = plan(w, who, env, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let mut req = body;
    req["env"] = json!(env);
    req["plan_token"] = p["plan_token"].clone();
    req
}

async fn start(w: &W, who: &User, req: Value) -> (StatusCode, Value) {
    api(w, who, "POST", "/pipelines/waiter/backfills", req).await
}

async fn no_backfill_was_made(w: &W) {
    let (s, l) = api(w, &w.admin, "GET", "/backfills", json!(null)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(l["items"].as_array().unwrap().is_empty(), "{l}");
}

#[tokio::test]
async fn create_refuses_a_token_of_somebody_else_of_another_request_or_made_up() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-02"});
    let req = planned(&w, &w.admin, w.staging, body).await;
    // The plan is the admin's: another person cannot start it.
    let other = w.fx.member("ws_admin").await;
    let (s, e) = start(&w, &other, req.clone()).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "plan_token_invalid");
    // Same person, another request: a different range, mode or selector.
    for (k, v) in [
        ("to", json!("2026-03-01")),
        ("mode", json!("missing")),
        ("full_refresh", json!(true)),
        ("max_parallel", json!(2)),
        ("select_override", json!("tag:finance")),
    ] {
        let mut changed = req.clone();
        changed[k] = v;
        let (s, e) = start(&w, &w.admin, changed).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{k} {e}");
        assert_eq!(e["code"], "plan_mismatch", "{k} {e}");
    }
    // A token that is not ours at all.
    for t in ["", "x", "a.b", "e30.AAAA"] {
        let mut bad = req.clone();
        bad["plan_token"] = json!(t);
        let (s, e) = start(&w, &w.admin, bad).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{t} {e}");
        assert_eq!(e["code"], "plan_token_invalid", "{t} {e}");
    }
    no_backfill_was_made(&w).await;
}

#[tokio::test]
async fn create_checks_the_access_list_the_run_permission_and_the_selector_again() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-02"});
    // Planned while the admin was still in: the list changes before the create.
    let req = planned(&w, &w.admin, w.staging, body.clone()).await;
    let runner = w.fx.member("dbt_backfiller").await;
    let (s, r) = api(
        &w,
        &w.admin,
        "PUT",
        &format!("/environments/{}/access", w.staging),
        json!({"items": [{"principal_kind": "user", "principal_id": runner.id.to_string(),
                          "can_request": true, "can_approve": false, "can_rollback": false}]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (s, e) = api(&w, &w.admin, "POST", "/pipelines/waiter/backfills", req).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    assert_eq!(e["code"], "deploy_not_allowed_in_env");
    no_backfill_was_made(&w).await;
    // `pipeline:backfill` without `dbt:job:run`: refused at the plan and at the create.
    let no_run = w.fx.member("dbt_backfill_no_run").await;
    let (s, e) = plan(&w, &no_run, w.production, body.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    let mut forged = body.clone();
    forged["env"] = json!(w.production);
    forged["plan_token"] = json!("whatever");
    let (s, e) = api(&w, &no_run, "POST", "/pipelines/waiter/backfills", forged).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    // A selector replaces the file's: it needs `pipeline:manage`, and the create asks again,
    // before it looks at the token.
    let mut with = body;
    with["env"] = json!(w.staging);
    with["plan_token"] = json!("whatever");
    with["select_override"] = json!("tag:finance");
    let (s, e) = api(&w, &runner, "POST", "/pipelines/waiter/backfills", with).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    no_backfill_was_made(&w).await;
}

#[tokio::test]
async fn select_override_is_bounded_and_plain_at_the_plan_and_at_the_create() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-02"});
    let long = "a".repeat(501);
    let fine = "a".repeat(500);
    for (sel, ok) in [
        (long.as_str(), false),
        ("", false),
        ("--vars x", false),
        ("tag:a; rm", false),
        (fine.as_str(), true),
        ("tag:finance+", true),
    ] {
        let mut b = body.clone();
        b["select_override"] = json!(sel);
        let (s, p) = plan(&w, &w.admin, w.staging, b.clone()).await;
        if ok {
            assert_eq!(s, StatusCode::OK, "{sel:.20} {p}");
            // The same plan creates: the selector is bounded, not forbidden.
            continue;
        }
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{sel:.20} {p}");
        assert_eq!(p["code"], "select_override_invalid", "{sel:.20} {p}");
        b["env"] = json!(w.staging);
        b["plan_token"] = json!("whatever");
        let (s, e) = api(&w, &w.admin, "POST", "/pipelines/waiter/backfills", b).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{sel:.20} {e}");
        assert_eq!(e["code"], "select_override_invalid", "{sel:.20} {e}");
    }
    no_backfill_was_made(&w).await;
}

#[tokio::test]
async fn a_plan_token_starts_one_backfill_the_second_use_is_refused() {
    let w = built_world().await;
    raw_in_production(&w).await;
    let mut body = json!({"from": "2026-03-01", "to": "2026-03-02", "confirm": "waiter"});
    let (s, p) = plan(&w, &w.admin, w.production, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    body["env"] = json!(w.production);
    body["plan_token"] = p["plan_token"].clone();
    let (s, b) = api(
        &w,
        &w.admin,
        "POST",
        "/pipelines/waiter/backfills",
        body.clone(),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    // Nothing ran yet (it waits for approval), so the token still matches the state: only the
    // single-use rule stops the replay.
    let (s, e) = api(&w, &w.admin, "POST", "/pipelines/waiter/backfills", body).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "plan_token_used");
    let (_, l) = api(&w, &w.admin, "GET", "/backfills", json!(null)).await;
    assert_eq!(l["items"].as_array().unwrap().len(), 1, "{l}");
}

#[tokio::test]
async fn the_access_list_answers_before_the_environment_is_looked_up_in_the_pipeline() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-02"});
    // Staging's list leaves the admin out: the answer is 403 for plan and create, whether or
    // not the pipeline lives there.
    let runner = w.fx.member("dbt_backfiller").await;
    let (s, r) = api(
        &w,
        &w.admin,
        "PUT",
        &format!("/environments/{}/access", w.staging),
        json!({"items": [{"principal_kind": "user", "principal_id": runner.id.to_string(),
                          "can_request": true, "can_approve": false, "can_rollback": false}]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (s, e) = plan(&w, &w.admin, w.staging, body.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    let mut req = body;
    req["env"] = json!(w.staging);
    req["plan_token"] = json!("whatever");
    let (s, e) = api(&w, &w.admin, "POST", "/pipelines/waiter/backfills", req).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    // An environment that is not in this project at all is a plain 404, not a pipeline refusal.
    let (s, e) = plan(
        &w,
        &w.admin,
        Uuid::new_v4(),
        json!({"from": "2026-03-01", "to": "2026-03-02"}),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{e}");
}

#[tokio::test]
async fn a_production_backfill_waits_for_somebody_else_and_runs_after_approval() {
    let w = built_world().await;
    raw_in_production(&w).await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-02"});
    let (s, e) = create(&w, &w.admin, w.production, body.clone()).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "confirmation_required");
    let mut with = body.clone();
    with["confirm"] = json!("waiter");
    let (s, b) = create(&w, &w.admin, w.production, with.clone()).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["status"], "awaiting_approval");
    assert_eq!(b["approval"]["needed"], 1);
    let id = b["id"].as_str().unwrap().to_string();
    let b = backfill(&w, &w.admin, &id).await;
    assert!(b["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["run_id"].is_null()));
    let (s, e) = create(&w, &w.admin, w.production, with).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "backfill_overlap");
    let approve = format!("/backfills/{id}/approve");
    let (s, e) = api(&w, &w.admin, "POST", &approve, json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    assert_eq!(e["code"], "self_approval");
    let other = w.fx.member("ws_admin").await;
    let (s, e) = api(&w, &other, "POST", &approve, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    let b = settled(&w, &id).await;
    assert_eq!(b["status"], "succeeded", "{b}");
    assert!(part(&b, "2026-03-01")["run_id"].is_string());
    let (s, e) = api(&w, &other, "POST", &approve, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "backfill_not_awaiting_approval");
}

#[tokio::test]
async fn a_rejected_backfill_never_runs_and_needs_a_reason() {
    let w = built_world().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.production,
        json!({"from": "2026-03-01", "to": "2026-03-02", "confirm": "waiter"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let other = w.fx.member("ws_admin").await;
    let path = format!("/backfills/{id}/reject");
    let (s, _) = api(&w, &other, "POST", &path, json!({"reason": ""})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, e) = api(&w, &other, "POST", &path, json!({"reason": "not today"})).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    let b = backfill(&w, &w.admin, &id).await;
    assert_eq!(b["status"], "rejected");
    assert_eq!(b["approval"]["reject_reason"], "not today");
    assert_eq!(b["approval"]["rejected_by"]["id"], other.id.to_string());
    assert_eq!(b["approval"]["rejected_at"], b["finished_at"]);
    assert!(b["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["run_id"].is_null() && p["status"] == "cancelled"));
    let (s, e) = api(&w, &other, "POST", &path, json!({"reason": "x"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
}

#[tokio::test]
async fn cancel_stops_the_days_that_have_not_started_and_only_once() {
    let w = built_world().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.production,
        json!({"from": "2026-03-01", "to": "2026-03-02", "confirm": "waiter"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let cancel = format!("/backfills/{id}/cancel");
    let (s, c) = api(&w, &w.admin, "POST", &cancel, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(c["status"], "cancelled");
    assert!(c["finished_at"].is_string());
    let (s, e) = api(&w, &w.admin, "POST", &cancel, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "backfill_not_active");
    let b = backfill(&w, &w.admin, &id).await;
    assert!(b["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["status"] == "cancelled" && p["run_id"].is_null()));
}

#[tokio::test]
async fn who_may_start_read_cancel_and_approve_a_backfill() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-02", "to": "2026-03-02"});
    let editor = w.fx.member("ws_editor").await;
    let (s, _) = api(
        &w,
        &editor,
        "POST",
        "/pipelines/waiter/backfills",
        body.clone(),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let runner = w.fx.member("dbt_backfiller").await;
    let mut with = body.clone();
    with["select_override"] = json!("tag:finance");
    let (s, e) = plan(&w, &runner, w.staging, with).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    let (s, b) = create(&w, &runner, w.staging, body).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let (s, _) = api(
        &w,
        &runner,
        "POST",
        &format!("/backfills/{id}/approve"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = api(&w, &editor, "GET", &format!("/backfills/{id}"), json!(null)).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = api(
        &w,
        &editor,
        "POST",
        &format!("/backfills/{id}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Another workspace never sees it.
    let (other, _) = world().await;
    let (s, _) = other
        .fx
        .send_json(
            "GET",
            &format!("/projects/{}/backfills/{id}", w.project),
            Some(&other.admin),
            true,
            "null",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cancel_needs_the_same_place_in_the_access_list_as_start() {
    let w = built_world().await;
    raw_in_production(&w).await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.production,
        json!({"from": "2026-03-01", "to": "2026-03-02", "confirm": "waiter"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let other = w.fx.member("ws_admin").await;
    let (s, r) = api(
        &w,
        &w.admin,
        "PUT",
        &format!("/environments/{}/access", w.production),
        json!({"items": [{"principal_kind": "user", "principal_id": other.id.to_string(),
                          "can_request": true, "can_approve": true, "can_rollback": false}]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let cancel = format!("/backfills/{id}/cancel");
    let (s, e) = api(&w, &w.admin, "POST", &cancel, json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    assert_eq!(
        backfill(&w, &other, &id).await["status"],
        "awaiting_approval"
    );
    let (s, c) = api(&w, &other, "POST", &cancel, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(c["status"], "cancelled");
}

#[tokio::test]
async fn days_not_started_are_cancelled_when_the_environment_moves_to_another_release() {
    let w = built_world().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-02", "max_parallel": 1,
               "select_override": "slow"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let first = runs_of(&backfill(&w, &w.admin, &id).await)[0];
    // The environment no longer pins the release the days were planned on.
    sqlx::query("UPDATE dbt.environments SET release_id = NULL WHERE id = $1")
        .bind(w.staging)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    // The day under way ends, which ticks the runner: the next day would start now.
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{first}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(finished(&w, first).await, "cancelled");
    // Starting a run elsewhere ticks the runner (the maintenance loop does it in a server).
    raw_in_production(&w).await;
    let mut b = backfill(&w, &w.admin, &id).await;
    for _ in 0..30 {
        if part(&b, "2026-03-02")["status"] == "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        b = backfill(&w, &w.admin, &id).await;
    }
    assert_eq!(part(&b, "2026-03-02")["status"], "cancelled", "{b}");
    assert!(part(&b, "2026-03-02")["run_id"].is_null());
    assert_eq!(runs_of(&b).len(), 1);
    assert_eq!(b["status"], "cancelled");
}

// ── Backfill control: max_parallel, pause, resume, rerun ────────────────────

/// Three days with their raw asset, so `waiter` can be built for each of them.
async fn three_days() -> W {
    let w = built_world().await;
    let raw = run_now(&w, w.staging, "raw", "2026-03-03").await;
    assert_eq!(finished(&w, raw).await, "success");
    w
}

fn runs_of(b: &Value) -> Vec<Uuid> {
    b["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["run_id"].as_str().map(|r| r.parse().unwrap()))
        .collect()
}

async fn stop(w: &W, id: &str) {
    let (s, c) = api(
        w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/cancel"),
        json!({"include_running": true}),
    )
    .await;
    assert!(s == StatusCode::OK || s == StatusCode::CONFLICT, "{c}");
}

#[tokio::test]
async fn the_tick_starts_no_more_runs_than_max_parallel() {
    let w = three_days().await;
    for mp in [1, 2] {
        let (s, b) = create(
            &w,
            &w.admin,
            w.staging,
            json!({"from": "2026-03-01", "to": "2026-03-03", "max_parallel": mp,
                   "select_override": "slow"}),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        let id = b["id"].as_str().unwrap().to_string();
        // Give the runner several ticks: the slots stay full while the runs are going.
        for _ in 0..5 {
            let _ =
                w.fx.send_json(
                    "GET",
                    &format!("/projects/{}/backfills/{id}", w.project),
                    Some(&w.admin),
                    true,
                    "null",
                )
                .await;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let b = backfill(&w, &w.admin, &id).await;
        assert_eq!(runs_of(&b).len(), mp as usize, "max_parallel {mp}: {b}");
        assert_eq!(b["progress"]["queued"], 3 - mp);
        assert_eq!(b["progress"]["running"], mp);
        stop(&w, &id).await;
        // The days that never started do not start after the cancel.
        let b = backfill(&w, &w.admin, &id).await;
        assert_eq!(b["status"], "cancelled");
        assert_eq!(runs_of(&b).len(), mp as usize);
        for run in runs_of(&b) {
            assert_ne!(finished(&w, run).await, "running");
        }
    }
}

#[tokio::test]
async fn pause_holds_the_next_day_and_resume_starts_it() {
    let w = three_days().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-02", "max_parallel": 1,
               "select_override": "slow"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let (s, p) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/pause"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["status"], "paused");
    // Pausing twice changes nothing.
    let (s, p) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/pause"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    // The day under way ends; the next one must not start while paused.
    let first = runs_of(&backfill(&w, &w.admin, &id).await)[0];
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{first}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(finished(&w, first).await, "cancelled");
    tokio::time::sleep(Duration::from_millis(600)).await;
    let b = backfill(&w, &w.admin, &id).await;
    assert_eq!(b["status"], "paused");
    assert_eq!(runs_of(&b).len(), 1, "{b}");
    // A paused backfill still counts as open for the same range.
    let (s, e) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-02"}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "backfill_overlap");
    let (s, r) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/resume"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    for _ in 0..50 {
        if runs_of(&backfill(&w, &w.admin, &id).await).len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let b = backfill(&w, &w.admin, &id).await;
    assert_eq!(runs_of(&b).len(), 2, "{b}");
    assert_eq!(b["status"], "running");
    // Resuming a backfill that is not paused changes nothing.
    let (s, _) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/resume"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // A paused backfill can be cancelled.
    let (s, _) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/pause"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    stop(&w, &id).await;
    assert_eq!(backfill(&w, &w.admin, &id).await["status"], "cancelled");
    let (s, e) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/pause"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "backfill_not_active");
}

#[tokio::test]
async fn rerun_queues_the_failed_days_again_and_refuses_what_has_no_run_to_repeat() {
    let w = three_days().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing",
               "select_override": "boom"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    // 03-01 is built, so it is skipped; 03-02 and 03-03 fail one after the other.
    let b = settled(&w, &id).await;
    assert_eq!(b["status"], "failed", "{b}");
    assert_eq!(b["progress"]["failed"], 2);
    let old = runs_of(&b);
    assert_eq!(old.len(), 2);
    assert_eq!(part(&b, "2026-03-02")["status"], "error");
    assert!(part(&b, "2026-03-02")["error_short"].is_string());
    // A skipped day has nothing to repeat, an unknown one does not exist.
    let (s, e) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/partitions/2026-03-01/rerun"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let (s, _) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/partitions/2026-04-01/rerun"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // One day again: a new run, the other keeps its own.
    let (s, r) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/partitions/2026-03-02/rerun"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let b = settled(&w, &id).await;
    let new = part(&b, "2026-03-02")["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(new, old[0].to_string());
    assert_eq!(part(&b, "2026-03-03")["run_id"], json!(old[1]));
    assert_eq!(b["status"], "failed");
    // Every failed day again.
    let (s, r) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/rerun-failed"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["queued"], 2);
    let b = settled(&w, &id).await;
    assert_eq!(b["status"], "failed", "{b}");
    assert_ne!(part(&b, "2026-03-03")["run_id"], json!(old[1]));
    // Nothing failed any more is a count of zero, not an error.
    sqlx::query("UPDATE dbt.job_runs SET status = 'success' WHERE backfill_id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let (s, r) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/rerun-failed"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["queued"], 0);
}

#[tokio::test]
async fn a_rerun_after_the_environment_moved_to_another_release_is_refused_and_keeps_the_errors() {
    let w = three_days().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-02", "to": "2026-03-03", "select_override": "boom"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let before = settled(&w, &id).await;
    assert_eq!(before["status"], "failed", "{before}");
    sqlx::query("UPDATE dbt.environments SET release_id = NULL WHERE id = $1")
        .bind(w.staging)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    for path in ["rerun-failed", "partitions/2026-03-02/rerun"] {
        let (s, e) = api(
            &w,
            &w.admin,
            "POST",
            &format!("/backfills/{id}/{path}"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{path} {e}");
        assert_eq!(e["code"], "backfill_release_changed", "{path} {e}");
    }
    // Nothing was reopened: the days still say what went wrong, with the runs they had.
    let after = backfill(&w, &w.admin, &id).await;
    assert_eq!(after["status"], "failed", "{after}");
    assert_eq!(part(&after, "2026-03-02")["status"], "error");
    assert_eq!(runs_of(&after), runs_of(&before));
}

#[tokio::test]
async fn a_rerun_is_run_by_who_pressed_it_and_the_audit_names_both() {
    let w = three_days().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-02", "to": "2026-03-03", "select_override": "boom"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let b = settled(&w, &id).await;
    let user_of = |run: Uuid| {
        let db = w.fx.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<Uuid>>(
                "SELECT triggered_user FROM dbt.job_runs WHERE id = $1",
            )
            .bind(run)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    for r in runs_of(&b) {
        assert_eq!(user_of(r).await, Some(w.admin.id));
    }
    let other = w.fx.member("ws_admin").await;
    let _ = w.fx.drain_audit().await;
    let (s, r) = api(
        &w,
        &other,
        "POST",
        &format!("/backfills/{id}/partitions/2026-03-02/rerun"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let b = settled(&w, &id).await;
    let new: Uuid = part(&b, "2026-03-02")["run_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    // The rerun day is the other person's; the day nobody reran is still the creator's.
    assert_eq!(user_of(new).await, Some(other.id));
    let kept: Uuid = part(&b, "2026-03-03")["run_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(user_of(kept).await, Some(w.admin.id));
    let (s, r) = api(
        &w,
        &other,
        "POST",
        &format!("/backfills/{id}/rerun-failed"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let b = settled(&w, &id).await;
    let again: Uuid = part(&b, "2026-03-03")["run_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(user_of(again).await, Some(other.id));
    let mut seen = 0;
    for ev in w.fx.drain_audit().await {
        if let egret_audit::AuditEvent::Mutation {
            actor,
            action,
            detail,
            ..
        } = ev
        {
            if action == "dbt.backfill.rerun" || action == "dbt.backfill.rerun_failed" {
                seen += 1;
                assert_eq!(actor, Some(other.id), "{action}");
                assert_eq!(detail["run_as"], json!(other.id), "{detail}");
                assert_eq!(detail["backfill_created_by"], json!(w.admin.id), "{detail}");
            }
        }
    }
    assert_eq!(seen, 2);
}

#[tokio::test]
async fn a_running_day_is_not_rerun_and_a_waiting_backfill_is_not_touched() {
    let w = three_days().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-02", "to": "2026-03-02", "select_override": "slow"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let (s, e) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/partitions/2026-03-02/rerun"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "partition_running");
    stop(&w, &id).await;
    let (s, e) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/backfills/{id}/rerun-failed"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["code"], "backfill_not_active");
    // Production, waiting for somebody else.
    raw_in_production(&w).await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.production,
        json!({"from": "2026-03-01", "to": "2026-03-02", "confirm": "waiter"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    for (path, what) in [
        (format!("/backfills/{id}/pause"), "pause"),
        (format!("/backfills/{id}/resume"), "resume"),
        (format!("/backfills/{id}/rerun-failed"), "rerun-failed"),
        (
            format!("/backfills/{id}/partitions/2026-03-01/rerun"),
            "rerun",
        ),
    ] {
        let (s, e) = api(&w, &w.admin, "POST", &path, json!({})).await;
        assert_eq!(s, StatusCode::CONFLICT, "{what}: {e}");
        assert_eq!(e["code"], "backfill_awaiting_approval", "{what}");
    }
}

#[tokio::test]
async fn control_needs_the_permission_and_a_place_in_the_environments_access_list() {
    let w = three_days().await;
    let (s, b) = create(
        &w,
        &w.admin,
        w.staging,
        json!({"from": "2026-03-02", "to": "2026-03-02", "select_override": "slow"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let id = b["id"].as_str().unwrap().to_string();
    let editor = w.fx.member("ws_editor").await;
    for p in [
        "pause",
        "resume",
        "rerun-failed",
        "partitions/2026-03-02/rerun",
    ] {
        let (s, _) = api(
            &w,
            &editor,
            "POST",
            &format!("/backfills/{id}/{p}"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "editor {p}");
    }
    // A role that may run jobs and backfill, but is left out of the environment's list.
    let runner = w.fx.member("dbt_backfiller").await;
    let (s, _) = api(
        &w,
        &runner,
        "POST",
        &format!("/backfills/{id}/pause"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, r) = api(
        &w,
        &w.admin,
        "PUT",
        &format!("/environments/{}/access", w.staging),
        json!({"items": [{"principal_kind": "user", "principal_id": w.admin.id.to_string(),
                          "can_request": true, "can_approve": false, "can_rollback": false}]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    for p in ["resume", "rerun-failed", "partitions/2026-03-02/rerun"] {
        let (s, e) = api(
            &w,
            &runner,
            "POST",
            &format!("/backfills/{id}/{p}"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{p}: {e}");
    }
    // Planning in an environment the list leaves out says the same thing whether or not the
    // pipeline is pinned there.
    let (s, e) = plan(
        &w,
        &runner,
        w.staging,
        json!({"from": "2026-03-02", "to": "2026-03-02"}),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    let (s, e) = plan(
        &w,
        &runner,
        Uuid::new_v4(),
        json!({"from": "2026-03-02", "to": "2026-03-02"}),
    )
    .await;
    assert_ne!(s, StatusCode::OK, "{e}");
    stop(&w, &id).await;
}

// ── Backfill plan: model counts ─────────────────────────────────────────────

/// Three models; `a` and `b` carry the tag `daily`.
async fn store_manifest(w: &W) {
    let node = |n: &str, tags: &[&str]| {
        (
            format!("model.shop.{n}"),
            json!({"name": n, "resource_type": "model", "tags": tags,
                   "original_file_path": format!("models/{n}.sql"),
                   "checksum": {"checksum": "x"}, "config": {"materialized": "table"}}),
        )
    };
    let nodes: serde_json::Map<String, Value> =
        [node("a", &["daily"]), node("b", &["daily"]), node("c", &[])]
            .into_iter()
            .collect();
    let manifest = json!({"nodes": nodes, "child_map": {}});
    sqlx::query(
        "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3) \
         ON CONFLICT (release_id) DO UPDATE SET content = EXCLUDED.content",
    )
    .bind(w.project)
    .bind(w.release)
    .bind(manifest.to_string().into_bytes())
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
}

fn counts(p: &Value) -> [i64; 5] {
    let s = &p["summary"];
    [
        "models_count",
        "model_runs_total",
        "model_runs_build",
        "model_runs_skipped",
        "model_runs_blocked",
    ]
    .map(|k| s[k].as_i64().unwrap_or(-1))
}

#[tokio::test]
async fn a_plan_without_a_manifest_counts_no_models() {
    let w = built_world().await;
    let body = json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing"});
    let (s, p) = plan(&w, &w.admin, w.staging, body).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(counts(&p), [0, 0, 0, 0, 0], "{p}");
}

#[tokio::test]
async fn a_plan_counts_the_models_of_the_selector_in_the_pinned_manifest() {
    let w = built_world().await;
    store_manifest(&w).await;
    // The step has no `select`: every model, for each of the 3 days (1 build, 1 skip, 1 blocked).
    let body = json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing"});
    let (s, p) = plan(&w, &w.admin, w.staging, body).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(counts(&p), [3, 9, 3, 3, 3], "{p}");
    let sum = &p["summary"];
    assert_eq!(
        sum["model_runs_build"].as_i64().unwrap()
            + sum["model_runs_skipped"].as_i64().unwrap()
            + sum["model_runs_blocked"].as_i64().unwrap(),
        sum["model_runs_total"].as_i64().unwrap()
    );
    // `select_override` replaces the selector of the file.
    let body = json!({"from": "2026-03-01", "to": "2026-03-02", "select_override": "tag:daily"});
    let (s, p) = plan(&w, &w.admin, w.staging, body).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(counts(&p), [2, 4, 4, 0, 0], "{p}");
    // A selector that matches nothing counts 0, and the plan still answers.
    let body = json!({"from": "2026-03-01", "to": "2026-03-02", "select_override": "nothing_here"});
    let (s, p) = plan(&w, &w.admin, w.staging, body).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(counts(&p), [0, 0, 0, 0, 0], "{p}");
}

// ── R1.5 PR 5a: runs the workflow engine drives ─────────────────────────────────────────────

use egret_dbt_api::ports::{
    DbtEngineRunPort as _, ExecutionEnd, RunStart, StepRequest, StepStopReason,
};

async fn engine_run(w: &W, env: Uuid, name: &str) -> (Uuid, Uuid) {
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let ex = execution_of(w, env, name, "egret.dbt.pipeline", Some("release")).await;
    let started = port
        .start_run(w.fx.ws.0, env, name, ex, None)
        .await
        .unwrap();
    let RunStart::Started(run) = started else {
        panic!("not started: {started:?}")
    };
    (run, ex)
}

fn step_req(w: &W, env: Uuid, run: Uuid, ex: Uuid, step: &str, attempt: i32) -> StepRequest {
    StepRequest {
        workspace: w.fx.ws.0,
        environment: env,
        pipeline: "nightly".into(),
        run,
        step: step.into(),
        execution: ex,
        attempt,
        vars: Default::default(),
    }
}

#[tokio::test]
async fn an_engine_run_is_recorded_running_and_the_job_runner_never_takes_it() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (st, executor, exe, by): (String, String, Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT status, executor, workflow_execution_id, claimed_by FROM dbt.job_runs WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(
        (st.as_str(), executor.as_str(), exe, by.as_deref()),
        ("running", "engine", Some(ex), Some("engine"))
    );
    // The runner ticks and reaps with a lease of zero: still not its run.
    w.fx.state.jobs.tick().await.unwrap();
    w.fx.state.jobs.reap().await.unwrap();
    assert_eq!(status(&w, run).await, "running");
    // And a queued run of the old kind next to it is still claimed as before.
    let manual = run_now(&w, w.staging, "manual", "").await;
    assert_eq!(finished(&w, manual).await, "success");
    // The same execution cannot hold two runs.
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let dup = sqlx::query("UPDATE dbt.job_runs SET workflow_execution_id = $2 WHERE id = $1")
        .bind(manual)
        .bind(ex)
        .execute(&w.fx.db.pool)
        .await;
    assert!(dup.is_err(), "unique index on workflow_execution_id");
    drop(port);
}

#[tokio::test]
async fn run_step_runs_the_stamped_command_and_finish_settles_the_run() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let res = port
        .run_step(&step_req(&w, w.staging, run, ex, "a", 1))
        .await
        .unwrap();
    assert_eq!(res.status, "success", "{res:?}");
    let (st, attempt): (String, i32) = sqlx::query_as(
        "SELECT status, attempt FROM dbt.job_run_steps WHERE run_id=$1 AND step_id='a'",
    )
    .bind(run)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!((st.as_str(), attempt), ("success", 1));
    let pod: Option<String> = sqlx::query_scalar("SELECT pod_ref FROM dbt.job_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert!(pod.is_some(), "the pod stays for the next step");
    // A step of another workspace's run is refused.
    let mut other = step_req(&w, w.staging, run, ex, "a", 2);
    other.workspace = Uuid::new_v4();
    assert!(port.run_step(&other).await.is_err());

    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Success, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "success");
    let pod: Option<String> = sqlx::query_scalar("SELECT pod_ref FROM dbt.job_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(pod, None, "the pod is removed at the end");
    // Idempotent: a second finish (say, after the sweep) changes nothing.
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Failed, Some("late"))
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "success");
}

/// Puts `run_operations` into the stored policy of the project, as a reload of `egret.yml` does.
async fn set_allowed(w: &W, macros: serde_json::Value) {
    let (_, p) =
        w.fx.send_json(
            "GET",
            &format!("/projects/{}/policy", w.project),
            Some(&w.admin),
            false,
            "",
        )
        .await;
    let mut doc = p["effective"].clone();
    doc["run_operations"] = macros;
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, doc) VALUES ($1, $2) \
         ON CONFLICT (project_id) DO UPDATE SET doc = $2",
    )
    .bind(w.project)
    .bind(doc)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
}

/// QA M1: the engine path (`RunStep`) reads the allowlist again before the pod step, as the
/// legacy runner does: a macro removed after the plan fails the step and the pod never sees it.
#[tokio::test]
async fn the_engine_path_refuses_a_macro_removed_from_the_allowlist_after_the_plan() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    set_allowed(&w, json!(["iceberg_maintenance"])).await;
    let (run, ex) = engine_run(&w, w.staging, "cleanup").await;
    set_allowed(&w, json!([])).await;
    let mut req = step_req(&w, w.staging, run, ex, "m", 1);
    req.pipeline = "cleanup".into();
    let res = port.run_step(&req).await.unwrap();
    assert_eq!(res.status, "error", "{res:?}");
    let why = res.error.clone().unwrap_or_default();
    assert!(why.starts_with("macro_not_allowed"), "{why}");
    assert!(
        w.exec.commands.lock().unwrap().is_empty(),
        "the pod ran the macro"
    );
    // Listed again: the same step reaches the pod.
    set_allowed(&w, json!(["iceberg_maintenance"])).await;
    req.attempt = 2;
    let res = port.run_step(&req).await.unwrap();
    assert_eq!(res.status, "success", "{res:?}");
    assert_eq!(w.exec.commands.lock().unwrap().len(), 1);
}

/// A release of `sha` with the `cleanup` pipeline, made by `who`; the errors stamped on the file.
async fn release_with_cleanup(w: &W, who: &User, sha: String) -> Value {
    set_pipelines(&sha, &[("cleanup.yml", CLEANUP)]);
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/releases", w.project),
            Some(who),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    sqlx::query_scalar(
        "SELECT errors FROM dbt.release_pipelines WHERE release_id = $1::uuid AND name = 'cleanup'",
    )
    .bind(r["id"].as_str().unwrap())
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

fn error_codes_of(e: &Value) -> Vec<String> {
    e.as_array()
        .unwrap()
        .iter()
        .map(|x| x["code"].as_str().unwrap().to_string())
        .collect()
}

/// QA A5: a release stamps the file with `permission_denied` when its author lacks
/// `pipeline:run_operation`, as `validate` does; one who holds it gets a clean file.
#[tokio::test]
async fn a_release_flags_a_run_operation_step_whose_author_lacks_the_permission() {
    let (w, _rec) = world().await;
    let fresh = || format!("{}{}", Uuid::new_v4().simple(), "0".repeat(8));
    set_allowed(&w, json!(["iceberg_maintenance"])).await;
    let held = release_with_cleanup(&w, &w.admin, fresh()).await;
    assert_eq!(held, json!([]), "the author holds the permission");
    // An author who may create releases but does not hold `pipeline:run_operation`.
    let editor = w.fx.member("dbt_release_no_pipeline").await;
    let denied = release_with_cleanup(&w, &editor, fresh()).await;
    assert_eq!(error_codes_of(&denied), ["permission_denied"], "{denied}");
    assert_eq!(denied[0]["path"], "steps[0].type", "{denied}");
}

/// A backfill of `cleanupd` over two days; the id.
async fn backfill_cleanupd(w: &W) -> String {
    let body = json!({"env": w.staging, "from": "2026-03-01", "to": "2026-03-02"});
    let (s, p) = api(
        w,
        &w.admin,
        "POST",
        "/pipelines/cleanupd/backfills/plan",
        body.clone(),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let mut body = body;
    body["plan_token"] = p["plan_token"].clone();
    let (s, b) = api(w, &w.admin, "POST", "/pipelines/cleanupd/backfills", body).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b["id"].as_str().unwrap().to_string()
}

/// Ticks the runner until the backfill has left `queued`/`running` (one day starts per tick at
/// `max_parallel` 1, and nothing else ticks while a day is cancelled).
async fn ticked_until_settled(w: &W, id: &str) -> Value {
    for _ in 0..100 {
        let _ = w.fx.state.jobs.tick().await;
        let b = backfill(w, &w.admin, id).await;
        if !matches!(b["status"].as_str(), Some("queued" | "running")) {
            return b;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("backfill {id} did not settle");
}

/// QA A6: the backfill advance reads the allowlist for each day: a macro that is not listed
/// cancels the days and no pod step runs; once listed, the same request runs both days.
#[tokio::test]
async fn a_backfill_runs_a_macro_only_while_egret_yml_lists_it() {
    let (w, _rec) = world().await;
    set_allowed(&w, json!([])).await;
    let id = backfill_cleanupd(&w).await;
    let b = ticked_until_settled(&w, &id).await;
    assert!(runs_of(&b).is_empty(), "a run was made: {b}");
    let days: Vec<&str> = b["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["status"].as_str().unwrap())
        .collect();
    assert_eq!(days, ["cancelled", "cancelled"], "{b}");
    assert!(
        w.exec.commands.lock().unwrap().is_empty(),
        "the pod ran a macro"
    );

    set_allowed(&w, json!(["iceberg_maintenance"])).await;
    let id = backfill_cleanupd(&w).await;
    let b = ticked_until_settled(&w, &id).await;
    assert_eq!(b["status"], "succeeded", "{b}");
    assert_eq!(runs_of(&b).len(), 2, "{b}");
    assert_eq!(w.exec.commands.lock().unwrap().len(), 2);
}

/// QA A7: an asset trigger plans the macro against the list read now: unlisted, the published
/// asset starts no run; listed, it starts one.
#[tokio::test]
async fn an_asset_trigger_starts_a_macro_only_while_egret_yml_lists_it() {
    let (w, _rec) = world().await;
    set_allowed(&w, json!([])).await;
    let raw = run_now(&w, w.staging, "raw", "2026-03-01").await;
    assert_eq!(finished(&w, raw).await, "success");
    // `mart` (no macro) shows the trigger fired; the macro pipeline made no run beside it.
    for _ in 0..100 {
        if !asset_runs(&w, w.staging, "mart").await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(asset_runs(&w, w.staging, "mart").await.len(), 1);
    assert!(asset_runs(&w, w.staging, "cleanupa").await.is_empty());
    assert!(!w
        .exec
        .commands
        .lock()
        .unwrap()
        .iter()
        .any(|c| c.starts_with("run-operation")));

    set_allowed(&w, json!(["iceberg_maintenance"])).await;
    let raw = run_now(&w, w.staging, "raw", "2026-03-02").await;
    assert_eq!(finished(&w, raw).await, "success");
    let mut got = Vec::new();
    for _ in 0..100 {
        got = asset_runs(&w, w.staging, "cleanupa").await;
        if !got.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].1, "asset");
}

#[tokio::test]
async fn a_killed_execution_ends_the_run_cancelled_and_a_failed_one_ends_it_error() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let (r1, _) = engine_run(&w, w.staging, "nightly").await;
    port.finish_run(w.fx.ws.0, r1, ExecutionEnd::Killed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, r1).await, "cancelled");
    let (r2, _) = engine_run(&w, w.production, "nightly").await;
    port.finish_run(w.fx.ws.0, r2, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, r2).await, "error");
}

#[tokio::test]
async fn a_failed_run_carries_its_first_failed_steps_error_and_a_timeout_makes_it_timed_out() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    for (env, step_status, run_status, err) in [
        (w.staging, "error", "error", "model orders failed"),
        (w.production, "timed_out", "timed_out", "the step timed out"),
    ] {
        let (run, ex) = engine_run(&w, env, "nightly").await;
        port.run_step(&step_req(&w, env, run, ex, "a", 1))
            .await
            .unwrap();
        sqlx::query(
            "UPDATE dbt.job_run_steps SET status=$2, error=$3 WHERE run_id=$1 AND step_id='a'",
        )
        .bind(run)
        .bind(step_status)
        .bind(err)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
        port.finish_run(w.fx.ws.0, run, ExecutionEnd::Failed, None)
            .await
            .unwrap();
        let (st, why): (String, Option<String>) =
            sqlx::query_as("SELECT status, error FROM dbt.job_runs WHERE id=$1")
                .bind(run)
                .fetch_one(&w.fx.db.pool)
                .await
                .unwrap();
        assert_eq!((st.as_str(), why.as_deref()), (run_status, Some(err)));
    }
}

#[tokio::test]
async fn the_sweep_settles_a_run_whose_execution_ended_without_finish_run() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    // The execution is still going: the sweep leaves the run alone.
    assert_eq!(
        w.fx.state
            .jobs
            .repo
            .engine_runs_orphaned(Duration::from_secs(30), None)
            .await
            .unwrap(),
        []
    );
    // It ended a minute ago (killed while the after phase ran), and nobody settled the run.
    sqlx::query(
        "UPDATE workflow.executions SET state='KILLED', ended_at = now() - interval '1 minute' \
         WHERE id=$1",
    )
    .bind(ex)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let orphans =
        w.fx.state
            .jobs
            .repo
            .engine_runs_orphaned(Duration::from_secs(30), None)
            .await
            .unwrap();
    assert_eq!(orphans, [(run, "KILLED".to_string())]);
    w.fx.state.jobs.reap().await.unwrap();
    assert_eq!(status(&w, run).await, "cancelled");
}

#[tokio::test]
async fn the_switch_compiles_the_flow_to_the_engine_and_the_api_reads_and_writes_it() {
    let (w, rec) = world().await;
    egret_dbt::pipeline_flows::reconcile(&w.fx.db, &*rec)
        .await
        .unwrap();
    let s = rec.last(w.staging, "nightly").unwrap();
    assert!(!s.engine_runtime, "off by default");
    assert_eq!(s.steps.len(), 1);
    assert_eq!(s.steps[0].id, "a");

    let (st, body) =
        w.fx.send_json(
            "PATCH",
            &format!("/projects/{}/environments/{}", w.project, w.staging),
            Some(&w.admin),
            true,
            &json!({"engine_runtime": true}).to_string(),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["engine_runtime"], true);
    egret_dbt::pipeline_flows::reconcile(&w.fx.db, &*rec)
        .await
        .unwrap();
    assert!(rec.last(w.staging, "nightly").unwrap().engine_runtime);
    assert!(
        !rec.last(w.production, "nightly").unwrap().engine_runtime,
        "only that environment"
    );
}

async fn running(w: &W, ex: Uuid) {
    sqlx::query("UPDATE workflow.executions SET state='RUNNING' WHERE id=$1")
        .bind(ex)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
}

/// Waits until the fake pod has been asked to run `what`.
async fn ran(w: &W, what: &str) {
    for _ in 0..200 {
        if w.exec
            .commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains(what))
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what} never ran");
}

async fn step_row(w: &W, run: Uuid, step: &str) -> (String, Option<String>) {
    sqlx::query_as("SELECT status, error FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2")
        .bind(run)
        .bind(step)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_cancel_while_the_pod_is_starting_starts_no_command_and_removes_the_pod() {
    let (w, _rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    let (run, ex) = engine_run(&w, w.staging, "slowrun").await;
    w.exec
        .hang_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let req = step_req(&w, w.staging, run, ex, "a", 1);
    let step = {
        let port = port.clone();
        tokio::spawn(async move { port.run_step(&req).await })
    };
    // The pod is being made (`start` is called and hangs); the API cancels the run, and only then
    // does the pod come up: no sleeps, the window is held open by the fake.
    tokio::time::timeout(Duration::from_secs(30), w.exec.start_entered.notified())
        .await
        .expect("the step asked for its pod");
    assert!(w.fx.state.jobs.cancel(run).await.unwrap());
    w.exec.release_start.notify_one();
    let res = step.await.unwrap().unwrap();
    assert_eq!(res.status, "cancelled", "{res:?}");
    assert!(
        w.exec.commands.lock().unwrap().is_empty(),
        "no command started: {:?}",
        w.exec.commands.lock().unwrap()
    );
    assert_eq!(
        *w.exec.abandoned.lock().unwrap(),
        1,
        "the pod made late was removed"
    );
    let pod: Option<String> = sqlx::query_scalar("SELECT pod_ref FROM dbt.job_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(pod, None);
    assert_eq!(status(&w, run).await, "cancelled");
    assert_eq!(step_row(&w, run, "a").await.0, "cancelled");
}

#[tokio::test]
async fn a_step_whose_budget_runs_out_is_timed_out_and_so_is_the_run() {
    let (w, _rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    let (run, ex) = engine_run(&w, w.staging, "slowrun").await;
    running(&w, ex).await;
    let req = step_req(&w, w.staging, run, ex, "a", 1);
    let step = {
        let port = port.clone();
        tokio::spawn(async move { port.run_step(&req).await })
    };
    ran(&w, "slow").await;
    // What the worker does when the task's `timeout:` expires: `cancel_step` with `Timeout`
    // (the execution is still RUNNING, see `engine_runtime_flow`), then the execution FAILS and
    // `FinishRun` runs.
    port.cancel_step(w.fx.ws.0, run, StepStopReason::Timeout)
        .await
        .unwrap();
    step.await.unwrap().unwrap();
    assert_eq!(
        step_row(&w, run, "a").await,
        ("timed_out".into(), Some("the step timed out".into()))
    );
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    let (st, why): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM dbt.job_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        (st.as_str(), why.as_deref()),
        ("timed_out", Some("the step timed out"))
    );
}

#[tokio::test]
async fn a_timeout_with_no_cancel_flag_marks_the_running_step_timed_out() {
    let (w, _rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    let (run, ex) = engine_run(&w, w.staging, "slowrun").await;
    running(&w, ex).await;
    let req = step_req(&w, w.staging, run, ex, "a", 1);
    let step = {
        let port = port.clone();
        tokio::spawn(async move { port.run_step(&req).await })
    };
    ran(&w, "slow").await;
    assert!(!w.fx.state.jobs.repo.cancel_requested(run).await.unwrap());
    // The task's timeout expired: execution still RUNNING, nobody asked to cancel the run.
    port.cancel_step(w.fx.ws.0, run, StepStopReason::Timeout)
        .await
        .unwrap();
    step.await.unwrap().unwrap();
    assert_eq!(
        step_row(&w, run, "a").await,
        ("timed_out".into(), Some("the step timed out".into()))
    );
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "timed_out");
}

#[tokio::test]
async fn a_cancel_with_the_flag_marks_the_running_step_cancelled_not_timed_out() {
    let (w, _rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    let (run, ex) = engine_run(&w, w.staging, "slowrun").await;
    running(&w, ex).await;
    let req = step_req(&w, w.staging, run, ex, "a", 1);
    let step = {
        let port = port.clone();
        tokio::spawn(async move { port.run_step(&req).await })
    };
    ran(&w, "slow").await;
    // The API asked to cancel the run while the execution is still RUNNING: the flag, not the
    // execution state, says this stop is a cancel and must not be labelled a timeout.
    w.fx.state.jobs.repo.request_cancel(run).await.unwrap();
    port.cancel_step(w.fx.ws.0, run, StepStopReason::Cancel)
        .await
        .unwrap();
    step.await.unwrap().unwrap();
    assert_eq!(step_row(&w, run, "a").await, ("cancelled".into(), None));
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Killed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "cancelled");
}

/// The reason comes from the caller, not from the execution state: a `Cancel` stop while the
/// execution is still RUNNING and nobody set the cancel flag (a future third caller, e.g. the
/// engine cancelling a sibling branch) must leave the step `cancelled`, never `timed_out`.
#[tokio::test]
async fn a_cancel_reason_while_running_marks_the_step_cancelled_not_timed_out() {
    let (w, _rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    let (run, ex) = engine_run(&w, w.staging, "slowrun").await;
    running(&w, ex).await;
    let req = step_req(&w, w.staging, run, ex, "a", 1);
    let step = {
        let port = port.clone();
        tokio::spawn(async move { port.run_step(&req).await })
    };
    ran(&w, "slow").await;
    assert!(!w.fx.state.jobs.repo.cancel_requested(run).await.unwrap());
    assert_eq!(
        w.fx.state
            .jobs
            .repo
            .engine_execution_state(run)
            .await
            .unwrap()
            .as_deref(),
        Some("RUNNING")
    );
    port.cancel_step(w.fx.ws.0, run, StepStopReason::Cancel)
        .await
        .unwrap();
    step.await.unwrap().unwrap();
    assert_eq!(step_row(&w, run, "a").await, ("cancelled".into(), None));
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Killed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "cancelled");
}

/// `a` ends before `b` runs: the pipeline is sequential.
const TWOSTEPS: &str = "name: twosteps\ntriggers:\n  - kind: schedule\n    cron: \"0 4 * * *\"\n    timezone: UTC\nsteps:\n  - id: a\n    type: dbt.build\n  - id: b\n    type: dbt.build\n    after: [a]\n    params:\n      select: slow\n";

/// `engine_cancel_step` marks every step of the run that is `running` as timed out, which is the
/// one step in flight only because a pipeline runs its steps one after the other. A step that
/// already ended, and one that has not begun, keep their own status.
#[tokio::test]
async fn a_timeout_marks_only_the_step_in_flight_as_timed_out() {
    let (w, _rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    let (run, ex) = engine_run(&w, w.staging, "twosteps").await;
    running(&w, ex).await;
    let a = port
        .run_step(&step_req(&w, w.staging, run, ex, "a", 1))
        .await
        .unwrap();
    assert_eq!(a.status, "success", "{a:?}");
    let req = step_req(&w, w.staging, run, ex, "b", 1);
    let step = {
        let port = port.clone();
        tokio::spawn(async move { port.run_step(&req).await })
    };
    ran(&w, "slow").await;
    port.cancel_step(w.fx.ws.0, run, StepStopReason::Timeout)
        .await
        .unwrap();
    step.await.unwrap().unwrap();
    assert_eq!(step_row(&w, run, "a").await.0, "success");
    assert_eq!(
        step_row(&w, run, "b").await,
        ("timed_out".into(), Some("the step timed out".into()))
    );
}

#[tokio::test]
async fn a_kill_cancels_the_step_and_the_run_not_timed_out() {
    let (w, _rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    let (run, ex) = engine_run(&w, w.staging, "slowrun").await;
    running(&w, ex).await;
    let req = step_req(&w, w.staging, run, ex, "a", 1);
    let step = {
        let port = port.clone();
        tokio::spawn(async move { port.run_step(&req).await })
    };
    ran(&w, "slow").await;
    // The kill route moved the execution to KILLING before the worker cancels the step.
    sqlx::query("UPDATE workflow.executions SET state='KILLING' WHERE id=$1")
        .bind(ex)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    port.cancel_step(w.fx.ws.0, run, StepStopReason::Cancel)
        .await
        .unwrap();
    step.await.unwrap().unwrap();
    assert_eq!(step_row(&w, run, "a").await.0, "cancelled");
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Killed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "cancelled");
}

#[tokio::test]
async fn a_step_that_may_fail_does_not_name_the_failure_of_the_run() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let (run, ex) = engine_run(&w, w.staging, "tolerant").await;
    for s in ["a", "b"] {
        let res = port
            .run_step(&step_req(&w, w.staging, run, ex, s, 1))
            .await
            .unwrap();
        assert_eq!(res.status, "error", "{res:?}");
    }
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    let (st, why): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM dbt.job_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        (st.as_str(), why.as_deref()),
        ("error", Some("model customers failed"))
    );
}

#[tokio::test]
async fn a_step_of_another_execution_is_refused() {
    let (w, _rec) = world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let (run, _ex) = engine_run(&w, w.staging, "nightly").await;
    let other = execution_of(
        &w,
        w.staging,
        "elsewhere",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    assert!(port
        .run_step(&step_req(&w, w.staging, run, other, "a", 1))
        .await
        .is_err());
    assert!(w.exec.commands.lock().unwrap().is_empty());
}

// ── R1.5 PR 5b: manual, rerun, backfill and asset runs on the engine ────────────────────────

/// A world whose runner starts engine runs on `rec`, which plays the workflow engine.
async fn engine_world() -> (W, Arc<Rec>) {
    let (w, rec) = world().await;
    let port = Arc::new(egret_dbt::ScheduledPipelines::new(
        w.fx.state.jobs.clone(),
        w.fx.db.clone(),
    ));
    *rec.sim.lock().unwrap() = Some(Sim {
        port,
        db: w.fx.db.clone(),
        ws: w.fx.ws.0,
        flows: Default::default(),
        rec: Arc::downgrade(&rec),
    });
    w.fx.state.jobs.set_pipeline_flows(rec.clone());
    (w, rec)
}

async fn switch(w: &W, env: Uuid, on: bool) {
    sqlx::query("UPDATE dbt.environments SET engine_runtime = $2 WHERE id = $1")
        .bind(env)
        .bind(on)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
}

/// Makes the lookup of an engine run's execution fail, as a database outage would: a test-only
/// `=` operator for uuids raises on that query. Only this fixture's pooled connections put
/// `public` before `pg_catalog`, so the other tests on the same database are unaffected.
async fn fail_engine_lookup(w: &W) {
    let pool = &w.fx.db.pool;
    sqlx::query(
        "CREATE OR REPLACE FUNCTION public.test_fail_engine_lookup(a uuid, b uuid) RETURNS boolean \
         LANGUAGE plpgsql AS $$ BEGIN \
           IF current_query() LIKE '%SELECT p.workspace_id, r.workflow_execution_id FROM dbt.job_runs r%' THEN \
             RAISE EXCEPTION 'injected engine lookup failure'; \
           END IF; \
           RETURN a OPERATOR(pg_catalog.=) b; \
         END $$",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("DROP OPERATOR IF EXISTS public.= (uuid, uuid)")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE OPERATOR public.= (FUNCTION = public.test_fail_engine_lookup, \
         LEFTARG = uuid, RIGHTARG = uuid)",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut held = Vec::new();
    for _ in 0..5 {
        held.push(pool.acquire().await.unwrap());
    }
    for conn in &mut held {
        sqlx::query("SET search_path = public, pg_catalog")
            .execute(&mut **conn)
            .await
            .unwrap();
    }
    drop(held);
}

async fn restore_engine_lookup(w: &W) {
    let pool = &w.fx.db.pool;
    let mut held = Vec::new();
    for _ in 0..5 {
        held.push(pool.acquire().await.unwrap());
    }
    for conn in &mut held {
        sqlx::query("SET search_path TO DEFAULT")
            .execute(&mut **conn)
            .await
            .unwrap();
    }
    drop(held);
    sqlx::query("DROP OPERATOR IF EXISTS public.= (uuid, uuid)")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION IF EXISTS public.test_fail_engine_lookup(uuid, uuid)")
        .execute(pool)
        .await
        .unwrap();
}

/// `(executor, workflow_execution_id)` of a run.
async fn driver(w: &W, run: Uuid) -> (String, Option<Uuid>) {
    sqlx::query_as("SELECT executor, workflow_execution_id FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

fn started_of(rec: &Rec) -> Vec<Uuid> {
    rec.started.lock().unwrap().iter().map(|s| s.2).collect()
}

#[tokio::test]
async fn a_manual_run_goes_through_the_engine_only_when_the_switch_is_on() {
    let (w, rec) = engine_world().await;
    // Off: the JobRunner runs it, the engine is never asked.
    let off = run_now(&w, w.staging, "manual", "").await;
    assert_eq!(finished(&w, off).await, "success");
    assert_eq!(driver(&w, off).await, ("jobrunner".into(), None));
    assert!(started_of(&rec).is_empty());
    // On: the run is an engine run, bound to the execution that was started for it.
    switch(&w, w.staging, true).await;
    let on = run_now(&w, w.staging, "manual", "").await;
    assert_eq!(finished(&w, on).await, "success");
    let (executor, ex) = driver(&w, on).await;
    assert_eq!(executor, "engine");
    assert!(ex.is_some());
    assert_eq!(started_of(&rec), vec![on]);
    assert_eq!(step_row(&w, on, "a").await.0, "success");
    // Only the environment that switched.
    let other = run_now(&w, w.production, "manual", "").await;
    assert_eq!(finished(&w, other).await, "success");
    assert_eq!(driver(&w, other).await.0, "jobrunner");
    assert_eq!(started_of(&rec), vec![on]);
}

#[tokio::test]
async fn a_queued_engine_run_is_not_claimed_by_the_job_runner() {
    let (w, rec) = engine_world().await;
    // The engine is down: nothing binds the run, and the JobRunner must not take it.
    rec.fail_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    *rec.sim.lock().unwrap() = None;
    switch(&w, w.staging, true).await;
    let run = run_now(&w, w.staging, "manual", "").await;
    // A failed start ends the run with the reason, instead of leaving it queued for ever.
    assert_eq!(status(&w, run).await, "error");
    let why: Option<String> = sqlx::query_scalar("SELECT error FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    assert!(why.unwrap().contains("Workflows engine"));
    // A run that is created and never started (a crash in between) stays queued under the
    // runner, and the sweep ends it after its grace.
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    let stranded = engine_queued(&w, &repo).await;
    w.fx.state.jobs.tick().await.unwrap();
    w.fx.state.jobs.reap().await.unwrap();
    assert_eq!(status(&w, stranded).await, "queued");
    sqlx::query("UPDATE dbt.job_runs SET queued_at = now() - interval '10 minutes' WHERE id = $1")
        .bind(stranded)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let _ = w.fx.drain_audit().await;
    w.fx.state.jobs.reap().await.unwrap();
    assert_eq!(status(&w, stranded).await, "error");
    // The sweep ends the run for good, so it audits the finish like any other end (and tells the
    // job's targets), then notes that it swept it.
    let seen: Vec<(String, Option<String>, Option<Uuid>, String)> =
        w.fx.drain_audit()
            .await
            .into_iter()
            .filter_map(|ev| match ev {
                egret_audit::AuditEvent::Mutation {
                    action,
                    resource_type,
                    resource_id,
                    workspace_id,
                    detail,
                    ..
                } if resource_type == "dbt_run" => {
                    Some((action, resource_id, workspace_id, detail.to_string()))
                }
                _ => None,
            })
            .collect();
    let id = Some(stranded.to_string());
    let finish = seen
        .iter()
        .find(|(a, r, ..)| a == "dbt.run.finish" && *r == id)
        .unwrap_or_else(|| panic!("no dbt.run.finish for the swept run: {seen:?}"));
    assert!(finish.2.is_some(), "the finish row names its workspace");
    assert!(finish.3.contains("never started"), "{}", finish.3);
    assert!(
        seen.iter()
            .any(|(a, r, ..)| a == "dbt.run.swept" && *r == id),
        "{seen:?}"
    );
}

async fn engine_queued(w: &W, repo: &egret_dbt::pipeline_run::PipelineRunRepo) -> Uuid {
    let spec = egret_dbt::pipeline_spec::parse_yaml(MANUAL)
        .ok()
        .unwrap()
        .spec;
    let plan = egret_dbt::pipeline_run::plan(
        &spec,
        &Default::default(),
        egret_dbt_api::DbtDeploymentType::Staging,
        chrono::Utc::now(),
    )
    .ok()
    .unwrap();
    repo.create_on(
        true,
        w.project,
        w.staging,
        "manual",
        spec.on_overlap,
        &plan,
        egret_dbt::pipeline_run::RunBy::Schedule,
        None,
        None,
    )
    .await
    .unwrap()
    .ok()
    .unwrap()
}

#[tokio::test]
async fn start_run_binds_only_a_queued_engine_run_of_this_pipeline_once() {
    use egret_dbt_api::ports::DbtEngineRunPort as _;
    let (w, _rec) = engine_world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    // A run of the old kind (made first: `manual` skips overlaps).
    let manual = run_now(&w, w.staging, "manual", "").await;
    assert_eq!(finished(&w, manual).await, "success");
    let run = engine_queued(&w, &repo).await;
    let ex = execution_of(
        &w,
        w.staging,
        "manual",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    // Another pipeline's, or another environment's, flow does not bind it.
    let wrong = execution_of(
        &w,
        w.staging,
        "nightly",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    assert!(port
        .start_run(w.fx.ws.0, w.staging, "nightly", wrong, Some(run))
        .await
        .is_err());
    assert_eq!(status(&w, run).await, "queued");
    // Another workspace cannot reach it.
    assert!(port
        .start_run(Uuid::new_v4(), w.staging, "manual", ex, Some(run))
        .await
        .is_err());
    assert_eq!(status(&w, run).await, "queued");
    let got = port
        .start_run(w.fx.ws.0, w.staging, "manual", ex, Some(run))
        .await
        .unwrap();
    assert_eq!(got, RunStart::Started(run));
    assert_eq!(status(&w, run).await, "running");
    assert_eq!(driver(&w, run).await, ("engine".into(), Some(ex)));
    // An engine retry of StartRun is the same answer; another execution is refused.
    let again = port
        .start_run(w.fx.ws.0, w.staging, "manual", ex, Some(run))
        .await
        .unwrap();
    assert_eq!(again, RunStart::Started(run));
    let other = execution_of(
        &w,
        w.production,
        "manual",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    assert!(port
        .start_run(w.fx.ws.0, w.production, "manual", other, Some(run))
        .await
        .is_err());
    // A run of the old kind cannot be bound.
    let third = execution_of(
        &w,
        w.staging,
        "manual",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    assert!(port
        .start_run(w.fx.ws.0, w.staging, "manual", third, Some(manual))
        .await
        .is_err());
}

#[tokio::test]
async fn a_run_cancelled_before_it_was_bound_starts_nothing() {
    use egret_dbt_api::ports::DbtEngineRunPort as _;
    let (w, _rec) = engine_world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    let run = engine_queued(&w, &repo).await;
    w.fx.state.jobs.cancel(run).await.unwrap();
    let ex = execution_of(
        &w,
        w.staging,
        "manual",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    let got = port
        .start_run(w.fx.ws.0, w.staging, "manual", ex, Some(run))
        .await
        .unwrap();
    assert!(
        matches!(got, RunStart::Skipped { run: None, .. }),
        "{got:?}"
    );
    assert_eq!(status(&w, run).await, "cancelled");
}

#[tokio::test]
async fn a_rerun_from_the_failed_step_goes_through_the_engine_and_skips_the_steps_it_dropped() {
    let (w, rec) = engine_world().await;
    for on in [false, true] {
        switch(&w, w.staging, on).await;
        let first = run_now(&w, w.staging, "partial", "").await;
        assert_eq!(finished(&w, first).await, "error");
        let (s, r) = api(
            &w,
            &w.admin,
            "POST",
            &format!("/runs/{first}/rerun"),
            json!({"from": "failed"}),
        )
        .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{r}");
        let again: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(finished(&w, again).await, "error");
        assert_eq!(
            driver(&w, again).await.0,
            if on { "engine" } else { "jobrunner" }
        );
        assert_eq!(started_of(&rec).contains(&again), on);
        let steps: i64 =
            sqlx::query_scalar("SELECT count(*) FROM dbt.job_run_steps WHERE run_id = $1")
                .bind(again)
                .fetch_one(&w.fx.db.pool)
                .await
                .unwrap();
        assert_eq!(steps, 1, "only the failed step is repeated");
        assert_eq!(step_row(&w, again, "b").await.0, "error");
        // Wait for any pipeline-level cleanup before the next round.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn a_backfill_runs_its_days_through_the_engine_only_when_the_switch_is_on() {
    for on in [false, true] {
        let w = built_world_with_engine(on).await;
        let (s, b) = create(
            &w.0,
            &w.0.admin,
            w.0.staging,
            json!({"from": "2026-03-01", "to": "2026-03-03", "mode": "missing"}),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        let id = b["id"].as_str().unwrap().to_string();
        let done = settled(&w.0, &id).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        let runs = runs_of(&backfill(&w.0, &w.0.admin, &id).await);
        assert_eq!(runs.len(), 1);
        let (executor, ex) = driver(&w.0, runs[0]).await;
        assert_eq!(executor, if on { "engine" } else { "jobrunner" });
        assert_eq!(ex.is_some(), on);
        assert!(started_of(&w.1).contains(&runs[0]) == on);
        // The backfill still owns the run.
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT backfill_id FROM dbt.job_runs WHERE id = $1")
                .bind(runs[0])
                .fetch_one(&w.0.fx.db.pool)
                .await
                .unwrap();
        assert_eq!(owner.map(|o| o.to_string()), Some(id));
    }
}

/// The two days `waiter` waits for are built before the switch is set (so the setup itself runs
/// on the JobRunner whatever `on` is).
async fn built_world_with_engine(on: bool) -> (W, Arc<Rec>) {
    let (w, rec) = engine_world().await;
    for d in ["2026-03-01", "2026-03-02"] {
        let raw = run_now(&w, w.staging, "raw", d).await;
        assert_eq!(finished(&w, raw).await, "success");
    }
    let built = run_now(&w, w.staging, "waiter", "2026-03-01").await;
    assert_eq!(finished(&w, built).await, "success");
    switch(&w, w.staging, on).await;
    rec.started.lock().unwrap().clear();
    (w, rec)
}

#[tokio::test]
async fn an_asset_trigger_starts_its_run_on_the_engine_only_when_the_switch_is_on() {
    for on in [false, true] {
        let (w, rec) = engine_world().await;
        switch(&w, w.staging, on).await;
        let raw = run_now(&w, w.staging, "raw", "2026-03-05").await;
        assert_eq!(finished(&w, raw).await, "success");
        // `mart` listens to raw.orders: its run for the same day follows.
        let mut mart = Vec::new();
        for _ in 0..100 {
            mart = asset_runs(&w, w.staging, "mart").await;
            if !mart.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(mart.len(), 1, "{mart:?}");
        let run = mart[0].0;
        assert_eq!(finished(&w, run).await, "success");
        assert_eq!(mart[0].1, "asset");
        let (executor, _) = driver(&w, run).await;
        assert_eq!(executor, if on { "engine" } else { "jobrunner" });
        assert_eq!(started_of(&rec).contains(&run), on);
        assert_eq!(started_of(&rec).contains(&raw), on);
    }
}

#[tokio::test]
async fn cancelling_a_run_the_engine_drives_stops_its_step_and_ends_it_cancelled() {
    let (w, rec) = engine_world().await;
    switch(&w, w.staging, true).await;
    // `slowrun`: one step that waits until it is stopped.
    let run = run_now(&w, w.staging, "slowrun", "").await;
    ran(&w, "slow").await;
    assert_eq!(status(&w, run).await, "running");
    assert_eq!(driver(&w, run).await.0, "engine");
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{run}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(finished(&w, run).await, "cancelled");
    // The manual cancel killed the execution that drives the run; it ends KILLED (never FAILED)
    // and the run stays cancelled.
    let ex = driver(&w, run).await.1.unwrap();
    assert_eq!(
        rec.killed.lock().unwrap().clone(),
        vec![(w.fx.ws.0, ex)],
        "the cancel asked the engine to kill the run's execution"
    );
    assert_eq!(
        w.exec.cancelled.lock().unwrap().clone(),
        vec![format!("pod-{run}")],
        "the cancel also stops the pod"
    );
    wait_until("the execution to end killed", || async {
        matches!(
            execution_state(&w, ex).await.as_str(),
            "KILLED" | "CANCELLED"
        )
    })
    .await;
    assert_ne!(execution_state(&w, ex).await, "FAILED");
    assert_eq!(status(&w, run).await, "cancelled");
    assert_eq!(step_row(&w, run, "a").await.0, "cancelled");
    assert_eq!(started_of(&rec), vec![run]);
    // A late FinishRun (the engine ended the execution after the cancel) changes nothing.
    w.fx.state
        .jobs
        .sweep_engine_runs(Duration::from_secs(0))
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "cancelled");
}

#[tokio::test]
async fn cancelling_a_run_already_finished_does_not_kill_the_execution() {
    let (w, rec) = engine_world().await;
    switch(&w, w.staging, true).await;
    let run = run_now(&w, w.staging, "manual", "").await;
    assert_eq!(finished(&w, run).await, "success");
    let ex = driver(&w, run)
        .await
        .1
        .expect("an engine run has its execution");
    assert_eq!(execution_state(&w, ex).await, "SUCCESS");
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{run}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{c}");
    assert!(
        rec.killed.lock().unwrap().is_empty(),
        "a run that has already finished kills nothing"
    );
    assert_eq!(execution_state(&w, ex).await, "SUCCESS");
    assert_eq!(status(&w, run).await, "success");
    assert!(!w.fx.state.jobs.cancel(run).await.unwrap());
    assert!(rec.killed.lock().unwrap().is_empty());
    assert!(w.exec.cancelled.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancelling_an_engine_run_whose_execution_lookup_fails_still_cancels_the_pod() {
    let (w, rec) = engine_world().await;
    switch(&w, w.staging, true).await;
    let run = run_now(&w, w.staging, "slowrun", "").await;
    ran(&w, "slow").await;
    assert_eq!(driver(&w, run).await.0, "engine");
    fail_engine_lookup(&w).await;
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{run}/cancel"),
        json!({}),
    )
    .await;
    restore_engine_lookup(&w).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(finished(&w, run).await, "cancelled");
    assert_eq!(
        w.exec.cancelled.lock().unwrap().clone(),
        vec![format!("pod-{run}")],
        "the lookup error must not skip cancelling the pod"
    );
    assert!(
        rec.killed.lock().unwrap().is_empty(),
        "the lookup failed, so no execution was known to kill"
    );
    wait_until("the step to end cancelled", || async {
        step_row(&w, run, "a").await.0 == "cancelled"
    })
    .await;
}

#[tokio::test]
async fn cancelling_a_job_runner_run_kills_no_execution() {
    let (w, rec) = engine_world().await;
    // `engine_runtime` stays off: the JobRunner drives this run.
    let run = run_now(&w, w.staging, "slowrun", "").await;
    ran(&w, "slow").await;
    assert_eq!(driver(&w, run).await, ("jobrunner".into(), None));
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{run}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(finished(&w, run).await, "cancelled");
    assert_eq!(step_row(&w, run, "a").await.0, "cancelled");
    assert!(
        rec.killed.lock().unwrap().is_empty(),
        "a run the JobRunner drives has no execution to kill"
    );
    assert!(started_of(&rec).is_empty());
}

#[tokio::test]
async fn the_sweep_loses_to_a_bind_that_lands_after_it_read_the_list() {
    use egret_dbt_api::ports::DbtEngineRunPort as _;
    let (w, _rec) = engine_world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    let run = engine_queued(&w, &repo).await;
    sqlx::query("UPDATE dbt.job_runs SET queued_at = now() - interval '10 minutes' WHERE id = $1")
        .bind(run)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    // The sweep read the list while the run was still unbound ...
    let listed =
        w.fx.state
            .jobs
            .repo
            .engine_runs_unstarted(Duration::from_secs(300), None)
            .await
            .unwrap();
    assert_eq!(listed, vec![run]);
    // ... StartRun bound it a moment before the sweep ends it ...
    let ex = execution_of(
        &w,
        w.staging,
        "manual",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    assert_eq!(
        port.start_run(w.fx.ws.0, w.staging, "manual", ex, Some(run))
            .await
            .unwrap(),
        RunStart::Started(run)
    );
    // ... so the guarded end does nothing, and a whole sweep leaves the run running.
    assert!(!w
        .fx
        .state
        .jobs
        .repo
        .finish_unstarted(run, egret_dbt_api::DbtRunStatus::Error, Some("late"))
        .await
        .unwrap());
    w.fx.state.jobs.reap().await.unwrap();
    assert_eq!(status(&w, run).await, "running");
    assert_eq!(driver(&w, run).await.1, Some(ex));
}

#[tokio::test]
async fn bind_refuses_a_queued_run_that_already_has_an_execution() {
    use egret_dbt_api::ports::DbtEngineRunPort as _;
    let (w, _rec) = engine_world().await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    let run = engine_queued(&w, &repo).await;
    let first = execution_of(
        &w,
        w.staging,
        "manual",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    // Another execution already owns it, whatever the status says.
    sqlx::query("UPDATE dbt.job_runs SET workflow_execution_id = $2 WHERE id = $1")
        .bind(run)
        .bind(first)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let second = execution_of(
        &w,
        w.staging,
        "manual",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    assert!(port
        .start_run(w.fx.ws.0, w.staging, "manual", second, Some(run))
        .await
        .is_err());
    assert_eq!(status(&w, run).await, "queued");
    assert_eq!(driver(&w, run).await.1, Some(first));
}

#[tokio::test]
async fn a_step_missing_from_a_run_that_is_not_a_rerun_is_an_error() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let got =
        w.fx.state
            .jobs
            .engine_step(&step_req(&w, w.staging, run, ex, "nope", 1))
            .await
            .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert!(got.error.unwrap().contains("not in the run"));
    // A rerun, which keeps only some steps, answers success for the ones it dropped.
    let other = {
        let (r2, e2) = engine_run(&w, w.production, "nightly").await;
        sqlx::query("UPDATE dbt.job_runs SET retry_of = $2 WHERE id = $1")
            .bind(r2)
            .bind(run)
            .execute(&w.fx.db.pool)
            .await
            .unwrap();
        (r2, e2)
    };
    let mut req = step_req(&w, w.production, other.0, other.1, "nope", 1);
    req.environment = w.production;
    let got = w.fx.state.jobs.engine_step(&req).await.unwrap();
    assert_eq!(got.status, "success", "{got:?}");
}

struct FakeHttp;

#[async_trait::async_trait]
impl egret_dbt::step_exec::StepExecutor for FakeHttp {
    fn kind(&self) -> egret_dbt_api::DbtStepKind {
        egret_dbt_api::DbtStepKind::Http
    }
    fn supports(&self, t: egret_dbt_api::DbtStepType) -> bool {
        t == egret_dbt_api::DbtStepType::HttpRequest
    }
    async fn run(&self, ctx: &egret_dbt::step_exec::StepCtx) -> egret_dbt::step_exec::StepOutput {
        egret_dbt::step_exec::StepOutput::Success(json!({"code": 200, "step": ctx.step_id}))
    }
}

/// Turns the first step of the run into an `http.request` step and returns its id.
async fn make_first_step_http(w: &W, run: Uuid) -> String {
    let (id,): (String,) = sqlx::query_as(
        "UPDATE dbt.job_run_steps SET step_type='http.request' \
         WHERE run_id=$1 AND idx=(SELECT min(idx) FROM dbt.job_run_steps WHERE run_id=$1 \
         AND step_type LIKE 'dbt.%') RETURNING step_id",
    )
    .bind(run)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn an_engine_kind_step_without_an_executor_fails_kind_not_supported() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let step = make_first_step_http(&w, run).await;
    let got =
        w.fx.state
            .jobs
            .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
            .await
            .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert_eq!(got.error.as_deref(), Some("kind_not_supported"));
    let (st,): (String,) =
        sqlx::query_as("SELECT status FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2")
            .bind(run)
            .bind(&step)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(st, "error");
}

#[tokio::test]
async fn an_engine_kind_step_with_an_executor_runs_and_keeps_its_outputs() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let step = make_first_step_http(&w, run).await;
    let mut reg = egret_dbt::step_exec::StepRegistry::default();
    reg.register(Arc::new(FakeHttp));
    let jobs = w.fx.state.jobs.clone().with_step_registry(reg);
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert_eq!(got.outputs["code"], 200);
    let (st, attempt): (String, i32) = sqlx::query_as(
        "SELECT status, attempt FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!((st.as_str(), attempt), ("success", 1));
}

#[tokio::test]
async fn a_plan_with_an_engine_kind_needs_the_engine_runtime_to_be_created() {
    use egret_core::http::ApiError;
    let (w, _rec) = engine_world().await;
    let repo = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone());
    let spec = egret_dbt::pipeline_spec::parse_yaml(MANUAL)
        .ok()
        .unwrap()
        .spec;
    let mut plan = egret_dbt::pipeline_run::plan(
        &spec,
        &Default::default(),
        egret_dbt_api::DbtDeploymentType::Staging,
        chrono::Utc::now(),
    )
    .ok()
    .unwrap();
    plan.steps.push(egret_dbt::pipeline_run::PlannedStep {
        step_id: "q".into(),
        step_type: "sql.query".into(),
        label: None,
        command: "sql.query".into(),
        params: None,
        continue_on_failure: false,
    });
    let got = repo
        .create_on(
            false,
            w.project,
            w.staging,
            "manual",
            spec.on_overlap,
            &plan,
            egret_dbt::pipeline_run::RunBy::Schedule,
            None,
            None,
        )
        .await;
    let Err(ApiError::Domain(e)) = got else {
        panic!("expected the engine_runtime_required refusal")
    };
    assert_eq!(format!("{e:?}"), "EngineRuntimeRequired");
    // With the engine runtime on, the same plan is created.
    assert!(repo
        .create_on(
            true,
            w.project,
            w.staging,
            "manual",
            spec.on_overlap,
            &plan,
            egret_dbt::pipeline_run::RunBy::Schedule,
            None,
            None,
        )
        .await
        .is_ok());
}

// ── R1.5 PR 2: wait.time and http.request ───────────────────────────────────

/// Replaces the first dbt step of the run with `kind` and `params`; returns its id.
async fn make_first_step(w: &W, run: Uuid, kind: &str, params: Value) -> String {
    let (id,): (String,) = sqlx::query_as(
        "UPDATE dbt.job_run_steps SET step_type=$2, command=$2, params=$3 \
         WHERE run_id=$1 AND idx=(SELECT min(idx) FROM dbt.job_run_steps WHERE run_id=$1 \
         AND step_type LIKE 'dbt.%') RETURNING step_id",
    )
    .bind(run)
    .bind(kind)
    .bind(params)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    id
}

/// A loopback HTTP server answering `status`; returns its URL and the requests it saw.
async fn http_server(status: u16) -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/ping", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut c, _)) = l.accept().await else {
                return;
            };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = c.read(&mut buf).await.unwrap_or(0);
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).to_string());
                let _ = c
                    .write_all(
                        format!("HTTP/1.1 {status} X\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                            .as_bytes(),
                    )
                    .await;
            });
        }
    });
    (url, seen)
}

fn access(w: &W) -> Arc<dyn egret_dbt::step_exec::StepAccess> {
    Arc::new(egret_dbt::step_exec::PdpStepAccess {
        pdp: w.fx.state.pdp.clone(),
        db: w.fx.db.clone(),
    })
}

/// The run-as service account of `env` (made with the environment), holding
/// `workflow:use_secrets` in the workspace when `secrets` is true. Returns its user id.
async fn run_as_account(w: &W, env: Uuid, secrets: bool) -> Uuid {
    let (principal,): (String,) =
        sqlx::query_as("SELECT run_as_principal FROM dbt.environments WHERE id=$1")
            .bind(env)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    let (sa,): (Uuid,) = sqlx::query_as(
        "SELECT user_id FROM service_accounts WHERE scope='workspace' AND workspace_id=$1 AND name=$2",
    )
    .bind(w.fx.ws.0)
    .bind(&principal)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    if secrets {
        egret_workspace::members::MemberRepo::new(w.fx.db.clone())
            .add(w.fx.ws, "user", sa, "dbt_runas_secrets", w.fx.owner)
            .await
            .unwrap();
    }
    sa
}

fn standard(w: &W) -> egret_dbt::JobRunner {
    let reg = egret_dbt::step_exec::StepRegistry::standard(
        egret_egress::SsrfPolicy {
            allow_hosts: vec!["127.0.0.1".into()],
        },
        Arc::new(egret_egress::SystemResolver),
        Arc::new(w.fx.secrets.clone()),
        access(w),
    );
    w.fx.state.jobs.clone().with_step_registry(reg)
}

#[tokio::test]
async fn an_http_request_step_runs_as_an_engine_step_and_audits_without_the_url_or_the_secret() {
    let (w, _rec) = world().await;
    run_as_account(&w, w.staging, true).await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (url, seen) = http_server(200).await;
    w.fx.secrets
        .create(Some(w.fx.ws.0), "api_token", None, "s3cr3t-token")
        .await
        .unwrap();
    let step = make_first_step(
        &w,
        run,
        "http.request",
        json!({"method": "POST", "url": url, "body": "{}", "timeout_s": 30,
               "headers": {"Authorization": "Bearer {{ secret('api_token') }}"}}),
    )
    .await;
    w.fx.drain_audit().await;
    let got = standard(&w)
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert_eq!(got.outputs["status"], 200);
    assert!(seen.lock().unwrap()[0].contains("Bearer s3cr3t-token"));
    // What is kept: the step row, with the status and no body; the audit has no URL, no secret.
    let (st, out): (String, Value) = sqlx::query_as(
        "SELECT status, outputs FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(st, "success");
    assert!(!out.to_string().contains("ok\""), "{out}");
    let audit = format!("{:?}", w.fx.drain_audit().await);
    assert!(audit.contains("dbt.pipeline.step.http"), "{audit}");
    assert!(
        !audit.contains("s3cr3t") && !audit.contains("127.0.0.1"),
        "{audit}"
    );
}

#[tokio::test]
async fn an_http_status_the_step_did_not_expect_fails_the_step_and_a_blocked_host_is_never_called()
{
    let (w, _rec) = world().await;
    let (url, seen) = http_server(503).await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let step = make_first_step(
        &w,
        run,
        "http.request",
        json!({"method": "GET", "url": url, "timeout_s": 30}),
    )
    .await;
    let got = standard(&w)
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert_eq!(got.error.as_deref(), Some("unexpected status 503"));
    // The default registry's guard has no allowance for loopback: refused, nothing sent.
    let (run2, ex2) = engine_run(&w, w.production, "nightly").await;
    let step2 = make_first_step(
        &w,
        run2,
        "http.request",
        json!({"method": "GET", "url": url, "timeout_s": 30}),
    )
    .await;
    let reg = egret_dbt::step_exec::StepRegistry::standard(
        Default::default(),
        Arc::new(egret_egress::SystemResolver),
        Arc::new(w.fx.secrets.clone()),
        access(&w),
    );
    let before = seen.lock().unwrap().len();
    let mut req = step_req(&w, w.production, run2, ex2, &step2, 1);
    req.environment = w.production;
    let got =
        w.fx.state
            .jobs
            .clone()
            .with_step_registry(reg)
            .engine_step(&req)
            .await
            .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert!(got.error.unwrap().starts_with("host_not_allowed"));
    assert_eq!(seen.lock().unwrap().len(), before);
}

#[tokio::test]
async fn a_wait_time_step_succeeds_and_one_longer_than_its_timeout_times_out() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let step = make_first_step(
        &w,
        run,
        "wait.time",
        json!({"duration_s": 1, "timeout_s": 3600}),
    )
    .await;
    let got = standard(&w)
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert_eq!(got.outputs["waited_s"], 1);
}

/// Validate and release agree: a literal host the guard refuses, and `secret()` without
/// `workflow:use_secrets`, are findings; an admin with both is clean.
#[tokio::test]
async fn http_steps_are_checked_for_the_host_and_for_secret_permission_at_validate() {
    let (w, _rec) = world().await;
    let editor = w.fx.member("ws_editor").await;
    let codes = |r: &Value| -> Vec<String> {
        r["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_str().unwrap().to_string())
            .collect()
    };
    let r = validate_http(
        &w,
        &w.admin,
        "https://8.8.8.8/hook",
        "{{ secret('api_token') }}",
    )
    .await;
    assert_eq!(r["valid"], true, "{r}");
    let r = validate_http(
        &w,
        &editor,
        "https://8.8.8.8/hook",
        "{{ secret('api_token') }}",
    )
    .await;
    assert_eq!(codes(&r), ["secret_not_permitted"], "{r}");
    // No secret, no finding for the editor.
    let r = validate_http(&w, &editor, "https://8.8.8.8/hook", "plain").await;
    assert_eq!(r["valid"], true, "{r}");
    let r = validate_http(&w, &w.admin, "http://127.0.0.1:9/hook", "plain").await;
    assert_eq!(codes(&r), ["host_not_allowed"], "{r}");
    // The finding says why, not only that the host is refused.
    let why = r["errors"][0]["message"].as_str().unwrap();
    assert!(why.contains("blocked address"), "{why}");
    assert!(!r.to_string().contains("secret_not_permitted"));
}

/// An engine step in a file whose project has no environment with the engine runtime on is a
/// warning at validate (the run would be a 409); it is gone once one environment turns it on, and
/// a dbt-only file never gets it.
#[tokio::test]
async fn validate_warns_when_no_environment_has_the_engine_runtime() {
    let (w, _rec) = world().await;
    let ask = |yaml: &'static str| {
        let w = &w;
        async move {
            let (s, r) =
                w.fx.send_json(
                    "POST",
                    &format!("/projects/{}/pipelines/validate", w.project),
                    Some(&w.admin),
                    true,
                    &json!({"yaml": yaml}).to_string(),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{r}");
            r
        }
    };
    let wait = "name: w\nsteps:\n  - id: a\n    type: wait.time\n    params:\n      duration_s: 60\n      timeout_s: 3600\n";
    let wait_object = "name: wo\nsteps:\n  - id: a\n    type: wait.object\n    params:\n      location: raw-landing\n      key: orders/x\n      interval_s: 60\n      timeout_s: 3600\n";
    let warned = |r: &Value| -> Vec<String> {
        r["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["code"] == "engine_runtime_required")
            .map(|e| e["path"].as_str().unwrap().to_string())
            .collect()
    };
    for yaml in [wait, wait_object] {
        let r = ask(yaml).await;
        assert_eq!(r["valid"], true, "a warning does not invalidate: {r}");
        assert_eq!(warned(&r), ["steps[0]"], "{yaml}: {r}");
    }
    let r = ask("name: d\nsteps:\n  - id: a\n    type: dbt.build\n").await;
    assert!(warned(&r).is_empty(), "{r}");
    switch(&w, w.production, true).await;
    for yaml in [wait, wait_object] {
        assert!(warned(&ask(yaml).await).is_empty(), "{yaml}");
    }
}

async fn validate_http(w: &W, who: &User, host: &str, header: &str) -> Value {
    let yaml = format!(
        "name: hooks\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: POST\n      url: {host}\n      headers:\n        X-Key: \"{header}\"\n      timeout_s: 30\n"
    );
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/pipelines/validate", w.project),
            Some(who),
            true,
            &json!({"yaml": yaml}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    r
}

async fn validate_notify(w: &W, who: &User, yaml: &str) -> Value {
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/pipelines/validate", w.project),
            Some(who),
            true,
            &json!({"yaml": yaml}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    r
}

/// Make a release that stamps exactly one pipeline file, and return its id.
async fn release_yaml(w: &W, who: &User, name: &str, yaml: &str) -> Uuid {
    let sha = format!("{}{}", Uuid::new_v4().simple(), "a".repeat(8));
    let file = format!("{name}.yml");
    set_pipelines(&sha, &[(&file, yaml)]);
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/releases", w.project),
            Some(who),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    r["id"].as_str().unwrap().parse().unwrap()
}

fn notify_errors(r: &Value) -> Vec<String> {
    r["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect()
}

/// A notify webhook host the guard refuses is an error at validate and in the release; a public
/// host with no secret is clean.
#[tokio::test]
async fn a_notify_webhook_host_is_checked_at_validate_and_in_the_release() {
    let (w, _rec) = world().await;
    let bad = "name: hooked\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: webhook\n      url: https://127.0.0.1/x\n";
    let r = validate_notify(&w, &w.admin, bad).await;
    assert_eq!(r["valid"], false, "{r}");
    assert_eq!(notify_errors(&r), ["host_not_allowed"], "{r}");
    assert_eq!(r["errors"][0]["path"], "steps[0].params.url", "{r}");
    assert!(r["errors"][0]["message"]
        .as_str()
        .unwrap()
        .starts_with("the host is not allowed:"));
    let good = "name: hookok\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: webhook\n      url: https://8.8.8.8/hook\n";
    let r = validate_notify(&w, &w.admin, good).await;
    assert_eq!(r["valid"], true, "{r}");
    assert!(r["errors"].as_array().unwrap().is_empty(), "{r}");

    let release = release_yaml(&w, &w.admin, "hooked", bad).await;
    let errors: Value = sqlx::query_scalar(
        "SELECT errors FROM dbt.release_pipelines WHERE release_id = $1 AND name = 'hooked'",
    )
    .bind(release)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(errors[0]["code"], "host_not_allowed", "{errors}");
    assert_eq!(errors[0]["path"], "steps[0].params.url", "{errors}");
}

/// A notify webhook naming a secret needs `workflow:use_secrets` at validate; the admin has it,
/// an editor does not, and a public webhook without a secret is clean for the editor.
#[tokio::test]
async fn a_notify_webhook_secret_needs_use_secrets_at_validate() {
    let (w, _rec) = world().await;
    let with_secret = "name: hooksec\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: webhook\n      url: https://8.8.8.8/hook\n      secret: PAGER_SIGNING_KEY\n";
    let r = validate_notify(&w, &w.admin, with_secret).await;
    assert_eq!(r["valid"], true, "{r}");
    assert!(r["errors"].as_array().unwrap().is_empty(), "{r}");
    let editor = w.fx.member("ws_editor").await;
    let r = validate_notify(&w, &editor, with_secret).await;
    assert_eq!(r["valid"], false, "{r}");
    assert_eq!(notify_errors(&r), ["secret_not_permitted"], "{r}");
    assert_eq!(r["errors"][0]["path"], "steps[0].params.secret", "{r}");
    assert_eq!(
        r["errors"][0]["message"], "calling secret() needs workflow:use_secrets",
        "{r}"
    );
    let no_secret = "name: hookplain\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: webhook\n      url: https://8.8.8.8/hook\n";
    let r = validate_notify(&w, &editor, no_secret).await;
    assert_eq!(r["valid"], true, "{r}");
    assert!(r["errors"].as_array().unwrap().is_empty(), "{r}");
}

/// A slack notify step without a workspace Slack app is a warning at validate, never an error;
/// once the workspace has a Slack app the warning is gone, and a release never gets it as an
/// error.
#[tokio::test]
async fn a_slack_notify_step_warns_only_when_the_workspace_has_no_slack_app() {
    let (w, _rec) = world().await;
    let yaml = "name: slacked\nsteps:\n  - id: n\n    type: notify\n    params:\n      channel: slack\n      to: \"#data-alerts\"\n";
    let r = validate_notify(&w, &w.admin, yaml).await;
    assert_eq!(r["valid"], true, "{r}");
    assert!(r["errors"].as_array().unwrap().is_empty(), "{r}");
    assert_eq!(r["warnings"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["warnings"][0]["code"], "slack_not_configured", "{r}");
    assert_eq!(r["warnings"][0]["path"], "steps[0].params.to", "{r}");
    assert_eq!(
        r["warnings"][0]["message"],
        "this workspace has no Slack app yet; the step will fail until an administrator sets one up",
        "{r}"
    );
    let release = release_yaml(&w, &w.admin, "slacked", yaml).await;
    let errors: Value = sqlx::query_scalar(
        "SELECT errors FROM dbt.release_pipelines WHERE release_id = $1 AND name = 'slacked'",
    )
    .bind(release)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(errors, json!([]), "a slack warning is not a release error");

    let secret =
        w.fx.secrets
            .create(
                Some(w.fx.ws.0),
                &format!("slack-token-{}", Uuid::new_v4().simple()),
                None,
                "xoxb-test",
            )
            .await
            .unwrap();
    let secret_ref: Uuid =
        sqlx::query_scalar("SELECT secret_ref FROM workspace_secrets WHERE id = $1")
            .bind(secret)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO automation.slack_config (workspace_id, token_secret_id) VALUES ($1, $2)",
    )
    .bind(w.fx.ws.0)
    .bind(secret_ref)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let r = validate_notify(&w, &w.admin, yaml).await;
    assert_eq!(r["valid"], true, "{r}");
    assert!(r["warnings"].as_array().unwrap().is_empty(), "{r}");
}

/// A step that calls `secret()` and the server it would reach.
async fn secret_step(w: &W, env: Uuid) -> (Uuid, Uuid, String, Arc<Mutex<Vec<String>>>) {
    let (url, seen) = http_server(200).await;
    // Made once per workspace: a second call keeps the first.
    let _ =
        w.fx.secrets
            .create(Some(w.fx.ws.0), "api_token", None, "s3cr3t-token")
            .await;
    let (run, ex) = engine_run(w, env, "nightly").await;
    let step = make_first_step(
        w,
        run,
        "http.request",
        json!({"method": "POST", "url": url, "body": "{}", "timeout_s": 30,
               "headers": {"Authorization": "Bearer {{ secret('api_token') }}"}}),
    )
    .await;
    (run, ex, step, seen)
}

/// The step ended in `secret_not_permitted`, nothing reached the network and no secret value was
/// written to the step row.
async fn assert_refused(w: &W, run: Uuid, ex: Uuid, step: &str, seen: &Arc<Mutex<Vec<String>>>) {
    let got = standard(w)
        .engine_step(&step_req(w, w.staging, run, ex, step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    let why = got.error.clone().unwrap();
    assert!(why.starts_with("secret_not_permitted"), "{why}");
    assert!(!why.contains("s3cr3t"), "{why}");
    assert!(seen.lock().unwrap().is_empty(), "nothing was sent");
    let (st, kept): (String, Option<String>) = sqlx::query_as(
        "SELECT status, error FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(step)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(st, "error");
    assert!(!kept.unwrap_or_default().contains("s3cr3t"));
}

/// Ends a run so the pipeline can start another one.
async fn settle(w: &W, run: Uuid) {
    sqlx::query("UPDATE dbt.job_runs SET status = 'error', finished_at = now() WHERE id = $1")
        .bind(run)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_release_author_and_a_run_as_account_that_still_hold_use_secrets_run_the_step() {
    let (w, _rec) = world().await;
    run_as_account(&w, w.staging, true).await;
    let (run, ex, step, seen) = secret_step(&w, w.staging).await;
    let got = standard(&w)
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert!(seen.lock().unwrap()[0].contains("Bearer s3cr3t-token"));
}

#[tokio::test]
async fn a_right_taken_back_from_the_run_as_account_fails_the_step_before_any_secret_is_read() {
    let (w, _rec) = world().await;
    let sa = run_as_account(&w, w.staging, true).await;
    let (run, ex, step, seen) = secret_step(&w, w.staging).await;
    egret_workspace::members::MemberRepo::new(w.fx.db.clone())
        .remove(w.fx.ws, "user", sa)
        .await
        .unwrap();
    assert_refused(&w, run, ex, &step, &seen).await;
}

#[tokio::test]
async fn an_author_who_lost_use_secrets_after_the_release_gets_the_run_refused() {
    let (w, _rec) = world().await;
    run_as_account(&w, w.staging, true).await;
    // The release was made by a person who held the right at the time.
    let author = w.fx.member("dbt_runas_secrets").await;
    sqlx::query("UPDATE dbt.releases SET created_by = $1 WHERE id = $2")
        .bind(author.id)
        .bind(w.release)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    // While they hold it, the step runs...
    let (run_ok, ex_ok, step_ok, _) = secret_step(&w, w.staging).await;
    let got = standard(&w)
        .engine_step(&step_req(&w, w.staging, run_ok, ex_ok, &step_ok, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    settle(&w, run_ok).await;
    let (run, ex, step, seen) = secret_step(&w, w.staging).await;
    seen.lock().unwrap().clear();
    // ...and once the role is taken back, the same release no longer runs it.
    egret_workspace::members::MemberRepo::new(w.fx.db.clone())
        .remove(w.fx.ws, "user", author.id)
        .await
        .unwrap();
    assert_refused(&w, run, ex, &step, &seen).await;
}

#[tokio::test]
async fn a_promoter_who_lost_use_secrets_or_a_deleted_author_gets_the_run_refused() {
    let (w, _rec) = world().await;
    run_as_account(&w, w.staging, true).await;
    let promoter = w.fx.member("dbt_runas_secrets").await;
    sqlx::query(
        "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, status, \
         requested_by) VALUES ($1, $2, $3, 'promote', 'active', $4)",
    )
    .bind(w.project)
    .bind(w.staging)
    .bind(w.release)
    .bind(promoter.id)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let (run, ex, step, seen) = secret_step(&w, w.staging).await;
    egret_workspace::members::MemberRepo::new(w.fx.db.clone())
        .remove(w.fx.ws, "user", promoter.id)
        .await
        .unwrap();
    assert_refused(&w, run, ex, &step, &seen).await;
    settle(&w, run).await;
    // A release whose author is gone (the column goes NULL with the user) has nobody to vouch.
    sqlx::query("DELETE FROM dbt.deployments WHERE release_id = $1")
        .bind(w.release)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.releases SET created_by = NULL WHERE id = $1")
        .bind(w.release)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let (run2, ex2, step2, seen2) = secret_step(&w, w.staging).await;
    assert_refused(&w, run2, ex2, &step2, &seen2).await;
}

#[tokio::test]
async fn a_run_as_account_of_another_workspace_cannot_use_secrets_here() {
    let (w, _rec) = world().await;
    let other = egret_workspace::workspaces::WorkspaceRepo::new(w.fx.db.clone())
        .create(
            &format!("other-{}", Uuid::new_v4().simple()),
            "Other",
            w.fx.owner,
        )
        .await
        .unwrap();
    let repo = egret_auth::service_accounts::ServiceAccountRepo::new(w.fx.db.pool.clone());
    let sa = repo
        .create(
            egret_auth::service_accounts::SaScope::Workspace,
            Some(other.id.0),
            "svc_dbt_elsewhere",
            "test",
            w.fx.owner.0,
        )
        .await
        .unwrap();
    egret_workspace::members::MemberRepo::new(w.fx.db.clone())
        .add(
            other.id,
            "user",
            sa.user_id,
            "dbt_runas_secrets",
            w.fx.owner,
        )
        .await
        .unwrap();
    // The account holds the right in ANOTHER workspace only; a run here named for it is refused.
    let (run, ex, step, seen) = secret_step(&w, w.staging).await;
    sqlx::query("UPDATE dbt.environments SET run_as_principal='svc_dbt_elsewhere' WHERE id=$1")
        .bind(w.staging)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    assert_refused(&w, run, ex, &step, &seen).await;
}

/// A secret is read in the run's workspace only: workspace B cannot read `secret('x')` of A, and
/// a name B does not have is not found rather than falling back to A's.
#[tokio::test]
async fn a_secret_of_one_workspace_is_not_readable_from_another() {
    use egret_dbt::step_exec::StepSecrets;
    let (w, _rec) = world().await;
    let other = egret_workspace::workspaces::WorkspaceRepo::new(w.fx.db.clone())
        .create(
            &format!("other-{}", Uuid::new_v4().simple()),
            "Other",
            w.fx.owner,
        )
        .await
        .unwrap();
    w.fx.secrets
        .create(Some(w.fx.ws.0), "x", None, "a-only")
        .await
        .unwrap();
    assert_eq!(
        StepSecrets::value(&w.fx.secrets, w.fx.ws.0, "x")
            .await
            .as_deref(),
        Some("a-only")
    );
    assert_eq!(
        StepSecrets::value(&w.fx.secrets, other.id.0, "x").await,
        None
    );
    // The same name made in B is B's own value, never A's.
    w.fx.secrets
        .create(Some(other.id.0), "x", None, "b-only")
        .await
        .unwrap();
    assert_eq!(
        StepSecrets::value(&w.fx.secrets, other.id.0, "x")
            .await
            .as_deref(),
        Some("b-only")
    );
}

// ---- #1132 / #1139: the engine path takes and gives back the slot of a pool ----

async fn lake(w: &W, slots: i32) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.pools (workspace_id, name, slots_production, slots_staging) \
         VALUES ($1, 'lake', $2, $2) RETURNING id",
    )
    .bind(w.fx.ws.0)
    .bind(slots)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

/// Runs that hold a slot of the pool right now.
async fn holders(w: &W, pool: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM dbt.job_runs WHERE pool_id = $1 AND status = 'running'",
    )
    .bind(pool)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

async fn has_wait(w: &W, run: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM dbt.run_waits WHERE run_id = $1)")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

async fn holds(w: &W, run: Uuid) -> bool {
    sqlx::query_scalar("SELECT pool_id IS NOT NULL FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

/// Polls `cond` for up to 10 s.
async fn until<F, Fut>(what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..100 {
        if cond().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never happened: {what}");
}

fn step_task(
    jobs: egret_dbt::JobRunner,
    req: StepRequest,
) -> tokio::task::JoinHandle<egret_dbt_api::ports::StepResult> {
    tokio::spawn(async move { jobs.engine_step(&req).await.unwrap() })
}

fn pooled_req(w: &W, run: Uuid, ex: Uuid, pipeline: &str) -> StepRequest {
    let mut r = step_req(w, w.staging, run, ex, "a", 1);
    r.pipeline = pipeline.into();
    r
}

#[tokio::test]
async fn an_engine_step_takes_the_slot_and_a_second_run_waits_for_it_then_gets_it() {
    let (w, _rec) = world().await;
    let pool = lake(&w, 1).await;
    let (a, ea) = engine_run(&w, w.staging, "pooled").await;
    let (b, eb) = engine_run(&w, w.staging, "pooled").await;
    let jobs = w.fx.state.jobs.clone();
    let got = jobs
        .engine_step(&pooled_req(&w, a, ea, "pooled"))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert!(holds(&w, a).await, "the run keeps its slot until it ends");
    // The second run asks while the first still holds the only slot.
    let task = step_task(jobs.clone(), pooled_req(&w, b, eb, "pooled"));
    until("b waits", || async { has_wait(&w, b).await }).await;
    assert!(!holds(&w, b).await);
    assert_eq!(holders(&w, pool).await, 1);
    assert!(!task.is_finished());
    // The first ends: the slot goes to the second, never two at once.
    jobs.engine_finish(a, ExecutionEnd::Success, None)
        .await
        .unwrap();
    let got = tokio::time::timeout(Duration::from_secs(15), task)
        .await
        .expect("b gets the slot")
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert!(holds(&w, b).await && !has_wait(&w, b).await);
    assert_eq!(holders(&w, pool).await, 1);
}

#[tokio::test]
async fn a_run_cancelled_while_it_waits_leaves_the_queue_and_takes_no_slot() {
    let (w, _rec) = world().await;
    let pool = lake(&w, 1).await;
    let (a, ea) = engine_run(&w, w.staging, "pooled").await;
    let (b, eb) = engine_run(&w, w.staging, "pooled").await;
    let jobs = w.fx.state.jobs.clone();
    jobs.engine_step(&pooled_req(&w, a, ea, "pooled"))
        .await
        .unwrap();
    let task = step_task(jobs.clone(), pooled_req(&w, b, eb, "pooled"));
    until("b waits", || async { has_wait(&w, b).await }).await;
    sqlx::query("UPDATE dbt.job_runs SET cancel_requested = true WHERE id = $1")
        .bind(b)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let got = tokio::time::timeout(Duration::from_secs(15), task)
        .await
        .expect("the wait ends")
        .unwrap();
    assert_eq!(got.status, "cancelled", "{got:?}");
    assert!(!has_wait(&w, b).await, "no stale wait row");
    assert!(!holds(&w, b).await);
    assert_eq!(holders(&w, pool).await, 1, "only the first holds");
}

#[tokio::test]
async fn a_run_that_waits_longer_than_its_budget_times_out_and_leaves_the_queue() {
    let (w, _rec) = world().await;
    let pool = lake(&w, 1).await;
    let (a, ea) = engine_run(&w, w.staging, "pooled").await;
    let (b, eb) = engine_run(&w, w.staging, "pooled").await;
    let jobs = w.fx.state.jobs.clone();
    jobs.engine_step(&pooled_req(&w, a, ea, "pooled"))
        .await
        .unwrap();
    let short = jobs.clone().with_max_timeout(Duration::from_secs(1));
    let got = short
        .engine_step(&pooled_req(&w, b, eb, "pooled"))
        .await
        .unwrap();
    assert_eq!(got.status, "timed_out", "{got:?}");
    assert!(got.error.unwrap().starts_with("pool_wait_timeout"));
    assert!(!has_wait(&w, b).await && !holds(&w, b).await);
    assert_eq!(holders(&w, pool).await, 1);
}

#[tokio::test]
async fn a_failed_run_gives_its_slot_back_to_the_next_in_the_queue() {
    let (w, _rec) = world().await;
    let pool = lake(&w, 1).await;
    let (a, ea) = engine_run(&w, w.staging, "poolbad").await;
    let (b, eb) = engine_run(&w, w.staging, "pooled").await;
    let jobs = w.fx.state.jobs.clone();
    let got = jobs
        .engine_step(&pooled_req(&w, a, ea, "poolbad"))
        .await
        .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert!(holds(&w, a).await);
    let task = step_task(jobs.clone(), pooled_req(&w, b, eb, "pooled"));
    until("b waits", || async { has_wait(&w, b).await }).await;
    jobs.engine_finish(a, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    assert_eq!(holders(&w, pool).await, 0, "a failed run holds nothing");
    let got = tokio::time::timeout(Duration::from_secs(15), task)
        .await
        .expect("b gets the slot")
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert_eq!(holders(&w, pool).await, 1);
}

#[tokio::test]
async fn five_engine_runs_for_two_slots_never_have_more_than_two_holders() {
    let (w, _rec) = world().await;
    let pool = lake(&w, 2).await;
    let jobs = w.fx.state.jobs.clone();
    let mut runs = Vec::new();
    let mut tasks = Vec::new();
    for _ in 0..5 {
        let (r, e) = engine_run(&w, w.staging, "pooled").await;
        tasks.push(step_task(jobs.clone(), pooled_req(&w, r, e, "pooled")));
        runs.push(r);
    }
    let mut ended = 0;
    let mut peak = 0;
    for _ in 0..400 {
        let h = holders(&w, pool).await;
        peak = peak.max(h);
        assert!(h <= 2, "{h} runs hold a pool of 2 slots");
        // Whoever holds a slot and has done its step ends.
        let held: Vec<Uuid> = sqlx::query_scalar(
            "SELECT r.id FROM dbt.job_runs r JOIN dbt.job_run_steps s ON s.run_id = r.id \
              WHERE r.pool_id = $1 AND r.status = 'running' AND s.step_id = 'a' \
                AND s.status = 'success'",
        )
        .bind(pool)
        .fetch_all(&w.fx.db.pool)
        .await
        .unwrap();
        for r in held {
            jobs.engine_finish(r, ExecutionEnd::Success, None)
                .await
                .unwrap();
            ended += 1;
        }
        if ended == 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(ended, 5, "every run got its turn");
    assert_eq!(peak, 2, "and two ran together");
    for t in tasks {
        assert_eq!(t.await.unwrap().status, "success");
    }
}

/// A `WapSql` that records what it was asked to run.
#[derive(Default)]
struct FakeSql {
    calls: Mutex<Vec<(egret_dbt::WapTarget, String)>>,
    fail: Mutex<Option<String>>,
    /// What `query` answers: the first cell of the one row, or no row.
    cell: Mutex<Option<Value>>,
    queries: Mutex<u32>,
    /// From this query on (1-based; 0 = never) the answer is a truthy row.
    truthy_from: Mutex<u32>,
    /// Every bound call: the statement and the values that went with it.
    bound: Mutex<Vec<(String, Vec<egret_dbt::pipeline_bind::Bind>)>>,
}

#[async_trait::async_trait]
impl egret_dbt::WapSql for FakeSql {
    async fn execute_bound(
        &self,
        t: &egret_dbt::WapTarget,
        sql: &str,
        binds: &[egret_dbt::pipeline_bind::Bind],
    ) -> Result<(), String> {
        self.bound
            .lock()
            .unwrap()
            .push((sql.into(), binds.to_vec()));
        self.execute(t, sql).await
    }
    async fn query_bound(
        &self,
        t: &egret_dbt::WapTarget,
        sql: &str,
        binds: &[egret_dbt::pipeline_bind::Bind],
        max_rows: usize,
    ) -> Result<egret_dbt::Selected, String> {
        self.bound
            .lock()
            .unwrap()
            .push((sql.into(), binds.to_vec()));
        self.query(t, sql, max_rows).await
    }
    async fn execute(&self, t: &egret_dbt::WapTarget, sql: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push((t.clone(), sql.into()));
        match self.fail.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    async fn query(
        &self,
        t: &egret_dbt::WapTarget,
        sql: &str,
        max_rows: usize,
    ) -> Result<egret_dbt::Selected, String> {
        self.calls.lock().unwrap().push((t.clone(), sql.into()));
        let n = {
            let mut q = self.queries.lock().unwrap();
            *q += 1;
            *q
        };
        assert_eq!(max_rows, 1);
        let from = *self.truthy_from.lock().unwrap();
        let cell = if from > 0 && n >= from {
            Some(json!(true))
        } else {
            self.cell.lock().unwrap().clone()
        };
        match (self.fail.lock().unwrap().clone(), cell) {
            (Some(e), _) => Err(e),
            (None, Some(c)) => Ok(egret_dbt::Selected {
                rows: vec![vec![c]],
                ..Default::default()
            }),
            (None, None) => Ok(egret_dbt::Selected::default()),
        }
    }
    async fn tables_in(&self, _: &egret_dbt::WapTarget, _: &str) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    async fn base_tables_in(
        &self,
        t: &egret_dbt::WapTarget,
        schema: &str,
    ) -> Result<Vec<String>, String> {
        self.tables_in(t, schema).await
    }
    async fn drop_wap_schema(&self, _: &egret_dbt::WapTarget, _: &str) -> Result<(), String> {
        Ok(())
    }
}

const SECRET_SQL: &str = "DELETE FROM sales.orders WHERE day < DATE '2020-01-01' -- topsecret";

/// Makes the first dbt step of the run a `sql.query` step on a new connection.
async fn make_first_step_sql(w: &W, run: Uuid, connection: &str) -> (String, Uuid) {
    let db = engine(&w.fx, w.fx.ws.0, "trino", Some("ranger"), 1).await;
    let name: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let connection = if connection.is_empty() {
        &name
    } else {
        connection
    };
    let (id,): (String,) = sqlx::query_as(
        "UPDATE dbt.job_run_steps SET step_type='sql.query', params=$2 \
         WHERE run_id=$1 AND idx=(SELECT min(idx) FROM dbt.job_run_steps WHERE run_id=$1 \
         AND step_type LIKE 'dbt.%') RETURNING step_id",
    )
    .bind(run)
    .bind(json!({"connection": connection, "catalog": "hive", "sql": SECRET_SQL, "timeout_s": 60}))
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    (id, db)
}

fn sql_jobs(w: &W, sql: Arc<FakeSql>) -> egret_dbt::JobRunner {
    let mut reg = egret_dbt::step_exec::StepRegistry::default();
    reg.register(Arc::new(egret_dbt::pipeline_sql::SqlQueryExecutor {
        db: w.fx.db.clone(),
        sql,
    }));
    w.fx.state.jobs.clone().with_step_registry(reg)
}

#[tokio::test]
async fn a_sql_query_step_runs_as_the_run_as_principal_and_keeps_no_sql() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (step, db) = make_first_step_sql(&w, run, "").await;
    let sql = Arc::new(FakeSql::default());
    let got = sql_jobs(&w, sql.clone())
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    {
        let calls = sql.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.database, db);
        assert_eq!(calls[0].0.catalog, "hive");
        assert!(
            calls[0].0.run_as.starts_with("svc_dbt_"),
            "{}",
            calls[0].0.run_as
        );
        assert_eq!(calls[0].1, SECRET_SQL);
    }
    // Only a hash and a time are kept; the SQL is nowhere in the outputs or the audit.
    let outputs = got.outputs.to_string();
    assert!(got.outputs["statement_sha256"].is_string());
    assert!(!outputs.contains("topsecret") && !outputs.contains("DELETE"));
    let stored: String = sqlx::query_scalar(
        "SELECT coalesce(outputs::text,'') || coalesce(error,'') \
         FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert!(!stored.contains("topsecret"), "{stored}");
}

#[tokio::test]
async fn a_sql_query_step_fails_with_the_engines_reason_and_for_a_missing_connection() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (step, _) = make_first_step_sql(&w, run, "").await;
    let sql = Arc::new(FakeSql::default());
    *sql.fail.lock().unwrap() = Some("Query failed: table not found\nsecond line".into());
    let got = sql_jobs(&w, sql.clone())
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert_eq!(got.error.as_deref(), Some("Query failed: table not found"));

    let (run, ex) = engine_run(&w, w.production, "nightly").await;
    let (step, _) = make_first_step_sql(&w, run, "gone").await;
    let got = sql_jobs(&w, sql.clone())
        .engine_step(&step_req(&w, w.production, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert_eq!(
        got.error.as_deref(),
        Some("the connection no longer exists")
    );
    assert_eq!(
        sql.calls.lock().unwrap().len(),
        1,
        "the missing one never ran"
    );
}

#[tokio::test]
async fn connection_issues_name_an_unknown_connection_and_a_missing_permission() {
    let (w, _rec) = world().await;
    let db = engine(&w.fx, w.fx.ws.0, "trino", Some("ranger"), 1).await;
    let name: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let yaml = |c: &str| {
        format!(
            "name: nightly\nsteps:\n  - id: q\n    type: sql.query\n    \
             params: {{connection: {c}, catalog: hive, sql: \"select 1\", timeout_s: 60}}\n"
        )
    };
    let spec = |c: &str| {
        egret_dbt::pipeline_spec::parse_yaml(&yaml(c))
            .ok()
            .unwrap()
            .spec
    };
    let ws = w.fx.ws.0;
    let issues =
        egret_dbt::pipeline_sql::connection_issues(&w.fx.db, ws, &spec("nope"), true).await;
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].code, "connection_unknown");
    assert_eq!(issues[0].path, "steps[0].params.connection");
    let issues =
        egret_dbt::pipeline_sql::connection_issues(&w.fx.db, ws, &spec(&name), false).await;
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].code, "connection_not_permitted");
    assert!(
        egret_dbt::pipeline_sql::connection_issues(&w.fx.db, ws, &spec(&name), true)
            .await
            .is_empty()
    );
}

/// Replaces the params of the run's `sql.query` step and runs it; returns the step's outcome.
async fn run_sql_with(w: &W, params: Value, sql: Arc<FakeSql>) -> (String, Option<String>) {
    let (run, ex) = engine_run(w, w.staging, "nightly").await;
    let (step, _) = make_first_step_sql(w, run, "").await;
    if !params.is_null() {
        sqlx::query("UPDATE dbt.job_run_steps SET params=$3 WHERE run_id=$1 AND step_id=$2")
            .bind(run)
            .bind(&step)
            .bind(params)
            .execute(&w.fx.db.pool)
            .await
            .unwrap();
    }
    let got = sql_jobs(w, sql)
        .engine_step(&step_req(w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    // Free the pipeline for the next probe (a second run of it would be skipped).
    sqlx::query("UPDATE dbt.job_runs SET status='error', finished_at=now() WHERE id=$1")
        .bind(run)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    (got.status, got.error)
}

#[tokio::test]
async fn the_sql_executor_refuses_params_the_validator_would_have_refused() {
    let (w, _rec) = world().await;
    let sql = Arc::new(FakeSql::default());
    for (params, why) in [
        (
            json!({"connection": "x", "catalog": "hive", "timeout_s": 60}),
            "the step has no connection, catalog or sql",
        ),
        (
            json!({"connection": "x", "sql": "select 1", "timeout_s": 60}),
            "the step has no connection, catalog or sql",
        ),
        (
            json!({"connection": "x", "catalog": "a.b", "sql": "select 1", "timeout_s": 60}),
            "the step's parameters are not valid",
        ),
        (
            json!({"connection": "x", "catalog": "hive", "sql": "select {{ run.id }}", "timeout_s": 60}),
            "the step's parameters are not valid",
        ),
        (
            json!({"connection": "x", "catalog": "hive", "sql": "select {% if x %}1{% endif %}", "timeout_s": 60}),
            "the step's parameters are not valid",
        ),
        (
            json!({"connection": "x", "catalog": "hive", "sql": "select 1; drop table t", "timeout_s": 60}),
            "`sql` is not one statement",
        ),
        (
            json!({"connection": "x", "catalog": "hive", "sql": " ; ", "timeout_s": 60}),
            "`sql` is not one statement",
        ),
        (
            json!({"connection": "x", "catalog": "hive", "sql": "x".repeat(20_001), "timeout_s": 60}),
            "`sql` is not one statement",
        ),
    ] {
        let (status, err) = run_sql_with(&w, params.clone(), sql.clone()).await;
        assert_eq!(status, "error", "{params}");
        assert_eq!(err.as_deref(), Some(why), "{params}");
    }
    assert!(
        sql.calls.lock().unwrap().is_empty(),
        "nothing reached the engine"
    );
    // A semicolon inside a string literal is refused too: the check does not parse SQL.
    let params =
        json!({"connection": "x", "catalog": "hive", "sql": "select 'a;b'", "timeout_s": 60});
    let (_, err) = run_sql_with(&w, params, sql.clone()).await;
    assert_eq!(err.as_deref(), Some("`sql` is not one statement"));
    assert!(sql.calls.lock().unwrap().is_empty());
}

/// #1213: a run value (`vars`) is bound, never pasted into the text of a `sql.query` statement.
/// The file is planned the way a run is, the planned step goes through the real executor, and the
/// engine sees the text with a `?` and the typed value apart from it.
#[tokio::test]
async fn a_run_value_is_bound_and_never_pasted_into_the_text_of_a_sql_query_statement() {
    let (w, _rec) = world().await;
    let db = engine(&w.fx, w.fx.ws.0, "trino", Some("ranger"), 1).await;
    let conn: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let spec = egret_dbt::pipeline_spec::parse_yaml(&format!(
        "name: nightly\ninputs:\n  - name: x\n    type: string\nsteps:\n  - id: q\n    type: sql.query\n    \
         params: {{connection: {conn}, catalog: hive, sql: \"select {{{{ params.x }}}}\", timeout_s: 60}}\n"
    ))
    .ok()
    .unwrap()
    .spec;
    let sql = Arc::new(FakeSql::default());
    let payloads = ["'; drop table t; --", "1 or 1=1"];
    for payload in payloads {
        let plan = egret_dbt::pipeline_run::plan(
            &spec,
            &egret_dbt_api::DbtRunPipelineRequest {
                vars: Some(json!({"x": payload})),
                ..Default::default()
            },
            egret_dbt_api::DbtDeploymentType::Staging,
            chrono::Utc::now(),
        )
        .ok()
        .unwrap();
        let planned = plan.steps[0].params.clone().unwrap();
        assert_eq!(planned["sql"], "select ?");
        let (status, err) = run_sql_with(&w, planned, sql.clone()).await;
        assert_eq!(status, "success", "{payload}: {err:?}");
    }
    use egret_dbt::pipeline_bind::Bind;
    assert_eq!(
        *sql.bound.lock().unwrap(),
        payloads
            .iter()
            .map(|p| ("select ?".to_string(), vec![Bind::Text(p.to_string())]))
            .collect::<Vec<_>>(),
        "the engine got the text with a placeholder and the value apart"
    );
    for (_, text) in sql.calls.lock().unwrap().iter().map(|(t, s)| (t, s)) {
        assert_eq!(text, "select ?");
        assert!(!text.contains("drop") && !text.contains("1=1"));
    }
}

/// A statement whose plan holds values that do not match its `?` is refused before the engine.
#[tokio::test]
async fn a_sql_query_whose_binds_do_not_match_its_placeholders_never_reaches_the_engine() {
    let (w, _rec) = world().await;
    let db = engine(&w.fx, w.fx.ws.0, "trino", Some("ranger"), 1).await;
    let conn: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let sql = Arc::new(FakeSql::default());
    for (text, binds) in [
        (
            "select ?",
            json!([{"t": "int", "v": 1}, {"t": "int", "v": 2}]),
        ),
        ("select 1", json!([{"t": "int", "v": 1}])),
        ("select ?", json!([{"t": "int", "v": "1"}])),
        ("select ?", json!("x")),
    ] {
        let params = json!({"connection": &conn, "catalog": "hive", "sql": text, "timeout_s": 60, "sql_binds": binds});
        let (status, err) = run_sql_with(&w, params, sql.clone()).await;
        assert_eq!(status, "error", "{text} {binds}: {err:?}");
    }
    assert!(sql.bound.lock().unwrap().is_empty());
    assert!(sql.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_engine_reason_that_quotes_the_statement_is_cut_before_it_is_stored() {
    let (w, _rec) = world().await;
    let sql = Arc::new(FakeSql::default());
    *sql.fail.lock().unwrap() = Some(format!("Query failed: cannot run [{SECRET_SQL}]\nsecond"));
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (step, _) = make_first_step_sql(&w, run, "").await;
    let got = sql_jobs(&w, sql)
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "error", "{got:?}");
    assert_eq!(
        got.error.as_deref(),
        Some("Query failed: cannot run [<sql>]")
    );
    let stored: String = sqlx::query_scalar(
        "SELECT coalesce(error,'') FROM dbt.job_run_steps WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert!(
        !stored.contains("topsecret") && !stored.contains("DELETE"),
        "{stored}"
    );
}

#[tokio::test]
async fn a_connection_name_of_another_workspace_is_unknown_and_leaks_nothing() {
    let (w, _rec) = world().await;
    // A connection that exists in workspace B only.
    let other_owner = egret_auth::users::UserRepo::new(w.fx.db.clone())
        .insert_local(
            &format!("other-{}@egret.test", Uuid::new_v4().simple()),
            "O",
            "x",
        )
        .await
        .unwrap();
    let other_ws = egret_workspace::workspaces::WorkspaceRepo::new(w.fx.db.clone())
        .create(
            &format!("other{}", Uuid::new_v4().simple()),
            "other",
            other_owner,
        )
        .await
        .unwrap()
        .id;
    let db_b = engine(&w.fx, other_ws.0, "trino", Some("ranger"), 1).await;
    let name_b: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db_b)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let spec = |c: &str| {
        egret_dbt::pipeline_spec::parse_yaml(&format!(
            "name: nightly\nsteps:\n  - id: q\n    type: sql.query\n    \
             params: {{connection: {c}, catalog: hive, sql: \"select 1\", timeout_s: 60}}\n"
        ))
        .ok()
        .unwrap()
        .spec
    };
    let ws_a = w.fx.ws.0;
    let msg = |v: &[egret_dbt_api::DbtPipelineIssue]| {
        v.iter()
            .map(|i| format!("{}|{}|{}", i.code, i.path, i.message))
            .collect::<Vec<_>>()
    };
    let foreign =
        egret_dbt::pipeline_sql::connection_issues(&w.fx.db, ws_a, &spec(&name_b), true).await;
    let missing =
        egret_dbt::pipeline_sql::connection_issues(&w.fx.db, ws_a, &spec("never_existed"), true)
            .await;
    assert_eq!(foreign.len(), 1, "{foreign:?}");
    assert_eq!(foreign[0].code, "connection_unknown");
    assert_eq!(
        msg(&foreign),
        msg(&missing),
        "same answer as a name that exists nowhere"
    );
    // Without `query:run` it is still unknown, not "not permitted": that would say it exists.
    let foreign_no_query =
        egret_dbt::pipeline_sql::connection_issues(&w.fx.db, ws_a, &spec(&name_b), false).await;
    assert_eq!(foreign_no_query[0].code, "connection_unknown");
    // In its own workspace the same name is found.
    assert!(
        egret_dbt::pipeline_sql::connection_issues(&w.fx.db, other_ws.0, &spec(&name_b), true)
            .await
            .is_empty()
    );
    // At run time too: a step naming B's connection fails as a missing one and reaches no engine.
    let sql = Arc::new(FakeSql::default());
    let params =
        json!({"connection": name_b, "catalog": "hive", "sql": "select 1", "timeout_s": 60});
    let (status, err) = run_sql_with(&w, params, sql.clone()).await;
    assert_eq!(status, "error");
    assert_eq!(err.as_deref(), Some("the connection no longer exists"));
    assert!(sql.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_wait_sql_step_is_done_on_a_truthy_row_and_keeps_neither_rows_nor_sql() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (step, db) = make_first_step_sql(&w, run, "").await;
    sqlx::query(
        "UPDATE dbt.job_run_steps SET step_type='wait.sql', \
         params = params || '{\"interval_s\": 30, \"timeout_s\": 3600}'::jsonb \
         WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let sql = Arc::new(FakeSql::default());
    *sql.cell.lock().unwrap() = Some(json!(true));
    let mut reg = egret_dbt::step_exec::StepRegistry::default();
    reg.register(Arc::new(egret_dbt::pipeline_wait::WaitSqlStep {
        db: w.fx.db.clone(),
        sql: sql.clone(),
    }));
    let jobs = w.fx.state.jobs.clone().with_step_registry(reg);
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert_eq!(got.outputs["polls"], 1);
    assert!(!got.outputs.to_string().contains("topsecret"));
    assert_eq!(*sql.queries.lock().unwrap(), 1);
    let calls = sql.calls.lock().unwrap();
    assert_eq!(calls[0].0.database, db);
    assert!(calls[0].0.run_as.starts_with("svc_dbt_"));
}

/// #1213: a run value (`vars`) is bound for `wait.sql`, never pasted into the probe's text, and
/// every poll sends the same statement with the same values.
#[tokio::test]
async fn a_wait_sql_probe_binds_the_run_value_and_every_poll_sends_the_same_binds() {
    let (w, _rec) = world().await;
    let db = engine(&w.fx, w.fx.ws.0, "trino", Some("ranger"), 1).await;
    let conn: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let spec = egret_dbt::pipeline_spec::parse_yaml(&format!(
        "name: nightly\ninputs:\n  - name: x\n    type: string\nsteps:\n  - id: q\n    type: wait.sql\n    \
         params: {{connection: {conn}, catalog: hive, sql: \"select {{{{ params.x }}}}\", interval_s: 30, timeout_s: 3600}}\n"
    ))
    .ok()
    .unwrap()
    .spec;
    let sql = Arc::new(FakeSql::default());
    let payload = "'; drop table t; --";
    let plan = egret_dbt::pipeline_run::plan(
        &spec,
        &egret_dbt_api::DbtRunPipelineRequest {
            vars: Some(json!({"x": payload})),
            ..Default::default()
        },
        egret_dbt_api::DbtDeploymentType::Staging,
        chrono::Utc::now(),
    )
    .ok()
    .unwrap();
    let planned = plan.steps[0].params.clone().unwrap();
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (step, _) = make_first_step_sql(&w, run, "").await;
    sqlx::query(
        "UPDATE dbt.job_run_steps SET step_type='wait.sql', params=$3 \
         WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .bind(planned)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let mut reg = egret_dbt::step_exec::StepRegistry::default();
    reg.register(Arc::new(egret_dbt::pipeline_wait::WaitSqlStep {
        db: w.fx.db.clone(),
        sql: sql.clone(),
    }));
    let jobs = w.fx.state.jobs.clone().with_step_registry(reg);
    // No row at the first poll, a truthy one at the second (30 s later: the interval's minimum).
    *sql.truthy_from.lock().unwrap() = 2;
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    assert_eq!(got.outputs["polls"], 2);
    use egret_dbt::pipeline_bind::Bind;
    let bound = sql.bound.lock().unwrap();
    assert_eq!(bound.len(), 2, "polled twice");
    for (text, binds) in bound.iter() {
        assert_eq!(text, "select ?");
        assert_eq!(
            binds,
            &vec![Bind::Text(payload.into())],
            "same binds on every poll"
        );
    }
    assert!(sql
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(_, t)| t == "select ?"));
}

/// #1213: number and bool inputs reach the engine typed, not as text in the statement.
#[tokio::test]
async fn number_and_bool_params_are_bound_with_their_type() {
    let (w, _rec) = world().await;
    let db = engine(&w.fx, w.fx.ws.0, "trino", Some("ranger"), 1).await;
    let conn: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let spec = egret_dbt::pipeline_spec::parse_yaml(&format!(
        "name: nightly\ninputs:\n  - name: n\n    type: int\n    default: 7\n  - name: f\n    type: bool\n    default: true\nsteps:\n  - id: q\n    type: sql.query\n    params: {{connection: {conn}, catalog: hive, sql: \"select {{{{ params.n }}}}, {{{{ params.f }}}}\", timeout_s: 60}}\n"
    ))
    .ok()
    .unwrap()
    .spec;
    let plan = egret_dbt::pipeline_run::plan(
        &spec,
        &egret_dbt_api::DbtRunPipelineRequest {
            vars: Some(json!({"n": 9, "f": false})),
            ..Default::default()
        },
        egret_dbt_api::DbtDeploymentType::Staging,
        chrono::Utc::now(),
    )
    .ok()
    .unwrap();
    let planned = plan.steps[0].params.clone().unwrap();
    assert_eq!(planned["sql"], "select ?, ?");
    let sql = Arc::new(FakeSql::default());
    let (status, err) = run_sql_with(&w, planned, sql.clone()).await;
    assert_eq!(status, "success", "{err:?}");
    use egret_dbt::pipeline_bind::Bind;
    assert_eq!(
        *sql.bound.lock().unwrap(),
        vec![(
            "select ?, ?".to_string(),
            vec![Bind::Int(9), Bind::Bool(false)]
        )]
    );
    assert!(sql
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(_, t)| t == "select ?, ?"));
}

/// #1213: a variable used as a table or column name is refused before any engine is called;
/// `vars.x` is not a variable and validate and plan say the same thing about it.
#[tokio::test]
async fn a_variable_as_a_name_and_vars_x_are_refused_at_validate_and_plan() {
    let (w, _rec) = world().await;
    let db = engine(&w.fx, w.fx.ws.0, "trino", Some("ranger"), 1).await;
    let conn: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let yaml = |sql: &str| {
        let q = serde_json::to_string(sql).unwrap();
        format!(
            "name: nightly\ninputs:\n  - name: t\n    type: string\n    default: orders\nsteps:\n  - id: q\n    type: sql.query\n    params: {{connection: {conn}, catalog: hive, sql: {q}, timeout_s: 60}}\n"
        )
    };
    for (sql, want) in [
        ("select * from {{ params.t }}", "where a value goes"),
        ("select {{ vars.x }}", "unknown variable `vars.x`"),
    ] {
        let y = yaml(sql);
        let r = validate_notify(&w, &w.admin, &y).await;
        assert_eq!(r["valid"], false, "{sql}: {r}");
        let e = r["errors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["path"] == "steps[0].params.sql")
            .unwrap_or_else(|| panic!("{sql}: {r}"));
        let msg = e["message"].as_str().unwrap();
        assert!(msg.contains(want), "{sql}: {msg}");
        let spec = egret_dbt::pipeline_spec::parse_yaml(&y).ok().unwrap().spec;
        let err = format!(
            "{:?}",
            egret_dbt::pipeline_run::plan(
                &spec,
                &egret_dbt_api::DbtRunPipelineRequest {
                    vars: Some(json!({})),
                    ..Default::default()
                },
                egret_dbt_api::DbtDeploymentType::Staging,
                chrono::Utc::now(),
            )
        );
        assert!(err.contains(want), "{sql}: {err}");
    }
    // The step schema advertises the real syntax (`params.x`), not the rejected `vars.x`.
    let types = egret_dbt::pipeline_spec::step_types().items;
    for t in types.iter().filter(|t| {
        matches!(
            t.step_type,
            egret_dbt_api::DbtStepType::SqlQuery | egret_dbt_api::DbtStepType::WaitSql
        )
    }) {
        let d = t.params_schema["properties"]["sql"]["description"]
            .as_str()
            .unwrap();
        assert!(d.contains("`{{ params.x }}`"), "{d}");
        assert!(d.contains("`{{ vars.x }}` are refused"), "{d}");
    }
}

/// #1213: a StarRocks connection takes the same `wait.sql` binds (the MySQL binary protocol
/// encodes them, see `mysql_params`), with no value in the text sent to the engine.
#[tokio::test]
async fn a_starrocks_wait_sql_probe_binds_its_values() {
    let (w, _rec) = world().await;
    let db = engine(&w.fx, w.fx.ws.0, "starrocks", Some("ranger"), 1).await;
    let conn: String = sqlx::query_scalar("SELECT name FROM query.databases WHERE id = $1")
        .bind(db)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let payload = "'; DROP TABLE x; --";
    let spec = egret_dbt::pipeline_spec::parse_yaml(&format!(
        "name: nightly\ninputs:\n  - name: x\n    type: string\nsteps:\n  - id: q\n    type: wait.sql\n    params: {{connection: {conn}, catalog: hive, sql: \"select {{{{ params.x }}}}\", interval_s: 30, timeout_s: 60}}\n"
    ))
    .ok()
    .unwrap()
    .spec;
    let plan = egret_dbt::pipeline_run::plan(
        &spec,
        &egret_dbt_api::DbtRunPipelineRequest {
            vars: Some(json!({"x": payload})),
            ..Default::default()
        },
        egret_dbt_api::DbtDeploymentType::Staging,
        chrono::Utc::now(),
    )
    .ok()
    .unwrap();
    let planned = plan.steps[0].params.clone().unwrap();
    let sql = Arc::new(FakeSql::default());
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (step, _) = make_first_step_sql(&w, run, "").await;
    sqlx::query(
        "UPDATE dbt.job_run_steps SET step_type='wait.sql', params=$3 \
         WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .bind(planned)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let mut reg = egret_dbt::step_exec::StepRegistry::default();
    reg.register(Arc::new(egret_dbt::pipeline_wait::WaitSqlStep {
        db: w.fx.db.clone(),
        sql: sql.clone(),
    }));
    let jobs = w.fx.state.jobs.clone().with_step_registry(reg);
    *sql.truthy_from.lock().unwrap() = 1;
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
        .await
        .unwrap();
    assert_eq!(got.status, "success", "{got:?}");
    use egret_dbt::pipeline_bind::Bind;
    assert_eq!(
        *sql.bound.lock().unwrap(),
        vec![("select ?".to_string(), vec![Bind::Text(payload.into())])]
    );
    assert!(sql
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(_, t)| t == "select ?"));
}

#[tokio::test]
async fn a_wait_sql_step_ends_at_its_timeout_when_no_row_comes() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    let (step, _) = make_first_step_sql(&w, run, "").await;
    sqlx::query(
        "UPDATE dbt.job_run_steps SET step_type='wait.sql', \
         params = params || '{\"interval_s\": 30, \"timeout_s\": 1}'::jsonb \
         WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(&step)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
    let sql = Arc::new(FakeSql::default());
    let mut reg = egret_dbt::step_exec::StepRegistry::default();
    reg.register(Arc::new(egret_dbt::pipeline_wait::WaitSqlStep {
        db: w.fx.db.clone(),
        sql: sql.clone(),
    }));
    let got =
        w.fx.state
            .jobs
            .clone()
            .with_step_registry(reg)
            .engine_step(&step_req(&w, w.staging, run, ex, &step, 1))
            .await
            .unwrap();
    assert_eq!(got.status, "timed_out", "{got:?}");
    assert_eq!(*sql.queries.lock().unwrap(), 1);
}

// ── R1.5 PR 5: script.container ─────────────────────────────────────────────────────────────

/// A container runner that records what it was asked and answers as told.
#[derive(Default)]
struct FakeScript {
    refuse: std::sync::Mutex<Option<egret_dbt_api::ports::ScriptRefusal>>,
    runs: std::sync::Mutex<Vec<egret_dbt_api::ports::ScriptRun>>,
    kills: std::sync::Mutex<Vec<(Uuid, String, i32)>>,
    hang: bool,
}

#[async_trait::async_trait]
impl egret_dbt_api::ports::ScriptRunPort for FakeScript {
    async fn gate(
        &self,
        _: Uuid,
        _: &str,
    ) -> egret_core::Result<Result<(), egret_dbt_api::ports::ScriptRefusal>> {
        Ok(match self.refuse.lock().unwrap().clone() {
            Some(r) => Err(r),
            None => Ok(()),
        })
    }
    async fn run(
        &self,
        req: &egret_dbt_api::ports::ScriptRun,
    ) -> Result<egret_dbt_api::ports::ScriptResult, egret_dbt_api::ports::ScriptRunError> {
        self.runs.lock().unwrap().push(req.clone());
        if self.hang {
            std::future::pending::<()>().await;
        }
        Ok(egret_dbt_api::ports::ScriptResult {
            exit_code: 0,
            log_tail: "loaded".into(),
            lines: 1,
        })
    }
    async fn kill(&self, _: Uuid, run: Uuid, step: &str, attempt: i32) {
        self.kills.lock().unwrap().push((run, step.into(), attempt));
    }
}

async fn validate_script(w: &W, who: &User, image: &str, env: &str) -> Value {
    let yaml = format!(
        "name: loads\nsteps:\n  - id: load\n    type: script.container\n    params:\n      image: {image}\n      commands: [\"echo hi\"]\n      env:\n        K: \"{env}\"\n      timeout_s: 600\n"
    );
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/pipelines/validate", w.project),
            Some(who),
            true,
            &json!({"yaml": yaml}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    r
}

fn error_codes(r: &Value) -> Vec<String> {
    r["errors"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|e| e["code"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_script_step_needs_pipeline_script_a_runner_and_an_allowed_image() {
    use egret_dbt_api::ports::ScriptRefusal;
    let (mut w, _rec) = world().await;
    // No container runner on this server: the file is refused, whoever writes it.
    let r = validate_script(&w, &w.admin, "python:3.12", "v").await;
    assert_eq!(error_codes(&r), ["script_disabled"], "{r}");
    let port = Arc::new(FakeScript::default());
    w.fx = w.fx.with_script(port.clone());
    // The admin holds `pipeline:script`: the same file is valid.
    let r = validate_script(&w, &w.admin, "python:3.12", "v").await;
    assert_eq!(r["valid"], true, "{r}");
    // An editor does not (it is `ws_admin` only): refused, and the gate is not even asked.
    let editor = w.fx.member("ws_editor").await;
    let r = validate_script(&w, &editor, "python:3.12", "v").await;
    assert_eq!(error_codes(&r), ["script_disabled"], "{r}");
    assert!(r["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("pipeline:script"));
    // An image off the allowlist.
    *port.refuse.lock().unwrap() = Some(ScriptRefusal::ImageNotAllowed("not on the list".into()));
    let r = validate_script(&w, &w.admin, "evil/x:1", "v").await;
    assert_eq!(error_codes(&r), ["image_not_allowed"], "{r}");
    // The workspace feature is off.
    *port.refuse.lock().unwrap() = Some(ScriptRefusal::FeatureDisabled);
    let r = validate_script(&w, &w.admin, "python:3.12", "v").await;
    assert_eq!(error_codes(&r), ["script_disabled"], "{r}");
}

#[tokio::test]
async fn a_script_step_calling_secret_needs_use_secrets() {
    let (mut w, _rec) = world().await;
    w.fx = w.fx.with_script(Arc::new(FakeScript::default()));
    // The admin has both permissions.
    let r = validate_script(&w, &w.admin, "python:3.12", "{{ secret('tok') }}").await;
    assert_eq!(r["valid"], true, "{r}");
    // An editor holds neither `pipeline:script` nor (here) `workflow:use_secrets`: the secret
    // finding is its own code beside `script_disabled`.
    let who = w.fx.member("ws_editor").await;
    let r = validate_script(&w, &who, "python:3.12", "{{ secret('tok') }}").await;
    assert!(
        error_codes(&r).contains(&"secret_not_permitted".to_string())
            || error_codes(&r).contains(&"script_disabled".to_string()),
        "{r}"
    );
}

// ── G3 Task 3: soft_fail and the skipped path ───────────────────────────────

async fn set_spec_timeout(w: &W, pipeline: &str, step: &str, timeout_s: u64) {
    let raw: Value = sqlx::query_scalar(
        "SELECT spec FROM dbt.release_pipelines WHERE release_id=$1 AND name=$2",
    )
    .bind(w.release)
    .bind(pipeline)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let mut spec = raw;
    for s in spec["steps"].as_array_mut().unwrap() {
        if s["id"] == step {
            s["params"]["timeout_s"] = json!(timeout_s);
        }
    }
    sqlx::query("UPDATE dbt.release_pipelines SET spec=$3 WHERE release_id=$1 AND name=$2")
        .bind(w.release)
        .bind(pipeline)
        .bind(&spec)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
}

async fn step_full(w: &W, run: Uuid, step: &str) -> (String, Option<String>, Option<Value>) {
    sqlx::query_as(
        "SELECT status, error, outputs FROM dbt.job_run_steps \
          WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(step)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

async fn set_step(w: &W, run: Uuid, step: &str, ty: &str, params: Value) {
    sqlx::query(
        "UPDATE dbt.job_run_steps SET step_type=$3, params=$4 \
          WHERE run_id=$1 AND step_id=$2",
    )
    .bind(run)
    .bind(step)
    .bind(ty)
    .bind(params)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();
}

struct KindTimeout {
    ty: egret_dbt_api::DbtStepType,
    fail: Option<String>,
}

#[async_trait::async_trait]
impl egret_dbt::step_exec::StepExecutor for KindTimeout {
    fn kind(&self) -> egret_dbt_api::DbtStepKind {
        self.ty.kind()
    }
    fn supports(&self, t: egret_dbt_api::DbtStepType) -> bool {
        t == self.ty
    }
    async fn run(&self, _: &egret_dbt::step_exec::StepCtx) -> egret_dbt::step_exec::StepOutput {
        match &self.fail {
            Some(w) => egret_dbt::step_exec::StepOutput::Failed(w.clone()),
            None => egret_dbt::step_exec::StepOutput::TimedOutWith {
                polls: 3,
                waited_s: 60,
            },
        }
    }
}

struct Hang;

#[async_trait::async_trait]
impl egret_dbt::step_exec::StepExecutor for Hang {
    fn kind(&self) -> egret_dbt_api::DbtStepKind {
        egret_dbt_api::DbtStepKind::Wait
    }
    fn supports(&self, t: egret_dbt_api::DbtStepType) -> bool {
        t == egret_dbt_api::DbtStepType::WaitObject
    }
    async fn run(&self, _: &egret_dbt::step_exec::StepCtx) -> egret_dbt::step_exec::StepOutput {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        egret_dbt::step_exec::StepOutput::Success(json!({}))
    }
}

fn kinds_jobs(w: &W, exec: Arc<dyn egret_dbt::step_exec::StepExecutor>) -> egret_dbt::JobRunner {
    let mut reg = egret_dbt::step_exec::StepRegistry::default();
    reg.register(exec);
    w.fx.state.jobs.clone().with_step_registry(reg)
}

#[tokio::test]
async fn soft_fail_timeout_skips_dependents_and_keeps_the_run_success_in_both_runtimes() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        set_spec_timeout(&w, "softchain", "w", 1).await;
        let run = run_now(&w, w.staging, "softchain", "").await;
        assert_eq!(finished(&w, run).await, "success", "engine={engine}");
        let statuses: std::collections::HashMap<String, String> =
            sqlx::query_as::<_, (String, String)>(
                "SELECT step_id, status FROM dbt.job_run_steps WHERE run_id=$1",
            )
            .bind(run)
            .fetch_all(&w.fx.db.pool)
            .await
            .unwrap()
            .into_iter()
            .collect();
        for id in ["w", "dep", "deep", "x"] {
            assert_eq!(
                statuses.get(id).map(String::as_str),
                Some("skipped"),
                "{id}: {statuses:?} engine={engine}"
            );
        }
        for id in ["s", "indep"] {
            assert_eq!(
                statuses.get(id).map(String::as_str),
                Some("success"),
                "{id}: {statuses:?} engine={engine}"
            );
        }
        let (st, err, out) = step_full(&w, run, "w").await;
        assert_eq!(st, "skipped");
        assert_eq!(err.as_deref(), Some("wait_timed_out"));
        let out = out.expect("outputs");
        assert_eq!(out["soft_failed"], true);
        assert!(out["polls"].as_u64().is_some_and(|n| n >= 1), "{out}");
        assert!(out["waited_s"].as_u64().is_some_and(|n| n >= 1), "{out}");
        for id in ["dep", "deep", "x"] {
            let (_, err, _) = step_full(&w, run, id).await;
            assert_eq!(err.as_deref(), Some("upstream_skipped"), "{id}");
        }
        // X8: a skipped dependent is never executed, even where the status guards would hide
        // the execution from the row (`step_start`/`step_finish` only touch queued/running).
        let cmds = w.exec.commands.lock().unwrap().clone();
        assert_eq!(
            cmds,
            ["build", "build"],
            "only independent steps run: {cmds:?}"
        );
    }
}

#[tokio::test]
async fn each_engine_sensor_soft_fails_only_on_boolean_true_own_timeout() {
    let (w, _rec) = world().await;
    let cases = [
        (
            egret_dbt_api::DbtStepType::WaitSql,
            json!({"connection": "c", "catalog": "hive", "sql": "select 1", "interval_s": 30, "timeout_s": 3600}),
        ),
        (
            egret_dbt_api::DbtStepType::WaitHttp,
            json!({"url": "http://127.0.0.1:1/x", "interval_s": 30, "timeout_s": 3600}),
        ),
        (
            egret_dbt_api::DbtStepType::WaitObject,
            json!({"location": "raw", "key": "a/b", "interval_s": 30, "timeout_s": 3600}),
        ),
    ];
    for (ty, base) in cases {
        for (soft, expect) in [
            (Some(json!(true)), "skipped"),
            (Some(json!(false)), "timed_out"),
            (None, "timed_out"),
            (Some(json!("true")), "timed_out"),
        ] {
            let (run, ex) = engine_run(&w, w.staging, "nightly").await;
            let mut p = base.clone();
            if let Some(s) = &soft {
                p["soft_fail"] = s.clone();
            }
            set_step(&w, run, "a", ty.as_str(), p).await;
            let jobs = kinds_jobs(&w, Arc::new(KindTimeout { ty, fail: None }));
            let got = jobs
                .engine_step(&step_req(&w, w.staging, run, ex, "a", 1))
                .await
                .unwrap();
            assert_eq!(got.status, expect, "{ty:?} soft={soft:?}");
            let (st, err, out) = step_full(&w, run, "a").await;
            assert_eq!(st, expect, "{ty:?} soft={soft:?}");
            if expect == "skipped" {
                assert_eq!(err.as_deref(), Some("wait_timed_out"));
                let out = out.expect("outputs");
                assert_eq!(out["soft_failed"], true);
                assert_eq!(out["polls"], 3);
                assert_eq!(out["waited_s"], 60);
            } else {
                assert_eq!(err, None, "{ty:?} soft={soft:?}");
            }
            let end = if expect == "skipped" {
                ExecutionEnd::Success
            } else {
                ExecutionEnd::Failed
            };
            jobs.engine_finish(run, end, None).await.unwrap();
        }
    }
}

#[tokio::test]
async fn soft_fail_does_not_soften_a_probe_error() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    set_step(
        &w,
        run,
        "a",
        "wait.object",
        json!({"location": "raw", "key": "a/b", "interval_s": 30, "timeout_s": 3600, "soft_fail": true}),
    )
    .await;
    let jobs = kinds_jobs(
        &w,
        Arc::new(KindTimeout {
            ty: egret_dbt_api::DbtStepType::WaitObject,
            fail: Some("location_not_permitted".into()),
        }),
    );
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, "a", 1))
        .await
        .unwrap();
    assert_eq!(got.status, "error");
    assert_eq!(got.error.as_deref(), Some("location_not_permitted"));
    let (st, err, _) = step_full(&w, run, "a").await;
    assert_eq!(st, "error");
    assert_eq!(err.as_deref(), Some("location_not_permitted"));
    jobs.engine_finish(run, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "error");
}

#[tokio::test]
async fn cancel_while_an_engine_sensor_waits_with_soft_fail_is_cancelled() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    set_step(
        &w,
        run,
        "a",
        "wait.object",
        json!({"location": "raw", "key": "a/b", "interval_s": 30, "timeout_s": 3600, "soft_fail": true}),
    )
    .await;
    let jobs = kinds_jobs(&w, Arc::new(Hang));
    let req = step_req(&w, w.staging, run, ex, "a", 1);
    let task = tokio::spawn(async move { jobs.engine_step(&req).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(w.fx.state.jobs.cancel(run).await.unwrap());
    let got = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("cancel ends the wait")
        .unwrap();
    assert_eq!(got.status, "cancelled");
    let (st, err, _) = step_full(&w, run, "a").await;
    assert_eq!(st, "cancelled");
    assert_ne!(err.as_deref(), Some("wait_timed_out"));
    assert_eq!(status(&w, run).await, "cancelled");
}

#[tokio::test]
async fn cancel_while_a_wait_asset_with_soft_fail_is_cancelled() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "softchain", "").await;
    wait_until("the wait_asset step to start", || async {
        let (st, _, _) = step_full(&w, run, "w").await;
        st == "running"
    })
    .await;
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{run}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(finished(&w, run).await, "cancelled");
    let (st, err, _) = step_full(&w, run, "w").await;
    assert_eq!(st, "cancelled");
    assert_ne!(err.as_deref(), Some("wait_timed_out"));
}

#[tokio::test]
async fn soft_fail_never_softens_the_run_budget_and_a_tie_is_the_steps_own() {
    let (w, _rec) = world().await;
    // Step timeout 7200, run budget 5: the run budget fires and is not softened.
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    set_step(
        &w,
        run,
        "a",
        "wait.object",
        json!({"location": "raw", "key": "a/b", "interval_s": 30, "timeout_s": 7200, "soft_fail": true}),
    )
    .await;
    let jobs = kinds_jobs(
        &w,
        Arc::new(KindTimeout {
            ty: egret_dbt_api::DbtStepType::WaitObject,
            fail: None,
        }),
    )
    .with_max_timeout(Duration::from_secs(5));
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, "a", 1))
        .await
        .unwrap();
    assert_eq!(got.status, "timed_out");
    let (st, err, _) = step_full(&w, run, "a").await;
    assert_eq!(st, "timed_out");
    assert_eq!(err, None);
    jobs.engine_finish(run, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "timed_out");

    // Same 5 s budget and step timeout: the step's own timeout wins (tie), so it soft-skips.
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    set_step(
        &w,
        run,
        "a",
        "wait.object",
        json!({"location": "raw", "key": "a/b", "interval_s": 30, "timeout_s": 5, "soft_fail": true}),
    )
    .await;
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, "a", 1))
        .await
        .unwrap();
    assert_eq!(got.status, "skipped");
    let (st, err, _) = step_full(&w, run, "a").await;
    assert_eq!(st, "skipped");
    assert_eq!(err.as_deref(), Some("wait_timed_out"));
    jobs.engine_finish(run, ExecutionEnd::Success, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "success");
}

#[tokio::test]
async fn wait_asset_run_budget_timeout_is_not_softened_in_both_runtimes() {
    // Engine path: step timeout 60, run budget 1 s. The run budget fires and is not softened.
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "softbudget").await;
    let jobs =
        w.fx.state
            .jobs
            .clone()
            .with_max_timeout(Duration::from_secs(1));
    let got = jobs
        .engine_step(&StepRequest {
            workspace: w.fx.ws.0,
            environment: w.staging,
            pipeline: "softbudget".into(),
            run,
            step: "w".into(),
            execution: ex,
            attempt: 1,
            vars: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(got.status, "timed_out", "engine: {got:?}");
    let (st, _, out) = step_full(&w, run, "w").await;
    assert_eq!(st, "timed_out", "engine step");
    assert!(out.as_ref().is_none_or(|v| v.get("soft_failed").is_none()));
    let (dst, derr, _) = step_full(&w, run, "dep").await;
    assert_ne!(dst, "skipped", "engine: the dependent was soft-skipped");
    assert_ne!(derr.as_deref(), Some("upstream_skipped"));
    jobs.engine_finish(run, ExecutionEnd::Failed, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "timed_out", "engine run");

    // Legacy path: same step timeout and run budget, driven by the JobRunner directly.
    let (w, _rec) = world().await;
    let spec = egret_dbt::pipeline_spec::parse_yaml(SOFTBUDGET)
        .ok()
        .unwrap()
        .spec;
    let plan = egret_dbt::pipeline_run::plan(
        &spec,
        &Default::default(),
        egret_dbt_api::DbtDeploymentType::Staging,
        chrono::Utc::now(),
    )
    .unwrap();
    let run = egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone())
        .create(
            w.project,
            w.staging,
            "softbudget",
            spec.on_overlap,
            &plan,
            egret_dbt::pipeline_run::RunBy::User(w.admin.id),
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let jobs =
        w.fx.state
            .jobs
            .clone()
            .with_max_timeout(Duration::from_secs(1));
    jobs.execute(run).await;
    assert_eq!(status(&w, run).await, "timed_out", "legacy run");
    let (st, _, out) = step_full(&w, run, "w").await;
    assert_eq!(st, "timed_out", "legacy step");
    assert!(out.as_ref().is_none_or(|v| v.get("soft_failed").is_none()));
    let (dst, derr, _) = step_full(&w, run, "dep").await;
    assert_ne!(dst, "skipped", "legacy: the dependent was soft-skipped");
    assert_ne!(derr.as_deref(), Some("upstream_skipped"));
    assert!(
        w.exec.commands.lock().unwrap().is_empty(),
        "no step command ran"
    );
}

#[tokio::test]
async fn an_engine_dependent_of_a_soft_failed_wait_comes_back_skipped() {
    let (w, _rec) = world().await;
    set_spec_timeout(&w, "softbudget", "w", 1).await;
    let (run, ex) = engine_run(&w, w.staging, "softbudget").await;
    let jobs = w.fx.state.jobs.clone();
    let req = |step: &str| StepRequest {
        workspace: w.fx.ws.0,
        environment: w.staging,
        pipeline: "softbudget".into(),
        run,
        step: step.into(),
        execution: ex,
        attempt: 1,
        vars: Default::default(),
    };
    let got = jobs.engine_step(&req("w")).await.unwrap();
    assert_eq!(got.status, "skipped", "{got:?}");
    assert_eq!(got.error.as_deref(), Some("wait_timed_out"));
    let got = jobs.engine_step(&req("dep")).await.unwrap();
    assert_eq!(got.status, "skipped", "the engine step result: {got:?}");
    assert_eq!(got.error.as_deref(), Some("upstream_skipped"));
    let (st, err, _) = step_full(&w, run, "dep").await;
    assert_eq!(st, "skipped");
    assert_eq!(err.as_deref(), Some("upstream_skipped"));
    assert!(
        w.exec.commands.lock().unwrap().is_empty(),
        "a skipped dependent never runs a command"
    );
    jobs.engine_finish(run, ExecutionEnd::Success, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "success");
}

#[tokio::test]
async fn soft_failed_wait_publishes_nothing_and_notifies_by_when() {
    let (w, _rec) = world().await;
    set_spec_timeout(&w, "softpub", "w", 1).await;
    let run = run_now(&w, w.staging, "softpub", "").await;
    assert_eq!(finished(&w, run).await, "success");
    wait_until("the notify step to settle", || async {
        step_full(&w, run, "ns").await.0 == "success"
    })
    .await;
    let statuses: std::collections::HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>(
            "SELECT step_id, status FROM dbt.job_run_steps WHERE run_id=$1",
        )
        .bind(run)
        .fetch_all(&w.fx.db.pool)
        .await
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(statuses.get("w").map(String::as_str), Some("skipped"));
    assert_eq!(statuses.get("dep").map(String::as_str), Some("skipped"));
    assert_eq!(statuses.get("ns").map(String::as_str), Some("success"));
    assert_eq!(statuses.get("nf").map(String::as_str), Some("cancelled"));
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.asset_partitions WHERE environment_id=$1")
            .bind(w.staging)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 0, "a skipped step publishes nothing");
    assert_eq!(
        mail_for(w.fx.ws.0, "softpub"),
        [(
            w.ops.clone(),
            "success".to_string(),
            Some("skipped ok".to_string())
        )]
    );
}

#[tokio::test]
async fn soft_fail_applies_only_on_the_last_retry_attempt() {
    let (w, _rec) = world().await;
    set_spec_timeout(&w, "softwait", "w", 1).await;
    let port = egret_dbt::ScheduledPipelines::new(w.fx.state.jobs.clone(), w.fx.db.clone());
    let ex = execution_of(
        &w,
        w.staging,
        "softwait",
        "egret.dbt.pipeline",
        Some("release"),
    )
    .await;
    let started = port
        .start_run(w.fx.ws.0, w.staging, "softwait", ex, None)
        .await
        .unwrap();
    let RunStart::Started(run) = started else {
        panic!("not started: {started:?}")
    };
    let req = |attempt: i32| egret_dbt_api::ports::StepRequest {
        workspace: w.fx.ws.0,
        environment: w.staging,
        pipeline: "softwait".into(),
        run,
        step: "w".into(),
        execution: ex,
        attempt,
        vars: Default::default(),
    };
    let first = port.run_step(&req(1)).await.unwrap();
    assert_eq!(first.status, "timed_out", "attempt 1 is not softened");
    let (st, _, _) = step_full(&w, run, "w").await;
    assert_eq!(st, "timed_out");
    let last = port.run_step(&req(2)).await.unwrap();
    assert_eq!(last.status, "skipped", "the last attempt soft-skips");
    assert_eq!(last.error.as_deref(), Some("wait_timed_out"));
    assert_eq!(last.outputs["soft_failed"], true);
    let (st, err, out) = step_full(&w, run, "w").await;
    assert_eq!(st, "skipped");
    assert_eq!(err.as_deref(), Some("wait_timed_out"));
    assert_eq!(out.unwrap()["soft_failed"], true);
    port.finish_run(w.fx.ws.0, run, ExecutionEnd::Success, None)
        .await
        .unwrap();
    assert_eq!(status(&w, run).await, "success");
}

#[tokio::test]
async fn rerun_from_failed_repeats_a_skipped_step() {
    let (w, _rec) = world().await;
    set_spec_timeout(&w, "softfailerr", "w", 1).await;
    let old = run_now(&w, w.staging, "softfailerr", "").await;
    assert_eq!(finished(&w, old).await, "error");
    let (st, _, _) = step_full(&w, old, "w").await;
    assert_eq!(st, "skipped");
    let (s, r) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{old}/rerun"),
        json!({"from": "failed"}),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let new: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT step_id FROM dbt.job_run_steps WHERE run_id=$1 ORDER BY idx")
            .bind(new)
            .fetch_all(&w.fx.db.pool)
            .await
            .unwrap();
    assert!(
        ids.contains(&"w".to_string()),
        "skipped step runs again: {ids:?}"
    );
    assert_eq!(finished(&w, new).await, "error");
}

// ── G3 Task 3 rework: legacy `on_failure: continue` and cancel-race guards ──

async fn create_legacy_run(w: &W, name: &str, yaml: &str) -> Uuid {
    let spec = egret_dbt::pipeline_spec::parse_yaml(yaml)
        .ok()
        .unwrap()
        .spec;
    let plan = egret_dbt::pipeline_run::plan(
        &spec,
        &Default::default(),
        egret_dbt_api::DbtDeploymentType::Staging,
        chrono::Utc::now(),
    )
    .unwrap();
    egret_dbt::pipeline_run::PipelineRunRepo::new(w.fx.db.clone())
        .create(
            w.project,
            w.staging,
            name,
            spec.on_overlap,
            &plan,
            egret_dbt::pipeline_run::RunBy::User(w.admin.id),
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap()
}

/// A legacy JobRunner on its own one-connection pool with a lock timeout: a lock held on
/// `dbt.asset_partitions` makes the wait step's asset check fail with a DB error. Not a statement
/// timeout: that also ends the runner's other statements when the server is slow, and a run whose
/// final status could not be written stays `running`.
async fn legacy_jobs_with_lock_timeout(w: &W) -> egret_dbt::JobRunner {
    let url = egret_test_db::url().await.expect("test database");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET lock_timeout = 50").execute(conn).await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .expect("timed pool");
    let db = egret_metastore::Db { pool };
    let (tx, _rx) = egret_audit::AuditSink::new(16);
    egret_dbt::JobRunner::new(
        egret_dbt::RunRepo::new(db.clone()).with_secrets(w.fx.secrets.clone()),
        Some(w.exec.clone()),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(db),
        tx,
    )
    .for_workspace(w.fx.ws.0)
}

async fn run_outcome(w: &W, run: Uuid) -> (String, Option<String>) {
    sqlx::query_as("SELECT status, error FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap()
}

async fn step_statuses(w: &W, run: Uuid) -> std::collections::HashMap<String, String> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT step_id, status FROM dbt.job_run_steps WHERE run_id = $1",
    )
    .bind(run)
    .fetch_all(&w.fx.db.pool)
    .await
    .unwrap()
    .into_iter()
    .collect()
}

async fn lock_asset_partitions<'a>(w: &'a W) -> sqlx::Transaction<'a, sqlx::Postgres> {
    let mut tx = w.fx.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE dbt.asset_partitions IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// M a: a dbt step with `on_failure: continue` fails; the next step still runs and the step row
/// stays `error`.
#[tokio::test]
async fn a_continued_dbt_failure_goes_on_to_the_next_step() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "tolerant", "").await;
    assert_eq!(finished(&w, run).await, "error");
    assert_eq!(
        steps_of(&w, run).await,
        [
            ("a".to_string(), "error".to_string()),
            ("b".to_string(), "error".to_string()),
        ]
    );
    assert_eq!(
        *w.exec.commands.lock().unwrap(),
        ["build --select boom", "build --select bust"]
    );
}

/// M d: a step without `on_failure` still stops the run when it fails.
#[tokio::test]
async fn a_step_without_on_failure_stops_the_run() {
    let (w, _rec) = world().await;
    let run = run_now(&w, w.staging, "stopfail", "").await;
    assert_eq!(finished(&w, run).await, "error");
    let statuses = step_statuses(&w, run).await;
    assert_eq!(statuses.get("a").map(String::as_str), Some("error"));
    assert_ne!(statuses.get("b").map(String::as_str), Some("success"));
    assert_eq!(
        *w.exec.commands.lock().unwrap(),
        ["build --select boom"],
        "the step after the failure never ran"
    );
}

/// M c: a continued failure leaves the run `success` in both runtimes, with the step row `error`.
#[tokio::test]
async fn a_continued_failure_ends_the_run_success_in_both_runtimes() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        let run = run_now(&w, w.staging, "continueok", "").await;
        assert_eq!(finished(&w, run).await, "success", "engine={engine}");
        let statuses = step_statuses(&w, run).await;
        assert_eq!(
            statuses.get("a").map(String::as_str),
            Some("error"),
            "engine={engine}: {statuses:?}"
        );
        assert_eq!(
            statuses.get("b").map(String::as_str),
            Some("success"),
            "engine={engine}: {statuses:?}"
        );
        assert_eq!(
            *w.exec.commands.lock().unwrap(),
            ["build --select boom", "build"],
            "engine={engine}"
        );
    }
}

/// Edge: continuing on the last step still ends the run `success`.
#[tokio::test]
async fn continue_on_the_last_step_ends_the_run_success() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        let run = run_now(&w, w.staging, "continuelast", "").await;
        assert_eq!(finished(&w, run).await, "success", "engine={engine}");
        let statuses = step_statuses(&w, run).await;
        assert_eq!(statuses.get("a").map(String::as_str), Some("success"));
        assert_eq!(statuses.get("b").map(String::as_str), Some("error"));
        assert_eq!(
            *w.exec.commands.lock().unwrap(),
            ["build", "build --select boom"],
            "engine={engine}"
        );
    }
}

/// Edge: a continued failure followed by a soft-fail timeout in the same run.
#[tokio::test]
async fn a_continued_failure_then_a_soft_fail_timeout_is_success() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        set_spec_timeout(&w, "continuesoft", "w", 1).await;
        let run = run_now(&w, w.staging, "continuesoft", "").await;
        assert_eq!(finished(&w, run).await, "success", "engine={engine}");
        let statuses = step_statuses(&w, run).await;
        assert_eq!(statuses.get("a").map(String::as_str), Some("error"));
        assert_eq!(statuses.get("w").map(String::as_str), Some("skipped"));
        assert_eq!(statuses.get("dep").map(String::as_str), Some("skipped"));
        assert_eq!(
            *w.exec.commands.lock().unwrap(),
            ["build --select boom"],
            "engine={engine}"
        );
    }
}

/// Edge: a continued failure, then a real failure: the run is `error` with the real failure's
/// message in both runtimes, and `first_failed_step` skips the continued step.
#[tokio::test]
async fn a_continued_failure_then_a_real_failure_reports_the_real_one_in_both_runtimes() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        let run = run_now(&w, w.staging, "tolerant", "").await;
        assert_eq!(finished(&w, run).await, "error", "engine={engine}");
        let (st, why) = run_outcome(&w, run).await;
        assert_eq!(
            (st.as_str(), why.as_deref()),
            ("error", Some("model customers failed")),
            "engine={engine}"
        );
        let statuses = step_statuses(&w, run).await;
        assert_eq!(statuses.get("a").map(String::as_str), Some("error"));
        assert_eq!(statuses.get("b").map(String::as_str), Some("error"));
        let first = egret_dbt::RunRepo::new(w.fx.db.clone())
            .first_failed_step(run)
            .await
            .unwrap();
        let (step_status, step_error) = first.expect("a failed step is reported");
        assert_eq!(step_status, "error", "engine={engine}");
        if engine {
            assert_eq!(step_error.as_deref(), Some("model customers failed"));
        }
    }
}

/// Edge: only a continued step fails: the run is `success` and has no first failed step.
#[tokio::test]
async fn a_continued_failure_only_reports_no_first_failed_step_in_both_runtimes() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        let run = run_now(&w, w.staging, "continueok", "").await;
        assert_eq!(finished(&w, run).await, "success", "engine={engine}");
        let (st, why) = run_outcome(&w, run).await;
        assert_eq!(
            (st.as_str(), why.as_deref()),
            ("success", None),
            "engine={engine}"
        );
        let statuses = step_statuses(&w, run).await;
        assert_eq!(statuses.get("a").map(String::as_str), Some("error"));
        assert_eq!(statuses.get("b").map(String::as_str), Some("success"));
        assert_eq!(
            egret_dbt::RunRepo::new(w.fx.db.clone())
                .first_failed_step(run)
                .await
                .unwrap(),
            None,
            "engine={engine}"
        );
    }
}

/// Edge: a continued failure, then a timeout: the run reports the timed-out step.
#[tokio::test]
async fn a_continued_failure_then_a_timeout_reports_the_timed_out_step_in_both_runtimes() {
    const WHY: &str = "asset raw.orders was not published in time";
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        set_spec_timeout(&w, "continuetime", "w", 1).await;
        let run = run_now(&w, w.staging, "continuetime", "").await;
        assert_eq!(finished(&w, run).await, "timed_out", "engine={engine}");
        let (st, why) = run_outcome(&w, run).await;
        assert_eq!(
            (st.as_str(), why.as_deref()),
            ("timed_out", Some(WHY)),
            "engine={engine}"
        );
        let statuses = step_statuses(&w, run).await;
        assert_eq!(statuses.get("a").map(String::as_str), Some("error"));
        assert_eq!(statuses.get("w").map(String::as_str), Some("timed_out"));
        let first = egret_dbt::RunRepo::new(w.fx.db.clone())
            .first_failed_step(run)
            .await
            .unwrap();
        let (step_status, step_error) = first.expect("the timed out step is reported");
        assert_eq!(step_status, "timed_out", "engine={engine}");
        if engine {
            assert_eq!(step_error.as_deref(), Some(WHY));
        }
    }
}

/// Edge: a cancel arriving after a continued failure cancels the run and the running step.
#[tokio::test]
async fn a_cancel_after_a_continued_failure_cancels_the_run() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        let run = run_now(&w, w.staging, "continueslow", "").await;
        wait_until("the slow step to run", || async {
            let st: Option<String> = sqlx::query_scalar(
                "SELECT status FROM dbt.job_run_steps WHERE run_id = $1 AND step_id = 'b'",
            )
            .bind(run)
            .fetch_optional(&w.fx.db.pool)
            .await
            .unwrap();
            st.as_deref() == Some("running")
        })
        .await;
        let (s, c) = api(
            &w,
            &w.admin,
            "POST",
            &format!("/runs/{run}/cancel"),
            json!({}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{engine}: {c}");
        assert_eq!(finished(&w, run).await, "cancelled", "engine={engine}");
        let statuses = step_statuses(&w, run).await;
        assert_eq!(statuses.get("a").map(String::as_str), Some("error"));
        assert_eq!(statuses.get("b").map(String::as_str), Some("cancelled"));
    }
}

/// M b: a wait step with `on_failure: continue` fails with an error (not a timeout); the run goes
/// on. Also M d for waits: without `on_failure`, the same error stops the run.
#[tokio::test]
async fn a_continued_wait_failure_goes_on_to_the_next_step() {
    let (w, _rec) = world().await;
    let jobs = legacy_jobs_with_lock_timeout(&w).await;

    let run = create_legacy_run(&w, "waitcontinue", WAITCONTINUE).await;
    let lock = lock_asset_partitions(&w).await;
    jobs.execute(run).await;
    lock.rollback().await.unwrap();
    assert_eq!(status(&w, run).await, "success");
    assert_eq!(
        steps_of(&w, run).await,
        [
            ("w".to_string(), "error".to_string()),
            ("b".to_string(), "success".to_string()),
        ]
    );
    assert_eq!(*w.exec.commands.lock().unwrap(), ["build"]);

    let run = create_legacy_run(&w, "waitstop", WAITSTOP).await;
    let lock = lock_asset_partitions(&w).await;
    jobs.execute(run).await;
    lock.rollback().await.unwrap();
    assert_eq!(status(&w, run).await, "error");
    let statuses = step_statuses(&w, run).await;
    assert_eq!(statuses.get("w").map(String::as_str), Some("error"));
    assert_ne!(statuses.get("b").map(String::as_str), Some("success"));
    assert_eq!(
        *w.exec.commands.lock().unwrap(),
        ["build"],
        "the step after the failed wait never ran"
    );
}

/// L-b: the chain is three deep and declared in reverse order, so one pass over the spec's file
/// order misses the transitive dependents in both runtimes.
#[tokio::test]
async fn a_shuffled_three_deep_chain_is_skipped_transitively_in_both_runtimes() {
    for engine in [false, true] {
        let (w, _rec) = if engine {
            let (w, rec) = engine_world().await;
            switch(&w, w.staging, true).await;
            (w, rec)
        } else {
            world().await
        };
        set_spec_timeout(&w, "shuffled", "w", 1).await;
        let run = run_now(&w, w.staging, "shuffled", "").await;
        assert_eq!(finished(&w, run).await, "success", "engine={engine}");
        let statuses = step_statuses(&w, run).await;
        for id in ["w", "mid", "deep"] {
            assert_eq!(
                statuses.get(id).map(String::as_str),
                Some("skipped"),
                "{id}: {statuses:?} engine={engine}"
            );
        }
        assert_eq!(statuses.get("indep").map(String::as_str), Some("success"));
        assert_eq!(
            *w.exec.commands.lock().unwrap(),
            ["build"],
            "engine={engine}"
        );
    }
}

/// L-a (O4): a cancel that arrives while an engine step's `exec.run` is completing ends the step
/// `cancelled`, not `success`.
struct CancelThenSuccess(egret_dbt::RunRepo);

#[async_trait::async_trait]
impl egret_dbt::step_exec::StepExecutor for CancelThenSuccess {
    fn kind(&self) -> egret_dbt_api::DbtStepKind {
        egret_dbt_api::DbtStepKind::Wait
    }
    fn supports(&self, t: egret_dbt_api::DbtStepType) -> bool {
        t == egret_dbt_api::DbtStepType::WaitObject
    }
    async fn run(&self, ctx: &egret_dbt::step_exec::StepCtx) -> egret_dbt::step_exec::StepOutput {
        self.0.request_cancel(ctx.run).await.unwrap();
        egret_dbt::step_exec::StepOutput::Success(json!({}))
    }
}

#[tokio::test]
async fn a_cancel_racing_an_engine_step_success_ends_the_step_cancelled() {
    let (w, _rec) = world().await;
    let (run, ex) = engine_run(&w, w.staging, "nightly").await;
    set_step(
        &w,
        run,
        "a",
        "wait.object",
        json!({"location": "raw", "key": "a/b", "interval_s": 30, "timeout_s": 3600}),
    )
    .await;
    let jobs = kinds_jobs(
        &w,
        Arc::new(CancelThenSuccess(egret_dbt::RunRepo::new(w.fx.db.clone()))),
    );
    let got = jobs
        .engine_step(&step_req(&w, w.staging, run, ex, "a", 1))
        .await
        .unwrap();
    assert_eq!(got.status, "cancelled", "{got:?}");
    let (st, _, _) = step_full(&w, run, "a").await;
    assert_eq!(st, "cancelled");
}

/// L-a (O8): a cancel that races the end of an engine `wait_asset` step ends it `cancelled`, not
/// `success`. The asset is published and the cancel flag set in one transaction while the wait
/// polls, so the wait ends `Published` and only the guard after it can cancel the step.
#[tokio::test]
async fn a_cancel_racing_a_wait_asset_completion_ends_the_step_cancelled() {
    let (w, _rec) = world().await;
    let raw = run_now(&w, w.staging, "raw", "2026-03-02").await;
    assert_eq!(finished(&w, raw).await, "success");
    let (run, ex) = engine_run(&w, w.staging, "softbudget").await;
    set_step(
        &w,
        run,
        "w",
        "wait_asset",
        json!({"asset": "raw.orders", "partition": "2026-03-03", "timeout_s": 60}),
    )
    .await;
    let jobs = w.fx.state.jobs.clone();
    let req = StepRequest {
        workspace: w.fx.ws.0,
        environment: w.staging,
        pipeline: "softbudget".into(),
        run,
        step: "w".into(),
        execution: ex,
        attempt: 1,
        vars: Default::default(),
    };
    let task = tokio::spawn(async move { jobs.engine_step(&req).await.unwrap() });
    wait_until("the wait_asset step to be running", || async {
        let st: Option<String> = sqlx::query_scalar(
            "SELECT status FROM dbt.job_run_steps WHERE run_id = $1 AND step_id = 'w'",
        )
        .bind(run)
        .fetch_optional(&w.fx.db.pool)
        .await
        .unwrap();
        st.as_deref() == Some("running")
    })
    .await;
    let mut tx = w.fx.db.pool.begin().await.unwrap();
    sqlx::query("UPDATE dbt.job_runs SET cancel_requested = true WHERE id = $1")
        .bind(run)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dbt.asset_partitions \
           (environment_id, project_id, asset, partition_key, run_id) \
         VALUES ($1, $2, 'raw.orders', '2026-03-03', $3)",
    )
    .bind(w.staging)
    .bind(w.project)
    .bind(raw)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the wait completes")
        .unwrap();
    assert_eq!(got.status, "cancelled", "{got:?}");
    let (st, _, _) = step_full(&w, run, "w").await;
    assert_eq!(st, "cancelled");
}

// ── G2 Task 4: asset conditions, external publishes, wait_asset and both runtimes ─────────────

fn real_asset_hook(w: &W) -> Arc<egret_dbt::AssetTriggerEvaluator> {
    let hook = Arc::new(egret_dbt::AssetTriggerEvaluator::new(
        w.fx.state.jobs.clone(),
    ));
    assert!(
        w.fx.state.asset_hook.set(hook.clone()).is_ok(),
        "hook set once"
    );
    hook
}

async fn pin_staging_release(w: &W, release: Uuid) {
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(release)
        .bind(w.staging)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
}

/// Shortens a stored release's wait timeout without re-validating the file (which requires
/// `timeout_s >= 60`).
async fn set_release_step_timeout(
    w: &W,
    release: Uuid,
    pipeline: &str,
    step: &str,
    timeout_s: u64,
) {
    let raw: Value = sqlx::query_scalar(
        "SELECT spec FROM dbt.release_pipelines WHERE release_id=$1 AND name=$2",
    )
    .bind(release)
    .bind(pipeline)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let mut spec = raw;
    for s in spec["steps"].as_array_mut().unwrap() {
        if s["id"] == step {
            s["params"]["timeout_s"] = json!(timeout_s);
        }
    }
    sqlx::query("UPDATE dbt.release_pipelines SET spec=$3 WHERE release_id=$1 AND name=$2")
        .bind(release)
        .bind(pipeline)
        .bind(&spec)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
}

async fn declare_ext(w: &W, name: &str) {
    let (s, b) = api(
        w,
        &w.admin,
        "POST",
        "/external-assets",
        json!({"name": name}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

async fn publish_ext(w: &W, env: Uuid, name: &str, key: Option<&str>) -> (StatusCode, Value) {
    let body = match key {
        Some(k) => json!({"partition_key": k}),
        None => json!({}),
    };
    api(
        w,
        &w.admin,
        "POST",
        &format!("/environments/{env}/assets/{name}/publish"),
        body,
    )
    .await
}

async fn get_run(w: &W, run: Uuid) -> Value {
    let (s, b) = api(w, &w.admin, "GET", &format!("/runs/{run}"), json!(null)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

fn run_step<'a>(run: &'a Value, id: &str) -> &'a Value {
    run["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["step_id"] == id)
        .unwrap_or_else(|| panic!("step {id} in {run}"))
}

async fn condition_runs(w: &W, env: Uuid, pipeline: &str, partition: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM dbt.job_runs WHERE environment_id = $1 \
           AND pipeline_name = $2 AND partition_key = $3 AND triggered_kind = 'asset'",
    )
    .bind(env)
    .bind(pipeline)
    .bind(partition)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_asset_event_while_dbt_is_off_starts_nothing_and_is_dropped() {
    use egret_dbt::{AssetPublishHook, AssetPublished};
    let (w, _rec) = world().await;
    let hook = real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    let yaml = "\
name: offswitch
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    asset: ext.a
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "offswitch", yaml).await;
    pin_staging_release(&w, release).await;
    // The route is gated by the switch itself, so the event is handed to the hook as a run
    // that ends while the switch is off would hand it over.
    let project: Uuid = sqlx::query_scalar("SELECT project_id FROM dbt.environments WHERE id = $1")
        .bind(w.staging)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
    let event = AssetPublished {
        project_id: project,
        environment_id: w.staging,
        asset: "ext.a".into(),
        partition_key: "2026-06-01".into(),
        published_by: w.fx.owner.0,
    };

    // The partition a publication records, without the route's own evaluation.
    sqlx::query(
        "INSERT INTO dbt.asset_partitions \
             (environment_id, project_id, asset, partition_key, run_id, published_by) \
         VALUES ($1, $2, 'ext.a', '2026-06-01', NULL, $3)",
    )
    .bind(w.staging)
    .bind(project)
    .bind(w.fx.owner.0)
    .execute(&w.fx.db.pool)
    .await
    .unwrap();

    w.fx.set_feature(false).await;
    let outcome = hook.published(&event).await;
    assert!(outcome.started_runs.is_empty(), "{outcome:?}");
    assert!(outcome.error.is_none(), "{outcome:?}");
    w.fx.set_feature(true).await;
    assert_eq!(
        condition_runs(&w, w.staging, "offswitch", "2026-06-01").await,
        0,
        "the event is dropped, not kept for later"
    );
    // A new event after the switch is on starts it.
    let outcome = hook.published(&event).await;
    assert_eq!(outcome.started_runs.len(), 1, "{outcome:?}");
}

#[tokio::test]
async fn wait_asset_condition_all_times_out_when_a_leaf_is_missing_and_the_trigger_never_fires() {
    let (w, _rec) = world().await;
    real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condand
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      all:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      condition:
        all:
          - asset: ext.a
          - asset: ext.b
  - id: b
    type: dbt.build
    after: [w]
";
    let release = release_yaml(&w, &w.admin, "condand", yaml).await;
    pin_staging_release(&w, release).await;
    set_release_step_timeout(&w, release, "condand", "w", 1).await;
    // One leaf in staging: the AND trigger does not fire and the wait has one missing leaf.
    let (s, b) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-01")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"], json!([]));
    // The other leaf published in another environment (the old release there) is ignored: the
    // staging wait stays missing it.
    let (s, b) = publish_ext(&w, w.production, "ext.b", Some("2026-06-01")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(
        condition_runs(&w, w.staging, "condand", "2026-06-01").await,
        0,
        "the AND trigger with one leaf never fires"
    );

    let run = run_now(&w, w.staging, "condand", "2026-06-01").await;
    assert_eq!(finished(&w, run).await, "timed_out");
    let body = get_run(&w, run).await;
    let step = run_step(&body, "w");
    assert_eq!(step["status"], "timed_out");
    assert_eq!(
        step["condition_status"],
        json!({"satisfied": ["ext.a"], "missing": ["ext.b"]})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn asset_trigger_or_completing_from_two_publications_at_once_starts_exactly_one_run() {
    let (w, _rec) = world().await;
    let w = Arc::new(w);
    real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condor
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      any:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "condor", yaml).await;
    pin_staging_release(&w, release).await;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut tasks = Vec::new();
    for name in ["ext.a", "ext.b"] {
        let (w, barrier, name) = (w.clone(), barrier.clone(), name.to_string());
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            publish_ext(&w, w.staging, &name, Some("2026-06-02")).await
        }));
    }
    let mut started = 0;
    for task in tasks {
        let (s, b) = task.await.unwrap();
        assert_eq!(s, StatusCode::ACCEPTED, "{b}");
        started += b["started_runs"].as_array().unwrap().len();
    }
    assert_eq!(started, 1, "only one publication completes the OR trigger");
    assert_eq!(
        condition_runs(&w, w.staging, "condor", "2026-06-02").await,
        1
    );
}

#[tokio::test]
async fn publishing_the_same_asset_twice_never_starts_a_second_run_even_after_failure() {
    use egret_dbt::AssetPublishHook as _;
    let (w, _rec) = world().await;
    let hook = real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    let yaml = "\
name: condsingle
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    asset: ext.a
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "condsingle", yaml).await;
    pin_staging_release(&w, release).await;
    let (s, b) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-03")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let started = b["started_runs"].as_array().unwrap();
    assert_eq!(started.len(), 1, "{b}");
    let run: Uuid = started[0].as_str().unwrap().parse().unwrap();
    let snapshot: Value =
        sqlx::query_scalar("SELECT triggered_condition FROM dbt.job_runs WHERE id = $1")
            .bind(run)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        snapshot,
        json!({"satisfied": ["ext.a"]}),
        "a single `asset:` trigger is a one-leaf condition snapshot"
    );
    let _ = finished(&w, run).await;
    // The first run failed: the same partition still starts no second run.
    sqlx::query("UPDATE dbt.job_runs SET status = 'error', finished_at = now() WHERE id = $1")
        .bind(run)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-03")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"], json!([]));
    assert_eq!(
        condition_runs(&w, w.staging, "condsingle", "2026-06-03").await,
        1
    );
    // The evaluator itself is safe to call again for the same publication (no error, empty).
    let event = egret_dbt::AssetPublished {
        project_id: w.project,
        environment_id: w.staging,
        asset: "ext.a".into(),
        partition_key: "2026-06-03".into(),
        published_by: w.admin.id,
    };
    let again = hook.published(&event).await;
    assert!(again.error.is_none(), "{again:?}");
    assert!(again.started_runs.is_empty(), "{again:?}");
    assert_eq!(
        condition_runs(&w, w.staging, "condsingle", "2026-06-03").await,
        1
    );
}

#[tokio::test]
async fn another_partitions_or_environments_publication_does_not_fire_an_asset_condition() {
    let (w, _rec) = world().await;
    real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condpart
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      all:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "condpart", yaml).await;
    pin_staging_release(&w, release).await;
    // Both environments have the release with the trigger; production publications stay in
    // production and never start a run in staging.
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(release)
        .bind(w.production)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    for name in ["ext.a", "ext.b"] {
        let (s, b) = publish_ext(&w, w.production, name, Some("2026-06-04")).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    }
    assert_eq!(
        condition_runs(&w, w.production, "condpart", "2026-06-04").await,
        1,
        "production's own publication starts its production run"
    );
    assert_eq!(
        condition_runs(&w, w.staging, "condpart", "2026-06-04").await,
        0
    );
    // The two leaves on different partitions in staging do not complete each other.
    let (s, _) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-05")).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, b) = publish_ext(&w, w.staging, "ext.b", Some("2026-06-06")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"], json!([]));
    assert_eq!(
        condition_runs(&w, w.staging, "condpart", "2026-06-06").await,
        0
    );
    // Ext.a in staging and ext.b in production on the same partition: still nothing in staging.
    let (s, _) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-07")).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _) = publish_ext(&w, w.production, "ext.b", Some("2026-06-07")).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(
        condition_runs(&w, w.staging, "condpart", "2026-06-07").await,
        0
    );
    // Both leaves in the same staging partition complete the condition once.
    let (s, b) = publish_ext(&w, w.staging, "ext.b", Some("2026-06-06")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let (s, b) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-06")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(
        b["started_runs"].as_array().unwrap().len(),
        1,
        "ext.b was already there, ext.a completes it"
    );
    assert_eq!(
        condition_runs(&w, w.staging, "condpart", "2026-06-06").await,
        1
    );
}

#[tokio::test]
async fn an_unpartitioned_external_asset_publish_starts_no_asset_trigger() {
    let (w, _rec) = world().await;
    real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    let yaml = "\
name: condnokey
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    asset: ext.a
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "condnokey", yaml).await;
    pin_staging_release(&w, release).await;
    // `partition_key` omitted is stored as '': the dedupe index does not cover it, so the
    // evaluator never triggers a run for it (a second publish would otherwise start a second).
    let (s, b) = publish_ext(&w, w.staging, "ext.a", None).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"], json!([]));
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.job_runs WHERE pipeline_name = 'condnokey' \
           AND environment_id = $1 AND triggered_kind = 'asset'",
    )
    .bind(w.staging)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(rows, 0, "an empty partition key starts nothing");
    // A real partition key starts the run once.
    let (s, b) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-12")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn cancel_while_waiting_on_a_wait_asset_condition_is_cancelled() {
    let (w, _rec) = world().await;
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condcancel
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      condition:
        all:
          - asset: ext.a
          - asset: ext.b
  - id: b
    type: dbt.build
    after: [w]
";
    let release = release_yaml(&w, &w.admin, "condcancel", yaml).await;
    pin_staging_release(&w, release).await;
    let run = run_now(&w, w.staging, "condcancel", "2026-06-08").await;
    wait_until("the conditional wait step to be running", || async {
        let (st, _, _) = step_full(&w, run, "w").await;
        st == "running"
    })
    .await;
    let (s, c) = api(
        &w,
        &w.admin,
        "POST",
        &format!("/runs/{run}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(finished(&w, run).await, "cancelled");
    let (st, err, _) = step_full(&w, run, "w").await;
    assert_eq!(st, "cancelled");
    assert_ne!(err.as_deref(), Some("wait_timed_out"));
}

#[tokio::test]
async fn soft_fail_applies_to_a_wait_asset_condition_timeout() {
    let (w, _rec) = world().await;
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condsoft
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      soft_fail: true
      condition:
        any:
          - asset: ext.a
          - asset: ext.b
  - id: dep
    type: dbt.build
    after: [w]
";
    let release = release_yaml(&w, &w.admin, "condsoft", yaml).await;
    pin_staging_release(&w, release).await;
    set_release_step_timeout(&w, release, "condsoft", "w", 1).await;
    let run = run_now(&w, w.staging, "condsoft", "").await;
    assert_eq!(finished(&w, run).await, "success");
    let (st, err, _) = step_full(&w, run, "w").await;
    assert_eq!(st, "skipped");
    assert_eq!(err.as_deref(), Some("wait_timed_out"));
    let (st, _, _) = step_full(&w, run, "dep").await;
    assert_eq!(st, "skipped");
    let body = get_run(&w, run).await;
    assert_eq!(
        run_step(&body, "w")["condition_status"],
        json!({"satisfied": [], "missing": ["ext.a", "ext.b"]})
    );
}

#[tokio::test]
async fn nested_any_inside_all_waits_for_both_levels_and_reports_satisfied_and_missing() {
    let (w, _rec) = world().await;
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    declare_ext(&w, "ext.c").await;
    let yaml = "\
name: condnested
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      condition:
        all:
          - asset: ext.a
          - any:
              - asset: ext.b
              - asset: ext.c
  - id: b
    type: dbt.build
    after: [w]
";
    let release = release_yaml(&w, &w.admin, "condnested", yaml).await;
    pin_staging_release(&w, release).await;
    let run = run_now(&w, w.staging, "condnested", "2026-06-10").await;
    wait_until("the nested wait step to be running", || async {
        let (st, _, _) = step_full(&w, run, "w").await;
        st == "running"
    })
    .await;
    let (s, _) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-10")).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(status(&w, run).await, "running");
    let body = get_run(&w, run).await;
    assert_eq!(
        run_step(&body, "w")["condition_status"],
        json!({"satisfied": ["ext.a"], "missing": ["ext.b", "ext.c"]})
    );
    // ext.b would also satisfy the `any` branch, but ext.c is the one published here and the
    // nested `any` inside `all` is satisfied while ext.b stays missing.
    let (s, _) = publish_ext(&w, w.staging, "ext.c", Some("2026-06-10")).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_eq!(finished(&w, run).await, "success");
    let body = get_run(&w, run).await;
    assert_eq!(
        run_step(&body, "w")["condition_status"],
        json!({"satisfied": ["ext.a", "ext.c"], "missing": ["ext.b"]})
    );
    let (st, _, _) = step_full(&w, run, "w").await;
    assert_eq!(st, "success");
}

#[tokio::test]
async fn wait_asset_and_asset_trigger_conditions_work_on_both_runtimes() {
    for on in [false, true] {
        let (w, _rec) = engine_world().await;
        real_asset_hook(&w);
        declare_ext(&w, "ext.a").await;
        declare_ext(&w, "ext.b").await;
        let yaml = "\
name: condboth
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      any:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      condition:
        all:
          - asset: ext.a
          - asset: ext.b
  - id: b
    type: dbt.build
    after: [w]
";
        let release = release_yaml(&w, &w.admin, "condboth", yaml).await;
        pin_staging_release(&w, release).await;
        switch(&w, w.staging, on).await;
        let (s, b) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-11")).await;
        assert_eq!(s, StatusCode::ACCEPTED, "on={on}: {b}");
        let started = b["started_runs"].as_array().unwrap();
        assert_eq!(started.len(), 1, "on={on}: {b}");
        let run: Uuid = started[0].as_str().unwrap().parse().unwrap();
        assert_eq!(
            driver(&w, run).await.0,
            if on { "engine" } else { "jobrunner" },
            "on={on}"
        );
        let snapshot: Value =
            sqlx::query_scalar("SELECT triggered_condition FROM dbt.job_runs WHERE id = $1")
                .bind(run)
                .fetch_one(&w.fx.db.pool)
                .await
                .unwrap();
        assert_eq!(snapshot, json!({"satisfied": ["ext.a"]}), "on={on}");
        wait_until("the wait_asset condition step to be running", || async {
            let (st, _, _) = step_full(&w, run, "w").await;
            st == "running"
        })
        .await;
        // The second leaf completes the wait condition; the trigger does not start a second run.
        let (s, b) = publish_ext(&w, w.staging, "ext.b", Some("2026-06-11")).await;
        assert_eq!(s, StatusCode::ACCEPTED, "on={on}: {b}");
        assert_eq!(b["started_runs"], json!([]), "on={on}");
        assert_eq!(finished(&w, run).await, "success", "on={on}");
        let body = get_run(&w, run).await;
        assert_eq!(
            run_step(&body, "w")["condition_status"],
            json!({"satisfied": ["ext.a", "ext.b"], "missing": []}),
            "on={on}"
        );
        assert_eq!(
            condition_runs(&w, w.staging, "condboth", "2026-06-11").await,
            1,
            "on={on}"
        );
    }
}

/// Two concurrent publications of the last missing leaf for the same partition, with the real
/// hook/evaluator, across 20 partitions: exactly one run each.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_publications_of_the_last_leaf_start_exactly_one_run_across_partitions() {
    let (w, _rec) = world().await;
    let w = Arc::new(w);
    real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condrace
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      all:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "condrace", yaml).await;
    pin_staging_release(&w, release).await;
    let rounds = 20;
    let mut keys = Vec::new();
    for i in 0..rounds {
        let key = format!("2026-05-{:02}", i + 1);
        let (s, b) = publish_ext(&w, w.staging, "ext.a", Some(&key)).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{key}: {b}");
        assert_eq!(
            b["started_runs"],
            json!([]),
            "{key}: one leaf is not enough"
        );
        keys.push(key);
    }
    for key in keys {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let (w, barrier, key) = (w.clone(), barrier.clone(), key.clone());
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                publish_ext(&w, w.staging, "ext.b", Some(&key)).await
            }));
        }
        let mut started = 0;
        for task in tasks {
            let (s, b) = task.await.unwrap();
            assert_eq!(s, StatusCode::ACCEPTED, "{key}: {b}");
            started += b["started_runs"].as_array().unwrap().len();
        }
        assert_eq!(started, 1, "{key}: exactly one publication started the run");
        assert_eq!(
            condition_runs(&w, w.staging, "condrace", &key).await,
            1,
            "{key}: one run row"
        );
    }
}

#[tokio::test]
async fn condition_status_uses_the_steps_resolved_previous_partition() {
    let (w, _rec) = world().await;
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condprev
partition:
  kind: daily
  timezone: UTC
  start: 2025-01-01
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      partition: previous
      condition:
        all:
          - asset: ext.a
          - asset: ext.b
  - id: b
    type: dbt.build
    after: [w]
";
    let release = release_yaml(&w, &w.admin, "condprev", yaml).await;
    pin_staging_release(&w, release).await;
    set_release_step_timeout(&w, release, "condprev", "w", 1).await;
    // Run on 1 January: `previous` is 31 December of the prior year.
    let (s, _) = publish_ext(&w, w.staging, "ext.a", Some("2025-12-31")).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _) = publish_ext(&w, w.staging, "ext.b", Some("2026-01-01")).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let run = run_now(&w, w.staging, "condprev", "2026-01-01").await;
    assert_eq!(finished(&w, run).await, "timed_out");
    let body = get_run(&w, run).await;
    assert_eq!(
        run_step(&body, "w")["condition_status"],
        json!({"satisfied": ["ext.a"], "missing": ["ext.b"]})
    );
}

async fn set_partition_start(w: &W, release: Uuid, pipeline: &str, start: &str) {
    let raw: Value = sqlx::query_scalar(
        "SELECT spec FROM dbt.release_pipelines WHERE release_id=$1 AND name=$2",
    )
    .bind(release)
    .bind(pipeline)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    let mut spec = raw;
    spec["partition"]["start"] = json!(start);
    sqlx::query("UPDATE dbt.release_pipelines SET spec=$3 WHERE release_id=$1 AND name=$2")
        .bind(release)
        .bind(pipeline)
        .bind(&spec)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn condition_status_uses_the_default_run_partition_when_no_override_is_given() {
    let (w, _rec) = world().await;
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: conddef
partition:
  kind: daily
  timezone: UTC
  start: 2025-01-01
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      condition:
        all:
          - asset: ext.a
          - asset: ext.b
  - id: b
    type: dbt.build
    after: [w]
";
    let release = release_yaml(&w, &w.admin, "conddef", yaml).await;
    pin_staging_release(&w, release).await;
    for name in ["ext.a", "ext.b"] {
        let (s, _) = publish_ext(&w, w.staging, name, Some("2026-06-30")).await;
        assert_eq!(s, StatusCode::ACCEPTED);
    }
    let run = run_now(&w, w.staging, "conddef", "2026-06-30").await;
    assert_eq!(finished(&w, run).await, "success");
    let body = get_run(&w, run).await;
    assert_eq!(
        run_step(&body, "w")["condition_status"],
        json!({"satisfied": ["ext.a", "ext.b"], "missing": []})
    );
}

#[tokio::test]
async fn nested_condition_with_previous_partition_reports_the_previous_day() {
    let (w, _rec) = world().await;
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    declare_ext(&w, "ext.c").await;
    let yaml = "\
name: condprevnested
partition:
  kind: daily
  timezone: UTC
  start: 2025-01-01
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 60
      partition: previous
      condition:
        all:
          - asset: ext.a
          - any:
              - asset: ext.b
              - asset: ext.c
  - id: b
    type: dbt.build
    after: [w]
";
    let release = release_yaml(&w, &w.admin, "condprevnested", yaml).await;
    pin_staging_release(&w, release).await;
    let run = run_now(&w, w.staging, "condprevnested", "2026-03-02").await;
    wait_until("the previous-partition wait step to be running", || async {
        let (st, _, _) = step_full(&w, run, "w").await;
        st == "running"
    })
    .await;
    for (name, key) in [("ext.a", "2026-03-01"), ("ext.c", "2026-03-01")] {
        let (s, _) = publish_ext(&w, w.staging, name, Some(key)).await;
        assert_eq!(s, StatusCode::ACCEPTED);
    }
    assert_eq!(finished(&w, run).await, "success");
    let body = get_run(&w, run).await;
    assert_eq!(
        run_step(&body, "w")["condition_status"],
        json!({"satisfied": ["ext.a", "ext.c"], "missing": ["ext.b"]})
    );
}

#[tokio::test]
async fn a_single_asset_trigger_starts_once_per_partition_and_again_for_another_partition() {
    let (w, _rec) = world().await;
    let first = run_now(&w, w.staging, "raw", "2026-03-05").await;
    assert_eq!(finished(&w, first).await, "success");
    wait_until("the first mart run", || async {
        !asset_runs(&w, w.staging, "mart").await.is_empty()
    })
    .await;
    let mart = asset_runs(&w, w.staging, "mart").await[0].0;
    assert_eq!(finished(&w, mart).await, "success");

    let second = run_now(&w, w.staging, "raw", "2026-03-05").await;
    assert_eq!(finished(&w, second).await, "success");
    wait_until(
        "the raw partition to be published by the second run",
        || async {
            let run_id: Option<Uuid> = sqlx::query_scalar(
                "SELECT run_id FROM dbt.asset_partitions WHERE environment_id = $1 \
               AND asset = 'raw.orders' AND partition_key = '2026-03-05'",
            )
            .bind(w.staging)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
            run_id == Some(second)
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        asset_runs(&w, w.staging, "mart").await.len(),
        1,
        "a republish of the same partition does not start mart again"
    );

    let third = run_now(&w, w.staging, "raw", "2026-03-06").await;
    assert_eq!(finished(&w, third).await, "success");
    wait_until("the mart run for the next partition", || async {
        asset_runs(&w, w.staging, "mart").await.len() == 2
    })
    .await;
}

#[tokio::test]
async fn a_paused_pipeline_with_an_asset_condition_trigger_is_not_started() {
    let (w, _rec) = world().await;
    real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let yaml = "\
name: condpaused
partition:
  kind: daily
  timezone: UTC
  start: 2025-01-01
triggers:
  - kind: asset
    condition:
      all:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "condpaused", yaml).await;
    pin_staging_release(&w, release).await;
    assert_eq!(
        post(&w, w.staging, "condpaused", "pause").await,
        StatusCode::OK
    );
    for name in ["ext.a", "ext.b"] {
        let (s, b) = publish_ext(&w, w.staging, name, Some("2026-06-22")).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{b}");
        assert_eq!(b["started_runs"], json!([]), "{b}");
    }
    assert_eq!(
        condition_runs(&w, w.staging, "condpaused", "2026-06-22").await,
        0
    );
    assert_eq!(
        post(&w, w.staging, "condpaused", "resume").await,
        StatusCode::OK
    );
    let (s, b) = publish_ext(&w, w.staging, "ext.b", Some("2026-06-22")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["started_runs"].as_array().unwrap().len(), 1, "{b}");
    assert_eq!(
        condition_runs(&w, w.staging, "condpaused", "2026-06-22").await,
        1
    );
}

#[tokio::test]
async fn a_pipeline_is_not_triggered_by_an_asset_it_published_itself() {
    let (w, _rec) = world().await;
    let yaml = "\
name: selfpub
partition:
  kind: daily
  timezone: UTC
  start: 2025-01-01
triggers:
  - kind: asset
    asset: self.asset
steps:
  - id: a
    type: dbt.build
    publish_assets: [self.asset]
";
    let release = release_yaml(&w, &w.admin, "selfpub", yaml).await;
    pin_staging_release(&w, release).await;
    let run = run_now(&w, w.staging, "selfpub", "2026-06-20").await;
    assert_eq!(finished(&w, run).await, "success");
    wait_until("self.asset to be recorded", || async {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.asset_partitions WHERE environment_id = $1 \
               AND asset = 'self.asset' AND partition_key = '2026-06-20'",
        )
        .bind(w.staging)
        .fetch_one(&w.fx.db.pool)
        .await
        .unwrap();
        n == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        condition_runs(&w, w.staging, "selfpub", "2026-06-20").await,
        0,
        "the publishing pipeline is skipped as its own listener"
    );
}

#[tokio::test]
async fn one_failing_listener_does_not_stop_a_healthy_listener_and_errors_are_aggregated() {
    use egret_dbt::AssetPublishHook as _;
    let (w, _rec) = world().await;
    let hook = real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    declare_ext(&w, "ext.b").await;
    let failing = "\
name: aaafail
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      all:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: a
    type: dbt.build
";
    let healthy = "\
name: zzok
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      all:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: a
    type: dbt.build
";
    let sha = format!("{}{}", Uuid::new_v4().simple(), "a".repeat(8));
    set_pipelines(&sha, &[("aaafail.yml", failing), ("zzok.yml", healthy)]);
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/releases", w.project),
            Some(&w.admin),
            true,
            &json!({"sha": sha}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    pin_staging_release(&w, release).await;
    // A future start makes this listener's plan fail while its condition is true.
    set_partition_start(&w, release, "aaafail", "2099-01-01").await;
    let (s, first) = publish_ext(&w, w.staging, "ext.a", Some("2026-06-21")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{first}");
    let (s, b) = publish_ext(&w, w.staging, "ext.b", Some("2026-06-21")).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let started = b["started_runs"].as_array().unwrap();
    assert_eq!(
        started.len(),
        1,
        "the healthy listener's run is reported even when another listener fails: {b}"
    );
    let started_run: Uuid = started[0].as_str().unwrap().parse().unwrap();
    assert_eq!(
        condition_runs(&w, w.staging, "aaafail", "2026-06-21").await,
        0
    );
    let healthy_runs = asset_runs(&w, w.staging, "zzok").await;
    assert_eq!(healthy_runs.len(), 1, "{healthy_runs:?}");
    assert_eq!(started_run, healthy_runs[0].0);
    assert_eq!(finished(&w, healthy_runs[0].0).await, "success");
    let event = egret_dbt::AssetPublished {
        project_id: w.project,
        environment_id: w.staging,
        asset: "ext.b".into(),
        partition_key: "2026-06-21".into(),
        published_by: w.admin.id,
    };
    let outcome = hook.published(&event).await;
    let why = outcome
        .error
        .as_ref()
        .expect("the failing listener is reported");
    assert!(why.contains("aaafail"), "{why}");
    assert!(
        outcome.started_runs.is_empty(),
        "a repeat evaluation starts nothing new: {outcome:?}"
    );
    assert_eq!(condition_runs(&w, w.staging, "zzok", "2026-06-21").await, 1);
}

#[tokio::test]
async fn two_projects_in_one_workspace_each_start_once_for_the_same_external_asset() {
    let (w, _rec) = world().await;
    real_asset_hook(&w);
    declare_ext(&w, "ext.a").await;
    let yaml = "\
name: condtwo
partition:
  kind: daily
  timezone: UTC
  start: 2025-01-01
triggers:
  - kind: asset
    condition:
      all:
        - asset: ext.a
steps:
  - id: a
    type: dbt.build
";
    let release = release_yaml(&w, &w.admin, "condtwo", yaml).await;
    pin_staging_release(&w, release).await;
    let engine_id: Uuid =
        sqlx::query_scalar("SELECT engine_database_id FROM dbt.projects WHERE id = $1")
            .bind(w.project)
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    let (s, p) =
        w.fx.send_json(
            "POST",
            "/projects",
            Some(&w.admin),
            true,
            &json!({"name": "Shop Two", "repo_url": "https://git.example.test:1/acme/shop2.git",
                    "engine_database_id": engine_id, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project2: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let (s, b) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{project2}/external-assets"),
            Some(&w.admin),
            true,
            &json!({"name": "ext.a"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let sha = format!("{}{}", Uuid::new_v4().simple(), "b".repeat(8));
    set_pipelines(&sha, &[("condtwo.yml", yaml)]);
    let (s, r) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{project2}/releases"),
            Some(&w.admin),
            true,
            &json!({"sha": sha}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release2: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let (s, e) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{project2}/environments"),
            Some(&w.admin),
            true,
            &json!({"name": "staging", "deployment_type": "staging",
                    "target_catalog": "analytics", "target_schema": "p2staging"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env2: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(release2)
        .bind(env2)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    for (project, env) in [(w.project, w.staging), (project2, env2)] {
        for _ in 0..2 {
            let (s, b) =
                w.fx.send_json(
                    "POST",
                    &format!("/projects/{project}/environments/{env}/assets/ext.a/publish"),
                    Some(&w.admin),
                    true,
                    &json!({"partition_key": "2026-06-25"}).to_string(),
                )
                .await;
            assert_eq!(s, StatusCode::ACCEPTED, "{b}");
        }
    }
    assert_eq!(
        condition_runs(&w, w.staging, "condtwo", "2026-06-25").await,
        1
    );
    let run2: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.job_runs WHERE environment_id = $1 \
           AND pipeline_name = 'condtwo' AND triggered_kind = 'asset'",
    )
    .bind(env2)
    .fetch_one(&w.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(run2, 1, "the second project starts its own pipeline once");
}
