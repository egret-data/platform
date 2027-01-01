//! Guard suite for the flows egret hides behind dbt jobs and pipelines: schedule -> engine ->
//! handler -> dbt, through the same wiring `egret-bin` uses (`runtime::handlers_for`). The dbt
//! side is a recording port. These tests stay green while the user-written workflows are removed.
//!
//! The ports are process-wide (`OnceLock`), so there is one of each for the whole binary and
//! everything it records is keyed by workspace.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use egret_config::{
    ContainerRunner, PluginConfiguration, PluginConfigurationValues, PluginConfigurations,
    WorkflowConfig,
};
use egret_dbt::RunRepo;
use egret_dbt_api::ports::{
    DbtEngineRunPort, DbtJobPort, DbtPipelinePort, ExecutionEnd, JobFlowPort, JobFlowSpec,
    PipelineFlowPort, PipelineFlowRetry, PipelineFlowSpec, PipelineFlowStep, RunProgress, RunStart,
    ScheduledStart, ScriptRefusal, ScriptRun, ScriptRunError, ScriptRunPort, StepRequest,
    StepResult, StepStopReason,
};
use egret_metastore::Db;
use egret_storage::ObjectStore as _;
use egret_workflow::managed::{HiddenJobFlows, HiddenPipelineFlows};
use egret_workflow::scripts::RunnerKind;
use egret_workflow::storage::{index_input_files, uri, Caps, FileStore, StoredFile};
use egret_workflow::worker::commands::DockerRunner;
use egret_workflow::worker::handlers::script::FixedFeatureState;
use egret_workflow::worker::handlers::{dbt_engine_run, dbt_run_job, dbt_run_pipeline};
use egret_workflow::worker::Registry;
use egret_workflow::{runtime, scheduler, script_step, worker};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ── The recording dbt side ──────────────────────────────────────────────────────────────────

/// What a schedule fire comes to on the dbt side.
#[derive(Clone, Copy, Default)]
enum Fire {
    #[default]
    Queue,
    Skip(&'static str),
    Overlap,
    Fail,
}

#[derive(Default)]
struct Seen {
    pool: Option<PgPool>,
    fire: Fire,
    jobs: Vec<(Uuid, Uuid)>,
    pipelines: Vec<(Uuid, String, Uuid)>,
    /// `start`, `step <id> <attempt>`, `finish`, in the order the engine asked.
    calls: Vec<String>,
    bound: Vec<Option<Uuid>>,
    finished: Vec<ExecutionEnd>,
    cancels: Vec<StepStopReason>,
    /// A job run that stays `Active` until it is cancelled.
    hold_job: bool,
    queued: Vec<Uuid>,
    job_cancels: Vec<Uuid>,
    /// Step id -> attempts up to this number end `error`.
    failing: HashMap<String, i32>,
    /// A step that never answers until `cancel_step`.
    hang: Option<String>,
    stop: Arc<tokio::sync::Notify>,
    run: Uuid,
}

#[derive(Default)]
struct Dbt {
    workspaces: Mutex<HashMap<Uuid, Seen>>,
}

impl Dbt {
    fn with<T>(&self, ws: Uuid, f: impl FnOnce(&mut Seen) -> T) -> T {
        f(self.workspaces.lock().unwrap().entry(ws).or_default())
    }

