//! R1.5 PR 5a: the compiled hidden flow of a dbt pipeline (`StartRun` -> `Dag` of `RunStep` ->
//! `FinishRun` in `afterExecution`) run through the real engine and the real handlers, with a
//! fake dbt side (`DbtEngineRunPort`).
//!
//! Run with:
//!   export DATABASE_URL=postgres://postgres:pg@127.0.0.1:56744/postgres
//!   cargo test -p egret-workflow --test engine_runtime_flow

use std::sync::Mutex;

use async_trait::async_trait;
use egret_dbt_api::ports::{
    DbtEngineRunPort, ExecutionEnd, PipelineFlowRetry, PipelineFlowSpec, PipelineFlowStep,
    RunStart, StepRequest, StepResult, StepStopReason,
};
use egret_workflow::worker::handlers::dbt_engine_run::{FinishRun, RunStep, StartRun};
use egret_workflow::worker::{Outcome, Registry, TaskHandler, TaskInput};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

mod common;

struct Fake {
    start: Mutex<Option<RunStart>>,
    /// Step ids that end `error`.
    failing: Vec<String>,
    calls: Mutex<Vec<String>>,
    finished: Mutex<Vec<ExecutionEnd>>,
    /// Step ids whose `run_step` never answers (until the execution is killed).
    hang: Mutex<Vec<String>>,
    /// Step ids `cancel_step` was called for.
    cancels: Mutex<Vec<Uuid>>,
    /// The reason `cancel_step` was called with, in call order.
    cancel_reasons: Mutex<Vec<StepStopReason>>,
    /// Woken by `cancel_step`: what stopping the dbt command does to a running `run_step`.
    stop: tokio::sync::Notify,
    /// Where `cancel_step` looks up the execution's state (set once the execution exists).
    probe: std::sync::OnceLock<(sqlx::PgPool, Uuid)>,
    /// The execution's state at the time of the `cancel_step` call.
    state_at_cancel: Mutex<Option<String>>,
    run: Uuid,
    /// The run `StartRun` was asked to bind, per call (5b).
    bound: Mutex<Vec<Option<Uuid>>>,
    /// Step id -> fail while `req.attempt <= n`.
    flaky: Mutex<std::collections::HashMap<String, u32>>,
    /// (step id, attempt) in the order the fake was asked to run them.
    attempts: Mutex<Vec<(String, i32)>>,
}

impl Fake {
    fn new(start: Option<RunStart>, failing: &[&str]) -> Arc<Self> {
        let run = Uuid::new_v4();
        Arc::new(Self {
            start: Mutex::new(Some(start.unwrap_or(RunStart::Started(run)))),
            failing: failing.iter().map(|s| s.to_string()).collect(),
            calls: Default::default(),
            finished: Default::default(),
            hang: Default::default(),
            cancels: Default::default(),
            cancel_reasons: Default::default(),
            stop: Default::default(),
            probe: Default::default(),
            state_at_cancel: Default::default(),
            run,
            bound: Default::default(),
            flaky: Default::default(),
            attempts: Default::default(),
        })
    }
}

#[async_trait]
impl DbtEngineRunPort for Fake {
    async fn start_run(
        &self,
        _: Uuid,
        _: Uuid,
        pipeline: &str,
        _: Uuid,
        bound: Option<Uuid>,
    ) -> egret_core::Result<RunStart> {
        self.bound.lock().unwrap().push(bound);
        self.calls.lock().unwrap().push(format!("start {pipeline}"));
        Ok(self.start.lock().unwrap().take().unwrap())
    }
    async fn run_step(&self, req: &StepRequest) -> egret_core::Result<StepResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("step {} run={}", req.step, req.run));
        self.attempts
            .lock()
            .unwrap()
            .push((req.step.clone(), req.attempt));
        if self.hang.lock().unwrap().contains(&req.step) {
            self.stop.notified().await;
            return Ok(StepResult {
                status: "cancelled".into(),
                error: None,
                outputs: json!({}),
            });
        }
        let flaky = self
            .flaky
            .lock()
            .unwrap()
            .get(&req.step)
            .is_some_and(|n| req.attempt <= i32::try_from(*n).unwrap_or(i32::MAX));
        let bad = self.failing.contains(&req.step) || flaky;
        Ok(StepResult {
            status: if bad { "error" } else { "success" }.into(),
            error: bad.then(|| "boom".to_string()),
            outputs: json!({ "step": req.step }),
        })
    }
    async fn cancel_step(
        &self,
        _: Uuid,
        run: Uuid,
        reason: StepStopReason,
    ) -> egret_core::Result<()> {
        if let Some((pool, ex)) = self.probe.get() {
            let st: String =
                sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id=$1")
                    .bind(ex)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            *self.state_at_cancel.lock().unwrap() = Some(st);
        }
        self.cancels.lock().unwrap().push(run);
        self.cancel_reasons.lock().unwrap().push(reason);
        self.stop.notify_one();
        Ok(())
    }
    async fn finish_run(
        &self,
        _: Uuid,
        _: Uuid,
        end: ExecutionEnd,
        _: Option<&str>,
    ) -> egret_core::Result<()> {
        self.calls.lock().unwrap().push("finish".into());
        self.finished.lock().unwrap().push(end);
        Ok(())
    }
}

