//! Killing an execution (`worker::kill_execution`), the call behind dbt's
//! cancel (workflow kill spec
//! `docs/en/specs/2026-10-17-workflow-kill-and-exit-design.md` §3).
//!
//! Every test is `#[sqlx::test]`: the kill transaction itself touches only the
//! execution it names and its children, but several tests then drive the real
//! worker (`tick`, `wake`), which is global by construction, so each test owns
//! its database.

use egret_metastore::Db;
use egret_workflow::worker::KillOutcome;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

// ── Fixtures ────────────────────────────────────────────────────────────────

fn one_log(id: &str) -> String {
    format!(
        "id: {id}\nnamespace: t\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    )
}

fn one_retrying(id: &str, interval: &str) -> String {
    format!(
        "id: {id}\nnamespace: t\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n\
         \x20   message: hi\n    retry:\n      type: constant\n      interval: {interval}\n\
         \x20     maxAttempts: 2\n"
    )
}

async fn start(pool: &sqlx::PgPool, ws: Uuid, source: &str) -> Uuid {
    egret_workflow::worker::start_execution(pool, ws, None, source, json!({}))
        .await
        .expect("start execution")
}

/// A workspace.
async fn setup(pool: &sqlx::PgPool) -> (Db, Uuid) {
    egret_test_db::assert_database_url_is_exported();
    let db = Db { pool: pool.clone() };
    let (ws, _) = common::seed_workspace(&db).await;
    (db, ws)
}

/// The kill dbt's cancel makes, with `cascade`. The `bool` is true when the
/// execution could not be loaded and was closed by force.
async fn kill(
    pool: &sqlx::PgPool,
    ws: Uuid,
    id: Uuid,
    cascade: bool,
) -> egret_core::Result<(KillOutcome, bool)> {
    egret_workflow::worker::kill_execution_reporting(pool, ws, id, cascade).await
}

async fn exec_state(pool: &sqlx::PgPool, id: Uuid) -> String {
    sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("execution state")
}

async fn exec_history(pool: &sqlx::PgPool, id: Uuid) -> Value {
    sqlx::query_scalar("SELECT history FROM workflow.executions WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("execution history")
}

/// One run's `(state, claimed_at, ended_at, attempts)`.
type RunRow = (
    String,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
    Value,
);

async fn run_row(pool: &sqlx::PgPool, execution: Uuid, task_id: &str) -> RunRow {
    sqlx::query_as(
        "SELECT state, claimed_at, ended_at, attempts FROM workflow.task_runs \
          WHERE execution_id = $1 AND task_id = $2",
    )
    .bind(execution)
    .bind(task_id)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|e| panic!("run {task_id} of {execution}: {e}"))
}

/// The last state of the last attempt in a stored `attempts` array.
fn last_attempt_state(attempts: &Value) -> Option<String> {
    attempts
        .as_array()?
        .last()?
        .get("history")?
        .as_array()?
        .last()?
        .as_str()
        .map(str::to_string)
}

/// A registry that records each `cancel` by `(run, attempt)` and whether any
/// handler was run: what a kill-only claim must and must not do.
#[derive(Default)]
struct CancelRecorder {
    cancels: std::sync::Mutex<Vec<(Uuid, usize)>>,
    ran: std::sync::atomic::AtomicBool,
}

impl CancelRecorder {
    fn cancels(&self) -> Vec<(Uuid, usize)> {
        self.cancels.lock().unwrap().clone()
    }
    fn ran(&self) -> bool {
        self.ran.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl egret_workflow::worker::Registry for CancelRecorder {
    async fn run(
        &self,
        _task: &egret_workflow::worker::TaskInput,
    ) -> egret_core::Result<egret_workflow::worker::Outcome> {
        self.ran.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(egret_workflow::worker::Outcome::success())
    }
    async fn cancel(&self, task: &egret_workflow::worker::TaskInput) -> egret_core::Result<()> {
        self.cancels
            .lock()
            .unwrap()
            .push((task.run_id, task.attempt));
        Ok(())
    }
}

/// One worker tick whose only work is the kill-only claims of `KILLING`
/// leaves. It asserts only that no handler ran; what the claims cancelled
/// and committed is the caller's to assert.
async fn finish_kills(pool: &sqlx::PgPool) {
    let reg = CancelRecorder::default();
    egret_workflow::worker::tick(pool, 10, &reg)
        .await
        .expect("the kill-only claims");
    assert!(!reg.ran(), "a tick that finishes kills runs no handler");
}

// ── Spec §3.2 step 1: a leased leaf ─────────────────────────────────────────

/// **A leaf a worker holds is moved to `KILLING` and keeps its lease**: the
/// worker that holds it stops the handler and writes `KILLED` (spec §4.2), so
/// the route neither clears `claimed_at` nor writes the terminal itself.
#[sqlx::test(migrations = "../../migrations")]
async fn a_leased_leaf_is_left_killing_under_its_lease(pool: sqlx::PgPool) {
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, &one_log("leased")).await;
    let claimed = egret_workflow::worker::claim(&pool, 10)
        .await
        .expect("claim");
    assert_eq!(claimed.len(), 1);

    let res = kill(&pool, ws, ex, true).await;
    assert!(matches!(res, Ok((KillOutcome::Killing, _))), "{res:?}");

    assert_eq!(exec_state(&pool, ex).await, "KILLING");
    let (state, claimed_at, ended_at, attempts) = run_row(&pool, ex, "a").await;
    assert_eq!(state, "KILLING");
    assert_eq!(
        claimed_at,
        Some(claimed[0].claimed_at),
        "the lease is left exactly as it was"
    );
    assert_eq!(ended_at, None, "a KILLING run has not ended");
    assert_eq!(last_attempt_state(&attempts).as_deref(), Some("KILLING"));
}

// ── Spec §3.2 step 1: a running leaf nobody holds ───────────────────────────

/// **A running leaf nobody holds is `KILLING`, and one worker tick finishes
/// it through the kill-only claim** (final review I1, superseding Task 6's
/// "unleased RUNNING → KILLED"): no lease does not mean nothing is running --
/// a reaped worker's container may be -- so the claim cancels it by run and
/// attempt, without running the handler, and writes `KILLED`. Its open
/// attempt is then closed `KILLED` and the execution ends `KILLED`.
#[sqlx::test(migrations = "../../migrations")]
async fn a_waiting_leaf_is_killing_until_one_tick_kills_it(pool: sqlx::PgPool) {
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, &one_log("waiting")).await;

    let res = kill(&pool, ws, ex, true).await;
    assert!(matches!(res, Ok((KillOutcome::Killing, _))), "{res:?}");
    let (state, claimed_at, ended_at, _) = run_row(&pool, ex, "a").await;
    assert_eq!(state, "KILLING");
    assert_eq!(claimed_at, None);
    assert_eq!(ended_at, None);

    let reg = CancelRecorder::default();
    egret_workflow::worker::tick(&pool, 10, &reg)
        .await
        .expect("the kill-only claim");
    assert!(!reg.ran(), "the handler of a killed run is never run");
    let (state, claimed_at, ended_at, attempts) = run_row(&pool, ex, "a").await;
    assert_eq!(state, "KILLED");
    assert_eq!(claimed_at, None);
    assert!(ended_at.is_some(), "a KILLED run has ended");
    assert_eq!(last_attempt_state(&attempts).as_deref(), Some("KILLED"));
    assert!(
        attempts[0].get("ended_at").is_some(),
        "the attempt's end is stamped: {attempts}"
    );
    let ended: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT ended_at FROM workflow.executions WHERE id = $1")
            .bind(ex)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(ended.is_some(), "the execution's end is stamped");
    assert_eq!(
        exec_history(&pool, ex).await,
        json!(["CREATED", "RUNNING", "KILLING", "KILLED"])
    );
    assert_eq!(exec_state(&pool, ex).await, "KILLED");
    // Nothing is left for a worker.
    assert!(egret_workflow::worker::claim(&pool, 10)
        .await
        .unwrap()
        .is_empty());
}

/// **Final review I1: a reaped run is cancelled, not just written `KILLED`.**
/// Its worker died and the reaper cleared the lease, so the run is `RUNNING`
/// with `claimed_at` NULL and an attempt that was started -- and its
/// container may still be running (W5a re-attaches to it on the next claim).
/// The kill makes it `KILLING`; the next worker tick takes it kill-only and
/// asks the handler to stop exactly that `(run, attempt)`, without running
/// it, and the run and the execution end `KILLED`.
#[sqlx::test(migrations = "../../migrations")]
async fn a_reaped_run_is_cancelled_by_run_and_attempt_then_killed(pool: sqlx::PgPool) {
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, &one_log("reaped")).await;
    let claimed = egret_workflow::worker::claim(&pool, 10).await.unwrap();
    assert_eq!(claimed.len(), 1);
    let (run_id, attempt) = (claimed[0].id, claimed[0].attempt as usize);
    assert!(attempt > 0, "the attempt was started: {attempt}");
    // The worker dies; its lease expires and the reaper clears it.
    assert_eq!(
        egret_workflow::worker::reap(&pool, std::time::Duration::ZERO)
            .await
            .expect("reap"),
        1
    );
    let (state, claimed_at, _, _) = run_row(&pool, ex, "a").await;
    assert_eq!(
        (state.as_str(), claimed_at),
        ("RUNNING", None),
        "the fixture: reaped"
    );

    let res = kill(&pool, ws, ex, true).await;
    assert!(matches!(res, Ok((KillOutcome::Killing, _))), "{res:?}");
    assert_eq!(run_row(&pool, ex, "a").await.0, "KILLING");

    let reg = CancelRecorder::default();
    egret_workflow::worker::tick(&pool, 10, &reg)
        .await
        .expect("the kill-only claim");
    assert_eq!(
        reg.cancels(),
        vec![(run_id, attempt)],
        "the reaped run's own attempt is cancelled, once"
    );
    assert!(!reg.ran(), "and its handler is not run again");
    let (state, claimed_at, ended_at, attempts) = run_row(&pool, ex, "a").await;
    assert_eq!(state, "KILLED");
    assert_eq!(claimed_at, None);
    assert!(ended_at.is_some());
    assert_eq!(last_attempt_state(&attempts).as_deref(), Some("KILLED"));
    assert_eq!(exec_state(&pool, ex).await, "KILLED");
}