    fn scheduled(&self, ws: Uuid) -> egret_core::Result<ScheduledStart> {
        match self.with(ws, |s| s.fire) {
            Fire::Queue => Ok(ScheduledStart::Queued(Uuid::new_v4())),
            Fire::Skip(why) => Ok(ScheduledStart::NotRunnable(why.into())),
            Fire::Overlap => Ok(ScheduledStart::OverlapSkipped(Uuid::new_v4())),
            Fire::Fail => Err(egret_core::Error::Conflict("the runner is gone".into())),
        }
    }
}

struct Jobs(Arc<Dbt>);
struct Pipelines(Arc<Dbt>);
struct Engine(Arc<Dbt>);

fn finished() -> RunProgress {
    RunProgress::Finished {
        status: "success".into(),
        error: None,
    }
}

#[async_trait]
impl DbtJobPort for Jobs {
    async fn start_scheduled(
        &self,
        ws: Uuid,
        job: Uuid,
        execution: Uuid,
    ) -> egret_core::Result<ScheduledStart> {
        let pool = self.0.with(ws, |s| s.pool.clone()).expect("a seeded pool");
        // The real port refuses anyone but the job's own hidden flow.
        if !RunRepo::new(Db { pool })
            .is_job_flow_execution(ws, job, execution)
            .await?
        {
            return Err(egret_core::Error::Conflict("not the job's own flow".into()));
        }
        self.0.with(ws, |s| s.jobs.push((job, execution)));
        let start = self.0.scheduled(ws)?;
        if let ScheduledStart::Queued(run) = start {
            self.0.with(ws, |s| s.queued.push(run));
        }
        Ok(start)
    }
    async fn progress(&self, ws: Uuid, _: Uuid) -> egret_core::Result<RunProgress> {
        Ok(if self.0.with(ws, |s| s.hold_job) {
            RunProgress::Active
        } else {
            finished()
        })
    }
    async fn cancel(&self, ws: Uuid, run: Uuid) -> egret_core::Result<()> {
        self.0.with(ws, |s| s.job_cancels.push(run));
        Ok(())
    }
}

#[async_trait]
impl DbtPipelinePort for Pipelines {
    async fn start_scheduled(
        &self,
        ws: Uuid,
        environment: Uuid,
        pipeline: &str,
        execution: Uuid,
    ) -> egret_core::Result<ScheduledStart> {
        self.0.with(ws, |s| {
            s.pipelines
                .push((environment, pipeline.to_string(), execution))
        });
        self.0.scheduled(ws)
    }
    async fn progress(&self, _: Uuid, _: Uuid) -> egret_core::Result<RunProgress> {
        Ok(finished())
    }
    async fn cancel(&self, _: Uuid, _: Uuid) -> egret_core::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl DbtEngineRunPort for Engine {
    async fn start_run(
        &self,
        ws: Uuid,
        _: Uuid,
        _: &str,
        _: Uuid,
        run: Option<Uuid>,
    ) -> egret_core::Result<RunStart> {
        self.0.with(ws, |s| {
            s.calls.push("start".into());
            s.bound.push(run);
            match s.fire {
                Fire::Queue => {
                    s.run = run.unwrap_or_else(Uuid::new_v4);
                    Ok(RunStart::Started(s.run))
                }
                Fire::Skip(why) => Ok(RunStart::Skipped {
                    run: None,
                    why: why.into(),
                }),
                Fire::Overlap => Ok(RunStart::Skipped {
                    run: Some(Uuid::new_v4()),
                    why: "overlap_skipped".into(),
                }),
                Fire::Fail => Err(egret_core::Error::Conflict("the runner is gone".into())),
            }
        })
    }
    async fn run_step(&self, req: &StepRequest) -> egret_core::Result<StepResult> {
        let (fails, hang) = self.0.with(req.workspace, |s| {
            s.calls.push(format!("step {} {}", req.step, req.attempt));
            (
                s.failing.get(&req.step).is_some_and(|n| req.attempt <= *n),
                (s.hang.as_deref() == Some(req.step.as_str())).then(|| s.stop.clone()),
            )
        });
        let status = if let Some(stop) = hang {
            stop.notified().await;
            "cancelled"
        } else if fails {
            "error"
        } else {
            "success"
        };
        Ok(StepResult {
            status: status.into(),
            error: fails.then(|| "boom".to_string()),
            outputs: serde_json::json!({}),
        })
    }
    async fn cancel_step(
        &self,
        ws: Uuid,
        _: Uuid,
        reason: StepStopReason,
    ) -> egret_core::Result<()> {
        self.0.with(ws, |s| {
            s.cancels.push(reason);
            s.stop.notify_one();
        });
        Ok(())
    }
    async fn finish_run(
        &self,
        ws: Uuid,
        _: Uuid,
        end: ExecutionEnd,
        _: Option<&str>,
    ) -> egret_core::Result<()> {
        self.0.with(ws, |s| {
            s.calls.push("finish".into());
            s.finished.push(end);
        });
        Ok(())
    }
}

/// Install the one recording dbt side of this binary.
fn dbt() -> Arc<Dbt> {
    static DBT: OnceLock<Arc<Dbt>> = OnceLock::new();
    DBT.get_or_init(|| {
        let dbt = Arc::new(Dbt::default());
        dbt_run_job::install(Arc::new(Jobs(dbt.clone())));
        dbt_run_pipeline::install(Arc::new(Pipelines(dbt.clone())));
        dbt_engine_run::install(Arc::new(Engine(dbt.clone())));
        dbt
    })
    .clone()
}

// ── The engine, wired as `egret-bin` wires it ───────────────────────────────────────────────

struct NoSecrets;

#[async_trait]
impl egret_workflow::runners::secrets::SecretSource for NoSecrets {
    async fn get(
        &self,
        _: Uuid,
        _: &str,
    ) -> Result<BTreeMap<String, String>, egret_workflow::runners::secrets::SecretError> {
        unreachable!("a hidden dbt flow reads no secret")
    }
}

struct NoQuery;

#[async_trait]
impl egret_query_api::QueryExecPort for NoQuery {
    async fn describe_as(
        &self,
        _: Uuid,
        _: Uuid,
        _: egret_core::UserId,
        _: &str,
    ) -> egret_core::Result<Vec<egret_query_api::ColumnMeta>> {
        unreachable!("a hidden dbt flow runs no egret.sql task")
    }
    async fn execute_as(
        &self,
        _: Uuid,
        _: Uuid,
        _: egret_core::UserId,
        _: &str,
        _: egret_query_api::Limits,
    ) -> egret_core::Result<egret_query_api::TabularResult> {
        unreachable!("a hidden dbt flow runs no egret.sql task")
    }
}

fn config(runner: ContainerRunner) -> WorkflowConfig {
    let mut cfg = egret_config::Config::default().workflow;
    cfg.container_runner = runner;
    cfg
}

async fn registry(cfg: &WorkflowConfig, pool: &PgPool) -> Arc<dyn Registry> {
    runtime::handlers_for(cfg, pool.clone(), Arc::new(NoSecrets), Arc::new(NoQuery))
        .await
        .expect("handlers")
        .0
        .into_registry()
}

struct World {
    pool: PgPool,
    ws: Uuid,
    dbt: Arc<Dbt>,
    engine: Arc<dyn Registry>,
}

async fn world(pool: PgPool) -> World {
    egret_test_db::assert_database_url_is_exported();
    let cfg = config(ContainerRunner::None);
    // One set per process; every test here installs the same one.
    let _ = runtime::install_served(runtime::served_for(&cfg));
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status, password_hash) \
         VALUES ($1, 't', 'local', 'active', 'x') RETURNING id",
    )
    .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .expect("seed user");
    let ws = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 't', $3)")
        .bind(ws)
        .bind(ws.to_string())
        .bind(user)
        .execute(&pool)
        .await
        .expect("seed workspace");
    set_feature(&pool, ws, "dbt", true).await;
    let dbt = dbt();
    dbt.with(ws, |s| s.pool = Some(pool.clone()));
    let engine = registry(&cfg, &pool).await;
    World {
        pool,
        ws,
        dbt,
        engine,
    }
}

