//! P4.4 b2b: the hidden flow of a pipeline schedule (`managed_by = 'release'`) and its
//! `io.egret.dbt.RunPipeline` task.
mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use egret_dbt_api::ports::{
    DbtPipelinePort, PipelineFlowPort, PipelineFlowSpec, RunProgress, ScheduledStart,
};
use egret_workflow::executor::RunState;
use egret_workflow::managed::HiddenPipelineFlows;
use egret_workflow::worker::handlers::dbt_run_pipeline::RunPipeline;
use egret_workflow::worker::{TaskHandler, TaskInput};
use uuid::Uuid;

fn spec(ws: Uuid, env: Uuid, name: &str, crons: &[&str], enabled: bool) -> PipelineFlowSpec {
    PipelineFlowSpec {
        workspace: ws,
        environment: env,
        pipeline: name.into(),
        schedules: crons
            .iter()
            .map(|c| (c.to_string(), "Asia/Ho_Chi_Minh".to_string()))
            .collect(),
        engine_runtime: false,
        steps: vec![],
        enabled,
        by: None,
    }
}

async fn triggers(db: &egret_metastore::Db, ws: Uuid) -> Vec<(String, bool, bool)> {
    sqlx::query_as(
        "SELECT t.trigger_id, t.disabled, t.next_evaluation_date IS NOT NULL \
           FROM workflow.triggers t WHERE t.workspace_id = $1 ORDER BY t.trigger_id",
    )
    .bind(ws)
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

async fn flows(
    db: &egret_metastore::Db,
    ws: Uuid,
) -> Vec<(String, String, Option<String>, String)> {
    sqlx::query_as(
        "SELECT namespace, flow_id, managed_by, state FROM workflow.flows WHERE workspace_id = $1",
    )
    .bind(ws)
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_schedule_makes_one_live_flow_and_a_pause_switches_every_trigger_off() {
    let Some(db) = common::db().await else { return };
    let (ws, _) = common::seed_workspace(&db).await;
    let port = HiddenPipelineFlows::new(db.clone());
    let env = Uuid::new_v4();

    port.sync(&spec(ws, env, "daily", &["0 2 * * *", "0 14 * * *"], true))
        .await
        .unwrap();
    let f = flows(&db, ws).await;
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].0, "egret.dbt.pipeline");
    assert_eq!(f[0].1, format!("pipe-{env}-daily"));
    assert_eq!(f[0].2.as_deref(), Some("release"));
    assert_eq!(f[0].3, "live");
    assert_eq!(
        triggers(&db, ws).await,
        [
            ("schedule-0".to_string(), false, true),
            ("schedule-1".to_string(), false, true)
        ]
    );

    // Pause: same flow, every trigger off.
    port.sync(&spec(ws, env, "daily", &["0 2 * * *", "0 14 * * *"], false))
        .await
        .unwrap();
    assert_eq!(flows(&db, ws).await.len(), 1);
    assert!(triggers(&db, ws).await.iter().all(|t| t.1), "paused");

    // Resume: they come back, with a next date.
    port.sync(&spec(ws, env, "daily", &["0 2 * * *", "0 14 * * *"], true))
        .await
        .unwrap();
    assert!(
        triggers(&db, ws).await.iter().all(|t| !t.1 && t.2),
        "resumed"
    );

    // A file with one schedule fewer drops the second trigger.
    port.sync(&spec(ws, env, "daily", &["0 2 * * *"], true))
        .await
        .unwrap();
    assert_eq!(triggers(&db, ws).await.len(), 1);

    assert_eq!(
        port.existing()
            .await
            .unwrap()
            .into_iter()
            .filter(|e| e.0 == ws)
            .collect::<Vec<_>>(),
        [(ws, env, "daily".to_string())]
    );

    // No schedule left, or removed: nothing remains.
    port.sync(&spec(ws, env, "daily", &[], true)).await.unwrap();
    assert!(flows(&db, ws).await.is_empty());
    assert!(triggers(&db, ws).await.is_empty());
    port.remove(ws, env, "daily").await.unwrap();
}

#[tokio::test]
async fn a_flow_of_the_authors_own_is_never_taken_over_and_never_leaks_across_workspaces() {
    let Some(db) = common::db().await else { return };
    let (ws, _) = common::seed_workspace(&db).await;
    let (other, _) = common::seed_workspace(&db).await;
    let port = HiddenPipelineFlows::new(db.clone());
    let env = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan) \
         VALUES ($1, 'egret.dbt.pipeline', $2, 'x', '{}')",
    )
    .bind(ws)
    .bind(format!("pipe-{env}-daily"))
    .execute(&db.pool)
    .await
    .unwrap();
    let e = port
        .sync(&spec(ws, env, "daily", &["0 2 * * *"], true))
        .await
        .unwrap_err();
    assert!(matches!(e, egret_core::Error::Conflict(_)), "{e:?}");

    // The same environment id and name in another workspace is another flow; removing there
    // touches nothing here.
    port.sync(&spec(other, env, "daily", &["0 2 * * *"], true))
        .await
        .unwrap();
    port.remove(other, env, "daily").await.unwrap();
    assert_eq!(flows(&db, ws).await.len(), 1);
    assert!(flows(&db, other).await.is_empty());
}

#[test]
fn a_flow_a_person_writes_cannot_hold_the_task() {
    let src = "id: x\nnamespace: mine\ntasks:\n  - id: run\n    type: io.egret.dbt.RunPipeline\n    environment: \"e\"\n    pipeline: \"p\"\n";
    let flow = egret_workflow::spec::parse(src).expect("parses");
    let err = egret_workflow::managed::refuse_managed_only_tasks(&flow, false).unwrap_err();
    assert!(err.contains("flow_system_managed"), "{err}");
    assert!(egret_workflow::managed::refuse_managed_only_tasks(&flow, true).is_ok());
}

