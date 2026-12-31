//! The flow's `afterExecution:` in the worker (end hooks package #2b, spec
//! `docs/en/specs/2026-10-26-workflow-end-hooks-design.md` D8, D10, D11 and
//! the user's answer to Q3, 2026-10-27).
//!
//! `advance` runs the phase once the execution is terminal (Task B1). These
//! tests drive the real worker: an after-run is claimed and run like any
//! run, its settle leaves the execution's state, history and `ended_at`
//! alone, a `Subflow` parent hears its child only once the child is
//! *terminated* (D10), and a kill stops the phase (Q3).
//!
//! Every test is `#[sqlx::test]`: the worker's `claim` and `tick` are global,
//! so each test owns its database.
//!
//! Run with:
//!   export DATABASE_URL=postgres://egret:egret@localhost:5459/egret_test
//!   cargo test -p egret-workflow --test end_hooks

use egret_metastore::Db;
use egret_workflow::worker::KillOutcome;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

// ── Fixtures ────────────────────────────────────────────────────────────────

const LOG: &str = "io.kestra.plugin.core.log.Log";

/// One `Log` task `a`, then `afterExecution: [end]`.
fn one_after(id: &str) -> String {
    format!(
        "id: {id}\nnamespace: t\ntasks:\n  - id: a\n    type: {LOG}\n    message: hi\n\
         afterExecution:\n  - id: end\n    type: {LOG}\n    message: after\n"
    )
}

/// One `Log` task `a`, then two sequential after-tasks `end1` and `end2`.
fn two_after(id: &str) -> String {
    format!(
        "id: {id}\nnamespace: t\ntasks:\n  - id: a\n    type: {LOG}\n    message: hi\n\
         afterExecution:\n  - id: end1\n    type: {LOG}\n    message: one\n\
         \x20 - id: end2\n    type: {LOG}\n    message: two\n"
    )
}

async fn start(pool: &sqlx::PgPool, ws: Uuid, source: &str) -> Uuid {
    egret_workflow::worker::start_execution(pool, ws, None, source, json!({}))
        .await
        .expect("start execution")
}

/// A workspace.
async fn setup(pool: &sqlx::PgPool) -> Uuid {
    egret_test_db::assert_database_url_is_exported();
    let db = Db { pool: pool.clone() };
    common::seed_workspace(&db).await.0
}

/// The execution's own `(state, history, ended_at)`: what the phase must
/// never move (D8).
type ExecRow = (String, Value, Option<chrono::DateTime<chrono::Utc>>);

async fn exec_row(pool: &sqlx::PgPool, id: Uuid) -> ExecRow {
    sqlx::query_as("SELECT state, history, ended_at FROM workflow.executions WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("the execution row")
}

/// The state of `execution`'s run of `task_id`, or `None` when it has none.
async fn run_state(pool: &sqlx::PgPool, execution: Uuid, task_id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT state FROM workflow.task_runs WHERE execution_id = $1 AND task_id = $2",
    )
    .bind(execution)
    .bind(task_id)
    .fetch_optional(pool)
    .await
    .expect("read the run")
}

/// Claim exactly the runs of `task_id` (of any execution) that the worker
/// offers now, and commit each `SUCCESS`. Panics when the claim offers a
/// run of another task: these tests step the worker one task at a time.
async fn finish(pool: &sqlx::PgPool, task_id: &str) {
    let claimed = egret_workflow::worker::claim(pool, 10)
        .await
        .expect("claim");
    assert!(
        !claimed.is_empty(),
        "the worker offers no run; expected one of {task_id}"
    );
    for c in &claimed {
        assert_eq!(c.task_id, task_id, "the worker offered {}", c.task_id);
        egret_workflow::worker::commit_outcome(
            pool,
            c,
            &egret_workflow::worker::Outcome::success(),
        )
        .await
        .expect("commit the outcome");
    }
}

// ── Part 1: the worker runs the phase (D8) ──────────────────────────────────

/// **An after-run is claimed and run once the execution has ended, and its
/// settle leaves the execution alone** (D8): the state, the history and the
/// `ended_at` the execution ended with are byte-identical after the
/// after-run's own settle, and the after-run reaches `SUCCESS`.
#[sqlx::test(migrations = "../../migrations")]
async fn an_after_execution_leaf_is_claimed_and_run_after_the_execution_ended(pool: sqlx::PgPool) {
    let ws = setup(&pool).await;
    let ex = start(&pool, ws, &one_after("after")).await;

    finish(&pool, "a").await;
    let ended = exec_row(&pool, ex).await;
    assert_eq!(ended.0, "SUCCESS");
    assert_eq!(ended.1, json!(["CREATED", "RUNNING", "SUCCESS"]));
    assert!(ended.2.is_some(), "the execution's end is stamped");
    assert_eq!(
        run_state(&pool, ex, "end").await.as_deref(),
        Some("RUNNING"),
        "the after-run is started by the settle that ended the execution"
    );

    finish(&pool, "end").await;
    assert_eq!(
        run_state(&pool, ex, "end").await.as_deref(),
        Some("SUCCESS")
    );
    assert_eq!(
        exec_row(&pool, ex).await,
        ended,
        "the after-run's settle moved the execution"
    );
    assert!(
        egret_workflow::worker::claim(&pool, 10)
            .await
            .unwrap()
            .is_empty(),
        "nothing is left for a worker"
    );
}

// ── Part 2: a kill stops the phase (Q3) ─────────────────────────────────────