/// **A RETRYING run is killed and nothing revives it** (decision 2): after
/// the kill its retry is due, and neither the waker (`due_retries` / `wake`)
/// nor a tick moves the run or the execution again.
#[sqlx::test(migrations = "../../migrations")]
async fn a_killed_retrying_run_is_not_revived_by_the_waker(pool: sqlx::PgPool) {
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, &one_retrying("retrying", "PT1S")).await;
    let claimed = egret_workflow::worker::claim(&pool, 10).await.unwrap();
    egret_workflow::worker::commit_outcome(
        &pool,
        &claimed[0],
        &egret_workflow::worker::Outcome::failed(),
    )
    .await
    .expect("fail the first attempt");
    assert_eq!(run_row(&pool, ex, "a").await.0, "RETRYING");

    let res = kill(&pool, ws, ex, true).await;
    assert!(matches!(res, Ok((KillOutcome::Killed, _))), "{res:?}");
    let killed = run_row(&pool, ex, "a").await;
    assert_eq!(killed.0, "KILLED");
    let history = exec_history(&pool, ex).await;

    // The retry's delay has passed: the waker would reopen it now.
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    assert!(
        egret_workflow::worker::due_retries(&pool, 10)
            .await
            .unwrap()
            .is_empty(),
        "a killed run is not a due retry"
    );
    assert!(egret_workflow::worker::wake(&pool, 10)
        .await
        .unwrap()
        .is_empty());
    let ran = egret_workflow::worker::tick(&pool, 10, &common::Answering(true))
        .await
        .expect("tick");
    assert_eq!(ran, 0, "nothing is claimable");

    assert_eq!(
        run_row(&pool, ex, "a").await,
        killed,
        "the run did not move"
    );
    assert_eq!(exec_history(&pool, ex).await, history);
    assert_eq!(exec_state(&pool, ex).await, "KILLED");
}

