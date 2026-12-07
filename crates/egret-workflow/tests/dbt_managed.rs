//! P3 BE#3: the hidden flow of a dbt job schedule and its `io.egret.dbt.RunJob` task.
mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use egret_dbt_api::ports::{DbtJobPort, JobFlowPort, JobFlowSpec, RunProgress, ScheduledStart};
use egret_workflow::executor::RunState;
use egret_workflow::managed::HiddenJobFlows;
use egret_workflow::worker::handlers::dbt_run_job::RunJob;
use egret_workflow::worker::{TaskHandler, TaskInput};
use uuid::Uuid;

fn spec(ws: Uuid, job: Uuid, cron: &str, enabled: bool) -> JobFlowSpec {
    JobFlowSpec {
        workspace: ws,
        job,
        cron: cron.into(),
        timezone: "Asia/Ho_Chi_Minh".into(),
        enabled,
        by: None,
    }
}

async fn counts(db: &egret_metastore::Db, ws: Uuid) -> (i64, i64, i64) {
    let q = |sql: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(ws)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    (
        q("SELECT count(*) FROM workflow.flows WHERE workspace_id = $1").await,
        q("SELECT count(*) FROM workflow.triggers WHERE workspace_id = $1").await,
        q("SELECT count(*) FROM workflow.flow_versions v JOIN workflow.flows f ON f.id = v.flow_id WHERE f.workspace_id = $1").await,
    )
}

#[tokio::test]
async fn a_job_schedule_makes_one_live_hidden_flow_that_follows_the_job() {
    let Some(db) = common::db().await else { return };
    let (ws, _) = common::seed_workspace(&db).await;
    let flows = HiddenJobFlows::new(db.clone());
    let job = Uuid::new_v4();

    flows
        .sync(&spec(ws, job, "*/5 * * * *", true))
        .await
        .unwrap();
    assert_eq!(
        counts(&db, ws).await,
        (1, 1, 1),
        "one flow, one trigger, one version"
    );
    let (state, managed, disabled): (String, Option<String>, bool) = sqlx::query_as(
        "SELECT f.state, f.managed_by, t.disabled FROM workflow.flows f \
         JOIN workflow.triggers t ON t.flow_id = f.id WHERE f.workspace_id = $1",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        (state.as_str(), managed.as_deref(), disabled),
        ("live", Some("dbt"), false)
    );

    // The same spec again writes nothing.
    flows
        .sync(&spec(ws, job, "*/5 * * * *", true))
        .await
        .unwrap();
    assert_eq!(
        counts(&db, ws).await,
        (1, 1, 1),
        "an unchanged job adds no version"
    );

    // A new cron updates the trigger in place, never a second flow.
    flows.sync(&spec(ws, job, "0 9 * * *", true)).await.unwrap();
    assert_eq!(counts(&db, ws).await, (1, 1, 2));
    let src: String =
        sqlx::query_scalar("SELECT source FROM workflow.flows WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(
        src.contains("\"0 9 * * *\"") && src.contains("Asia/Ho_Chi_Minh"),
        "{src}"
    );

    // A disabled job keeps its flow with the trigger off.
    flows
        .sync(&spec(ws, job, "0 9 * * *", false))
        .await
        .unwrap();
    let disabled: bool =
        sqlx::query_scalar("SELECT disabled FROM workflow.triggers WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(disabled);
    assert_eq!(
        flows
            .existing()
            .await
            .unwrap()
            .iter()
            .filter(|(w, _)| *w == ws)
            .count(),
        1
    );

    // Removing the job's flow leaves nothing behind.
    flows.remove(ws, job).await.unwrap();
    assert_eq!(
        counts(&db, ws).await,
        (0, 0, 0),
        "flow, trigger and versions are all gone"
    );
    flows.remove(ws, job).await.unwrap();
}

#[tokio::test]
async fn a_flow_of_the_authors_own_is_never_taken_over() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    let job = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, created_by) \
         VALUES ($1, 'egret.dbt', $2, 'x', '{}', $3)",
    )
    .bind(ws)
    .bind(format!("job-{job}"))
    .bind(user.0)
    .execute(&db.pool)
    .await
    .unwrap();
    let err = HiddenJobFlows::new(db.clone())
        .sync(&spec(ws, job, "* * * * *", true))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not managed by dbt"), "{err}");
}

struct Fake {
    start: ScheduledStart,
    progress: Mutex<Vec<RunProgress>>,
    cancelled: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl DbtJobPort for Fake {
    async fn start_scheduled(
        &self,
        _: Uuid,
        _: Uuid,
        _: Uuid,
    ) -> egret_core::Result<ScheduledStart> {
        Ok(self.start.clone())
    }
    async fn progress(&self, _: Uuid, _: Uuid) -> egret_core::Result<RunProgress> {
        Ok(self.progress.lock().unwrap().remove(0))
    }
    async fn cancel(&self, _: Uuid, run: Uuid) -> egret_core::Result<()> {
        self.cancelled.lock().unwrap().push(run);
        Ok(())
    }
}

fn task(job: &str) -> TaskInput {
    TaskInput {
        workspace_id: Uuid::new_v4(),
        execution_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        task_id: "run".into(),
        type_id: "io.egret.dbt.RunJob".into(),
        value: None,
        attempt: 1,
        spec: serde_json::json!({ "job": job }),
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
        cancelled: Default::default(),
    })
}

#[tokio::test]
async fn run_job_follows_the_run_to_its_end_and_mirrors_its_status() {
    let run = Uuid::new_v4();
    let ok = RunJob::with_port(fake(
        ScheduledStart::Queued(run),
        vec![RunProgress::Finished {
            status: "success".into(),
            error: None,
        }],
    ));
    let out = ok.run(&task(&Uuid::new_v4().to_string())).await.unwrap();
    assert_eq!(out.state, RunState::Success);
    assert_eq!(out.outputs.unwrap()["run_id"], run.to_string());

    let bad = RunJob::with_port(fake(
        ScheduledStart::Queued(run),
        vec![RunProgress::Finished {
            status: "error".into(),
            error: Some("model x failed".into()),
        }],
    ));
    let out = bad.run(&task(&Uuid::new_v4().to_string())).await.unwrap();
    assert_eq!(out.state, RunState::Failed);
}

#[tokio::test]
async fn run_job_reports_an_overlap_skip_and_refuses_a_bad_job_id() {
    let run = Uuid::new_v4();
    let h = RunJob::with_port(fake(ScheduledStart::OverlapSkipped(run), vec![]));
    let out = h.run(&task(&Uuid::new_v4().to_string())).await.unwrap();
    assert_eq!(out.state, RunState::Success);
    assert_eq!(out.outputs.unwrap()["overlap_skipped"], true);
    let out = h.run(&task("not-a-uuid")).await.unwrap();
    assert_eq!(out.state, RunState::Failed);
}