async fn set_feature(pool: &PgPool, ws: Uuid, feature: &str, enabled: bool) {
    sqlx::query(
        "INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1, $2, $3) \
         ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = EXCLUDED.enabled",
    )
    .bind(ws)
    .bind(feature)
    .bind(enabled)
    .execute(pool)
    .await
    .expect("set the feature");
}

impl World {
    fn db(&self) -> Db {
        Db {
            pool: self.pool.clone(),
        }
    }

    async fn job(&self) -> Uuid {
        let job = Uuid::new_v4();
        HiddenJobFlows::new(self.db())
            .sync(&JobFlowSpec {
                workspace: self.ws,
                job,
                cron: "* * * * *".into(),
                timezone: "Asia/Ho_Chi_Minh".into(),
                enabled: true,
                by: None,
            })
            .await
            .expect("sync job flow");
        job
    }

    fn spec(&self, pipeline: &str, engine_runtime: bool, crons: &[&str]) -> PipelineFlowSpec {
        let step = |id: &str| PipelineFlowStep {
            id: id.into(),
            step_type: "dbt.build".into(),
            timeout_s: None,
            continue_on_failure: false,
            retry: None,
        };
        PipelineFlowSpec {
            workspace: self.ws,
            environment: Uuid::new_v4(),
            pipeline: pipeline.into(),
            schedules: crons
                .iter()
                .map(|c| (c.to_string(), "Asia/Ho_Chi_Minh".to_string()))
                .collect(),
            engine_runtime,
            steps: vec![step("a"), step("b")],
            enabled: true,
            by: None,
        }
    }

    async fn sync_pipeline(&self, spec: &PipelineFlowSpec) {
        HiddenPipelineFlows::new(self.db())
            .sync(spec)
            .await
            .expect("sync pipeline flow");
    }

    /// Make every trigger of this workspace due and run one scheduler pass. The flows say
    /// `recoverMissedSchedules: NONE`, so the due date is this minute's own tick of an
    /// every-minute cron, and not one that is about to be over.
    async fn fire(&self) {
        let second: f64 = sqlx::query_scalar("SELECT extract(second FROM now())::float8")
            .fetch_one(&self.pool)
            .await
            .expect("clock");
        if second >= 50.0 {
            tokio::time::sleep(Duration::from_secs_f64(60.5 - second)).await;
        }
        sqlx::query(
            "UPDATE workflow.triggers SET next_evaluation_date = date_trunc('minute', now()) \
              WHERE flow_id IN (SELECT id FROM workflow.flows WHERE workspace_id = $1)",
        )
        .bind(self.ws)
        .execute(&self.pool)
        .await
        .expect("make due");
        scheduler::fire_due(&self.pool).await.expect("fire");
    }

