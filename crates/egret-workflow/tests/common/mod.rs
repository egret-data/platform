//! Shared helpers for `egret-workflow`'s DB-gated integration tests.
//!
//! Follows `crates/egret-query/tests/registry_repo.rs` (`repo_with_db`,
//! `seed_workspace`) rather than inventing a new shape.
#![allow(dead_code)]

use egret_core::UserId;
use egret_metastore::Db;
use uuid::Uuid;

/// Connect to the database named by `DATABASE_URL`, migrated, and ready.
///
/// `None` (self-skip) only when `egret_test_db::url()` says so -- no
/// `DATABASE_URL` and `EGRET_ALLOW_DB_SKIP` is set. Any other absence PANICS
/// (that crate's contract), so this suite cannot silently report `ok` having
/// asserted nothing.
pub async fn db() -> Option<Db> {
    install_served_default();
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    Some(db)
}

/// Install, for this test binary, the task types a deployment WITH a
/// container runner serves (`runtime::served_for` with `docker`): every type
/// egret has a handler for in some configuration, and still none of the
/// unwired ones (the deferred `egret.dataapi.call` and `egret.report.send`).
/// Idempotent; panics if this
/// binary already installed a different set (`install_served_for_tests`).
///
/// No-silent-stall spec §4.1: `runtime::served()` panics in a process that
/// installed nothing. The helpers below install this set by default
/// ([`install_served_default`]); a binary calls this, or
/// [`install_served_none`], itself to pin the set it relies on.
pub fn install_served_runner() -> &'static egret_workflow::runtime::Served {
    let mut cfg = egret_config::Config::default().workflow;
    cfg.container_runner = egret_config::ContainerRunner::Docker;
    egret_workflow::runtime::install_served_for_tests(egret_workflow::runtime::served_for(&cfg))
}

/// The set a test binary serves when it installed none itself: the runner
/// set of [`install_served_runner`], so a script or plugin flow starts as it
/// did before the start gate. A no-op when this binary already installed a
/// set -- whichever it is -- so a binary that needs another one (the `none`
/// set of `tests/not_served.rs`, or a set with a fake handler's type) installs
/// it before its first call to any helper here, and keeps it.
///
/// Called from every helper a DB test passes through first ([`db`],
/// [`seed_workspace`], the app builders), because since no-silent-stall
/// Task 3 every start, every validation report and the flow schema read
/// `runtime::served()`, which panics in a process that installed nothing.
pub fn install_served_default() {
    let mut cfg = egret_config::Config::default().workflow;
    cfg.container_runner = egret_config::ContainerRunner::Docker;
    // `Err` is "this binary already installed a set": keep it.
    let _ = egret_workflow::runtime::install_served(egret_workflow::runtime::served_for(&cfg));
}

/// As [`install_served_runner`], for a deployment with
/// `container_runner = none` (the shipping default). A binary uses one or
/// the other, never both.
pub fn install_served_none() -> &'static egret_workflow::runtime::Served {
    egret_workflow::runtime::install_served_for_tests(egret_workflow::runtime::served_for(
        &egret_config::Config::default().workflow,
    ))
}

/// Seed a fresh user + workspace, returning `(workspace_id, user_id)` --
/// enough for every `FlowRepo` call in this crate's tests, which all take a
/// workspace and a `by: UserId`.
///
/// **The workspace's `slug` is set to its own `id`, stringified.** Every
/// existing caller (`tests/repo.rs`, `tests/publish.rs`) only ever needed a
/// real row to satisfy a foreign key and used the returned `Uuid` directly,
/// never a slug -- but `tests/routes.rs` (Task 7) drives `WsContext`, which
/// resolves the `{workspace}` PATH SEGMENT as a slug
/// (`WorkspaceRepo::get_by_slug`), not an id. Task 7's brief itself
/// interpolates this function's returned `ws` straight into a URL
/// (`format!("/api/ws/{ws}/workflows/flows")`), so making the slug equal the
/// id's own string form is what makes that literal, required test -- and
/// every other HTTP test in this crate -- resolve at all, without having to
/// widen this helper's return type for the two existing DB-only callers that
/// never look at a slug.
pub async fn seed_workspace(db: &Db) -> (Uuid, UserId) {
    install_served_default();
    let uid: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status, password_hash) \
         VALUES ($1, 't', 'local', 'active', 'x') RETURNING id",
    )
    .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("seed user");

    let wid = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 't', $3)")
        .bind(wid)
        .bind(wid.to_string())
        .bind(uid)
        .execute(&db.pool)
        .await
        .expect("seed workspace");
    // Triggers fire only where `dbt` is on, and it is off by default.
    enable_feature(db, wid, "dbt").await;

    (wid, UserId(uid))
}