// ── Refusals ────────────────────────────────────────────────────────────────

/// **A terminal execution killed with `cascade=false` is `Terminated` (D3,
/// item 12); an unknown id and another workspace's are `NotFound`** -- and
/// none of them writes anything.
#[sqlx::test(migrations = "../../migrations")]
async fn the_refusals_write_nothing(pool: sqlx::PgPool) {
    let (db, ws) = setup(&pool).await;
    let (theirs, _) = common::seed_workspace(&db).await;

    // Terminal.
    let done = start(&pool, ws, &one_log("done")).await;
    assert!(kill(&pool, ws, done, true).await.is_ok());
    finish_kills(&pool).await;
    assert_eq!(exec_state(&pool, done).await, "KILLED");
    let history = exec_history(&pool, done).await;
    let res = kill(&pool, ws, done, false).await;
    assert!(
        matches!(res, Ok((KillOutcome::Terminated(_), _))),
        "{res:?}"
    );
    assert_eq!(exec_history(&pool, done).await, history);

    // Unknown.
    let res = kill(&pool, ws, Uuid::new_v4(), true).await;
    assert!(
        matches!(res, Err(egret_core::Error::NotFound(_))),
        "{res:?}"
    );

    // Another workspace's, live.
    let foreign = start(&pool, theirs, &one_log("foreign")).await;
    let res = kill(&pool, ws, foreign, true).await;
    assert!(
        matches!(res, Err(egret_core::Error::NotFound(_))),
        "{res:?}"
    );
    assert_eq!(exec_state(&pool, foreign).await, "RUNNING");
    assert_eq!(run_row(&pool, foreign, "a").await.0, "RUNNING");

    // Control: its own workspace kills it.
    assert!(kill(&pool, theirs, foreign, true).await.is_ok());
}

