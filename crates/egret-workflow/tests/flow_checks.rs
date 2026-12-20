//! KI-114: a flow's `checks:` are evaluated once, at execution start, on every
//! start path (API, webhook, schedule, Flow trigger, `Subflow` child).
//! Requires DATABASE_URL.
//!
//! Kestra semantics: a check PASSES when its `when` renders truthy. A failing
//! check applies its `behavior`: `BLOCK_EXECUTION` refuses the start (the API
//! answers 400 with the message; a trigger logs and skips the tick/event),
//! `FAIL_EXECUTION` creates the execution FAILED with no task run, and
//! `CREATE_EXECUTION` creates it normally and logs the message. A `when` that
//! does not render fails CLOSED: it blocks, whatever its `behavior` says.
//!
//! The tests take turns ([`SERIAL`]) and start from empty executions, as
//! `inputs_start.rs` does: a worker tick and a schedule pass are global.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use egret_core::UserId;
use egret_metastore::Db;
use egret_workflow::storage::{self, FileStore};
use egret_workflow::worker::Handlers;
use serde_json::{json, Value};
use uuid::Uuid;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const NS: &str = "ki114.checks";

fn installed() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        storage::install(Arc::new(FileStore {
            store: Arc::new(egret_storage::MemStore::new()),
            bucket: "egret-test".to_string(),
            prefix: "workflow/".to_string(),
            caps: storage::Caps::default(),
            retention_days: 30,
        }))
        .expect("this binary installs the only store");
    });
}

struct Fx {
    db: Db,
    ws: Uuid,
    user: UserId,
    app: common::App,
    _turn: tokio::sync::MutexGuard<'static, ()>,
}

async fn fx() -> Option<Fx> {
    let turn = SERIAL.lock().await;
    let db = common::db().await?;
    installed();
    for sql in [
        "DELETE FROM workflow.flow_trigger_events",
        "DELETE FROM workflow.executions",
        "DELETE FROM workflow.flow_listeners",
        "UPDATE workflow.triggers SET next_evaluation_date = NULL",
    ] {
        sqlx::query(sql).execute(&db.pool).await.expect(sql);
    }
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:manage", "workflow:read"]).await;
    let app = common::app(&db).await;
    Some(Fx {
        db,
        ws,
        user,
        app,
        _turn: turn,
    })
}

const TASKS: &str =
    "tasks:\n  - id: say\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";

/// One `checks:` entry. `when` is YAML-quoted here.
fn check(when: &str, message: &str, behavior: &str) -> String {
    format!(
        "  - when: \"{when}\"\n    message: \"{message}\"\n    style: WARNING\n    \
         behavior: {behavior}\n"
    )
}

/// A flow with an `n` INT input, the given `checks:` entries and `extra` (a
/// `triggers:` block, or nothing) before the tasks.
fn flow_src(id: &str, checks: &str, extra: &str) -> String {
    let checks_block = if checks.is_empty() {
        String::new()
    } else {
        format!("checks:\n{checks}")
    };
    format!(
        "id: {id}\nnamespace: {NS}\ninputs:\n  - id: n\n    type: INT\n    defaults: 5\n\
         {checks_block}{extra}{TASKS}"
    )
}

impl Fx {
    async fn flow(&self, source: &str) -> Uuid {
        egret_workflow::spec::parse(source)
            .unwrap_or_else(|e| panic!("fixture must parse: {e:?}\n{source}"));
        common::seed_flow(&self.db, self.ws, self.user, source, "draft").await
    }

    async fn start_json(&self, flow: Uuid, inputs: Value) -> axum::response::Response {
        common::post(
            &self.app,
            &format!("/api/ws/{}/workflows/flows/{flow}/executions", self.ws),
            self.user,
            json!({ "inputs": inputs }),
        )
        .await
    }

