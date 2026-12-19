//! KI-363 / KI-364 (R2 batch B1): `secret()` on every start path.
//!
//! A `secret()` in a flow input's `defaults:` resolved only on a top-level
//! start. It now resolves, sealed, on a `Subflow` child, a Replay with replaced
//! inputs, a Pause `onResume` and a Flow-trigger fire, always in the
//! execution's own workspace. A Flow trigger's `when:` that meets a secret-store
//! OUTAGE keeps the event for a retry instead of skipping it.
//!
//! Requires DATABASE_URL. Every test owns its database (`#[sqlx::test]`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use egret_metastore::Db;
use egret_workflow::flow_trigger::process_events;
use egret_workflow::runners::secrets::{self, SecretError, SecretSource};
use egret_workflow::worker::{
    replay_execution, resume_with, start_execution, tick, Handlers, ReplayInputs, ReplayKind,
    ReplayRequest, ResumeRequest, Resumed,
};
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

const SENTINEL: &str = "tok-SENTINEL-b1";

/// `DOWN` answers an outage while `OUTAGE` is set, and `"up"` afterwards.
static OUTAGE: AtomicBool = AtomicBool::new(false);
/// Every workspace a secret was asked for in.
static ASKED_IN: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());

struct Source;

#[async_trait::async_trait]
impl SecretSource for Source {
    async fn get(
        &self,
        workspace: Uuid,
        name: &str,
    ) -> Result<BTreeMap<String, String>, SecretError> {
        ASKED_IN.lock().unwrap().push(workspace);
        let value = |v: &str| Ok(BTreeMap::from([("value".to_string(), v.to_string())]));
        match name {
            "TOKEN" => value(SENTINEL),
            "DOWN" if OUTAGE.load(Ordering::SeqCst) => Err(SecretError::Unavailable {
                name: name.into(),
                reason: "store down".into(),
            }),
            "DOWN" => value("up"),
            _ => Err(SecretError::NotFound { name: name.into() }),
        }
    }
}

fn install() {
    let _ = secrets::install(Arc::new(Source));
    egret_workflow::secret_inputs::install_for_tests();
}

async fn setup(pool: &sqlx::PgPool) -> (Db, Uuid, egret_core::UserId) {
    egret_test_db::assert_database_url_is_exported();
    install();
    let db = Db { pool: pool.clone() };
    let (ws, user) = common::seed_workspace(&db).await;
    (db, ws, user)
}

async fn settle_all(pool: &sqlx::PgPool) {
    let reg = Handlers::with_core_tasks(None);
    for _ in 0..64 {
        if tick(pool, 16, &reg).await.expect("tick") == 0 {
            break;
        }
    }
}

