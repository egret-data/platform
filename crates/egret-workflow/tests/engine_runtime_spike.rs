//! R1.5 PR 5a spike: what the engine does with the shape the compiled dbt pipeline flow needs
//! (`StartRun` -> `Dag` of `RunStep` -> `afterExecution: FinishRun`).
//!
//! The questions, each answered by a test below:
//!
//! 1. Do flow `inputs` reach a task through `{{ inputs.* }}` when the execution is started
//!    programmatically (`start_execution`)?
//! 2. Do `{{ outputs.<task> }}` of a task before a `Dag` and of a task inside it render in the
//!    Dag's tasks and in `afterExecution`?
//! 3. Does `runIf` on the `Dag` skip every node, and does `afterExecution` still run?
//! 4. Does `afterExecution` run after a failed task? After a kill of a RUNNING execution?
//! 5. What does a `Subflow` give its parent (`outputs`)?
//!
//! The fake registry stands in for the `io.egret.dbt.*` handlers: it renders each task's
//! `message` property against the task's render context and records it.
//!
//! Run with:
//!   export DATABASE_URL=postgres://postgres:pg@127.0.0.1:56744/postgres
//!   cargo test -p egret-workflow --test engine_runtime_spike

use std::collections::HashMap;
use std::sync::Mutex;

use egret_workflow::worker::{Outcome, Registry, TaskInput};
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

const LOG: &str = "io.kestra.plugin.core.log.Log";

/// Answers per task id (default success), records the rendered `message` of each run and
/// counts `cancel`s.
#[derive(Default)]
struct Spy {
    answers: Mutex<HashMap<String, Outcome>>,
    seen: Mutex<Vec<(String, String)>>,
    cancels: Mutex<Vec<String>>,
    /// Task ids that never answer (the handler is "still running" until killed).
    hang: Mutex<Vec<String>>,
    /// Woken by `cancel`: what a real handler's cancel does to its own `run`.
    stop: tokio::sync::Notify,
}

impl Spy {
    fn answer(&self, task: &str, o: Outcome) {
        self.answers.lock().unwrap().insert(task.to_string(), o);
    }
    fn rendered(&self, task: &str) -> Option<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .find(|(t, _)| t == task)
            .map(|(_, m)| m.clone())
    }
    fn ran(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(t, _)| t.clone())
            .collect()
    }
}

#[async_trait::async_trait]
impl Registry for Spy {
    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        let msg = task
            .spec
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("");
        let rendered = egret_workflow::render_str(msg, &task.render)
            .unwrap_or_else(|e| format!("RENDER-ERROR: {e}"));
        self.seen
            .lock()
            .unwrap()
            .push((task.task_id.clone(), rendered));
        if self.hang.lock().unwrap().contains(&task.task_id) {
            // The handler is "still running" until the engine's `cancel` reaches it.
            self.stop.notified().await;
            return Ok(Outcome::failed_with("cancelled"));
        }
        Ok(self
            .answers
            .lock()
            .unwrap()
            .remove(&task.task_id)
            .unwrap_or_else(Outcome::success))
    }
    async fn cancel(&self, task: &TaskInput) -> egret_core::Result<()> {
        self.cancels.lock().unwrap().push(task.task_id.clone());
        self.stop.notify_one();
        Ok(())
    }
}

/// `start` -> `Dag { s1, s2 after s1 }` -> `afterExecution: finish`.
fn compiled(id: &str) -> String {
    format!(
        "id: {id}\nnamespace: t\n\
         inputs:\n  - id: run_id\n    type: STRING\n    required: false\n    defaults: none\n\
         tasks:\n\
         \x20 - id: start\n    type: {LOG}\n    message: \"start inputs={{{{ inputs.run_id }}}}\"\n\
         \x20 - id: steps\n    type: io.kestra.plugin.core.flow.Dag\n    \
         runIf: \"{{{{ outputs.start.skipped == false }}}}\"\n    tasks:\n\
         \x20     - task:\n          id: s1\n          type: {LOG}\n          \
         message: \"s1 run={{{{ outputs.start.run_id }}}} in={{{{ inputs.run_id }}}}\"\n\
         \x20     - task:\n          id: s2\n          type: {LOG}\n          \
         message: \"s2 after-s1={{{{ outputs.s1.value }}}}\"\n        dependsOn:\n          - s1\n\
         afterExecution:\n  - id: finish\n    type: {LOG}\n    \
         message: \"finish run={{{{ outputs.start.run_id }}}} s2={{{{ outputs.s2.value }}}} \
         steps={{{{ outputs.steps }}}}\"\n"
    )
}