    /// Every due date of this workspace, three days in the past: what three days of a
    /// scheduler's clock would leave behind.
    async fn move_clock_on_three_days(&self) {
        sqlx::query(
            "UPDATE workflow.triggers SET next_evaluation_date = now() - interval '3 days' \
              WHERE workspace_id = $1",
        )
        .bind(self.ws)
        .execute(&self.pool)
        .await
        .expect("move the clock");
    }

    async fn all_due_dates_lie_ahead(&self) -> bool {
        sqlx::query_scalar(
            "SELECT bool_and(next_evaluation_date > now()) FROM workflow.triggers \
              WHERE workspace_id = $1",
        )
        .bind(self.ws)
        .fetch_one(&self.pool)
        .await
        .expect("due dates")
    }

    async fn set_workspace_status(&self, status: &str) {
        sqlx::query("UPDATE workspaces SET status = $2 WHERE id = $1")
            .bind(self.ws)
            .bind(status)
            .execute(&self.pool)
            .await
            .expect("status");
    }

    async fn executions(&self) -> Vec<(Uuid, String)> {
        sqlx::query_as(
            "SELECT id, state FROM workflow.executions WHERE workspace_id = $1 ORDER BY id",
        )
        .bind(self.ws)
        .fetch_all(&self.pool)
        .await
        .expect("executions")
    }