/// How many stored rows of `executions` hold `needle`: the whole execution row
/// but its `source`, its task runs and its logs.
async fn leaks(pool: &sqlx::PgPool, executions: &[Uuid], needle: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM workflow.task_logs t \
                  WHERE t.execution_id = ANY($1) AND t::text LIKE '%' || $2 || '%') \
              + (SELECT count(*) FROM workflow.task_runs t \
                  WHERE t.execution_id = ANY($1) AND t::text LIKE '%' || $2 || '%') \
              + (SELECT count(*) FROM workflow.executions e \
                  WHERE e.id = ANY($1) AND (to_jsonb(e) - 'source')::text LIKE '%' || $2 || '%')",
    )
    .bind(executions)
    .bind(needle)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn task_state(pool: &sqlx::PgPool, ex: Uuid, task: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT state FROM workflow.task_runs WHERE execution_id = $1 AND task_id = $2",
    )
    .bind(ex)
    .bind(task)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn exec_state(pool: &sqlx::PgPool, ex: Uuid) -> String {
    sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
        .bind(ex)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_inputs(pool: &sqlx::PgPool, ex: Uuid) -> Value {
    sqlx::query_scalar("SELECT inputs FROM workflow.executions WHERE id = $1")
        .bind(ex)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A flow whose input `x` defaults to a secret, and whose `real` task only
/// runs when `x` renders to the real value downstream.
fn secret_default_flow(id: &str, ns: &str, secret: &str) -> String {
    format!(
        "id: {id}\nnamespace: {ns}\ninputs:\n  - id: x\n    type: STRING\n    \
         defaults: \"{{{{ secret('{secret}') }}}}\"\n\
         tasks:\n  - id: real\n    type: io.kestra.plugin.core.log.Log\n    \
         message: \"got {{{{ inputs.x }}}}\"\n    \
         runIf: \"{{{{ inputs.x == '{SENTINEL}' }}}}\"\n"
    )
}

fn forget_asked() {
    ASKED_IN.lock().unwrap().clear();
}

fn asked_in() -> Vec<Uuid> {
    ASKED_IN.lock().unwrap().clone()
}

// ── Replay with replaced inputs ─────────────────────────────────────────────

fn replay_request<'a>(
    ws: Uuid,
    from: Uuid,
    source: &'a str,
    user: egret_core::UserId,
    inputs: ReplayInputs,
) -> ReplayRequest<'a> {
    ReplayRequest {
        workspace_id: ws,
        from,
        source,
        kind: ReplayKind::Whole,
        inputs,
        started_by: user.0,
        id: Uuid::new_v4(),
        input_files: Vec::new(),
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_replay_with_replaced_inputs_resolves_the_secret_default_sealed(pool: sqlx::PgPool) {
    let (_db, ws, user) = setup(&pool).await;
    let flow = secret_default_flow("rp", "t", "TOKEN");
    let original = start_execution(&pool, ws, None, &flow, json!({}))
        .await
        .expect("start");
    settle_all(&pool).await;
    forget_asked();

    let replay = replay_execution(
        &pool,
        &replay_request(ws, original, &flow, user, ReplayInputs::Replace(json!({}))),
    )
    .await
    .expect("replay")
    .expect("not refused");
    settle_all(&pool).await;

    assert_eq!(
        stored_inputs(&pool, replay).await["x"],
        egret_workflow::secret_inputs::MASK
    );
    assert_eq!(
        task_state(&pool, replay, "real").await.as_deref(),
        Some("SUCCESS"),
        "the downstream render saw the real value"
    );
    assert_eq!(leaks(&pool, &[replay], SENTINEL).await, 0);
    assert_eq!(
        asked_in(),
        vec![ws],
        "the secret was read in the replay's own workspace, once"
    );
}

/// Negative: a replay that names a secret that does not exist is refused, and
/// no execution row or value is left behind.
#[sqlx::test(migrations = "../../migrations")]
async fn a_replay_whose_secret_default_is_missing_is_refused_and_leaves_no_row(pool: sqlx::PgPool) {
    let (_db, ws, user) = setup(&pool).await;
    let ok = secret_default_flow("rp2", "t", "TOKEN");
    let original = start_execution(&pool, ws, None, &ok, json!({}))
        .await
        .expect("start");
    settle_all(&pool).await;
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM workflow.executions")
        .fetch_one(&pool)
        .await
        .unwrap();
    let missing = secret_default_flow("rp2", "t", "NOPE");

    let replay = replay_execution(
        &pool,
        &replay_request(
            ws,
            original,
            &missing,
            user,
            ReplayInputs::Replace(json!({})),
        ),
    )
    .await;

    assert!(
        !matches!(replay, Ok(Ok(_))),
        "a missing secret must not start a replay: {replay:?}"
    );
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM workflow.executions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, after, "no row was written");
}

// ── Subflow child ───────────────────────────────────────────────────────────

fn subflow_parent(child: &str) -> String {
    format!(
        "id: parent\nnamespace: t\ntasks:\n  - id: call\n    \
         type: io.kestra.plugin.core.flow.Subflow\n    namespace: t\n    flowId: {child}\n"
    )
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_subflow_child_resolves_its_secret_default_sealed_in_the_parents_workspace(
    pool: sqlx::PgPool,
) {
    let (db, ws, user) = setup(&pool).await;
    let child = secret_default_flow("child", "t", "TOKEN");
    common::seed_flow(&db, ws, user, &child, "draft").await;
    let parent = subflow_parent("child");
    let parent_flow = common::seed_flow(&db, ws, user, &parent, "draft").await;
    forget_asked();

    let ex = start_execution(&pool, ws, Some(parent_flow), &parent, json!({}))
        .await
        .expect("start");
    settle_all(&pool).await;

    let children: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, state FROM workflow.executions WHERE trigger_execution_id = $1")
            .bind(ex)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(children.len(), 1, "the child ran");
    let (child_id, _) = children[0];
    assert_eq!(
        stored_inputs(&pool, child_id).await["x"],
        egret_workflow::secret_inputs::MASK
    );
    assert_eq!(
        task_state(&pool, child_id, "real").await.as_deref(),
        Some("SUCCESS")
    );
    assert_eq!(exec_state(&pool, ex).await, "SUCCESS");
    assert_eq!(leaks(&pool, &[ex, child_id], SENTINEL).await, 0);
    assert!(
        asked_in().iter().all(|w| *w == ws) && !asked_in().is_empty(),
        "only the parent's workspace was asked: {:?}",
        asked_in()
    );
}

/// Negative: a child naming a missing secret fails the parent's `Subflow` run
/// with the refusal; nothing is stored and nothing leaks.
#[sqlx::test(migrations = "../../migrations")]
async fn a_subflow_child_with_a_missing_secret_default_fails_the_parent_run(pool: sqlx::PgPool) {
    let (db, ws, user) = setup(&pool).await;
    let child = secret_default_flow("child", "t", "NOPE");
    common::seed_flow(&db, ws, user, &child, "draft").await;
    let parent = subflow_parent("child");
    let parent_flow = common::seed_flow(&db, ws, user, &parent, "draft").await;

    let ex = start_execution(&pool, ws, Some(parent_flow), &parent, json!({}))
        .await
        .expect("start");
    settle_all(&pool).await;

    assert_eq!(
        task_state(&pool, ex, "call").await.as_deref(),
        Some("FAILED")
    );
    let spawned: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow.executions WHERE trigger_execution_id = $1",
    )
    .bind(ex)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(spawned, 0, "no child was created");
}

// ── Pause onResume ──────────────────────────────────────────────────────────

const PAUSE_FLOW: &str = r#"id: pz
namespace: t
tasks:
  - id: p
    type: io.kestra.plugin.core.flow.Pause
    onResume:
      - id: tok
        type: STRING
        defaults: "{{ secret('TOKEN') }}"
  - id: after
    type: io.kestra.plugin.core.log.Log
    message: "after {{ outputs.p.onResume.tok }}"
    runIf: "{{ outputs.p.onResume.tok == 'tok-SENTINEL-b1' }}"
"#;

#[sqlx::test(migrations = "../../migrations")]
async fn a_pause_on_resume_input_resolves_its_secret_default_sealed(pool: sqlx::PgPool) {
    let (db, ws, user) = setup(&pool).await;
    common::seed_flow(&db, ws, user, PAUSE_FLOW, "draft").await;
    let ex = start_execution(&pool, ws, None, PAUSE_FLOW, json!({}))
        .await
        .expect("start");
    settle_all(&pool).await;
    assert_eq!(exec_state(&pool, ex).await, "PAUSED");
    let run: Uuid = sqlx::query_scalar(
        "SELECT id FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'p'",
    )
    .bind(ex)
    .fetch_one(&pool)
    .await
    .unwrap();
    let posted = serde_json::Map::new();
    forget_asked();

    let resumed = resume_with(
        &pool,
        &ResumeRequest {
            id: ex,
            inputs: Some(&posted),
            files: &[],
            expected: Some(run),
        },
    )
    .await
    .expect("resume");
    settle_all(&pool).await;

    assert_eq!(resumed, Resumed::Released(1));
    assert_eq!(
        task_state(&pool, ex, "after").await.as_deref(),
        Some("SUCCESS"),
        "the next task read the real value"
    );
    assert_eq!(exec_state(&pool, ex).await, "SUCCESS");
    assert_eq!(
        leaks(&pool, &[ex], SENTINEL).await,
        0,
        "the output is sealed"
    );
    assert_eq!(asked_in(), vec![ws]);
}

// ── Flow-trigger fire ───────────────────────────────────────────────────────

const PRODUCER: &str = "id: producer\nnamespace: t\ntasks:\n  - id: a\n    \
                        type: io.kestra.plugin.core.log.Log\n    message: hi\n";

/// A listener whose input `x` has a secret default and which sets no `inputs:`.
fn listener(when: &str) -> String {
    format!(
        "{}triggers:\n  - id: on_done\n    type: io.kestra.plugin.core.trigger.Flow\n    \
         states: [SUCCESS]\n    when: \"{when}\"\n",
        secret_default_flow("lst", "t", "TOKEN")
    )
}

async fn produce(db: &Db, ws: Uuid, user: egret_core::UserId, listener_src: &str) -> (Uuid, Uuid) {
    let listener_id = common::seed_flow(db, ws, user, listener_src, "draft").await;
    let producer_id = common::seed_flow(db, ws, user, PRODUCER, "draft").await;
    sqlx::query("DELETE FROM workflow.flow_trigger_events")
        .execute(&db.pool)
        .await
        .unwrap();
    start_execution(&db.pool, ws, Some(producer_id), PRODUCER, json!({}))
        .await
        .expect("start the producer");
    settle_all(&db.pool).await;
    (listener_id, producer_id)
}

async fn fires_of(pool: &sqlx::PgPool, flow: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("SELECT id FROM workflow.executions WHERE flow_id = $1")
        .bind(flow)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn events_left(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM workflow.flow_trigger_events")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_flow_trigger_fire_resolves_the_listeners_secret_default_sealed(pool: sqlx::PgPool) {
    let (db, ws, user) = setup(&pool).await;
    let (listener_id, _) = produce(&db, ws, user, &listener("{{ flow.id == 'producer' }}")).await;

    let report = process_events(&pool).await.expect("a pass");
    settle_all(&pool).await;

    assert_eq!(report.fired, 1, "{report:?}");
    let fired = fires_of(&pool, listener_id).await;
    assert_eq!(fired.len(), 1);
    assert_eq!(
        stored_inputs(&pool, fired[0]).await["x"],
        egret_workflow::secret_inputs::MASK
    );
    assert_eq!(
        task_state(&pool, fired[0], "real").await.as_deref(),
        Some("SUCCESS")
    );
    assert_eq!(leaks(&pool, &fired, SENTINEL).await, 0);
}

// ── KI-364: an outage in a trigger's `when` is retried ──────────────────────

#[sqlx::test(migrations = "../../migrations")]
async fn a_when_that_meets_a_store_outage_keeps_the_event_and_fires_on_recovery(
    pool: sqlx::PgPool,
) {
    let (db, ws, user) = setup(&pool).await;
    let when = "{{ flow.id == 'producer' and secret('DOWN') == 'up' }}";
    let (listener_id, _) = produce(&db, ws, user, &listener(when)).await;

    OUTAGE.store(true, Ordering::SeqCst);
    let report = process_events(&pool)
        .await
        .expect("a pass during the outage");
    OUTAGE.store(false, Ordering::SeqCst);
    assert_eq!(report.fired, 0);
    assert_eq!(report.refused, 0, "an outage is not a refusal: {report:?}");
    assert!(report.errored >= 1, "{report:?}");
    assert!(fires_of(&pool, listener_id).await.is_empty());
    assert_eq!(events_left(&pool).await, 1, "the event is kept for a retry");
    let attempts: i32 =
        sqlx::query_scalar("SELECT attempts FROM workflow.flow_trigger_events LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempts, 1, "bounded: the outage spends an attempt");

    // The store is back: the very same event now fires, exactly once.
    sqlx::query("UPDATE workflow.flow_trigger_events SET next_attempt_at = now()")
        .execute(&pool)
        .await
        .unwrap();
    let report = process_events(&pool).await.expect("a pass after recovery");
    assert_eq!(report.fired, 1, "{report:?}");
    assert_eq!(fires_of(&pool, listener_id).await.len(), 1);
    assert_eq!(events_left(&pool).await, 0, "done with");
}

/// Negative: a `when` naming a MISSING secret is the author's to fix, so it is
/// refused and the event is dropped, not retried.
#[sqlx::test(migrations = "../../migrations")]
async fn a_when_naming_a_missing_secret_is_still_refused_not_retried(pool: sqlx::PgPool) {
    let (db, ws, user) = setup(&pool).await;
    let when = "{{ flow.id == 'producer' and secret('NOPE') == 'x' }}";
    let (listener_id, _) = produce(&db, ws, user, &listener(when)).await;

    let report = process_events(&pool).await.expect("a pass");

    assert_eq!(report.fired, 0);
    assert_eq!(report.refused, 1, "{report:?}");
    assert!(fires_of(&pool, listener_id).await.is_empty());
    assert_eq!(events_left(&pool).await, 0, "dropped, as before");
}

/// Negative: an outage that never ends is bounded -- the event is given up
/// after `MAX_ATTEMPTS`, never retried for ever.
#[sqlx::test(migrations = "../../migrations")]
async fn an_outage_that_never_ends_is_given_up_after_the_attempt_bound(pool: sqlx::PgPool) {
    let (db, ws, user) = setup(&pool).await;
    let when = "{{ flow.id == 'producer' and secret('DOWN') == 'up' }}";
    let (listener_id, _) = produce(&db, ws, user, &listener(when)).await;

    OUTAGE.store(true, Ordering::SeqCst);
    for _ in 0..egret_workflow::flow_trigger::MAX_ATTEMPTS {
        sqlx::query("UPDATE workflow.flow_trigger_events SET next_attempt_at = now()")
            .execute(&pool)
            .await
            .unwrap();
        process_events(&pool).await.expect("a pass");
    }
    OUTAGE.store(false, Ordering::SeqCst);

    assert_eq!(events_left(&pool).await, 0, "given up after the bound");
    assert!(fires_of(&pool, listener_id).await.is_empty());
}