/// Grant `user` a fresh workspace-scoped role holding exactly `perms` in
/// `ws`. Mirrors `crates/egret-dataapi/tests/endpoints_routes.rs`'s
/// `principal_with` -- a NEW role per call, so one test's grant can never
/// leak into another's assertion about what a bare `ws_admin`/`ws_editor`
/// grants by default.
pub async fn grant(db: &Db, ws: Uuid, user: UserId, perms: &[&str]) {
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) \
         VALUES ('workspace', $1, 'test') RETURNING id",
    )
    .bind(format!("test_workflow_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    for p in perms {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(p)
            .execute(&db.pool)
            .await
            .expect("grant perm");
    }
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         VALUES ('user', $1, $2, 'workspace', $3)",
    )
    .bind(user.0)
    .bind(role)
    .bind(ws)
    .execute(&db.pool)
    .await
    .expect("grant role");
}

/// Turn `feature` OFF for `ws` -- the row the platform-admin feature-toggle
/// API would write. An absent row means the key's `default_enabled` (ON for
/// every key but `workflow_containers`), so this is the only way to say "off"
/// for those.
pub async fn disable_feature(db: &Db, ws: Uuid, feature: &str) {
    sqlx::query(
        "INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1, $2, false) \
         ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = false",
    )
    .bind(ws)
    .bind(feature)
    .execute(&db.pool)
    .await
    .expect("disable feature");
}

/// Turn `feature` ON for `ws` with an explicit row -- the only way to turn on
/// a feature whose `default_enabled` is false (`workflow_containers`, W5a).
pub async fn enable_feature(db: &Db, ws: Uuid, feature: &str) {
    sqlx::query(
        "INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1, $2, true) \
         ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = true",
    )
    .bind(ws)
    .bind(feature)
    .execute(&db.pool)
    .await
    .expect("enable feature");
}

/// A real `analytics.folders` row, for the folder-scoping tests
/// (whole-branch review, critical finding 1). `entity_type` is a parameter
/// because the wrong type is one of the two ways a folder id can be
/// illegitimate, and the guard has to refuse both -- mirrors
/// `crates/egret-dataapi/tests/endpoints_routes.rs`'s identical helper.
pub async fn create_folder(db: &Db, ws: Uuid, owner: UserId, entity_type: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name, created_by) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(ws)
    .bind(entity_type)
    .bind(format!("f-{}", Uuid::new_v4().simple()))
    .bind(owner.0)
    .fetch_one(&db.pool)
    .await
    .expect("insert folder")
}

/// `egret.sql`'s port for a test that builds `runtime::handlers_for` and runs
/// no `egret.sql` task (package #4 Task C5).
pub fn no_query() -> std::sync::Arc<dyn egret_query_api::QueryExecPort> {
    std::sync::Arc::new(NoQuery)
}

struct NoQuery;
#[async_trait::async_trait]
impl egret_query_api::QueryExecPort for NoQuery {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: egret_core::UserId,
        _sql: &str,
    ) -> egret_core::Result<Vec<egret_query_api::ColumnMeta>> {
        unreachable!("this test runs no egret.sql task")
    }
    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: egret_core::UserId,
        _sql: &str,
        _limits: egret_query_api::Limits,
    ) -> egret_core::Result<egret_query_api::TabularResult> {
        unreachable!("this test runs no egret.sql task")
    }
}

/// Create a draft straight through the repo.
pub async fn draft(
    repo: &egret_workflow::FlowRepo,
    ws: Uuid,
    user: UserId,
    source: &str,
) -> egret_workflow::FlowRow {
    let flow = egret_workflow::spec::parse(source).expect("parse draft source");
    let plan = serde_json::to_value(&flow).expect("serialize draft plan");
    repo.create(
        ws,
        user,
        &egret_workflow::CreateFlowInput {
            namespace: flow.namespace.clone(),
            flow_id: flow.id.clone(),
            source: source.to_string(),
            plan,
            folder_id: None,
        },
    )
    .await
    .expect("create draft")
}