struct Fake {
    start: ScheduledStart,
    progress: Mutex<Vec<RunProgress>>,
    asked: Mutex<Vec<(Uuid, String)>>,
}

#[async_trait]
impl DbtPipelinePort for Fake {
    async fn start_scheduled(
        &self,
        _: Uuid,
        env: Uuid,
        pipeline: &str,
        _: Uuid,
    ) -> egret_core::Result<ScheduledStart> {
        self.asked.lock().unwrap().push((env, pipeline.to_string()));
        Ok(self.start.clone())
    }
    async fn progress(&self, _: Uuid, _: Uuid) -> egret_core::Result<RunProgress> {
        Ok(self.progress.lock().unwrap().remove(0))
    }
    async fn cancel(&self, _: Uuid, _: Uuid) -> egret_core::Result<()> {
        Ok(())
    }
}

fn task(spec: serde_json::Value) -> TaskInput {
    TaskInput {
        workspace_id: Uuid::new_v4(),
        execution_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        task_id: "run".into(),
        type_id: "io.egret.dbt.RunPipeline".into(),
        value: None,
        attempt: 1,
        spec,
        render: egret_workflow::runners::RenderContext::new(),
        timeout: None,
        working_dir: None,
        principal: None,
        claimed_at: chrono::DateTime::UNIX_EPOCH,
        log: egret_workflow::logs::RunLog::discard(),
    }
}

fn fake(start: ScheduledStart, progress: Vec<RunProgress>) -> Arc<Fake> {
    Arc::new(Fake {
        start,
        progress: Mutex::new(progress),
        asked: Default::default(),
    })
}

#[tokio::test]
async fn run_pipeline_follows_the_run_and_a_paused_pipeline_is_a_quiet_skip() {
    let env = Uuid::new_v4();
    let spec = serde_json::json!({ "environment": env.to_string(), "pipeline": "daily" });
    let run = Uuid::new_v4();
    let f = fake(
        ScheduledStart::Queued(run),
        vec![RunProgress::Finished {
            status: "success".into(),
            error: None,
        }],
    );
    let out = RunPipeline::with_port(f.clone())
        .run(&task(spec.clone()))
        .await
        .unwrap();
    assert_eq!(out.state, RunState::Success);
    assert_eq!(out.outputs.unwrap()["run_id"], run.to_string());
    assert_eq!(*f.asked.lock().unwrap(), [(env, "daily".to_string())]);

    let bad = fake(
        ScheduledStart::Queued(run),
        vec![RunProgress::Finished {
            status: "error".into(),
            error: Some("boom".into()),
        }],
    );
    let out = RunPipeline::with_port(bad)
        .run(&task(spec.clone()))
        .await
        .unwrap();
    assert_eq!(out.state, RunState::Failed);

    let paused = fake(ScheduledStart::NotRunnable("paused".into()), vec![]);
    let out = RunPipeline::with_port(paused)
        .run(&task(spec))
        .await
        .unwrap();
    assert_eq!(out.state, RunState::Success);
    assert_eq!(out.outputs.unwrap()["skipped"], "paused");

    let h = RunPipeline::with_port(fake(ScheduledStart::NotRunnable("x".into()), vec![]));
    for bad in [
        serde_json::json!({ "environment": "nope", "pipeline": "p" }),
        serde_json::json!({ "environment": env.to_string() }),
    ] {
        assert_eq!(h.run(&task(bad)).await.unwrap().state, RunState::Failed);
    }
}

#[tokio::test]
async fn an_engine_pipeline_keeps_its_flow_without_a_schedule_and_start_runs_it_with_the_run_id() {
    use egret_dbt_api::ports::PipelineFlowStep;
    let Some(db) = common::db().await else { return };
    let (ws, _) = common::seed_workspace(&db).await;
    let (other, _) = common::seed_workspace(&db).await;
    let port = HiddenPipelineFlows::new(db.clone());
    let env = Uuid::new_v4();
    let mut s = spec(ws, env, "manual", &[], true);
    // Off: no schedule, no flow, and nothing to start.
    port.sync(&s).await.unwrap();
    assert!(flows(&db, ws).await.is_empty());
    let run = Uuid::new_v4();
    assert!(port.start(ws, env, "manual", run).await.is_err());
    // On: the flow stays, with no trigger, and an execution can be started on it (R1.5 PR 5b).
    s.engine_runtime = true;
    s.steps = vec![PipelineFlowStep {
        id: "a".into(),
        step_type: "dbt.build".into(),
        timeout_s: None,
        continue_on_failure: false,
        retry: None,
    }];
    port.sync(&s).await.unwrap();
    let f = flows(&db, ws).await;
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].3, "live");
    assert!(triggers(&db, ws).await.is_empty());
    let ex = port.start(ws, env, "manual", run).await.unwrap();
    let (inputs, flow): (serde_json::Value, String) = sqlx::query_as(
        "SELECT e.inputs, f.flow_id FROM workflow.executions e \
           JOIN workflow.flows f ON f.id = e.flow_id WHERE e.id = $1 AND e.workspace_id = $2",
    )
    .bind(ex)
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(inputs["run_id"], run.to_string());
    assert_eq!(flow, format!("pipe-{env}-manual"));
    // Another workspace has no such flow.
    assert!(port.start(other, env, "manual", run).await.is_err());
    // The switch turned off again: the flow goes (no schedule) and start has nothing to run.
    s.engine_runtime = false;
    port.sync(&s).await.unwrap();
    assert!(flows(&db, ws).await.is_empty());
}