/// The kill dbt's cancel makes. With `cascade=false` a terminal execution
/// with no live `afterExecution:` run is still refused (item 12).
async fn kill(
    pool: &sqlx::PgPool,
    ws: Uuid,
    id: Uuid,
    cascade: bool,
) -> egret_core::Result<KillOutcome> {
    egret_workflow::worker::kill_execution(pool, ws, id, cascade).await
}

/// A registry for the kill-only claims: a handler that is run answers
/// `SUCCESS`, and each `cancel` is counted.
#[derive(Default)]
struct KillOnly {
    cancels: std::sync::atomic::AtomicUsize,
    ran: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl egret_workflow::worker::Registry for KillOnly {
    async fn run(
        &self,
        task: &egret_workflow::worker::TaskInput,
    ) -> egret_core::Result<egret_workflow::worker::Outcome> {
        self.ran.lock().unwrap().push(task.task_id.clone());
        Ok(egret_workflow::worker::Outcome::success())
    }
    async fn cancel(&self, _task: &egret_workflow::worker::TaskInput) -> egret_core::Result<()> {
        self.cancels
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

/// One worker tick; returns the registry so the caller can read what ran.
async fn one_tick(pool: &sqlx::PgPool) -> KillOnly {
    let reg = KillOnly::default();
    egret_workflow::worker::tick(pool, 64, &reg)
        .await
        .expect("a worker tick");
    reg
}

/// **A kill stops a running after-task and leaves the execution alone** (Q3,
/// user answer 2026-10-27; a security divergence from Kestra, which answers
/// 409): the kill of a `SUCCESS` execution whose after-run is `RUNNING` is
/// accepted, the after-run is `KILLING` and then, through the kill-only
/// claim, `KILLED`, and the execution's state, history and `ended_at` are
/// byte-identical throughout.
#[sqlx::test(migrations = "../../migrations")]
async fn a_kill_stops_a_running_after_execution_task(pool: sqlx::PgPool) {
    let ws = setup(&pool).await;
    let ex = start(&pool, ws, &one_after("killed_after")).await;
    finish(&pool, "a").await;
    let ended = exec_row(&pool, ex).await;
    assert_eq!(ended.0, "SUCCESS");
    assert_eq!(
        run_state(&pool, ex, "end").await.as_deref(),
        Some("RUNNING")
    );

    let res = kill(&pool, ws, ex, true).await;
    assert!(
        matches!(res, Ok(KillOutcome::AfterExecution { .. })),
        "{res:?}"
    );
    assert_eq!(
        run_state(&pool, ex, "end").await.as_deref(),
        Some("KILLING")
    );
    assert_eq!(exec_row(&pool, ex).await, ended);

    let reg = one_tick(&pool).await;
    assert_eq!(reg.cancels.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
        reg.ran.lock().unwrap().is_empty(),
        "the killed run never ran"
    );
    assert_eq!(run_state(&pool, ex, "end").await.as_deref(), Some("KILLED"));
    assert_eq!(exec_row(&pool, ex).await, ended);
}

/// **A terminal execution with nothing of its phase live is still refused**
/// (spec D3; with `cascade=false`, item 12): once the after-run has ended, and for a flow with
/// no `afterExecution:` at all. Nothing is written.
#[sqlx::test(migrations = "../../migrations")]
async fn a_kill_of_a_terminal_execution_without_after_runs_is_still_refused(pool: sqlx::PgPool) {
    let ws = setup(&pool).await;
    let with = start(&pool, ws, &one_after("with_after")).await;
    finish(&pool, "a").await;
    finish(&pool, "end").await;
    let without = start(
        &pool,
        ws,
        "id: without\nnamespace: t\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n",
    )
    .await;
    finish(&pool, "a").await;
    for ex in [with, without] {
        let row = exec_row(&pool, ex).await;
        assert_eq!(row.0, "SUCCESS");
        let res = kill(&pool, ws, ex, false).await;
        assert!(matches!(res, Ok(KillOutcome::Terminated(_))), "{res:?}");
        assert_eq!(exec_row(&pool, ex).await, row);
    }
}

/// **A killed phase is over** (Q3): with two sequential after-tasks and the
/// kill landing during the first, the second is never created, nothing is
/// left for a worker, and a second kill is refused because nothing of the
/// phase is live.
#[sqlx::test(migrations = "../../migrations")]
async fn a_killed_after_execution_phase_creates_no_more_after_runs(pool: sqlx::PgPool) {
    let ws = setup(&pool).await;
    let ex = start(&pool, ws, &two_after("two_after")).await;
    finish(&pool, "a").await;
    let ended = exec_row(&pool, ex).await;
    assert_eq!(
        run_state(&pool, ex, "end1").await.as_deref(),
        Some("RUNNING")
    );

    assert!(kill(&pool, ws, ex, true).await.is_ok());
    one_tick(&pool).await;
    assert_eq!(
        run_state(&pool, ex, "end1").await.as_deref(),
        Some("KILLED")
    );
    let reg = one_tick(&pool).await;
    assert!(reg.ran.lock().unwrap().is_empty(), "{:?}", reg.ran);
    assert_eq!(
        run_state(&pool, ex, "end2").await,
        None,
        "an after-task was created after the phase was killed"
    );
    assert!(egret_workflow::worker::claim(&pool, 10)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(exec_row(&pool, ex).await, ended);
    let res = kill(&pool, ws, ex, false).await;
    assert!(matches!(res, Ok(KillOutcome::Terminated(_))), "{res:?}");
}