/// A reference port that knows no object, for flows that name none.
pub struct NoRefs;

#[async_trait::async_trait]
impl egret_workflow::WorkflowRefPort for NoRefs {
    async fn workspace_of(
        &self,
        _: egret_workflow::RefKind,
        _: &str,
    ) -> Result<Option<(Uuid, Uuid)>, egret_core::Error> {
        Ok(None)
    }
}

pub fn workflow_refs() -> NoRefs {
    NoRefs
}

/// Insert a flow draft directly, without the authenticated management router.
///
/// `state` is a parameter because `'disabled'` is one of the refusals under
/// test and `soft_delete` is another.
pub async fn seed_flow(db: &Db, ws: Uuid, owner: UserId, source: &str, state: &str) -> Uuid {
    let row = draft(
        &egret_workflow::FlowRepo::new(db.clone()),
        ws,
        owner,
        source,
    )
    .await;
    if state != "draft" {
        sqlx::query("UPDATE workflow.flows SET state = $2 WHERE id = $1")
            .bind(row.id)
            .bind(state)
            .execute(&db.pool)
            .await
            .expect("set flow state");
    }
    row.id
}

/// How many executions exist in `ws`. The assertion that actually matters for
/// a cross-workspace test: a 404 with a side-effect is the failure, and only a
/// count can see it.
pub async fn execution_count(db: &Db, ws: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM workflow.executions WHERE workspace_id = $1")
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .expect("count executions")
}

/// The stored `ExecutionTrigger` of the one execution in `ws`.
pub async fn only_execution_trigger(db: &Db, ws: Uuid) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT execution_trigger FROM workflow.executions WHERE workspace_id = $1")
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .expect("read execution_trigger")
}

// ---------------------------------------------------------------------------
// The trigger loop (W12 Task 4; reused by Task 5's `tests/runtime.rs`)
// ---------------------------------------------------------------------------