// ── Debt D4: force-close an execution a kill cannot load ────────────────────

/// Corrupt the stored source so `claim::load` fails `Unplannable`, the
/// row-content fault a kill used to loop on (debt §2.2).
async fn make_unloadable(pool: &sqlx::PgPool, ex: Uuid) {
    sqlx::query("UPDATE workflow.executions SET source = 'tasks: [' WHERE id = $1")
        .bind(ex)
        .execute(pool)
        .await
        .expect("corrupt the source");
}

/// **Debt D4: the route force-closes an execution it cannot load.** A reaped
/// run (no lease, no handler can be built) ends `KILLED` with the force-close
/// message, the execution is `KILLED`, the kill says it was forced, and nothing
/// is left for a worker to claim.
#[sqlx::test(migrations = "../../migrations")]
async fn a_kill_force_closes_an_execution_it_cannot_load(pool: sqlx::PgPool) {
    // Arrange
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, &one_log("unloadable")).await;
    egret_workflow::worker::claim(&pool, 10).await.unwrap();
    egret_workflow::worker::reap(&pool, std::time::Duration::ZERO)
        .await
        .expect("reap");
    make_unloadable(&pool, ex).await;
    // Act
    let res = kill(&pool, ws, ex, true).await;
    // Assert
    let (outcome, forced) = res.expect("closed by force, not an error");
    assert_eq!(outcome, KillOutcome::Killed);
    assert!(forced, "the kill says it was forced");
    let (state, claimed_at, ended_at, attempts) = run_row(&pool, ex, "a").await;
    assert_eq!((state.as_str(), claimed_at), ("KILLED", None));
    assert!(ended_at.is_some());
    assert_eq!(last_attempt_state(&attempts).as_deref(), Some("KILLED"));
    let message: Option<String> = sqlx::query_scalar(
        "SELECT message FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'a'",
    )
    .bind(ex)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        message.as_deref().is_some_and(|m| m
            .starts_with("egret could not load this execution (")
            && m.ends_with(
                "so it was killed without running its flow: no errors:, finally: or Flow trigger ran"
            )),
        "{message:?}"
    );
    assert_eq!(exec_state(&pool, ex).await, "KILLED");
    // And nothing loops: nothing is left to claim.
    let again = egret_workflow::worker::claim(&pool, 10).await.unwrap();
    assert!(again.is_empty(), "nothing is left to claim: {again:?}");
}

/// **Final review M6: an emptied run is not live** (`workflow.run_is_live`).
/// A restart leaves an `errors:` run it emptied as `CREATED` with
/// `history = []`; the force-close must not write a `[KILLED]` history onto
/// that row, which is no run at all (Kestra has none).
#[sqlx::test(migrations = "../../migrations")]
async fn a_force_close_leaves_an_emptied_run_empty(pool: sqlx::PgPool) {
    // Arrange
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, &one_log("unloadable-emptied")).await;
    egret_workflow::worker::claim(&pool, 10).await.unwrap();
    egret_workflow::worker::reap(&pool, std::time::Duration::ZERO)
        .await
        .expect("reap");
    sqlx::query(
        "INSERT INTO workflow.task_runs \
           (execution_id, run_ix, task_ix, task_id, type_id, state, history) \
         VALUES ($1, 1, 1, 'emptied', 'io.kestra.plugin.core.log.Log', 'CREATED', '[]'::jsonb)",
    )
    .bind(ex)
    .execute(&pool)
    .await
    .expect("an emptied row");
    make_unloadable(&pool, ex).await;
    // Act
    let res = kill(&pool, ws, ex, true).await;
    // Assert
    assert!(res.is_ok(), "{res:?}");
    assert_eq!(exec_state(&pool, ex).await, "KILLED");
    assert_eq!(run_row(&pool, ex, "a").await.0, "KILLED");
    let (state, history): (String, serde_json::Value) = sqlx::query_as(
        "SELECT state, history FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'emptied'",
    )
    .bind(ex)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (state.as_str(), history),
        ("CREATED", serde_json::json!([]))
    );
}