async fn start(pool: &sqlx::PgPool, ws: Uuid, src: &str, inputs: Value) -> Uuid {
    egret_workflow::worker::start_execution(pool, ws, None, src, inputs)
        .await
        .expect("start execution")
}

async fn state(pool: &sqlx::PgPool, ex: Uuid) -> String {
    sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
        .bind(ex)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn run_state(pool: &sqlx::PgPool, ex: Uuid, task: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT state FROM workflow.task_runs WHERE execution_id = $1 AND task_id = $2",
    )
    .bind(ex)
    .bind(task)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn ticks(pool: &sqlx::PgPool, spy: &Spy, n: usize) {
    for _ in 0..n {
        egret_workflow::worker::tick(pool, 64, spy)
            .await
            .expect("tick");
    }
}

async fn ws(pool: &sqlx::PgPool) -> Uuid {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    common::seed_workspace(&db).await.0
}

/// 1 + 2 + 4 (success path): inputs render, outputs of `start` reach the Dag's tasks and
/// `afterExecution`, the Dag's inner outputs reach a sibling inside and `afterExecution`.
#[sqlx::test(migrations = "../../migrations")]
async fn inputs_and_outputs_reach_the_dag_and_the_after_phase(pool: sqlx::PgPool) {
    let ws = ws(&pool).await;
    let spy = Spy::default();
    spy.answer(
        "start",
        Outcome::succeeded_with(json!({"run_id": "R-1", "skipped": false})),
    );
    spy.answer("s1", Outcome::succeeded_with(json!({"value": "v1"})));
    spy.answer("s2", Outcome::succeeded_with(json!({"value": "v2"})));
    let ex = start(&pool, ws, &compiled("ok"), json!({"run_id": "R-1"})).await;
    ticks(&pool, &spy, 30).await;
    assert_eq!(state(&pool, ex).await, "SUCCESS");
    assert_eq!(spy.rendered("start").as_deref(), Some("start inputs=R-1"));
    assert_eq!(spy.rendered("s1").as_deref(), Some("s1 run=R-1 in=R-1"));
    assert_eq!(spy.rendered("s2").as_deref(), Some("s2 after-s1=v1"));
    let finish = spy.rendered("finish").expect("afterExecution ran");
    assert!(
        finish.starts_with("finish run=R-1 s2=v2 steps="),
        "{finish}"
    );
    eprintln!("SPIKE finish rendered: {finish}");
}

/// 3: `runIf` false on the Dag skips its tasks; `afterExecution` still runs; the execution is
/// SUCCESS (not failed).
#[sqlx::test(migrations = "../../migrations")]
async fn a_false_run_if_on_the_dag_skips_every_step_and_the_after_phase_still_runs(
    pool: sqlx::PgPool,
) {
    let ws = ws(&pool).await;
    let spy = Spy::default();
    spy.answer(
        "start",
        Outcome::succeeded_with(json!({"run_id": "R-2", "skipped": true})),
    );
    let ex = start(&pool, ws, &compiled("skip"), json!({})).await;
    ticks(&pool, &spy, 30).await;
    eprintln!(
        "SPIKE skipped: exec={} steps={:?} s1={:?} s2={:?} ran={:?}",
        state(&pool, ex).await,
        run_state(&pool, ex, "steps").await,
        run_state(&pool, ex, "s1").await,
        run_state(&pool, ex, "s2").await,
        spy.ran()
    );
    assert!(
        !spy.ran().contains(&"s1".to_string()),
        "a step ran though skipped"
    );
    assert!(
        spy.ran().contains(&"finish".to_string()),
        "afterExecution must still run"
    );
}

/// 4a: a failed step fails the execution; the dependent step does not run; `afterExecution` runs.
#[sqlx::test(migrations = "../../migrations")]
async fn the_after_phase_runs_after_a_failed_step(pool: sqlx::PgPool) {
    let ws = ws(&pool).await;
    let spy = Spy::default();
    spy.answer(
        "start",
        Outcome::succeeded_with(json!({"run_id": "R-3", "skipped": false})),
    );
    spy.answer("s1", Outcome::failed_with("boom"));
    let ex = start(&pool, ws, &compiled("fail"), json!({"run_id": "R-3"})).await;
    ticks(&pool, &spy, 30).await;
    eprintln!(
        "SPIKE failed: exec={} s2={:?} ran={:?}",
        state(&pool, ex).await,
        run_state(&pool, ex, "s2").await,
        spy.ran()
    );
    assert_eq!(state(&pool, ex).await, "FAILED");
    assert!(!spy.ran().contains(&"s2".to_string()));
    assert!(
        spy.ran().contains(&"finish".to_string()),
        "afterExecution must run after FAILED"
    );
}

/// 4b: kill of a RUNNING execution. Does the after phase run? (The end-hooks spec says a kill
/// stops the phase; this measures the case where the kill lands on the main phase.)
#[sqlx::test(migrations = "../../migrations")]
async fn a_kill_of_a_running_execution_and_the_after_phase(pool: sqlx::PgPool) {
    let db = egret_metastore::Db { pool: pool.clone() };
    egret_test_db::assert_database_url_is_exported();
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:manage", "workflow:read"]).await;
    let app = common::app(&db).await;
    let spy = std::sync::Arc::new(Spy::default());
    spy.answer(
        "start",
        Outcome::succeeded_with(json!({"run_id": "R-4", "skipped": false})),
    );
    spy.hang.lock().unwrap().push("s1".into());
    let ex = start(&pool, ws, &compiled("kill"), json!({"run_id": "R-4"})).await;
    // The worker runs in the background, as it does in production: s1's handler hangs.
    let worker = {
        let (pool, spy) = (pool.clone(), spy.clone());
        tokio::spawn(async move {
            for _ in 0..60 {
                egret_workflow::worker::tick(&pool, 64, &*spy)
                    .await
                    .expect("tick");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
    };
    for _ in 0..40 {
        if run_state(&pool, ex, "s1").await.as_deref() == Some("RUNNING") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    eprintln!(
        "SPIKE before kill: exec={} s1={:?}",
        state(&pool, ex).await,
        run_state(&pool, ex, "s1").await
    );
    let res = common::post_no_body(
        &app,
        &format!("/api/ws/{ws}/workflows/executions/{ex}/kill"),
        user,
    )
    .await;
    eprintln!("SPIKE kill status {}", res.status());
    let _ = worker.await;
    eprintln!(
        "SPIKE after kill: exec={} s1={:?} s2={:?} finish={:?} cancels={:?} ran={:?}",
        state(&pool, ex).await,
        run_state(&pool, ex, "s1").await,
        run_state(&pool, ex, "s2").await,
        run_state(&pool, ex, "finish").await,
        spy.cancels.lock().unwrap(),
        spy.ran()
    );
    assert_eq!(state(&pool, ex).await, "KILLED");
    assert_eq!(
        spy.cancels.lock().unwrap().as_slice(),
        ["s1"],
        "the handler's cancel is called"
    );
    // Measured: whether the after phase ran is printed above; FinishRun cannot rely on it.
}

/// 5: a `Subflow` parent reads the child's declared `outputs:`.
#[sqlx::test(migrations = "../../migrations")]
async fn a_subflow_gives_its_parent_the_childs_outputs(pool: sqlx::PgPool) {
    let db = egret_metastore::Db { pool: pool.clone() };
    egret_test_db::assert_database_url_is_exported();
    let (ws, user) = common::seed_workspace(&db).await;
    let child = format!(
        "id: child\nnamespace: t\ntasks:\n  - id: t\n    type: {LOG}\n    message: x\n\
         outputs:\n  - id: r\n    type: STRING\n    value: \"{{{{ outputs.t.value }}}}\"\n"
    );
    let parent = format!(
        "id: parent\nnamespace: t\ntasks:\n  - id: sub\n    \
         type: io.kestra.plugin.core.flow.Subflow\n    namespace: t\n    flowId: child\n    wait: true\n\
         \x20 - id: after\n    type: {LOG}\n    message: \"got={{{{ outputs.sub.outputs.r }}}}\"\n"
    );
    for src in [&child, &parent] {
        let flow = egret_workflow::spec::parse(src).expect("parses");
        let input = egret_workflow::CreateFlowInput {
            namespace: flow.namespace.clone(),
            flow_id: flow.id.clone(),
            source: src.clone(),
            plan: serde_json::to_value(&flow).unwrap(),
            folder_id: None,
        };
        egret_workflow::FlowRepo::new(db.clone())
            .create(ws, user, &input)
            .await
            .expect("file flow");
    }
    let spy = Spy::default();
    spy.answer("t", Outcome::succeeded_with(json!({"value": "from-child"})));
    let ex = start(&pool, ws, &parent, json!({})).await;
    ticks(&pool, &spy, 30).await;
    eprintln!(
        "SPIKE subflow: exec={} after={:?}",
        state(&pool, ex).await,
        spy.rendered("after")
    );
    assert_eq!(spy.rendered("after").as_deref(), Some("got=from-child"));
}