/// Put a `*/1 * * * *` trigger so that **exactly `ticks` cron instants are
/// due**: `next_evaluation_date = date_trunc('minute', now()) - (ticks - 1) min`.
///
/// Truncated to the minute so the date is itself a cron instant, which is what
/// `tick` expects a stored date to be. `ticks - 1`, not `ticks`: the current
/// minute's own instant is already `<= now()`, so `- ticks` minutes would leave
/// `ticks + 1` instants due and "one tick behind" would fire twice.
///
/// Because "due" moves with the wall clock, a minute boundary crossed during a
/// test makes one more instant due. So this first waits out the last ten
/// seconds of a minute, giving every test that calls it at least that long
/// before the count it set up can change.
pub async fn make_due(db: &Db, flow: Uuid, trig: &str, ticks: i32) {
    assert!(ticks >= 1, "make_due is for due triggers");
    let sec: f64 = sqlx::query_scalar("SELECT extract(second FROM now())::float8")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    if sec >= 50.0 {
        tokio::time::sleep(std::time::Duration::from_secs_f64(60.5 - sec)).await;
    }
    let n = sqlx::query(
        "UPDATE workflow.triggers SET next_evaluation_date = \
           date_trunc('minute', now()) - make_interval(mins => $3 - 1) \
         WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(flow)
    .bind(trig)
    .bind(ticks)
    .execute(&db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(n, 1, "make_due must land on exactly one trigger row");
}

/// Every `scheduled_date` of `flow`'s executions, ascending.
pub async fn scheduled_dates(db: &Db, flow: Uuid) -> Vec<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar(
        "SELECT scheduled_date FROM workflow.executions \
         WHERE flow_id = $1 ORDER BY scheduled_date",
    )
    .bind(flow)
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

// ---------------------------------------------------------------------------
// The Flow-trigger processor (W13a Task 4)
// ---------------------------------------------------------------------------

/// A registry that answers every task it is handed with one outcome, so a
/// test can finish a one-task execution in the state it wants through the
/// REAL worker tick (and so through the real `settle`, which is what writes
/// the outbox). `tests/runtime.rs`'s `Recorder` is the pattern.
pub struct Answering(pub bool);

#[async_trait::async_trait]
impl egret_workflow::worker::Registry for Answering {
    async fn run(
        &self,
        _task: &egret_workflow::worker::TaskInput,
    ) -> egret_core::Result<egret_workflow::worker::Outcome> {
        Ok(if self.0 {
            egret_workflow::worker::Outcome::success()
        } else {
            egret_workflow::worker::Outcome::failed()
        })
    }
    async fn cancel(&self, task: &egret_workflow::worker::TaskInput) -> egret_core::Result<()> {
        panic!(
            "no fixture here declares a timeout, so nothing kills {}",
            task.task_id
        );
    }
}

/// Finish `execution` in `state` (`"SUCCESS"` or `"FAILED"`) through the real
/// worker tick, answering every task with that outcome.
///
/// **`tick` is global**: it claims every runnable run in the database, not
/// only this execution's. Callers clear the database first (the processor's
/// tests do, in their fixture), and nothing here asserts on the others.
pub async fn drive_to(db: &Db, execution: Uuid, state: &str) {
    let reg = Answering(state == "SUCCESS");
    // `tick` is global, so a tick of a concurrent test can hold this run's claim while it executes
    // it; our own ticks then find nothing to claim. A fixed count of back-to-back ticks ran out in
    // milliseconds in that case, so wait on a deadline instead.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        egret_workflow::worker::tick(&db.pool, 64, &reg)
            .await
            .expect("a worker tick");
        let now: String = sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
            .bind(execution)
            .fetch_one(&db.pool)
            .await
            .expect("read the execution's state");
        if now == state {
            return;
        }
        assert!(
            !matches!(now.as_str(), "SUCCESS" | "FAILED" | "KILLED" | "WARNING"),
            "execution {execution} ended {now}, not {state}"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "execution {execution} did not reach {state} within 30 s (last state {now})"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Every outbox event, oldest first: `(source execution, state)`.
pub async fn events(db: &Db) -> Vec<(Uuid, String)> {
    sqlx::query_as(
        "SELECT source_execution_id, state FROM workflow.flow_trigger_events ORDER BY id",
    )
    .fetch_all(&db.pool)
    .await
    .expect("read the outbox")
}

/// Every execution a Flow trigger fired from `source`:
/// `(listener flow, execution_depth, execution_trigger)`, by flow then id.
pub async fn fired_by(db: &Db, source: Uuid) -> Vec<(Uuid, i32, serde_json::Value)> {
    sqlx::query_as(
        "SELECT flow_id, execution_depth, execution_trigger FROM workflow.executions \
          WHERE trigger_execution_id = $1 ORDER BY flow_id, id",
    )
    .bind(source)
    .fetch_all(&db.pool)
    .await
    .expect("read the fired executions")
}

// ---------------------------------------------------------------------------
// The runtime trigger switch (W7e Task 2)
// ---------------------------------------------------------------------------

/// Switch `(flow, trigger)` off the way the route (W7e Task 5) will: a row in
/// `workflow.disabled_triggers`. SQL only, and only this table -- the flow
/// itself is always written through `FlowRepo`, so what `sync` makes of the
/// row is under test, not a hand-written copy.
pub async fn switch_off(db: &Db, flow: Uuid, trigger: &str) {
    sqlx::query(
        "INSERT INTO workflow.disabled_triggers (flow_id, trigger_id, workspace_id) \
         SELECT id, $2, workspace_id FROM workflow.flows WHERE id = $1",
    )
    .bind(flow)
    .bind(trigger)
    .execute(&db.pool)
    .await
    .expect("switch the trigger off");
}

/// Delete the switch row of `(flow, trigger)`; asserts there was one.
pub async fn switch_on(db: &Db, flow: Uuid, trigger: &str) {
    let n = sqlx::query(
        "DELETE FROM workflow.disabled_triggers WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(flow)
    .bind(trigger)
    .execute(&db.pool)
    .await
    .expect("switch the trigger on")
    .rows_affected();
    assert_eq!(n, 1, "switch_on must delete exactly one row");
}

/// The trigger ids of `flow` that are switched off, sorted.
pub async fn switched_off(db: &Db, flow: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT trigger_id FROM workflow.disabled_triggers WHERE flow_id = $1 ORDER BY trigger_id",
    )
    .bind(flow)
    .fetch_all(&db.pool)
    .await
    .expect("read the switch rows")
}

/// Start `source` carrying `labels` of its own (a jsonb list of `{key, value}`)
/// and finish it SUCCESS through the real worker.
pub async fn run_with_labels(
    db: &Db,
    ws: Uuid,
    flow: Uuid,
    source: &str,
    labels: Option<serde_json::Value>,
) -> Uuid {
    let mut tx = db.pool.begin().await.expect("begin");
    let id = egret_workflow::worker::start_execution_in(
        &mut tx,
        egret_workflow::worker::NewExecution {
            workspace_id: ws,
            flow_id: Some(flow),
            source,
            inputs: serde_json::json!({}),
            trigger: None,
            scheduled_date: None,
            trigger_execution_id: None,
            execution_depth: 0,
            flow_trigger_event_id: None,
            born_failed: false,
            replayed_from_execution_id: None,
            id: None,
            input_files: Vec::new(),
            labels,
            backfill_id: None,
            variables: None,
            started_by: None,
        },
    )
    .await
    .expect("start with labels");
    tx.commit().await.expect("commit");
    drive_to(db, id, "SUCCESS").await;
    id
}

// ---------------------------------------------------------------------------
// W7f: staging a backfill until the create route (Task 7) exists
// ---------------------------------------------------------------------------

/// Insert a backfill for `trig` exactly as the create route will: the row,
/// the trigger's `next_evaluation_date` moved to `first_tick`, its old value
/// kept as `previous_next_evaluation_date`. One transaction, the trigger row
/// locked first (the route's order: trigger row, then backfill row). Returns
/// the backfill id.
#[allow(clippy::too_many_arguments)]
pub async fn stage_backfill(
    db: &Db,
    flow: Uuid,
    trig: &str,
    window: (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>),
    first_tick: chrono::DateTime<chrono::Utc>,
    total_ticks: i32,
    inputs: serde_json::Value,
    labels: serde_json::Value,
) -> Uuid {
    let mut tx = db.pool.begin().await.expect("begin");
    let prev: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT next_evaluation_date FROM workflow.triggers \
          WHERE flow_id = $1 AND trigger_id = $2 FOR UPDATE",
    )
    .bind(flow)
    .bind(trig)
    .fetch_one(&mut *tx)
    .await
    .expect("the trigger row to stage a backfill on");
    let prev = prev.expect("a trigger on the queue (the route refuses `off_queue`)");
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.trigger_backfills \
           (flow_id, trigger_id, workspace_id, window_start, window_end, current_tick, \
            inputs, labels, previous_next_evaluation_date, total_ticks) \
         SELECT f.id, $2, f.workspace_id, $3, $4, $5, $6, $7, $8, $9 \
           FROM workflow.flows f WHERE f.id = $1 \
         RETURNING id",
    )
    .bind(flow)
    .bind(trig)
    .bind(window.0)
    .bind(window.1)
    .bind(first_tick)
    .bind(inputs)
    .bind(labels)
    .bind(prev)
    .bind(total_ticks)
    .fetch_one(&mut *tx)
    .await
    .expect("insert the backfill");
    sqlx::query(
        "UPDATE workflow.triggers SET next_evaluation_date = $3, updated_at = now() \
          WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(flow)
    .bind(trig)
    .bind(first_tick)
    .execute(&mut *tx)
    .await
    .expect("move the trigger to the first tick");
    tx.commit().await.expect("commit the staged backfill");
    id
}

/// The backfill row of `(flow, trig)`, whole (`row_to_json`), or `None`.
pub async fn backfill_row(db: &Db, flow: Uuid, trig: &str) -> Option<serde_json::Value> {
    sqlx::query_scalar(
        "SELECT row_to_json(b) FROM workflow.trigger_backfills b \
          WHERE b.flow_id = $1 AND b.trigger_id = $2",
    )
    .bind(flow)
    .bind(trig)
    .fetch_optional(&db.pool)
    .await
    .expect("read the backfill row")
}