    /// Tick until every execution has ended and nothing is left to do (`afterExecution` runs
    /// after the end state is written).
    async fn drive(&self) -> Vec<(Uuid, String)> {
        let mut idle = 0;
        for _ in 0..200 {
            let did = worker::tick(&self.pool, 64, &*self.engine)
                .await
                .expect("tick");
            let executions = self.executions().await;
            let ended = executions
                .iter()
                .all(|(_, s)| matches!(s.as_str(), "SUCCESS" | "WARNING" | "FAILED" | "KILLED"));
            idle = if ended && did == 0 { idle + 1 } else { 0 };
            if idle == 3 {
                return executions;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still running: {:?}", self.executions().await);
    }

    fn calls(&self) -> Vec<String> {
        self.dbt.with(self.ws, |s| s.calls.clone())
    }

    fn finishes(&self) -> Vec<ExecutionEnd> {
        self.dbt.with(self.ws, |s| s.finished.clone())
    }
}

fn states(executions: &[(Uuid, String)]) -> Vec<&str> {
    executions.iter().map(|(_, s)| s.as_str()).collect()
}

// ── Jobs and pipelines on a schedule ────────────────────────────────────────────────────────

#[sqlx::test(migrations = "../../migrations")]
async fn a_job_schedule_reaches_dbt(pool: PgPool) {
    let w = world(pool).await;
    let job = w.job().await;
    w.fire().await;
    let executions = w.drive().await;
    assert_eq!(states(&executions), ["SUCCESS"]);
    assert_eq!(
        w.dbt.with(w.ws, |s| s.jobs.clone()),
        [(job, executions[0].0)]
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_pipeline_schedule_reaches_dbt(pool: PgPool) {
    let w = world(pool).await;
    let spec = w.spec("daily", false, &["* * * * *", "* * * * *"]);
    w.sync_pipeline(&spec).await;
    w.fire().await;
    let executions = w.drive().await;
    assert_eq!(states(&executions), ["SUCCESS", "SUCCESS"]);
    let mut got = w.dbt.with(w.ws, |s| s.pipelines.clone());
    got.sort_by_key(|(_, _, execution)| *execution);
    let want: Vec<_> = executions
        .iter()
        .map(|(e, _)| (spec.environment, "daily".to_string(), *e))
        .collect();
    assert_eq!(got, want);
}

/// The `dbt` switch decides whether a schedule of a job or pipeline fires; the switch of the
/// removed user workflows says nothing.
#[sqlx::test(migrations = "../../migrations")]
async fn dbt_schedules_follow_the_dbt_switch(pool: PgPool) {
    let w = world(pool).await;
    set_feature(&w.pool, w.ws, "workflows", false).await;
    w.job().await;
    w.fire().await;
    assert_eq!(states(&w.drive().await), ["SUCCESS"]);

    for row in [Some(false), None] {
        match row {
            Some(enabled) => set_feature(&w.pool, w.ws, "dbt", enabled).await,
            None => {
                sqlx::query("DELETE FROM workspace_features WHERE workspace_id = $1")
                    .bind(w.ws)
                    .execute(&w.pool)
                    .await
                    .unwrap();
            }
        }
        // Due while it is off: passed over, not kept for later.
        w.move_clock_on_three_days().await;
        scheduler::fire_due(&w.pool).await.expect("fire");
        assert_eq!(w.executions().await.len(), 1, "dbt {row:?} fires nothing");
        assert!(w.all_due_dates_lie_ahead().await, "dbt {row:?}");
    }
}

/// Off for three days, an hourly job: switched on again it does not run at once, not once and not
/// seventy-two times. Its next run is the next hour. The same for an archived (suspended) workspace and a
/// paused job.
#[sqlx::test(migrations = "../../migrations")]
async fn a_schedule_that_was_off_does_not_catch_up(pool: PgPool) {
    let w = world(pool).await;
    let job = w.job().await;
    let mut hourly = JobFlowSpec {
        job,
        workspace: w.ws,
        cron: "0 * * * *".into(),
        timezone: "UTC".into(),
        enabled: true,
        by: None,
    };
    let flows = HiddenJobFlows::new(w.db());
    flows.sync(&hourly).await.expect("sync");

    for off in ["the dbt switch", "an archived workspace", "a paused job"] {
        match off {
            "the dbt switch" => set_feature(&w.pool, w.ws, "dbt", false).await,
            "an archived workspace" => w.set_workspace_status("archived").await,
            _ => {
                hourly.enabled = false;
                flows.sync(&hourly).await.expect("pause");
            }
        }
        w.move_clock_on_three_days().await;
        scheduler::fire_due(&w.pool).await.expect("fire");
        match off {
            "the dbt switch" => set_feature(&w.pool, w.ws, "dbt", true).await,
            "an archived workspace" => w.set_workspace_status("active").await,
            _ => {
                hourly.enabled = true;
                flows.sync(&hourly).await.expect("resume");
            }
        }
        for _ in 0..3 {
            scheduler::fire_due(&w.pool).await.expect("fire");
        }
        assert_eq!(w.executions().await, [], "after {off}");
        let next_hour: bool = sqlx::query_scalar(
            "SELECT bool_and(next_evaluation_date = date_trunc('hour', now()) + interval '1 hour') \
               FROM workflow.triggers WHERE workspace_id = $1",
        )
        .bind(w.ws)
        .fetch_one(&w.pool)
        .await
        .expect("next");
        assert!(next_hour, "after {off}: the next run is the next tick");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_engine_pipeline_runs_its_steps_and_finishes(pool: PgPool) {
    let w = world(pool).await;
    w.sync_pipeline(&w.spec("daily", true, &["* * * * *"]))
        .await;
    w.fire().await;
    let executions = w.drive().await;
    assert_eq!(states(&executions), ["SUCCESS"]);
    assert_eq!(w.calls(), ["start", "step a 1", "step b 1", "finish"]);
    assert_eq!(w.finishes(), [ExecutionEnd::Success]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_engine_pipeline_retries_and_continues(pool: PgPool) {
    let w = world(pool).await;
    let mut spec = w.spec("daily", true, &["* * * * *"]);
    let mut c = spec.steps[1].clone();
    c.id = "c".into();
    spec.steps.push(c);
    spec.steps[0].retry = Some(PipelineFlowRetry {
        max_attempts: 2,
        delay_s: 1,
        exponential_max_s: None,
    });
    spec.steps[1].continue_on_failure = true;
    w.sync_pipeline(&spec).await;
    w.dbt.with(w.ws, |s| {
        s.failing.insert("a".into(), 1);
        s.failing.insert("b".into(), 1);
    });
    w.fire().await;
    let executions = w.drive().await;
    assert_eq!(states(&executions), ["WARNING"]);
    assert_eq!(
        w.calls(),
        ["start", "step a 1", "step a 2", "step b 1", "step c 1", "finish"]
    );
    assert_eq!(w.finishes(), [ExecutionEnd::Success]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_manual_run_starts_the_hidden_flow(pool: PgPool) {
    let w = world(pool).await;
    let spec = w.spec("by-hand", true, &[]);
    w.sync_pipeline(&spec).await;
    let run = Uuid::new_v4();
    let execution = HiddenPipelineFlows::new(w.db())
        .start(w.ws, spec.environment, "by-hand", run)
        .await
        .expect("start by hand");
    let executions = w.drive().await;
    assert_eq!(executions, [(execution, "SUCCESS".to_string())]);
    assert_eq!(w.dbt.with(w.ws, |s| s.bound.clone()), [Some(run)]);
    assert_eq!(w.calls(), ["start", "step a 1", "step b 1", "finish"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn cancel_kills_the_execution_and_its_step(pool: PgPool) {
    let w = world(pool).await;
    let spec = w.spec("daily", true, &[]);
    w.sync_pipeline(&spec).await;
    w.dbt.with(w.ws, |s| s.hang = Some("a".into()));
    let flows = HiddenPipelineFlows::new(w.db());
    let execution = flows
        .start(w.ws, spec.environment, "daily", Uuid::new_v4())
        .await
        .expect("start");
    let kill = async {
        // The handler has to be inside `run_step`, so that it is registered for cancel.
        while !w.calls().iter().any(|c| c == "step a 1") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        flows.kill_execution(w.ws, execution).await.expect("kill");
    };
    let (executions, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(w.drive(), kill)
    })
    .await
    .expect("the killed execution ends");
    assert_eq!(executions, [(execution, "KILLED".to_string())]);
    assert_eq!(
        w.dbt.with(w.ws, |s| s.cancels.clone()),
        [StepStopReason::Cancel]
    );
    assert_eq!(w.calls(), ["start", "step a 1", "finish"], "b never runs");
    assert_eq!(w.finishes(), [ExecutionEnd::Killed]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn cancel_of_a_running_job_cancels_its_dbt_run(pool: PgPool) {
    let w = world(pool).await;
    w.job().await;
    w.dbt.with(w.ws, |s| s.hold_job = true);
    w.fire().await;
    let kill = async {
        while w.dbt.with(w.ws, |s| s.queued.is_empty()) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (execution, _) = w.executions().await.remove(0);
        worker::kill_execution(&w.pool, w.ws, execution, true)
            .await
            .expect("kill");
    };
    let (executions, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(w.drive(), kill)
    })
    .await
    .expect("the killed execution ends");
    assert_eq!(states(&executions), ["KILLED"]);
    let (queued, cancelled) = w
        .dbt
        .with(w.ws, |s| (s.queued.clone(), s.job_cancels.clone()));
    assert_eq!(cancelled, queued, "dbt cancels that run, once");
}

#[sqlx::test(migrations = "../../migrations")]
async fn dbt_recognises_only_its_own_flow(pool: PgPool) {
    let w = world(pool).await;
    let (job, other) = (w.job().await, w.job().await);
    let (flow, source): (Uuid, String) = sqlx::query_as(
        "SELECT id, source FROM workflow.flows WHERE workspace_id = $1 AND flow_id = $2",
    )
    .bind(w.ws)
    .bind(format!("job-{job}"))
    .fetch_one(&w.pool)
    .await
    .expect("the job's flow");
    let execution =
        worker::start_execution(&w.pool, w.ws, Some(flow), &source, serde_json::json!({}))
            .await
            .expect("start");
    let repo = RunRepo::new(w.db());
    let own = |job| repo.is_job_flow_execution(w.ws, job, execution);
    assert!(own(job).await.unwrap());
    assert!(!own(other).await.unwrap(), "another job's flow");
    sqlx::query("UPDATE workflow.flows SET managed_by = NULL WHERE id = $1")
        .bind(flow)
        .execute(&w.pool)
        .await
        .unwrap();
    assert!(!own(job).await.unwrap(), "a flow nobody hides");
}

// ── A fire that starts nothing ──────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn take(&self, ws: Uuid) -> Vec<String> {
        String::from_utf8(std::mem::take(&mut *self.0.lock().unwrap()))
            .unwrap()
            .lines()
            .filter(|l| l.contains("dbt flow ") && l.contains(&ws.to_string()))
            .map(str::to_string)
            .collect()
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_fire_that_starts_nothing_is_logged(pool: PgPool) {
    let log = Captured::default();
    let writer = log.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let one = |lines: Vec<String>, level: &str, wanted: &[String]| {
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains(level), "{level}: {}", lines[0]);
        for field in wanted {
            assert!(lines[0].contains(field.as_str()), "{field}: {}", lines[0]);
        }
    };

    // A job. Its flow belongs to no environment.
    for (fire, level, reason) in [
        (
            Fire::Skip("job_overlap_skipped"),
            "INFO",
            "job_overlap_skipped",
        ),
        (Fire::Overlap, "INFO", "overlap_skipped"),
        (Fire::Fail, "WARN", "the runner is gone"),
    ] {
        let w = world(pool.clone()).await;
        let job = w.job().await;
        w.dbt.with(w.ws, |s| s.fire = fire);
        w.fire().await;
        w.drive().await;
        one(
            log.take(w.ws),
            level,
            &[
                format!("workspace={}", w.ws),
                format!("job={job}"),
                reason.to_string(),
            ],
        );
    }

    // A pipeline, on the single-task flow and on the engine-driven one.
    for engine_runtime in [false, true] {
        for (fire, level, reason) in [
            (
                Fire::Skip("pipeline_overlap_skipped"),
                "INFO",
                "pipeline_overlap_skipped",
            ),
            (Fire::Overlap, "INFO", "overlap_skipped"),
            (Fire::Fail, "WARN", "the runner is gone"),
        ] {
            let w = world(pool.clone()).await;
            let spec = w.spec("daily", engine_runtime, &["* * * * *"]);
            w.sync_pipeline(&spec).await;
            w.dbt.with(w.ws, |s| s.fire = fire);
            w.fire().await;
            w.drive().await;
            one(
                log.take(w.ws),
                level,
                &[
                    format!("workspace={}", w.ws),
                    format!("environment={}", spec.environment),
                    "pipeline=daily".to_string(),
                    reason.to_string(),
                ],
            );
        }
    }
}

// ── The script step's runner ────────────────────────────────────────────────────────────────

fn allow(kind: RunnerKind, image: &str) -> PluginConfigurations {
    PluginConfigurations(vec![PluginConfiguration {
        r#type: kind.fqcn().to_string(),
        values: PluginConfigurationValues {
            allowed_images: Some(vec![image.to_string()]),
        },
    }])
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_script_step_has_a_runner(pool: PgPool) {
    let w = world(pool).await;
    let mut cfg = config(ContainerRunner::Docker);
    cfg.plugin_configurations = allow(RunnerKind::Docker, "alpine:3");
    let _engine = registry(&cfg, &w.pool).await;
    let runner = script_step::current().expect("handlers_for installs the step runner");
    assert_eq!(
        runner.gate(w.ws, "alpine:3").await.unwrap(),
        Err(ScriptRefusal::FeatureDisabled),
        "workflow_containers is off unless a workspace turns it on"
    );
    sqlx::query(
        "INSERT INTO workspace_features (workspace_id, feature, enabled) \
         VALUES ($1, 'workflow_containers', true)",
    )
    .bind(w.ws)
    .execute(&w.pool)
    .await
    .unwrap();
    assert_eq!(runner.gate(w.ws, "alpine:3").await.unwrap(), Ok(()));
    assert!(matches!(
        runner.gate(w.ws, "python:3.12").await.unwrap(),
        Err(ScriptRefusal::ImageNotAllowed(_))
    ));
}

#[tokio::test]
async fn kubernetes_still_refuses_a_script_step() {
    // The runner is never reached: the refusal is for the kind.
    let runner = script_step::ScriptStepRunner::new(
        Arc::new(DockerRunner::new()),
        RunnerKind::Kubernetes,
        Arc::new(FixedFeatureState(true)),
        allow(RunnerKind::Kubernetes, "alpine:3"),
    );
    let got = runner
        .run(&ScriptRun {
            workspace: Uuid::new_v4(),
            run: Uuid::new_v4(),
            step_id: "load".into(),
            attempt: 1,
            image: "alpine:3".into(),
            commands: vec!["true".into()],
            env: Default::default(),
            secret_env: Default::default(),
        })
        .await;
    assert_eq!(
        got.unwrap_err(),
        ScriptRunError::Refused(ScriptRefusal::NetworkNotEnforceable)
    );
}

// ── The loops of the real runtime ───────────────────────────────────────────────────────────

/// The runtime as `egret_bin::background` starts it: claim loop, scheduler and pruners.
async fn start_runtime(w: &World, cancel: CancellationToken) -> runtime::RuntimeHandle {
    let handlers = runtime::handlers_for(
        &config(ContainerRunner::None),
        w.pool.clone(),
        Arc::new(NoSecrets),
        Arc::new(NoQuery),
    )
    .await
    .expect("handlers")
    .0;
    runtime::spawn_with_logs(
        w.pool.clone(),
        handlers,
        egret_workflow::RuntimeConfig {
            enabled: true,
            tick_interval: Duration::from_millis(100),
            batch: 16,
            max_concurrent_runs: 4,
            reaper_interval: Duration::from_secs(30),
            working_timeout: Duration::from_secs(60),
            container_default_timeout: Duration::from_secs(60),
            kill_poll: Duration::from_millis(100),
            shutdown_drain: Duration::from_secs(1),
            scheduler_enabled: true,
            trigger_interval: Duration::from_millis(200),
            log_limits: egret_workflow::logs::LogLimits {
                run_max_lines: 1000,
                run_max_bytes: 1 << 20,
            },
            log_retention_days: 1,
        },
        cancel,
    )
}

/// Poll `sql` (one boolean, bound to the workspace) until it is true.
async fn until(w: &World, what: &str, sql: &'static str) {
    for _ in 0..1500 {
        let done: bool = sqlx::query_scalar(sql)
            .bind(w.ws)
            .fetch_one(&w.pool)
            .await
            .expect(what);
        if done {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never: {what}");
}

/// No due date is written by hand: the sync sets it, the scheduler loop fires on it and moves it
/// on, and the next one fires too. Takes up to two minutes of wall clock.
#[sqlx::test(migrations = "../../migrations")]
async fn a_schedule_fires_again_and_again_by_itself(pool: PgPool) {
    let w = world(pool).await;
    w.job().await;
    const NEXT: &str = "SELECT extract(epoch FROM next_evaluation_date)::float8 \
         FROM workflow.triggers WHERE flow_id IN \
         (SELECT id FROM workflow.flows WHERE workspace_id = $1)";
    let next = || {
        sqlx::query_scalar::<_, f64>(NEXT)
            .bind(w.ws)
            .fetch_one(&w.pool)
    };
    until(
        &w,
        "a new schedule lies in the future",
        "SELECT bool_and(coalesce(next_evaluation_date > now(), false)) FROM workflow.triggers \
          WHERE flow_id IN (SELECT id FROM workflow.flows WHERE workspace_id = $1)",
    )
    .await;
    let first = next().await.expect("a due date");
    let cancel = CancellationToken::new();
    let _runtime = start_runtime(&w, cancel.clone()).await;
    until(
        &w,
        "the first fire ends",
        "SELECT count(*) >= 1 FROM workflow.executions WHERE workspace_id = $1 AND state = 'SUCCESS'",
    )
    .await;
    assert!(next().await.unwrap() > first, "the trigger moves on");
    until(
        &w,
        "the second fire ends",
        "SELECT count(*) >= 2 FROM workflow.executions WHERE workspace_id = $1 AND state = 'SUCCESS'",
    )
    .await;
    assert!(w.dbt.with(w.ws, |s| s.jobs.len()) >= 2);
    cancel.cancel();
}

#[sqlx::test(migrations = "../../migrations")]
async fn old_logs_and_files_of_a_hidden_flow_are_pruned(pool: PgPool) {
    let w = world(pool).await;
    // Two schedules, so one fire gives two executions.
    let spec = w.spec("daily", false, &["* * * * *", "* * * * *"]);
    w.sync_pipeline(&spec).await;
    w.fire().await;
    let executions = w.drive().await;
    assert_eq!(executions.len(), 2);
    let (old, new) = (executions[0].0, executions[1].0);

    let store = Arc::new(egret_storage::MemStore::default());
    let files = Arc::new(FileStore {
        store: store.clone(),
        bucket: "egret".into(),
        prefix: "workflow/".into(),
        caps: Caps::default(),
        retention_days: 1,
    });
    assert!(egret_workflow::storage::install(files.clone()).is_ok());
    let mut objects = Vec::new();
    for execution in [old, new] {
        let uri = uri::input_uri(
            "egret.dbt.pipeline",
            &format!("pipe-{}-daily", spec.environment),
            execution,
            "state",
            "manifest.json",
        )
        .unwrap();
        let object = files.object_uri(w.ws, &uri).unwrap();
        store.put(&object, b"abc".to_vec()).await.unwrap();
        let mut conn = w.pool.acquire().await.unwrap();
        index_input_files(&mut conn, w.ws, execution, &[StoredFile { uri, size: 3 }])
            .await
            .expect("index the file");
        objects.push(object);
    }
    for (execution, days, line) in [(old, 3, "old"), (new, 0, "new"), (new, 3, "old too")] {
        sqlx::query(
            "INSERT INTO workflow.task_logs (workspace_id, execution_id, level, ts, message) \
             VALUES ($1, $2, 2, now() - make_interval(days => $3), $4)",
        )
        .bind(w.ws)
        .bind(execution)
        .bind(days)
        .bind(line)
        .execute(&w.pool)
        .await
        .unwrap();
    }
    for sql in [
        "UPDATE workflow.task_runs SET started_at = now() - interval '3 days', \
            ended_at = now() - interval '3 days', updated_at = now() - interval '3 days' \
          WHERE execution_id = $1",
        "UPDATE workflow.executions SET started_at = now() - interval '3 days', \
            ended_at = now() - interval '3 days', updated_at = now() - interval '3 days' \
          WHERE id = $1",
    ] {
        sqlx::query(sql).bind(old).execute(&w.pool).await.unwrap();
    }

    let cancel = CancellationToken::new();
    let _runtime = start_runtime(&w, cancel.clone()).await;
    until(
        &w,
        "the old log lines and file index are pruned",
        "SELECT NOT EXISTS (SELECT 1 FROM workflow.task_logs WHERE workspace_id = $1 \
                             AND message LIKE 'old%') \
            AND (SELECT count(*) FROM workflow.execution_files WHERE workspace_id = $1) = 1",
    )
    .await;
    cancel.cancel();
    let kept: Vec<String> = sqlx::query_scalar(
        "SELECT message FROM workflow.task_logs WHERE workspace_id = $1 AND message IN ('new', 'old', 'old too')",
    )
    .bind(w.ws)
    .fetch_all(&w.pool)
    .await
    .unwrap();
    assert_eq!(kept, ["new"]);
    assert_eq!(
        store.head(&objects[0]).await.unwrap(),
        None,
        "old file gone"
    );
    assert_eq!(store.head(&objects[1]).await.unwrap(), Some(3), "new kept");
}