    async fn executions_of(&self, flow: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM workflow.executions WHERE flow_id = $1")
            .bind(flow)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    async fn state_of(&self, execution: Uuid) -> String {
        sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
            .bind(execution)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    async fn only_execution(&self, flow: Uuid) -> (Uuid, String, Value) {
        sqlx::query_as("SELECT id, state, history FROM workflow.executions WHERE flow_id = $1")
            .bind(flow)
            .fetch_one(&self.db.pool)
            .await
            .expect("exactly one execution")
    }

    async fn run_count(&self, execution: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM workflow.task_runs WHERE execution_id = $1")
            .bind(execution)
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    /// `(level, message)` of the execution's own log lines, oldest first.
    async fn logs(&self, execution: Uuid) -> Vec<(i16, String)> {
        sqlx::query_as(
            "SELECT level, message FROM workflow.task_logs WHERE execution_id = $1 ORDER BY id",
        )
        .bind(execution)
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }

    async fn drain(&self) {
        let reg = Handlers::with_core_tasks(storage::current());
        for _ in 0..64 {
            if egret_workflow::worker::tick(&self.db.pool, 16, &reg)
                .await
                .expect("a worker tick")
                == 0
            {
                return;
            }
        }
        panic!("tick never stopped claiming");
    }

    async fn trigger_row(
        &self,
        flow: Uuid,
    ) -> (Option<chrono::DateTime<chrono::Utc>>, Option<String>) {
        sqlx::query_as(
            "SELECT next_evaluation_date, last_error FROM workflow.triggers \
              WHERE flow_id = $1 AND trigger_id = 's'",
        )
        .bind(flow)
        .fetch_one(&self.db.pool)
        .await
        .unwrap()
    }
}

async fn created(res: axum::response::Response) -> Uuid {
    let got = res.status();
    let dto = common::json(res).await;
    assert_eq!(got, StatusCode::CREATED, "{dto}");
    dto["id"].as_str().expect("id").parse().expect("uuid")
}

async fn refusal(res: axum::response::Response) -> String {
    let got = res.status();
    let body = common::json(res).await;
    assert_eq!(got, StatusCode::BAD_REQUEST, "{body}");
    body["error"].as_str().expect("an error").to_string()
}

const WARN: i16 = 3;
const ERROR: i16 = 4;

fn schedule(inputs: &str) -> String {
    format!(
        "triggers:\n  - id: s\n    type: io.kestra.plugin.core.trigger.Schedule\n    \
         cron: \"*/1 * * * *\"\n{inputs}"
    )
}

// ── The API ─────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn api_block_refuses_with_the_message_and_creates_nothing() {
    let Some(fx) = fx().await else { return };
    let src = flow_src(
        "api-block",
        &check("{{ inputs.n > 1 }}", "n must exceed 1", "BLOCK_EXECUTION"),
        "",
    );
    let flow = fx.flow(&src).await;

    let why = refusal(fx.start_json(flow, json!({"n": 0})).await).await;
    assert!(why.contains("n must exceed 1"), "{why}");
    assert_eq!(
        fx.executions_of(flow).await,
        0,
        "a blocked start stores nothing"
    );

    created(fx.start_json(flow, json!({"n": 2})).await).await;
    assert_eq!(
        fx.executions_of(flow).await,
        1,
        "control: a passing check starts"
    );
}

/// A `when` whose render error quotes the input must not put a SECRET input's
/// value into the 400 body or the trigger's `last_error`.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_render_error_never_echoes_a_secret_input() {
    let Some(fx) = fx().await else { return };
    let secret = "hunter2-secret-value";
    let src = format!(
        "id: secret-leak\nnamespace: {NS}\ninputs:\n  - id: s\n    type: SECRET\n\
         checks:\n  - when: \"{{{{ inputs.s | number }}}}\"\n    message: m\n    \
         behavior: BLOCK_EXECUTION\n{TASKS}"
    );
    let flow = fx.flow(&src).await;
    let why = refusal(fx.start_json(flow, json!({"s": secret})).await).await;
    assert!(why.contains("could not be evaluated"), "{why}");
    assert!(!why.contains(secret), "{why}");
    assert_eq!(fx.executions_of(flow).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_tick_blocked_by_a_secret_render_error_logs_no_secret() {
    let Some(fx) = fx().await else { return };
    let secret = "hunter2-schedule-secret";
    let src = format!(
        "id: secret-leak-sched\nnamespace: {NS}\ninputs:\n  - id: s\n    type: SECRET\n\
         checks:\n  - when: \"{{{{ inputs.s | number }}}}\"\n    message: m\n    \
         behavior: BLOCK_EXECUTION\n\
         triggers:\n  - id: s\n    type: io.kestra.plugin.core.trigger.Schedule\n    \
         cron: \"*/1 * * * *\"\n    inputs:\n      s: \"{secret}\"\n{TASKS}"
    );
    let flow = fx.flow(&src).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    egret_workflow::scheduler::fire_due(&fx.db.pool)
        .await
        .expect("a pass");
    assert_eq!(fx.executions_of(flow).await, 0);
    let (_next, err) = fx.trigger_row(flow).await;
    let err = err.expect("the block is recorded");
    assert!(err.contains("could not be evaluated"), "{err}");
    assert!(!err.contains(secret), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn api_fail_creates_the_execution_failed_with_no_run_and_logs_the_message() {
    let Some(fx) = fx().await else { return };
    let src = flow_src(
        "api-fail",
        &check("{{ inputs.n > 1 }}", "n too small", "FAIL_EXECUTION"),
        "",
    );
    let flow = fx.flow(&src).await;

    let id = created(fx.start_json(flow, json!({"n": 0})).await).await;
    fx.drain().await;
    let (_, state, history) = fx.only_execution(flow).await;
    assert_eq!(state, "FAILED");
    assert_eq!(history, json!(["CREATED", "FAILED"]));
    assert_eq!(fx.run_count(id).await, 0, "no task run");
    let logs = fx.logs(id).await;
    assert!(
        logs.iter()
            .any(|(l, m)| *l == ERROR && m.contains("n too small")),
        "{logs:?}"
    );

    let ok = created(fx.start_json(flow, json!({"n": 3})).await).await;
    fx.drain().await;
    assert_eq!(fx.state_of(ok).await, "SUCCESS", "control");
}

#[tokio::test(flavor = "multi_thread")]
async fn api_create_runs_normally_and_surfaces_the_message() {
    let Some(fx) = fx().await else { return };
    let src = flow_src(
        "api-create",
        &check("{{ inputs.n > 1 }}", "n is small", "CREATE_EXECUTION"),
        "",
    );
    let flow = fx.flow(&src).await;

    let id = created(fx.start_json(flow, json!({"n": 0})).await).await;
    fx.drain().await;
    assert_eq!(fx.state_of(id).await, "SUCCESS");
    let logs = fx.logs(id).await;
    assert!(
        logs.iter()
            .any(|(l, m)| *l == WARN && m.contains("n is small")),
        "{logs:?}"
    );

    let ok = created(fx.start_json(flow, json!({"n": 9})).await).await;
    assert!(
        !fx.logs(ok)
            .await
            .iter()
            .any(|(_, m)| m.contains("n is small")),
        "control: a passing check logs nothing"
    );
}

/// Several failing checks: the strongest behavior wins (BLOCK over FAIL over
/// CREATE) and a block names every failing message.
#[tokio::test(flavor = "multi_thread")]
async fn the_strongest_failing_behavior_wins_and_a_block_lists_each_message() {
    let Some(fx) = fx().await else { return };
    let checks = [
        check("{{ false }}", "soft", "CREATE_EXECUTION"),
        check("{{ false }}", "hard", "FAIL_EXECUTION"),
        check("{{ false }}", "stop", "BLOCK_EXECUTION"),
    ]
    .concat();
    let flow = fx.flow(&flow_src("api-mixed", &checks, "")).await;
    let why = refusal(fx.start_json(flow, json!({})).await).await;
    assert!(why.contains("stop"), "{why}");
    assert_eq!(fx.executions_of(flow).await, 0);

    let checks = [
        check("{{ false }}", "soft", "CREATE_EXECUTION"),
        check("{{ false }}", "hard", "FAIL_EXECUTION"),
    ]
    .concat();
    let flow = fx.flow(&flow_src("api-mixed2", &checks, "")).await;
    let id = created(fx.start_json(flow, json!({})).await).await;
    fx.drain().await;
    assert_eq!(fx.state_of(id).await, "FAILED", "FAIL beats CREATE");
}

/// Decision: a `when` that does not render fails CLOSED -- it blocks, even
/// when the check's `behavior` is the permissive CREATE_EXECUTION.
#[tokio::test(flavor = "multi_thread")]
async fn a_when_that_does_not_render_blocks_whatever_its_behavior() {
    let Some(fx) = fx().await else { return };
    let src = flow_src(
        "api-render-error",
        &check(
            "{{ inputs.missing.deeper }}",
            "never shown",
            "CREATE_EXECUTION",
        ),
        "",
    );
    let flow = fx.flow(&src).await;
    let why = refusal(fx.start_json(flow, json!({})).await).await;
    assert!(why.contains("could not be evaluated"), "{why}");
    assert_eq!(fx.executions_of(flow).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flow_without_checks_is_unaffected() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_src("plain", "", "")).await;
    let id = created(fx.start_json(flow, json!({"n": 0})).await).await;
    fx.drain().await;
    assert_eq!(fx.state_of(id).await, "SUCCESS");
    assert!(fx.logs(id).await.iter().all(|(l, _)| *l < WARN));
}

// ── A webhook ───────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_webhook_start_answers_400_with_the_message() {
    let Some(fx) = fx().await else { return };
    let hook = "triggers:\n  - id: hook\n    type: io.kestra.plugin.core.trigger.Webhook\n    \
                key: k\n";
    let src = flow_src(
        "hook-block",
        &check("{{ false }}", "webhook not allowed", "BLOCK_EXECUTION"),
        hook,
    );
    let flow = fx.flow(&src).await;
    let app = common::webhook_app(&fx.db).await;
    let res = common::anon(
        &app,
        "POST",
        &format!(
            "/workflows/v1/{}/executions/webhook/{NS}/hook-block/k",
            fx.ws
        ),
        Some("application/json"),
        b"{}",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = common::json(res).await;
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("webhook not allowed"),
        "{body}"
    );
    assert_eq!(fx.executions_of(flow).await, 0);
}

// ── A schedule fire ─────────────────────────────────────────────────────────

/// BLOCK on a tick: no execution, and the trigger STAYS on the queue (a block
/// is a verdict on this tick, not a broken flow); the message is recorded in
/// `last_error`.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_tick_blocked_by_a_check_is_skipped_and_the_trigger_stays_queued() {
    let Some(fx) = fx().await else { return };
    let src = flow_src(
        "sched-block",
        &check("{{ false }}", "not today", "BLOCK_EXECUTION"),
        &schedule(""),
    );
    let flow = fx.flow(&src).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    egret_workflow::scheduler::fire_due(&fx.db.pool)
        .await
        .expect("a pass");
    assert_eq!(fx.executions_of(flow).await, 0);
    let (next, err) = fx.trigger_row(flow).await;
    assert!(
        next.is_some(),
        "still scheduled: the next tick will be evaluated"
    );
    let err = err.expect("the block is recorded");
    assert!(err.contains("not today"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_tick_with_a_fail_check_is_created_failed() {
    let Some(fx) = fx().await else { return };
    let src = flow_src(
        "sched-fail",
        &check("{{ false }}", "bad tick", "FAIL_EXECUTION"),
        &schedule(""),
    );
    let flow = fx.flow(&src).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    egret_workflow::scheduler::fire_due(&fx.db.pool)
        .await
        .expect("a pass");
    let (id, state, history) = fx.only_execution(flow).await;
    assert_eq!(state, "FAILED");
    assert_eq!(history, json!(["CREATED", "FAILED"]));
    assert_eq!(fx.run_count(id).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_tick_with_a_create_check_runs_and_logs_the_message() {
    let Some(fx) = fx().await else { return };
    let src = flow_src(
        "sched-create",
        &check("{{ false }}", "heads up", "CREATE_EXECUTION"),
        &schedule(""),
    );
    let flow = fx.flow(&src).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    egret_workflow::scheduler::fire_due(&fx.db.pool)
        .await
        .expect("a pass");
    fx.drain().await;
    let (id, state, _) = fx.only_execution(flow).await;
    assert_eq!(state, "SUCCESS");
    assert!(fx
        .logs(id)
        .await
        .iter()
        .any(|(l, m)| *l == WARN && m.contains("heads up")),);
}

// ── A Subflow child ─────────────────────────────────────────────────────────

fn parent(id: &str, child: &str) -> String {
    format!(
        "id: {id}\nnamespace: {NS}\ntasks:\n  - id: call\n    \
         type: io.kestra.plugin.core.flow.Subflow\n    namespace: {NS}\n    \
         flowId: {child}\n    inputs:\n      n: 1\n"
    )
}

async fn call_run(fx: &Fx, execution: Uuid) -> (String, Option<String>) {
    sqlx::query_as(
        "SELECT state, message FROM workflow.task_runs \
          WHERE execution_id = $1 AND task_id = 'call'",
    )
    .bind(execution)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subflow_child_blocked_by_a_check_fails_the_parents_run_and_leaves_no_child() {
    let Some(fx) = fx().await else { return };
    let child = fx
        .flow(&flow_src(
            "kid-block",
            &check("{{ inputs.n > 1 }}", "child refused", "BLOCK_EXECUTION"),
            "",
        ))
        .await;
    let p = fx.flow(&parent("parent-block", "kid-block")).await;
    let parent_id = created(fx.start_json(p, json!({})).await).await;
    fx.drain().await;
    let (state, message) = call_run(&fx, parent_id).await;
    assert_eq!(state, "FAILED");
    assert!(message.unwrap_or_default().contains("child refused"));
    assert_eq!(fx.executions_of(child).await, 0, "no child row");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subflow_child_with_a_fail_check_is_created_failed() {
    let Some(fx) = fx().await else { return };
    let child = fx
        .flow(&flow_src(
            "kid-fail",
            &check("{{ inputs.n > 1 }}", "child failed", "FAIL_EXECUTION"),
            "",
        ))
        .await;
    let p = fx.flow(&parent("parent-fail", "kid-fail")).await;
    created(fx.start_json(p, json!({})).await).await;
    fx.drain().await;
    let (id, state, history) = fx.only_execution(child).await;
    assert_eq!(state, "FAILED");
    assert_eq!(history, json!(["CREATED", "FAILED"]));
    assert_eq!(fx.run_count(id).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subflow_child_with_a_create_check_runs_and_logs_the_message() {
    let Some(fx) = fx().await else { return };
    let child = fx
        .flow(&flow_src(
            "kid-create",
            &check("{{ inputs.n > 1 }}", "child warned", "CREATE_EXECUTION"),
            "",
        ))
        .await;
    let p = fx.flow(&parent("parent-create", "kid-create")).await;
    created(fx.start_json(p, json!({})).await).await;
    fx.drain().await;
    let (id, state, _) = fx.only_execution(child).await;
    assert_eq!(state, "SUCCESS");
    assert!(fx
        .logs(id)
        .await
        .iter()
        .any(|(l, m)| *l == WARN && m.contains("child warned")),);
}

// ── A Flow trigger ──────────────────────────────────────────────────────────

fn flow_trigger() -> String {
    "triggers:\n  - id: on_done\n    type: io.kestra.plugin.core.trigger.Flow\n    \
     states: [SUCCESS]\n    when: \"{{ flow.id == 'ft-producer' }}\"\n"
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flow_trigger_fire_blocked_by_a_check_is_refused_not_broken() {
    let Some(fx) = fx().await else { return };
    let producer_src = flow_src("ft-producer", "", "");
    let producer = fx.flow(&producer_src).await;
    let listener = fx
        .flow(&flow_src(
            "ft-block",
            &check("{{ false }}", "listener blocked", "BLOCK_EXECUTION"),
            &flow_trigger(),
        ))
        .await;
    let exec = egret_workflow::worker::start_execution(
        &fx.db.pool,
        fx.ws,
        Some(producer),
        &producer_src,
        json!({}),
    )
    .await
    .expect("start the producer");
    common::drive_to(&fx.db, exec, "SUCCESS").await;
    let report = egret_workflow::flow_trigger::process_events(&fx.db.pool)
        .await
        .expect("a pass");
    assert_eq!((report.fired, report.errored), (0, 0), "{report:?}");
    assert_eq!(report.refused, 1, "{report:?}");
    assert_eq!(fx.executions_of(listener).await, 0);
}