/// The three real handlers over one fake port.
struct Handlers {
    start: StartRun,
    step: RunStep,
    finish: FinishRun,
}

#[async_trait]
impl Registry for Handlers {
    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        match task.type_id.as_str() {
            "io.egret.dbt.StartRun" => self.start.run(task).await,
            "io.egret.dbt.RunStep" => self.step.run(task).await,
            "io.egret.dbt.FinishRun" => self.finish.run(task).await,
            other => Ok(Outcome::failed_with(format!(
                "unexpected task type {other}"
            ))),
        }
    }
    async fn cancel(&self, task: &TaskInput) -> egret_core::Result<()> {
        if task.type_id == "io.egret.dbt.RunStep" {
            self.step.cancel(task).await?;
        }
        Ok(())
    }
    async fn cancel_with_reason(
        &self,
        task: &TaskInput,
        reason: egret_workflow::worker::CancelReason,
    ) -> egret_core::Result<()> {
        if task.type_id == "io.egret.dbt.RunStep" {
            self.step.cancel_with_reason(task, reason).await?;
        }
        Ok(())
    }
}

fn spec(ws: Uuid, env: Uuid, engine: bool) -> PipelineFlowSpec {
    let step = |id: &str, timeout_s, cont| PipelineFlowStep {
        id: id.into(),
        step_type: "dbt.build".into(),
        timeout_s,
        continue_on_failure: cont,
        retry: None,
    };
    PipelineFlowSpec {
        workspace: ws,
        environment: env,
        pipeline: "daily".into(),
        schedules: vec![("0 2 * * *".into(), "Asia/Ho_Chi_Minh".into())],
        engine_runtime: engine,
        steps: vec![step("a", None, false), step("b", Some(600), false)],
        enabled: true,
        by: None,
    }
}

async fn run_flow(
    pool: &sqlx::PgPool,
    fake: Arc<Fake>,
) -> (String, Option<String>, Option<String>, Vec<String>) {
    run_flow_with(pool, fake, json!({})).await
}