/// **Debt D4, the worker's side: a kill-only claim of a run whose execution
/// cannot be loaded commits `KILLED` once, instead of being reaped and
/// claimed again every `working_timeout` for ever.**
#[sqlx::test(migrations = "../../migrations")]
async fn a_kill_only_claim_of_an_unloadable_execution_closes_it(pool: sqlx::PgPool) {
    // Arrange: killed (KILLING, unleased) while loadable, then corrupted.
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, &one_log("unloadable-claim")).await;
    egret_workflow::worker::claim(&pool, 10).await.unwrap();
    egret_workflow::worker::reap(&pool, std::time::Duration::ZERO)
        .await
        .expect("reap");
    assert!(kill(&pool, ws, ex, true).await.is_ok());
    make_unloadable(&pool, ex).await;
    // Act
    let reg = CancelRecorder::default();
    let ticked = egret_workflow::worker::tick(&pool, 10, &reg).await;
    // Assert
    assert!(ticked.is_ok(), "{ticked:?}");
    assert_eq!(run_row(&pool, ex, "a").await.0, "KILLED");
    assert_eq!(exec_state(&pool, ex).await, "KILLED");
    assert!(
        reg.cancels().is_empty(),
        "no handler can be built, so nothing is cancelled"
    );
    let again = egret_workflow::worker::claim(&pool, 10).await.unwrap();
    assert!(again.is_empty(), "nothing is left to claim: {again:?}");
}

/// **A held leaf stays `KILLING` under its lease** (rule 2): its worker has
/// the input and can cancel; only the unleased sibling is closed now.
#[sqlx::test(migrations = "../../migrations")]
async fn a_force_close_leaves_a_held_leaf_to_its_worker(pool: sqlx::PgPool) {
    let (_db, ws) = setup(&pool).await;
    let source = "id: held\nnamespace: t\ntasks:\n  - id: par\n    type: io.kestra.plugin.core.flow.Parallel\n    tasks:\n\
         \x20     - id: leased\n        type: io.kestra.plugin.core.log.Log\n        message: l\n\
         \x20     - id: waiting\n        type: io.kestra.plugin.core.log.Log\n        message: w\n";
    let ex = start(&pool, ws, source).await;
    let claimed = egret_workflow::worker::claim(&pool, 1).await.unwrap();
    let held = claimed[0].task_id.clone();
    make_unloadable(&pool, ex).await;
    let res = kill(&pool, ws, ex, true).await;
    assert!(matches!(res, Ok((KillOutcome::Killing, _))), "{res:?}");
    let (state, claimed_at, _, _) = run_row(&pool, ex, &held).await;
    assert_eq!(state, "KILLING");
    assert!(claimed_at.is_some(), "the lease is kept");
    let other = if held == "leased" {
        "waiting"
    } else {
        "leased"
    };
    assert_eq!(run_row(&pool, ex, other).await.0, "KILLED");
}

/// A `WorkingDirectory` block of one `Log` child.
const ONE_BLOCK: &str = "id: wd-held\nnamespace: t\ntasks:\n  - id: block\n    type: io.kestra.plugin.core.flow.WorkingDirectory\n    tasks:\n      - id: a\n        type: io.kestra.plugin.core.log.Log\n        message: hi\n";

/// **Fix round 1, the held block: a force-close closes a leased block claim
/// at once.** Rule 2 leaves a held run to the worker that can cancel it, but
/// a block's claim is never killed (`Watch::Block`) and a `KILLING` block
/// outside `FINISHING` is never claimable again, so leaving it `KILLING`
/// would keep the execution `KILLING` for ever.
#[sqlx::test(migrations = "../../migrations")]
async fn a_force_close_closes_a_leased_block_claim_at_once(pool: sqlx::PgPool) {
    // Arrange: the block's prepare claim is leased.
    let (_db, ws) = setup(&pool).await;
    let ex = start(&pool, ws, ONE_BLOCK).await;
    let claimed = egret_workflow::worker::claim(&pool, 10).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].block_phase.as_deref(), Some("PREPARING"));
    make_unloadable(&pool, ex).await;
    // Act
    let res = kill(&pool, ws, ex, true).await;
    // Assert
    assert!(matches!(res, Ok((KillOutcome::Killed, _))), "{res:?}");
    assert_eq!(run_row(&pool, ex, "block").await.0, "KILLED");
    egret_workflow::worker::reap(&pool, std::time::Duration::ZERO)
        .await
        .expect("reap");
    let again = egret_workflow::worker::claim(&pool, 10).await.unwrap();
    assert!(again.is_empty(), "nothing is left to claim: {again:?}");
}
