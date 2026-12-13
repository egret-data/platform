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
    DbtEngineRunPort, ExecutionEnd, PipelineFlowSpec, PipelineFlowStep, RunStart, StepRequest,
    StepResult,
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
    run: Uuid,
}

impl Fake {
    fn new(start: Option<RunStart>, failing: &[&str]) -> Arc<Self> {
        let run = Uuid::new_v4();
        Arc::new(Self {
            start: Mutex::new(Some(start.unwrap_or(RunStart::Started(run)))),
            failing: failing.iter().map(|s| s.to_string()).collect(),
            calls: Default::default(),
            finished: Default::default(),
            run,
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
        _: Option<Uuid>,
    ) -> egret_core::Result<RunStart> {
        self.calls.lock().unwrap().push(format!("start {pipeline}"));
        Ok(self.start.lock().unwrap().take().unwrap())
    }
    async fn run_step(&self, req: &StepRequest) -> egret_core::Result<StepResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("step {} run={}", req.step, req.run));
        let bad = self.failing.contains(&req.step);
        Ok(StepResult {
            status: if bad { "error" } else { "success" }.into(),
            error: bad.then(|| "boom".to_string()),
            outputs: json!({ "step": req.step }),
        })
    }
    async fn cancel_step(&self, _: Uuid, _: Uuid) -> egret_core::Result<()> {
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
}

fn spec(ws: Uuid, env: Uuid, engine: bool) -> PipelineFlowSpec {
    let step = |id: &str, timeout_s, cont| PipelineFlowStep {
        id: id.into(),
        step_type: "dbt.build".into(),
        timeout_s,
        continue_on_failure: cont,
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
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    let src = egret_workflow::managed::pipeline_source(&spec(ws, Uuid::new_v4(), true));
    let h = Handlers {
        start: StartRun::with_port(fake.clone()),
        step: RunStep::with_port(fake.clone()),
        finish: FinishRun::with_port(fake.clone()),
    };
    let ex = egret_workflow::worker::start_execution(pool, ws, None, &src, json!({}))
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