async fn run_flow_with(
    pool: &sqlx::PgPool,
    fake: Arc<Fake>,
    inputs: serde_json::Value,
) -> (String, Option<String>, Option<String>, Vec<String>) {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    let src = egret_workflow::managed::pipeline_source(&spec(ws, Uuid::new_v4(), true));
    let h = Handlers {
        start: StartRun::with_port(fake.clone()),
        step: RunStep::with_port(fake.clone()),
        finish: FinishRun::with_port(fake.clone()),
    };
    let ex = egret_workflow::worker::start_execution(pool, ws, None, &src, inputs)
        .await
        .expect("start execution");
    for _ in 0..40 {
        egret_workflow::worker::tick(pool, 64, &h)
            .await
            .expect("tick");
    }
    let state = |task: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT state FROM workflow.task_runs WHERE execution_id = $1 AND task_id = $2",
            )
            .bind(ex)
            .bind(task)
            .fetch_optional(&pool)
            .await
            .unwrap()
        }
    };
    let exec: String = sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
        .bind(ex)
        .fetch_one(pool)
        .await
        .unwrap();
    let calls = fake.calls.lock().unwrap().clone();
    (exec, state("a").await, state("b").await, calls)
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_run_goes_start_steps_in_order_finish(pool: sqlx::PgPool) {
    let fake = Fake::new(None, &[]);
    let (exec, a, b, calls) = run_flow(&pool, fake.clone()).await;
    assert_eq!(exec, "SUCCESS");
    assert_eq!(
        (a.as_deref(), b.as_deref()),
        (Some("SUCCESS"), Some("SUCCESS"))
    );
    let run = fake.run;
    assert_eq!(
        calls,
        [
            "start daily".to_string(),
            format!("step a run={run}"),
            format!("step b run={run}"),
            "finish".to_string()
        ]
    );
    assert_eq!(*fake.finished.lock().unwrap(), [ExecutionEnd::Success]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_execution_started_with_a_run_id_asks_start_run_to_bind_that_run(pool: sqlx::PgPool) {
    // R1.5 PR 5b: manual, rerun, backfill and asset runs are made by dbt first.
    let made = Uuid::new_v4();
    let fake = Fake::new(Some(RunStart::Started(made)), &[]);
    let (exec, a, b, calls) =
        run_flow_with(&pool, fake.clone(), json!({ "run_id": made.to_string() })).await;
    assert_eq!(exec, "SUCCESS");
    assert_eq!(*fake.bound.lock().unwrap(), [Some(made)]);
    assert_eq!(
        (a.as_deref(), b.as_deref()),
        (Some("SUCCESS"), Some("SUCCESS"))
    );
    assert_eq!(calls[1], format!("step a run={made}"));
    // A scheduled fire has no `run_id`: StartRun makes the run itself.
    let fake = Fake::new(None, &[]);
    let (exec, ..) = run_flow(&pool, fake.clone()).await;
    assert_eq!(exec, "SUCCESS");
    assert_eq!(*fake.bound.lock().unwrap(), [None]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_failed_step_stops_the_chain_and_finish_still_settles_the_run_as_failed(
    pool: sqlx::PgPool,
) {
    let fake = Fake::new(None, &["a"]);
    let (exec, a, b, calls) = run_flow(&pool, fake.clone()).await;
    assert_eq!(exec, "FAILED");
    assert_eq!(a.as_deref(), Some("FAILED"));
    assert_eq!(b, None, "the next step never started");
    assert_eq!(calls.last().map(String::as_str), Some("finish"));
    assert_eq!(*fake.finished.lock().unwrap(), [ExecutionEnd::Failed]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_skipped_start_runs_no_step_and_settles_nothing(pool: sqlx::PgPool) {
    let fake = Fake::new(
        Some(RunStart::Skipped {
            run: None,
            why: "paused".into(),
        }),
        &[],
    );
    let (exec, a, b, calls) = run_flow(&pool, fake.clone()).await;
    assert_eq!(exec, "SUCCESS");
    assert_eq!((a, b), (None, None));
    assert_eq!(calls, ["start daily".to_string()], "no step, no finish");
}

#[test]
fn the_flow_compiles_to_the_engine_only_when_the_switch_is_on() {
    let ws = Uuid::new_v4();
    let env = Uuid::new_v4();
    let on = egret_workflow::managed::pipeline_source(&spec(ws, env, true));
    for t in [
        "StartRun",
        "RunStep",
        "FinishRun",
        "afterExecution",
        "PT600S",
    ] {
        assert!(on.contains(t), "{t} in:\n{on}");
    }
    assert!(!on.contains("RunPipeline"), "{on}");
    let flow = egret_workflow::spec::parse(&on).expect("parses");
    assert!(egret_workflow::managed::refuse_managed_only_tasks(&flow, true).is_ok());
    let err = egret_workflow::managed::refuse_managed_only_tasks(&flow, false).unwrap_err();
    assert!(err.contains("flow_system_managed"), "{err}");

    let off = egret_workflow::managed::pipeline_source(&spec(ws, env, false));
    assert!(
        off.contains("io.egret.dbt.RunPipeline") && !off.contains("StartRun"),
        "{off}"
    );
}

#[test]
fn the_flow_writes_retry_only_on_steps_that_have_one() {
    let ws = Uuid::new_v4();
    let env = Uuid::new_v4();
    let mut sp = spec(ws, env, true);
    sp.steps[0].retry = Some(PipelineFlowRetry {
        max_attempts: 3,
        delay_s: 60,
        exponential_max_s: Some(600),
    });
    let src = egret_workflow::managed::pipeline_source(&sp);
    let flow = egret_workflow::spec::parse(&src).expect("retry flow parses");
    let steps = flow
        .tasks
        .iter()
        .find(|t| t.id == "steps")
        .expect("Dag task");
    let children = steps.children();
    let a = children.iter().find(|t| t.id == "a").expect("step a");
    let b = children.iter().find(|t| t.id == "b").expect("step b");
    match a.retry.as_ref().expect("a has retry") {
        egret_workflow::models::Retry::Exponential {
            common,
            interval,
            max_interval,
            delay_factor,
        } => {
            assert_eq!(common.max_attempts, Some(3));
            assert_eq!(interval.as_ref().expect("interval").source(), "PT60S");
            assert_eq!(
                max_interval.as_ref().expect("maxInterval").source(),
                "PT600S"
            );
            assert_eq!(*delay_factor, Some(2.0));
        }
        other => panic!("expected exponential retry, got {other:?}"),
    }
    assert!(b.retry.is_none(), "step b has no retry: {}", b.id);
    assert!(src.contains("maxAttempts: 3"), "{src}");
    assert!(src.contains("interval: PT60S"), "{src}");
    assert!(src.contains("maxInterval: PT600S"), "{src}");
    assert!(src.contains("delayFactor: 2.0"), "{src}");
}

/// A kill of a run whose step is running: the step's `cancel_step` reaches the dbt side, the next step never
/// starts, and the execution is KILLED. `FinishRun` is NOT guaranteed in this case (a kill that lands in the
/// after phase stops the phase), which is what the dbt-side sweep is for.
#[sqlx::test(migrations = "../../migrations")]
async fn a_kill_cancels_the_running_step_and_starts_no_next_one(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    let fake = Fake::new(None, &[]);
    fake.hang.lock().unwrap().push("a".into());
    let src = egret_workflow::managed::pipeline_source(&spec(ws, Uuid::new_v4(), true));
    let h = Arc::new(Handlers {
        start: StartRun::with_port(fake.clone()),
        step: RunStep::with_port(fake.clone()),
        finish: FinishRun::with_port(fake.clone()),
    });
    let ex = egret_workflow::worker::start_execution(&pool, ws, None, &src, json!({}))
        .await
        .expect("start execution");
    let worker = {
        let (pool, h) = (pool.clone(), h.clone());
        tokio::spawn(async move {
            for _ in 0..80 {
                egret_workflow::worker::tick(&pool, 64, &*h)
                    .await
                    .expect("tick");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
    };
    let a_state = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'a'",
        )
        .bind(ex)
        .fetch_optional(&pool)
        .await
        .unwrap()
    };
    for _ in 0..80 {
        if a_state().await.as_deref() == Some("RUNNING") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(a_state().await.as_deref(), Some("RUNNING"));
    // RUNNING is written at the claim: wait until the handler is inside `run_step` (and so registered for cancel).
    for _ in 0..80 {
        if fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.starts_with("step a"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    egret_workflow::worker::kill_execution(&pool, ws, ex, true)
        .await
        .expect("kill");
    let _ = worker.await;
    let exec: String = sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
        .bind(ex)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(exec, "KILLED");
    assert_eq!(a_state().await.as_deref(), Some("KILLED"));
    assert_eq!(
        *fake.cancels.lock().unwrap(),
        [fake.run],
        "the dbt side was told to cancel"
    );
    assert_eq!(
        *fake.cancel_reasons.lock().unwrap(),
        [StepStopReason::Cancel],
        "a kill tells the dbt side it is a cancel, not a timeout"
    );
    let calls = fake.calls.lock().unwrap().clone();
    assert!(
        !calls.iter().any(|c| c.starts_with("step b")),
        "the next step never started: {calls:?}"
    );
}

/// The engine's own budget (`timeout: PT1S` on the task) calls `cancel_step` on a step that hangs,
/// while the execution is still RUNNING: that is how the dbt side tells a timeout from a kill.
#[sqlx::test(migrations = "../../migrations")]
async fn a_steps_timeout_calls_cancel_step_while_the_execution_is_still_running(
    pool: sqlx::PgPool,
) {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    let fake = Fake::new(None, &[]);
    fake.hang.lock().unwrap().push("a".into());
    let mut sp = spec(ws, Uuid::new_v4(), true);
    sp.steps[0].timeout_s = Some(1);
    let src = egret_workflow::managed::pipeline_source(&sp);
    let h = Arc::new(Handlers {
        start: StartRun::with_port(fake.clone()),
        step: RunStep::with_port(fake.clone()),
        finish: FinishRun::with_port(fake.clone()),
    });
    let ex = egret_workflow::worker::start_execution(&pool, ws, None, &src, json!({}))
        .await
        .expect("start execution");
    fake.probe.set((pool.clone(), ex)).ok();
    for _ in 0..160 {
        egret_workflow::worker::tick(&pool, 64, &*h)
            .await
            .expect("tick");
        if !fake.cancels.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        *fake.cancels.lock().unwrap(),
        [fake.run],
        "the budget's expiry reached the dbt side"
    );
    assert_eq!(
        fake.state_at_cancel.lock().unwrap().as_deref(),
        Some("RUNNING"),
        "a timeout is cancelled while the execution is running (a kill is KILLING)"
    );
    assert_eq!(
        *fake.cancel_reasons.lock().unwrap(),
        [StepStopReason::Timeout],
        "a timeout budget tells the dbt side it is a timeout"
    );
}

/// Tick until the execution is terminal, returning it and what the fake saw.
async fn run_source_until_done(
    pool: &sqlx::PgPool,
    ws: Uuid,
    fake: Arc<Fake>,
    src: &str,
) -> (String, Vec<String>, Vec<ExecutionEnd>, Vec<(String, i32)>) {
    let h = Handlers {
        start: StartRun::with_port(fake.clone()),
        step: RunStep::with_port(fake.clone()),
        finish: FinishRun::with_port(fake.clone()),
    };
    let ex = egret_workflow::worker::start_execution(pool, ws, None, src, json!({}))
        .await
        .expect("start execution");
    let mut exec = String::new();
    let mut terminal_ticks = 0;
    for _ in 0..200 {
        egret_workflow::worker::tick(pool, 64, &h)
            .await
            .expect("tick");
        exec = sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
            .bind(ex)
            .fetch_one(pool)
            .await
            .unwrap();
        let terminal = matches!(
            exec.as_str(),
            "SUCCESS" | "FAILED" | "WARNING" | "KILLED" | "CANCELLED" | "RETRIED"
        );
        if terminal {
            if !fake.finished.lock().unwrap().is_empty() {
                break;
            }
            terminal_ticks += 1;
            if terminal_ticks >= 10 {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let calls = fake.calls.lock().unwrap().clone();
    let finished = fake.finished.lock().unwrap().clone();
    let attempts = fake.attempts.lock().unwrap().clone();
    (exec, calls, finished, attempts)
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_failed_attempt_is_retried_and_the_run_succeeds(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    let fake = Fake::new(None, &[]);
    fake.flaky.lock().unwrap().insert("a".into(), 1);
    let mut sp = spec(ws, Uuid::new_v4(), true);
    sp.steps[0].retry = Some(PipelineFlowRetry {
        max_attempts: 2,
        delay_s: 1,
        exponential_max_s: None,
    });
    let src = egret_workflow::managed::pipeline_source(&sp);
    let (exec, calls, finished, attempts) =
        run_source_until_done(&pool, ws, fake.clone(), &src).await;
    let run = fake.run;
    assert_eq!(
        calls,
        [
            "start daily".to_string(),
            format!("step a run={run}"),
            format!("step a run={run}"),
            format!("step b run={run}"),
            "finish".to_string(),
        ]
    );
    assert_eq!(
        attempts,
        [
            ("a".to_string(), 1),
            ("a".to_string(), 2),
            ("b".to_string(), 1),
        ]
    );
    assert_eq!(exec, "SUCCESS");
    assert_eq!(finished, [ExecutionEnd::Success]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn retry_runs_out_then_continue_on_failure_goes_on(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    let fake = Fake::new(None, &["a"]);
    let mut sp = spec(ws, Uuid::new_v4(), true);
    sp.steps[0].continue_on_failure = true;
    sp.steps[0].retry = Some(PipelineFlowRetry {
        max_attempts: 2,
        delay_s: 1,
        exponential_max_s: None,
    });
    let src = egret_workflow::managed::pipeline_source(&sp);
    let (exec, calls, finished, attempts) =
        run_source_until_done(&pool, ws, fake.clone(), &src).await;
    let run = fake.run;
    let step_calls: Vec<_> = calls
        .iter()
        .filter(|c| c.starts_with("step "))
        .cloned()
        .collect();
    assert_eq!(
        step_calls,
        [
            format!("step a run={run}"),
            format!("step a run={run}"),
            format!("step b run={run}"),
        ]
    );
    assert_eq!(
        attempts,
        [
            ("a".to_string(), 1),
            ("a".to_string(), 2),
            ("b".to_string(), 1),
        ]
    );
    assert_eq!(exec, "WARNING");
    assert_eq!(finished, [ExecutionEnd::Success]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn continue_on_failure_runs_the_next_step_and_finish_sees_success(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    let fake = Fake::new(None, &["a"]);
    let mut sp = spec(ws, Uuid::new_v4(), true);
    sp.steps[0].continue_on_failure = true;
    let src = egret_workflow::managed::pipeline_source(&sp);
    let (exec, calls, finished, attempts) =
        run_source_until_done(&pool, ws, fake.clone(), &src).await;
    let run = fake.run;
    assert_eq!(
        calls,
        [
            "start daily".to_string(),
            format!("step a run={run}"),
            format!("step b run={run}"),
            "finish".to_string(),
        ]
    );
    assert_eq!(attempts, [("a".to_string(), 1), ("b".to_string(), 1)]);
    assert_eq!(exec, "WARNING");
    assert_eq!(finished, [ExecutionEnd::Success]);
}
