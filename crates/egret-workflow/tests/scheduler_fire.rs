//! W12 Task 4: `scheduler::fire_due` fires every due `Schedule` trigger once
//! per pass, one trigger per transaction. Requires DATABASE_URL.
//!
//! **The tests in this binary run one at a time** (`SERIAL`) and each starts
//! by taking every trigger an earlier test left behind off the queue. A pass
//! is global -- it fires every due trigger in the database, not just the
//! calling test's -- so without both, a `PassReport` would count other tests'
//! triggers and the fault injected by `fire_and_advance_are_atomic` would
//! abort their passes too. The binary owns its database
//! (`egret_test_db`: one clone per process), so nothing outside it is touched.
//!
//! "Due" is judged against Postgres's `now()`, so a test makes a trigger due by
//! writing its date into the past (`common::make_due`), never by moving a Rust
//! clock.
//!
//! See docs/en/specs/2026-09-24-workflow-w12-trigger-loop-design.md §4-§6.

mod common;

use chrono::{DateTime, Datelike, Duration, Timelike, Utc, Weekday};
use egret_core::UserId;
use egret_metastore::Db;
use egret_workflow::scheduler::{fire_due, PassReport, MAX_WHEN_WALK_PER_PASS};
use egret_workflow::{FlowRepo, UpdateFlowInput};
use uuid::Uuid;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const SCHEDULE: &str = "io.kestra.plugin.core.trigger.Schedule";

/// A flow `id` with one `*/1 * * * *` schedule `s`. `prelude` goes before
/// `triggers:` (flow-level keys such as `inputs:` or `disabled:`), `extra` is
/// appended to the trigger (trigger-level keys, 4-space indented).
///
/// Package 11d: Kestra's default `allowConcurrent: false` holds a tick while the
/// trigger's previous execution is live, and these fixtures never drive their
/// executions. The firing-mechanics tests are about everything else, so the
/// fixture opts into `allowConcurrent: true` unless `extra` sets it.
fn flow_yaml(id: &str, prelude: &str, extra: &str) -> String {
    let concurrent = if extra.contains("allowConcurrent") {
        ""
    } else {
        "    allowConcurrent: true\n"
    };
    let src = format!(
        "id: {id}\nnamespace: w12\n{prelude}triggers:\n  - id: s\n    type: {SCHEDULE}\n    cron: \"*/1 * * * *\"\n{concurrent}{extra}tasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    );
    egret_workflow::spec::parse(&src)
        .unwrap_or_else(|e| panic!("fixture must parse: {e:?}\n{src}"));
    src
}

struct Fx {
    db: Db,
    repo: FlowRepo,
    ws: Uuid,
    user: UserId,
    _serial: tokio::sync::MutexGuard<'static, ()>,
}

async fn fx() -> Option<Fx> {
    let serial = SERIAL.lock().await;
    let db = common::db().await?;
    sqlx::query("UPDATE workflow.triggers SET next_evaluation_date = NULL")
        .execute(&db.pool)
        .await
        .unwrap();
    let (ws, user) = common::seed_workspace(&db).await;
    let repo = FlowRepo::new(db.clone());
    Some(Fx {
        db,
        repo,
        ws,
        user,
        _serial: serial,
    })
}

impl Fx {
    async fn flow(&self, src: &str) -> Uuid {
        common::seed_flow(&self.db, self.ws, self.user, src, "draft").await
    }

    async fn update(&self, id: Uuid, src: &str) {
        self.repo
            .update(
                self.ws,
                id,
                self.user,
                &UpdateFlowInput {
                    source: Some(src.into()),
                    plan: Some(serde_json::json!({})),
                    ..Default::default()
                },
            )
            .await
            .expect("update");
    }

    async fn pass(&self) -> PassReport {
        fire_due(&self.db.pool).await.expect("a pass")
    }
}

/// Everything about a trigger row that a pass could change.
#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct Row {
    next_evaluation_date: Option<DateTime<Utc>>,
    evaluated_at: Option<DateTime<Utc>>,
    disabled: bool,
    last_error: Option<String>,
    updated_at: DateTime<Utc>,
}

async fn row(db: &Db, flow: Uuid) -> Option<Row> {
    sqlx::query_as(
        "SELECT next_evaluation_date, evaluated_at, disabled, last_error, updated_at \
         FROM workflow.triggers WHERE flow_id = $1 AND trigger_id = 's'",
    )
    .bind(flow)
    .fetch_optional(&db.pool)
    .await
    .unwrap()
}

async fn due_date(db: &Db, flow: Uuid) -> DateTime<Utc> {
    row(db, flow)
        .await
        .expect("a trigger row")
        .next_evaluation_date
        .expect("on the queue")
}

async fn executions_of(db: &Db, flow: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM workflow.executions WHERE flow_id = $1")
        .bind(flow)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

/// Formatted here, independently of the implementation's formatter, in the
/// shape `oracle-exec/w12-schedule-trigger.json` measured for
/// `Asia/Ho_Chi_Minh`: the zone's offset, six fractional digits.
fn vn(at: DateTime<Utc>) -> String {
    (at + Duration::hours(7))
        .naive_utc()
        .format("%Y-%m-%dT%H:%M:%S%.6f+07:00")
        .to_string()
}

#[tokio::test]
async fn a_due_trigger_fires_once_and_moves_on() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml("once", "", "    timezone: Asia/Ho_Chi_Minh\n"))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let due = due_date(&fx.db, flow).await;

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        fx.pass().await,
        PassReport::default(),
        "the second pass has nothing due"
    );

    assert_eq!(common::scheduled_dates(&fx.db, flow).await, vec![due]);
    let trigger: serde_json::Value =
        sqlx::query_scalar("SELECT execution_trigger FROM workflow.executions WHERE flow_id = $1")
            .bind(flow)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        trigger,
        serde_json::json!({
            "id": "s",
            "type": SCHEDULE,
            "variables": {
                "date": vn(due),
                "next": vn(due + Duration::minutes(1)),
                "previous": vn(due - Duration::minutes(1)),
            }
        })
    );

    // W13a Task 3: every caller that is not the Flow-trigger processor starts
    // at the bottom of a chain -- no source link, depth 0, no outbox event.
    let chain: (Option<Uuid>, i32, Option<i64>) = sqlx::query_as(
        "SELECT trigger_execution_id, execution_depth, flow_trigger_event_id \
           FROM workflow.executions WHERE flow_id = $1",
    )
    .bind(flow)
    .fetch_one(&fx.db.pool)
    .await
    .expect("read the chain columns");
    assert_eq!(
        chain,
        (None, 0, None),
        "a Schedule start is not a Flow-trigger fire"
    );

    let after = row(&fx.db, flow).await.unwrap();
    assert_eq!(after.next_evaluation_date, Some(due + Duration::minutes(1)));
    assert_eq!(after.evaluated_at, Some(due));
    assert_eq!(after.last_error, None);
}

#[tokio::test]
async fn all_recovers_every_missed_tick_one_per_pass() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("catchup", "", "")).await;
    common::make_due(&fx.db, flow, "s", 5).await;
    let first = due_date(&fx.db, flow).await;

    for i in 1..=5 {
        assert_eq!(
            fx.pass().await,
            PassReport {
                fired: 1,
                ..Default::default()
            },
            "pass {i}"
        );
        assert_eq!(executions_of(&fx.db, flow).await, i, "after pass {i}");
    }
    assert_eq!(
        fx.pass().await,
        PassReport::default(),
        "caught up after five"
    );
    let want: Vec<_> = (0..5).map(|k| first + Duration::minutes(k)).collect();
    assert_eq!(common::scheduled_dates(&fx.db, flow).await, want);
}

#[tokio::test]
async fn a_trigger_that_is_behind_does_not_starve_the_rest() {
    let Some(fx) = fx().await else { return };
    let behind = fx.flow(&flow_yaml("behind", "", "")).await;
    let on_time = fx.flow(&flow_yaml("on_time", "", "")).await;
    common::make_due(&fx.db, behind, "s", 5).await;
    common::make_due(&fx.db, on_time, "s", 1).await;
    let behind_due = due_date(&fx.db, behind).await;
    let on_time_due = due_date(&fx.db, on_time).await;

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 2,
            ..Default::default()
        }
    );
    assert_eq!(
        common::scheduled_dates(&fx.db, behind).await,
        vec![behind_due]
    );
    assert_eq!(
        common::scheduled_dates(&fx.db, on_time).await,
        vec![on_time_due]
    );
}

#[tokio::test]
async fn a_disabled_row_is_never_claimed_and_does_not_block() {
    let Some(fx) = fx().await else { return };
    let off = fx.flow(&flow_yaml("off", "", "")).await;
    fx.update(off, &flow_yaml("off", "", "    disabled: true\n"))
        .await;
    let on = fx.flow(&flow_yaml("on", "", "")).await;
    common::make_due(&fx.db, off, "s", 5).await;
    common::make_due(&fx.db, on, "s", 1).await;
    let before = row(&fx.db, off).await.unwrap();
    assert!(
        before.disabled,
        "the YAML's `disabled: true` reached the column"
    );

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, on).await, 1);
    assert_eq!(executions_of(&fx.db, off).await, 0);
    // `updated_at` included: a claimed-then-frozen row is re-synced, which
    // writes it, so an identical row means the row was never claimed at all.
    assert_eq!(row(&fx.db, off).await.unwrap(), before);
}

#[tokio::test]
async fn every_off_switch_leaves_the_dates_frozen() {
    let Some(fx) = fx().await else { return };
    let state_off = fx.flow(&flow_yaml("state_off", "", "")).await;
    let sql_deleted = fx.flow(&flow_yaml("sql_deleted", "", "")).await;
    let soft_deleted = fx.flow(&flow_yaml("soft_deleted", "", "")).await;
    let flow_yaml_off = fx
        .flow(&flow_yaml("flow_off", "disabled: true\n", ""))
        .await;
    let trig_yaml_off = fx
        .flow(&flow_yaml("trig_off", "", "    disabled: true\n"))
        .await;
    for f in [
        state_off,
        sql_deleted,
        soft_deleted,
        flow_yaml_off,
        trig_yaml_off,
    ] {
        common::make_due(&fx.db, f, "s", 1).await;
    }
    sqlx::query("UPDATE workflow.flows SET state = 'disabled' WHERE id = $1")
        .bind(state_off)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    // Bypasses `sync`, so the row stays and only the claim's `deleted_at`
    // clause stands between it and a fire.
    sqlx::query("UPDATE workflow.flows SET deleted_at = now() WHERE id = $1")
        .bind(sql_deleted)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    fx.repo.soft_delete(fx.ws, soft_deleted).await.unwrap();
    assert_eq!(
        row(&fx.db, soft_deleted).await,
        None,
        "soft_delete removes the row"
    );

    let survivors = [state_off, sql_deleted, flow_yaml_off, trig_yaml_off];
    let mut before = Vec::new();
    for f in survivors {
        before.push(row(&fx.db, f).await.expect("row survives"));
    }

    assert_eq!(fx.pass().await, PassReport::default());
    assert_eq!(common::execution_count(&fx.db, fx.ws).await, 0);
    for (f, b) in survivors.into_iter().zip(before) {
        assert_eq!(row(&fx.db, f).await.unwrap(), b, "flow {f}");
    }
}

#[tokio::test]
async fn yaml_disagreeing_with_the_column_does_not_fire_and_resyncs() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml("disagree", "disabled: true\n", ""))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    sqlx::query("UPDATE workflow.triggers SET disabled = false WHERE flow_id = $1")
        .bind(flow)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let before = row(&fx.db, flow).await.unwrap();

    assert_eq!(
        fx.pass().await,
        PassReport {
            frozen: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    let after = row(&fx.db, flow).await.unwrap();
    assert!(after.disabled, "sync re-ran and put the YAML's answer back");
    assert_eq!(
        (after.next_evaluation_date, after.evaluated_at),
        (before.next_evaluation_date, before.evaluated_at),
        "the dates did not move"
    );
}

#[tokio::test]
async fn a_broken_trigger_is_taken_off_the_queue_and_its_sibling_still_fires() {
    let Some(fx) = fx().await else { return };
    let broken = fx.flow(&flow_yaml("broken", "", "")).await;
    let sibling = fx.flow(&flow_yaml("sibling", "", "")).await;
    // Older than the sibling, so it is claimed first.
    common::make_due(&fx.db, broken, "s", 2).await;
    common::make_due(&fx.db, sibling, "s", 1).await;
    let garbage = "id: broken\ntasks: [\n";
    assert!(egret_workflow::spec::parse(garbage).is_err());
    sqlx::query("UPDATE workflow.flows SET source = $2 WHERE id = $1")
        .bind(broken)
        .bind(garbage)
        .execute(&fx.db.pool)
        .await
        .unwrap();

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            errored: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, sibling).await, 1);
    assert_eq!(executions_of(&fx.db, broken).await, 0);
    let after = row(&fx.db, broken).await.unwrap();
    assert_eq!(after.next_evaluation_date, None, "off the queue");
    assert!(after.last_error.is_some(), "and says why");
}

#[tokio::test]
async fn templated_inputs_are_refused() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml(
            "templated",
            "inputs:\n  - id: x\n    type: STRING\n",
            "    inputs:\n      x: \"{{ now() }}\"\n",
        ))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let due = due_date(&fx.db, flow).await;

    assert_eq!(
        fx.pass().await,
        PassReport {
            skipped: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    let after = row(&fx.db, flow).await.unwrap();
    let err = after.last_error.expect("the refusal is recorded");
    assert!(err.contains("inputs.x"), "{err}");
    assert_eq!(
        after.next_evaluation_date,
        Some(due + Duration::minutes(1)),
        "tick consumed"
    );
    assert_eq!(after.evaluated_at, Some(due));
}

/// DDL naming the test's own flow. The only interpolation is a `Uuid` the test
/// generated, never input.
async fn ddl(db: &Db, sql: String) {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&db.pool)
        .await
        .unwrap();
}

/// A fault that RAISEs on `event` (e.g. `BEFORE UPDATE`) on `table`, for
/// `flow`'s rows only, so nothing else in the pass is touched. Named per flow
/// so parallel binaries cannot collide, and dropped first in case an earlier
/// run died before its cleanup. In `public`, not `pg_temp`: a session-local
/// function cannot back a trigger that the pool's other connections fire.
async fn install_fault(db: &Db, flow: Uuid, event: &str, table: &str) {
    let hex = flow.simple();
    drop_fault(db, flow, table).await;
    ddl(
        db,
        format!(
            "CREATE FUNCTION public.w12_fail_{hex}() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN \
                  IF NEW.flow_id = '{flow}' THEN RAISE EXCEPTION 'w12 injected'; END IF; \
                  RETURN NEW; \
                END $$"
        ),
    )
    .await;
    ddl(
        db,
        format!(
            "CREATE TRIGGER w12_fail_{hex} {event} ON {table} \
             FOR EACH ROW EXECUTE FUNCTION public.w12_fail_{hex}()"
        ),
    )
    .await;
}

async fn drop_fault(db: &Db, flow: Uuid, table: &str) {
    let hex = flow.simple();
    ddl(
        db,
        format!("DROP TRIGGER IF EXISTS w12_fail_{hex} ON {table}"),
    )
    .await;
    ddl(
        db,
        format!("DROP FUNCTION IF EXISTS public.w12_fail_{hex}()"),
    )
    .await;
}

#[tokio::test]
async fn fire_and_advance_are_atomic() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("atomic", "", "")).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    install_fault(&fx.db, flow, "BEFORE UPDATE", "workflow.triggers").await;
    let before = row(&fx.db, flow).await.unwrap();

    let result = fire_due(&fx.db.pool).await;
    drop_fault(&fx.db, flow, "workflow.triggers").await;

    let err = result.expect_err("the aborted transaction fails the pass");
    assert!(err.to_string().contains("w12 injected"), "{err}");
    assert_eq!(
        executions_of(&fx.db, flow).await,
        0,
        "the execution rolled back too"
    );
    assert_eq!(row(&fx.db, flow).await.unwrap(), before);
}

#[tokio::test]
async fn the_unique_index_refuses_a_second_fire() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("unique", "", "")).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        }
    );

    let copy = |shift: i32| {
        sqlx::query(
            "INSERT INTO workflow.executions \
               (workspace_id, flow_id, namespace, flow_key, source, state, history, inputs, \
                execution_trigger, scheduled_date) \
             SELECT workspace_id, flow_id, namespace, flow_key, source, state, history, inputs, \
                    execution_trigger, scheduled_date + make_interval(mins => $2) \
               FROM workflow.executions WHERE flow_id = $1",
        )
        .bind(flow)
        .bind(shift)
    };
    let err = copy(0)
        .execute(&fx.db.pool)
        .await
        .expect_err("a second execution for the same tick");
    let db_err = err.as_database_error().expect("a database error");
    assert_eq!(db_err.code().as_deref(), Some("23505"));
    assert_eq!(
        db_err.constraint(),
        Some("workflow_executions_one_per_schedule_tick")
    );
    // Control: the identical row one tick later is accepted, so the refusal
    // above was the index and nothing else about the copied row.
    copy(1)
        .execute(&fx.db.pool)
        .await
        .expect("a different tick");
    assert_eq!(executions_of(&fx.db, flow).await, 2);
}

/// W7f (migration 0192): a copy of `flow`'s first execution, with
/// `backfill_id` and `labels` as given. `scheduled` keeps the copied row a
/// schedule fire; `false` makes it an API-shaped row (no trigger record, no
/// `scheduled_date`), which 0156's iff CHECK requires together.
async fn copy_as(
    db: &Db,
    flow: Uuid,
    scheduled: bool,
    backfill_id: Option<Uuid>,
    labels: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO workflow.executions \
           (workspace_id, flow_id, namespace, flow_key, source, state, history, inputs, \
            execution_trigger, scheduled_date, backfill_id, labels) \
         SELECT workspace_id, flow_id, namespace, flow_key, source, state, history, inputs, \
                CASE WHEN $2 THEN execution_trigger END, \
                CASE WHEN $2 THEN scheduled_date END, $3, $4::jsonb \
           FROM workflow.executions WHERE flow_id = $1 \
          ORDER BY created_at LIMIT 1",
    )
    .bind(flow)
    .bind(scheduled)
    .bind(backfill_id)
    .bind(labels)
    .execute(&db.pool)
    .await
    .map(|_| ())
}

fn refused_by(err: sqlx::Error, code: &str) -> Option<String> {
    let d = err.as_database_error().expect("a database error");
    assert_eq!(d.code().as_deref(), Some(code), "{d}");
    d.constraint().map(str::to_owned)
}

/// A fired tick of `flow`: one pass over a due trigger.
async fn fired(fx: &Fx, name: &str) -> Uuid {
    let flow = fx.flow(&flow_yaml(name, "", "")).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        }
    );
    flow
}

/// D2: the per-tick index of 0156, rebuilt by 0192, covers regular fires only.
/// A backfill execution for a tick that already ran is accepted; a second
/// REGULAR execution for it is still refused.
#[tokio::test]
async fn the_regular_index_ignores_backfill_executions() {
    let Some(fx) = fx().await else { return };
    let flow = fired(&fx, "bf-regular").await;

    copy_as(&fx.db, flow, true, Some(Uuid::new_v4()), None)
        .await
        .expect("a backfill execution for a tick that already ran");
    let err = copy_as(&fx.db, flow, true, None, None)
        .await
        .expect_err("a second regular execution for the tick");
    assert_eq!(
        refused_by(err, "23505").as_deref(),
        Some("workflow_executions_one_per_schedule_tick")
    );
    assert_eq!(executions_of(&fx.db, flow).await, 2);
}

/// D2: one execution per (backfill, tick).
#[tokio::test]
async fn one_execution_per_backfill_tick() {
    let Some(fx) = fx().await else { return };
    let flow = fired(&fx, "bf-unique").await;
    let backfill = Uuid::new_v4();

    copy_as(&fx.db, flow, true, Some(backfill), None)
        .await
        .expect("the backfill's first execution for the tick");
    let err = copy_as(&fx.db, flow, true, Some(backfill), None)
        .await
        .expect_err("a second execution of one backfill for one tick");
    assert_eq!(
        refused_by(err, "23505").as_deref(),
        Some("workflow_executions_one_per_backfill_tick")
    );
    // Control: another backfill over the same tick is accepted, so the
    // refusal above was the pair and nothing else about the copied row.
    copy_as(&fx.db, flow, true, Some(Uuid::new_v4()), None)
        .await
        .expect("another backfill, same tick");
    assert_eq!(executions_of(&fx.db, flow).await, 3);
}

/// 0192's CHECKs: a backfill execution is a schedule fire, and `labels` is a
/// list or NULL.
#[tokio::test]
async fn backfill_id_needs_a_scheduled_date_and_labels_are_a_list() {
    let Some(fx) = fx().await else { return };
    let flow = fired(&fx, "bf-checks").await;

    // Control first: an API-shaped row with neither column is accepted.
    copy_as(&fx.db, flow, false, None, None)
        .await
        .expect("an API-shaped row");
    let err = copy_as(&fx.db, flow, false, Some(Uuid::new_v4()), None)
        .await
        .expect_err("a backfill id on a row that is not a schedule fire");
    assert_eq!(
        refused_by(err, "23514").as_deref(),
        Some("workflow_executions_backfill_is_a_schedule_fire")
    );
    let err = copy_as(&fx.db, flow, false, None, Some("{}"))
        .await
        .expect_err("labels as an object");
    assert_eq!(
        refused_by(err, "23514").as_deref(),
        Some("workflow_executions_labels_are_a_list")
    );
    copy_as(&fx.db, flow, false, None, Some("[]"))
        .await
        .expect("an empty list");
    copy_as(
        &fx.db,
        flow,
        false,
        None,
        Some(r#"[{"key":"a","value":"b"}]"#),
    )
    .await
    .expect("a list of labels");
    assert_eq!(executions_of(&fx.db, flow).await, 4);
}

/// 0192: a backfill's next tick stays inside its window. The row is deleted
/// once the next tick passes `window_end` (spec §3.6, §3.7).
#[tokio::test]
async fn a_backfill_tick_stays_inside_its_window() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("bf-window", "", "")).await;
    let row = |past_end: i32| {
        sqlx::query(
            "INSERT INTO workflow.trigger_backfills \
               (flow_id, trigger_id, workspace_id, window_start, window_end, current_tick, \
                previous_next_evaluation_date, total_ticks) \
             VALUES ($1, 's', $2, '2026-10-01T00:00:00Z', '2026-10-01T01:00:00Z', \
                     '2026-10-01T01:00:00Z'::timestamptz + make_interval(mins => $3), \
                     now(), 61)",
        )
        .bind(flow)
        .bind(fx.ws)
        .bind(past_end)
    };
    let err = row(1)
        .execute(&fx.db.pool)
        .await
        .expect_err("a tick after window_end");
    assert_eq!(
        refused_by(err, "23514").as_deref(),
        Some("workflow_trigger_backfills_tick_within_window")
    );
    // Control: the last tick of the window itself is accepted.
    row(0)
        .execute(&fx.db.pool)
        .await
        .expect("current_tick = window_end");
}

/// The first execution of `flow`: its source and trigger record, to start
/// more through `start_execution_in`.
async fn first_execution(db: &Db, flow: Uuid) -> (String, serde_json::Value, DateTime<Utc>) {
    sqlx::query_as(
        "SELECT source, execution_trigger, scheduled_date FROM workflow.executions \
          WHERE flow_id = $1 ORDER BY created_at LIMIT 1",
    )
    .bind(flow)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

async fn start_in(
    fx: &Fx,
    flow: Uuid,
    source: &str,
    trigger: &serde_json::Value,
    scheduled_date: DateTime<Utc>,
    labels: Option<serde_json::Value>,
    backfill_id: Option<Uuid>,
) -> egret_core::Result<Uuid> {
    let mut tx = fx.db.pool.begin().await.unwrap();
    let started = egret_workflow::worker::start_execution_in(
        &mut tx,
        egret_workflow::worker::NewExecution {
            workspace_id: fx.ws,
            flow_id: Some(flow),
            source,
            inputs: serde_json::json!({}),
            trigger: Some(trigger.clone()),
            scheduled_date: Some(scheduled_date),
            trigger_execution_id: None,
            execution_depth: 0,
            flow_trigger_event_id: None,
            born_failed: false,
            replayed_from_execution_id: None,
            id: None,
            input_files: Vec::new(),
            labels,
            backfill_id,
            variables: None,
            started_by: None,
        },
    )
    .await;
    if started.is_ok() {
        tx.commit().await.unwrap();
    }
    started
}

/// `NewExecution`'s two new fields reach the row; `None` stores NULL.
#[tokio::test]
async fn start_execution_in_writes_labels_and_backfill_id() {
    let Some(fx) = fx().await else { return };
    let flow = fired(&fx, "bf-insert").await;
    let (source, trigger, tick) = first_execution(&fx.db, flow).await;
    let backfill = Uuid::new_v4();
    let labels = serde_json::json!([{"key": "a", "value": "b"}]);

    let with = start_in(
        &fx,
        flow,
        &source,
        &trigger,
        tick,
        Some(labels.clone()),
        Some(backfill),
    )
    .await
    .expect("a backfill execution");
    // One tick later, so the regular index is not what this exercises.
    let without = start_in(
        &fx,
        flow,
        &source,
        &trigger,
        tick + Duration::minutes(1),
        None,
        None,
    )
    .await
    .expect("a regular execution");

    let read = |id: Uuid| {
        sqlx::query_as::<
            _,
            (
                Option<serde_json::Value>,
                Option<Uuid>,
                Option<DateTime<Utc>>,
            ),
        >(
            "SELECT labels, backfill_id, scheduled_date FROM workflow.executions WHERE id = $1"
        )
        .bind(id)
        .fetch_one(&fx.db.pool)
    };
    assert_eq!(
        read(with).await.unwrap(),
        (Some(labels), Some(backfill), Some(tick))
    );
    assert_eq!(
        read(without).await.unwrap(),
        (None, None, Some(tick + Duration::minutes(1)))
    );
}

/// What `scheduler::start::classify` reads: the second start of one
/// (backfill, tick) fails with the backfill index's name on a `sqlx`
/// database error, kept as the source of `Error::Internal`.
#[tokio::test]
async fn a_second_start_of_one_backfill_tick_names_the_backfill_index() {
    let Some(fx) = fx().await else { return };
    let flow = fired(&fx, "bf-classify").await;
    let (source, trigger, tick) = first_execution(&fx.db, flow).await;
    let backfill = Uuid::new_v4();

    start_in(&fx, flow, &source, &trigger, tick, None, Some(backfill))
        .await
        .expect("the backfill's first execution for the tick");
    let err = start_in(&fx, flow, &source, &trigger, tick, None, Some(backfill))
        .await
        .expect_err("a second one");
    let egret_core::Error::Internal(source) = &err else {
        panic!("not Internal: {err:?}");
    };
    let constraint = source
        .downcast_ref::<sqlx::Error>()
        .and_then(|e| e.as_database_error())
        .and_then(|d| d.constraint());
    assert_eq!(
        constraint,
        Some("workflow_executions_one_per_backfill_tick"),
        "{err}"
    );
}

#[tokio::test]
async fn a_flow_that_does_not_plan_is_taken_off_the_queue_and_its_sibling_still_fires() {
    let Some(fx) = fx().await else { return };
    // Parses and resolves, but `build_plan`'s validation refuses it: the
    // required input `x` is supplied by nothing (`schedule_missing_inputs`).
    let src = flow_yaml("unplannable", "inputs:\n  - id: x\n    type: STRING\n", "");
    let plan_err = egret_workflow::executor::build_plan(&src).expect_err("must not plan");
    let broken = fx.flow(&src).await;
    let sibling = fx.flow(&flow_yaml("sibling", "", "")).await;
    // Older than the sibling, so it is claimed first.
    common::make_due(&fx.db, broken, "s", 2).await;
    common::make_due(&fx.db, sibling, "s", 1).await;

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            errored: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, broken).await, 0);
    assert_eq!(executions_of(&fx.db, sibling).await, 1);
    let after = row(&fx.db, broken).await.unwrap();
    assert_eq!(after.next_evaluation_date, None, "off the queue");
    let err = after.last_error.expect("and says why");
    assert!(err.contains(&plan_err.message), "{err}");
}

#[tokio::test]
async fn a_transient_failure_while_starting_keeps_the_tick_for_the_next_pass() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("transient", "", "")).await;
    let sibling = fx.flow(&flow_yaml("sibling", "", "")).await;
    common::make_due(&fx.db, flow, "s", 2).await;
    common::make_due(&fx.db, sibling, "s", 1).await;
    let due = due_date(&fx.db, flow).await;
    let before = row(&fx.db, flow).await.unwrap();
    install_fault(&fx.db, flow, "BEFORE INSERT", "workflow.executions").await;

    let first = fire_due(&fx.db.pool).await;
    let during = row(&fx.db, flow).await.unwrap();
    let executions_during = executions_of(&fx.db, flow).await;
    drop_fault(&fx.db, flow, "workflow.executions").await;

    assert_eq!(
        first.expect("the pass survives a failed start"),
        PassReport {
            fired: 1,
            errored: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_during, 0);
    assert_eq!(
        executions_of(&fx.db, sibling).await,
        1,
        "the rest of the pass ran"
    );
    assert_eq!(
        (during.next_evaluation_date, during.evaluated_at),
        (before.next_evaluation_date, before.evaluated_at),
        "the dates did not move, and the trigger is still on the queue"
    );
    let err = during.last_error.expect("the failure is recorded");
    assert!(err.contains("w12 injected"), "{err}");

    // The fault is gone: the very same tick fires, and the note is cleared.
    let second = fx.pass().await;
    assert_eq!(second.fired, 1, "{second:?}");
    assert_eq!(common::scheduled_dates(&fx.db, flow).await, vec![due]);
    assert_eq!(row(&fx.db, flow).await.unwrap().last_error, None);
}

#[tokio::test]
async fn a_tick_that_already_fired_is_consumed_not_taken_off_the_queue() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("again", "", "")).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let before = row(&fx.db, flow).await.unwrap();
    let due = before.next_evaluation_date.unwrap();
    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        }
    );
    // Put the row back as it was before the fire, as a lost advance would.
    sqlx::query(
        "UPDATE workflow.triggers SET next_evaluation_date = $2, evaluated_at = $3 \
         WHERE flow_id = $1",
    )
    .bind(flow)
    .bind(before.next_evaluation_date)
    .bind(before.evaluated_at)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    assert_eq!(
        fx.pass().await,
        PassReport {
            skipped: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        common::scheduled_dates(&fx.db, flow).await,
        vec![due],
        "no second execution"
    );
    let after = row(&fx.db, flow).await.unwrap();
    assert_eq!(
        after.next_evaluation_date,
        Some(due + Duration::minutes(1)),
        "consumed: advanced past the tick, still on the queue"
    );
    assert_eq!(after.evaluated_at, Some(due));
    let err = after.last_error.expect("the duplicate is noted");
    assert!(err.contains("already has an execution"), "{err}");
}

async fn spec_key_of(db: &Db, flow: Uuid, trig: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT spec_key FROM workflow.triggers WHERE flow_id = $1 AND trigger_id = $2",
    )
    .bind(flow)
    .bind(trig)
    .fetch_optional(&db.pool)
    .await
    .unwrap()
}

async fn db_now(db: &Db) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT now()")
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

/// Final review I2. Under `FOR UPDATE OF t`, a claim that waited on a save
/// re-reads the NEWEST `t` but keeps its snapshot's `f`, so the pass can hold
/// an old cron beside a row `sync` wrote for a new one. Firing then writes the
/// old cron's dates under the new `spec_key`, for good -- a same-key save
/// keeps dates. That race cannot be staged deterministically; its signature
/// can: a row whose `spec_key` disagrees with the cron in the source the claim
/// read. The pass must not fire it, must not advance it, and must re-sync.
#[tokio::test]
async fn a_spec_key_that_disagrees_with_the_source_does_not_fire_and_resyncs() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("stale", "", "")).await;
    let own_key = spec_key_of(&fx.db, flow, "s").await.expect("a row");
    assert_eq!(own_key, "*/1 * * * *|false|", "control: the key sync wrote");
    // Three ticks behind: an advance by `tick` would land in the PAST
    // (due + 1 min), a re-initialisation by `sync` in the future, so the two
    // cannot be confused below.
    common::make_due(&fx.db, flow, "s", 3).await;
    sqlx::query("UPDATE workflow.triggers SET spec_key = '0 2 * * *|false|' WHERE flow_id = $1")
        .bind(flow)
        .execute(&fx.db.pool)
        .await
        .unwrap();

    assert_eq!(
        fx.pass().await,
        PassReport {
            frozen: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0, "nothing fired");
    assert_eq!(
        spec_key_of(&fx.db, flow, "s").await.as_deref(),
        Some(own_key.as_str()),
        "sync re-ran and wrote the source's key back"
    );
    let after = row(&fx.db, flow).await.unwrap();
    assert_eq!(after.evaluated_at, None, "no tick was evaluated");
    let next = after.next_evaluation_date.expect("on the queue");
    assert!(
        next > db_now(&fx.db).await,
        "re-initialised by sync to a future tick, not advanced by tick: {next}"
    );
}

/// The other half of spec §4 point 5 that had no test: the claimed row's
/// `trigger_id` is no longer declared by the source (renamed behind the
/// row's back). Frozen, and `sync` replaces the row with the declared one.
#[tokio::test]
async fn an_undeclared_trigger_id_does_not_fire_and_resyncs() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("renamed", "", "")).await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let renamed = flow_yaml("renamed", "", "").replace("  - id: s\n", "  - id: s2\n");
    assert!(renamed.contains("id: s2\n"), "control: the rename landed");
    egret_workflow::spec::parse(&renamed).expect("the renamed source parses");
    // Raw SQL, so the row `s` survives and only the pass can notice.
    sqlx::query("UPDATE workflow.flows SET source = $2 WHERE id = $1")
        .bind(flow)
        .bind(&renamed)
        .execute(&fx.db.pool)
        .await
        .unwrap();

    assert_eq!(
        fx.pass().await,
        PassReport {
            frozen: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    assert_eq!(row(&fx.db, flow).await, None, "the undeclared row is gone");
    assert!(
        spec_key_of(&fx.db, flow, "s2").await.is_some(),
        "and the declared one exists"
    );
}

/// Final review I3, the user's decision of 2026-09-25: a workspace whose
/// `workflows` feature is OFF fires nothing, and its schedules FREEZE -- no
/// tick consumed -- so turning the feature back on recovers every missed tick
/// under `ALL`, like every other off switch. "Off" is read from the table the
/// route gate reads (`workspace_features`, `enabled = false`).
#[tokio::test]
async fn a_workspace_with_workflows_off_freezes_its_schedules() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("feature_off", "", "")).await;
    // Another workspace, feature on: the switch is per workspace.
    let (other_ws, other_user) = common::seed_workspace(&fx.db).await;
    let other = common::seed_flow(
        &fx.db,
        other_ws,
        other_user,
        &flow_yaml("feature_on", "", ""),
        "draft",
    )
    .await;
    common::make_due(&fx.db, flow, "s", 3).await;
    common::make_due(&fx.db, other, "s", 1).await;
    let first = due_date(&fx.db, flow).await;
    common::disable_feature(&fx.db, fx.ws, "workflows").await;
    let before = row(&fx.db, flow).await.unwrap();

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        },
        "only the other workspace's trigger"
    );
    assert_eq!(executions_of(&fx.db, other).await, 1);
    assert_eq!(common::execution_count(&fx.db, fx.ws).await, 0);
    assert_eq!(
        row(&fx.db, flow).await.unwrap(),
        before,
        "frozen: never claimed, so not even `updated_at` moved"
    );

    sqlx::query(
        "UPDATE workspace_features SET enabled = true \
         WHERE workspace_id = $1 AND feature = 'workflows'",
    )
    .bind(fx.ws)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    for i in 1..=3 {
        assert_eq!(
            fx.pass().await,
            PassReport {
                fired: 1,
                ..Default::default()
            },
            "pass {i} after the feature came back"
        );
    }
    let want: Vec<_> = (0..3).map(|k| first + Duration::minutes(k)).collect();
    assert_eq!(
        common::scheduled_dates(&fx.db, flow).await,
        want,
        "every tick missed while off is recovered"
    );
}

/// Companion to `a_workspace_with_workflows_off_freezes_its_schedules`: an
/// archived workspace (`workspaces.status <> 'active'`) freezes its schedules
/// by the same rule `WsContext` (`crates/egret-workspace/src/context.rs`
/// ~line 45: `.filter(|w| w.status == "active")`) and the webhook route
/// (`crates/egret-workflow/src/webhook_routes.rs` ~line 518) already apply to
/// every other entry point. No tick is consumed while archived, so
/// re-activating the workspace recovers every missed tick under `ALL`, like
/// every other off switch.
#[tokio::test]
async fn an_archived_workspace_freezes_its_schedules() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&flow_yaml("archived_ws", "", "")).await;
    // Another workspace, active: the switch is per workspace.
    let (other_ws, other_user) = common::seed_workspace(&fx.db).await;
    let other = common::seed_flow(
        &fx.db,
        other_ws,
        other_user,
        &flow_yaml("archived_ws_other", "", ""),
        "draft",
    )
    .await;
    common::make_due(&fx.db, flow, "s", 3).await;
    common::make_due(&fx.db, other, "s", 1).await;
    let first = due_date(&fx.db, flow).await;
    sqlx::query("UPDATE workspaces SET status = 'archived' WHERE id = $1")
        .bind(fx.ws)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let before = row(&fx.db, flow).await.unwrap();

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        },
        "only the other workspace's trigger"
    );
    assert_eq!(executions_of(&fx.db, other).await, 1);
    assert_eq!(common::execution_count(&fx.db, fx.ws).await, 0);
    assert_eq!(
        row(&fx.db, flow).await.unwrap(),
        before,
        "frozen: never claimed, so not even `updated_at` moved"
    );

    sqlx::query("UPDATE workspaces SET status = 'active' WHERE id = $1")
        .bind(fx.ws)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    for i in 1..=3 {
        assert_eq!(
            fx.pass().await,
            PassReport {
                fired: 1,
                ..Default::default()
            },
            "pass {i} after the workspace was reactivated"
        );
    }
    let want: Vec<_> = (0..3).map(|k| first + Duration::minutes(k)).collect();
    assert_eq!(
        common::scheduled_dates(&fx.db, flow).await,
        want,
        "every tick missed while archived is recovered"
    );
}

/// **9a Task 6, on a schedule fire.** A `Pause` is a full flowable now, so a
/// `behavior: RESUME` sibling FIRES. The one still refused at fire is a LITERAL
/// invalid `behavior:` (`unsupported_pause_behavior`, D2): it does not plan, so
/// its tick is refused like any other flow that does not plan -- no execution,
/// taken off the queue, and `last_error` names the property. The sibling, a
/// plain `Pause`, fires in the same pass -- the control.
#[tokio::test]
async fn a_pause_with_an_invalid_behavior_is_refused_at_fire_and_its_sibling_still_fires() {
    let Some(fx) = fx().await else { return };
    let pause = |id: &str, extra: &str| {
        format!(
            "id: {id}\nnamespace: w12\ntriggers:\n  - id: s\n    type: {SCHEDULE}\n    \
             cron: \"*/1 * * * *\"\ntasks:\n  - id: gate\n    \
             type: io.kestra.plugin.core.flow.Pause\n    pauseDuration: PT1S\n{extra}"
        )
    };
    let broken = fx
        .flow(&pause("pause-behavior", "    behavior: NOPE\n"))
        .await;
    let sibling = fx.flow(&pause("pause-plain", "")).await;
    common::make_due(&fx.db, broken, "s", 2).await;
    common::make_due(&fx.db, sibling, "s", 1).await;

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            errored: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, broken).await, 0);
    assert_eq!(executions_of(&fx.db, sibling).await, 1);
    let after = row(&fx.db, broken).await.unwrap();
    assert_eq!(after.next_evaluation_date, None, "off the queue");
    let err = after.last_error.expect("and says why");
    assert!(
        err.contains("unsupported_pause_behavior") && err.contains("tasks.gate.behavior"),
        "{err}"
    );
}

/// **The 2026-10-12 ruling, on a schedule fire.** A flow holding a `ForEach`
/// no longer plans, so its tick is refused: no execution, off the queue, and
/// `last_error` names `unsupported_foreach`. The sibling, the same flow with
/// `Loop`, fires in the same pass.
#[tokio::test]
async fn a_foreach_is_refused_at_fire_and_its_loop_sibling_still_fires() {
    let Some(fx) = fx().await else { return };
    let src = |id: &str, task: &str| {
        format!(
            "id: {id}\nnamespace: w12\ntriggers:\n  - id: s\n    type: {SCHEDULE}\n    \
             cron: \"*/1 * * * *\"\ntasks:\n{task}"
        )
    };
    let broken = fx.flow(&src("fe", "  - id: fan\n    type: io.kestra.plugin.core.flow.ForEach\n    values: [1, 2]\n    tasks:\n      - id: body\n        type: io.kestra.plugin.core.log.Log\n        message: hi\n")).await;
    let sibling = fx.flow(&src("lp", "  - id: fan\n    type: io.kestra.plugin.core.flow.Loop\n    values: [1, 2]\n    tasks:\n      - id: body\n        type: io.kestra.plugin.core.log.Log\n        message: hi\n")).await;
    common::make_due(&fx.db, broken, "s", 2).await;
    common::make_due(&fx.db, sibling, "s", 1).await;

    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            errored: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, broken).await, 0);
    // Roots only: the Loop's iterations are child executions.
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM workflow.executions \
              WHERE flow_id = $1 AND parent_execution_id IS NULL",
        )
        .bind(sibling)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap(),
        1
    );
    let after = row(&fx.db, broken).await.unwrap();
    assert_eq!(after.next_evaluation_date, None, "off the queue");
    let err = after.last_error.expect("and says why");
    assert!(
        err.contains("unsupported_foreach") && err.contains("tasks.fan"),
        "{err}"
    );
}

async fn labels_of(db: &Db, flow: Uuid) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT labels FROM workflow.executions WHERE flow_id = $1")
        .bind(flow)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_literal_trigger_label_reaches_the_fired_execution() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml(
            "lbl-literal",
            "",
            "    labels:\n      env: prod\n",
        ))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        }
    );
    assert_eq!(
        labels_of(&fx.db, flow).await,
        Some(serde_json::json!([{"key": "env", "value": "prod"}]))
    );
}

#[tokio::test]
async fn a_templated_trigger_label_renders_against_the_tick() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml(
            "lbl-templated",
            "",
            "    timezone: Asia/Ho_Chi_Minh\n    labels:\n      scheduled: \"{{ trigger.date }}\"\n      nxt: \"{{ schedule.next }}\"\n",
        ))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let due = due_date(&fx.db, flow).await;
    assert_eq!(fx.pass().await.fired, 1);
    let labels = labels_of(&fx.db, flow).await.expect("labels");
    let mut got: Vec<(String, String)> = labels
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["key"].as_str().unwrap().to_string(),
                l["value"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    got.sort();
    let mut want = vec![
        ("scheduled".to_string(), vn(due)),
        ("nxt".to_string(), vn(due + Duration::minutes(1))),
    ];
    want.sort();
    assert_eq!(got, want);
}

#[tokio::test]
async fn an_unrenderable_trigger_label_fires_nothing_and_says_why() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml(
            "lbl-bad",
            "",
            "    labels:\n      x: \"{{ nope.missing }}\"\n",
        ))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let due = due_date(&fx.db, flow).await;
    assert_eq!(
        fx.pass().await,
        PassReport {
            errored: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    let after = row(&fx.db, flow).await.unwrap();
    assert!(after.last_error.is_some_and(|e| e.contains("label `x`")));
    assert_eq!(
        after.next_evaluation_date,
        Some(due),
        "tick retried, still on the queue"
    );
}

// ---- Package 11b: Schedule `when` (skip-and-advance) ----------------------

/// A `when` truthy only on even minutes fires exactly the even-minute ticks
/// and walks past the odd ones, across as many passes as there are matching
/// ticks. The condition is evaluated against the candidate tick's
/// `{{ trigger.date }}`, with no database behind it.
#[tokio::test]
async fn a_schedule_when_fires_only_matching_ticks_and_advances() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml(
            "when-parity",
            "",
            "    when: \"{{ (trigger.date | date('m') | number) % 2 == 0 }}\"\n",
        ))
        .await;
    common::make_due(&fx.db, flow, "s", 4).await;
    let due = due_date(&fx.db, flow).await;
    let candidates: Vec<DateTime<Utc>> = (0..4).map(|k| due + Duration::minutes(k)).collect();
    let mut want: Vec<DateTime<Utc>> = candidates
        .iter()
        .copied()
        .filter(|c| c.minute() % 2 == 0)
        .collect();
    want.sort();

    // One matching tick fires per pass; the rest are skipped. Drain with more
    // passes than there could be matching ticks.
    for _ in 0..8 {
        fx.pass().await;
    }
    assert_eq!(common::scheduled_dates(&fx.db, flow).await, want);
}

/// A date-helper condition (`isWeekend`) renders with no DB behind it and
/// gates firing: the single due tick fires only when its own date is a
/// weekend, and is walked past otherwise.
#[tokio::test]
async fn a_schedule_when_with_a_date_helper_gates_on_the_candidate_day() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml(
            "when-weekend",
            "",
            "    when: \"{{ isWeekend(trigger.date) }}\"\n",
        ))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let due = due_date(&fx.db, flow).await;
    let is_weekend = matches!(due.weekday(), Weekday::Sat | Weekday::Sun);

    for _ in 0..3 {
        fx.pass().await;
    }
    if is_weekend {
        assert_eq!(
            common::scheduled_dates(&fx.db, flow).await,
            vec![due],
            "a weekend tick fires"
        );
    } else {
        assert_eq!(
            executions_of(&fx.db, flow).await,
            0,
            "a weekday tick is skipped"
        );
    }
}

/// Fail-safe, mirroring `runIf` and the trigger-label path: a `when` that does
/// not render fires nothing, records the reason, and leaves the dates so the
/// next pass retries the same tick.
#[tokio::test]
async fn a_schedule_when_that_does_not_render_fires_nothing_and_says_why() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml(
            "when-bad",
            "",
            "    when: \"{{ nope.missing }}\"\n",
        ))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    let due = due_date(&fx.db, flow).await;
    assert_eq!(
        fx.pass().await,
        PassReport {
            errored: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    let after = row(&fx.db, flow).await.unwrap();
    assert!(
        after.last_error.is_some_and(|e| e.contains("when")),
        "the reason names the condition"
    );
    assert_eq!(
        after.next_evaluation_date,
        Some(due),
        "tick retried, still on the queue"
    );
}

/// The walk is bounded per pass: a long run of falsy candidates never renders
/// the whole backlog under one claim's transaction. It caps at
/// `MAX_WHEN_WALK_PER_PASS` candidates, parks on the last falsy one (still due,
/// so re-claimed at once), and resumes next pass — skipping no candidate, only
/// moving the pass boundary.
#[tokio::test]
async fn a_long_falsy_when_caps_the_walk_per_pass_and_resumes() {
    let Some(fx) = fx().await else { return };
    let cap = i64::from(MAX_WHEN_WALK_PER_PASS);
    let flow = fx
        .flow(&flow_yaml("when-cap", "", "    when: \"{{ 1 == 2 }}\"\n"))
        .await;
    common::make_due(&fx.db, flow, "s", (2 * cap) as i32 + 5).await;
    let due = due_date(&fx.db, flow).await;

    // Pass 1 walks exactly `cap` falsy candidates and parks on the last one it
    // evaluated — `due + (cap - 1)` minutes — firing nothing.
    assert_eq!(
        fx.pass().await,
        PassReport {
            frozen: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    let after1 = row(&fx.db, flow).await.unwrap();
    assert_eq!(
        after1.next_evaluation_date,
        Some(due + Duration::minutes(cap - 1)),
        "parked at the cap boundary, not the end"
    );
    assert!(after1.last_error.is_none(), "a cap is not an error");

    // Pass 2 resumes from the park and advances another `cap - 1` minutes —
    // proof the walk spans passes rather than draining in one.
    assert_eq!(
        fx.pass().await,
        PassReport {
            frozen: 1,
            ..Default::default()
        }
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    assert_eq!(
        row(&fx.db, flow).await.unwrap().next_evaluation_date,
        Some(due + Duration::minutes(2 * (cap - 1))),
    );
}

/// Regression guard: a trivially-true rendered `when` fires every due tick,
/// just as the literal default `"true"` and an absent `when` do.
#[tokio::test]
async fn a_rendered_true_when_fires_every_tick() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml("when-true", "", "    when: \"{{ 1 == 1 }}\"\n"))
        .await;
    common::make_due(&fx.db, flow, "s", 3).await;
    let first = due_date(&fx.db, flow).await;
    for _ in 0..4 {
        fx.pass().await;
    }
    let want: Vec<_> = (0..3).map(|k| first + Duration::minutes(k)).collect();
    assert_eq!(common::scheduled_dates(&fx.db, flow).await, want);
}

/// Package 11d: Kestra's default `allowConcurrent: false` serialises a
/// trigger. A due tick is held -- not fired, not advanced -- while an
/// execution this trigger started is live, and fires once it is terminal.
#[tokio::test]
async fn allow_concurrent_false_holds_a_tick_while_the_execution_is_live() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml("hold", "", "    allowConcurrent: false\n"))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        }
    );

    // The first execution is not driven, so it stays live. Make a second,
    // earlier tick due.
    common::make_due(&fx.db, flow, "s", 2).await;
    let before = row(&fx.db, flow).await.unwrap();
    assert_eq!(
        fx.pass().await,
        PassReport {
            held: 1,
            ..Default::default()
        },
        "held while the first execution is live"
    );
    assert_eq!(executions_of(&fx.db, flow).await, 1);
    assert_eq!(
        row(&fx.db, flow).await.unwrap(),
        before,
        "a held tick writes nothing: not advanced, no last_error"
    );

    // Terminal means the execution AND its task runs: `execution_is_idle`.
    sqlx::query(
        "UPDATE workflow.task_runs SET state = 'SUCCESS' \
          WHERE execution_id IN (SELECT id FROM workflow.executions WHERE flow_id = $1)",
    )
    .bind(flow)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE workflow.executions SET state = 'SUCCESS' WHERE flow_id = $1")
        .bind(flow)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(
        fx.pass().await,
        PassReport {
            fired: 1,
            ..Default::default()
        },
        "the held tick fires once the execution is terminal"
    );
    assert_eq!(executions_of(&fx.db, flow).await, 2);
}

#[tokio::test]
async fn allow_concurrent_true_does_not_hold() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml("nohold", "", "    allowConcurrent: true\n"))
        .await;
    common::make_due(&fx.db, flow, "s", 1).await;
    assert_eq!(fx.pass().await.fired, 1);
    common::make_due(&fx.db, flow, "s", 2).await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.held), (1, 0), "both ticks fire");
    assert_eq!(executions_of(&fx.db, flow).await, 2);
}

/// A BACKFILL tick of an `allowConcurrent: false` trigger is held too, while
/// an execution the trigger started is live (Kestra serialises backfill ticks
/// the same way). The backfill row does not move; it resumes once the
/// execution is terminal.
#[tokio::test]
async fn allow_concurrent_false_holds_a_backfill_tick_too() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&flow_yaml("hold-bf", "", "    allowConcurrent: false\n"))
        .await;
    let w0: DateTime<Utc> =
        sqlx::query_scalar("SELECT date_trunc('minute', now()) - interval '10 minutes'")
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    common::stage_backfill(
        &fx.db,
        flow,
        "s",
        (w0, w0 + Duration::minutes(2)),
        w0,
        3,
        serde_json::json!({}),
        serde_json::json!([]),
    )
    .await;

    assert_eq!(fx.pass().await.fired, 1, "the first backfill tick fires");
    let staged = common::backfill_row(&fx.db, flow, "s").await;
    assert!(staged.is_some(), "the backfill is still running");

    let r = fx.pass().await;
    assert_eq!((r.fired, r.held), (0, 1), "the next backfill tick is held");
    assert_eq!(executions_of(&fx.db, flow).await, 1);
    assert_eq!(
        common::backfill_row(&fx.db, flow, "s").await,
        staged,
        "a held backfill tick leaves the backfill row alone"
    );

    sqlx::query(
        "UPDATE workflow.task_runs SET state = 'SUCCESS' \
          WHERE execution_id IN (SELECT id FROM workflow.executions WHERE flow_id = $1)",
    )
    .bind(flow)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE workflow.executions SET state = 'SUCCESS' WHERE flow_id = $1")
        .bind(flow)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(fx.pass().await.fired, 1, "it resumes after completion");
}

// ---------------------------------------------------------------------------
// Package 11e Task 1: `ScheduleOnDates`.
// ---------------------------------------------------------------------------

const ON_DATES: &str = "io.kestra.plugin.core.trigger.ScheduleOnDates";

/// A flow with one `ScheduleOnDates` trigger `s` over `dates` (authored order).
/// Parsed directly: publish still refuses the type until the reconcile task.
fn on_dates_yaml(id: &str, dates: &[&str], extra: &str) -> String {
    let list: String = dates.iter().map(|d| format!("      - \"{d}\"\n")).collect();
    let concurrent = if extra.contains("allowConcurrent") {
        ""
    } else {
        "    allowConcurrent: true\n"
    };
    let src = format!(
        "id: {id}\nnamespace: w12\ntriggers:\n  - id: s\n    type: {ON_DATES}\n    dates:\n{list}{concurrent}{extra}tasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    );
    egret_workflow::spec::parse(&src)
        .unwrap_or_else(|e| panic!("fixture must parse: {e:?}\n{src}"));
    src
}

async fn set_next(db: &Db, flow: Uuid, at: &str) {
    sqlx::query(
        "UPDATE workflow.triggers SET next_evaluation_date = $2::timestamptz \
         WHERE flow_id = $1 AND trigger_id = 's'",
    )
    .bind(flow)
    .bind(at)
    .execute(&db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn schedule_on_dates_fires_each_date_in_order_then_leaves_the_queue() {
    let Some(fx) = fx().await else { return };
    // Authored out of order, one with sub-second precision (truncated).
    let flow = fx
        .flow(&on_dates_yaml(
            "ond",
            &["2026-01-01T00:05:00.700Z", "2026-01-01T00:00:00Z"],
            "",
        ))
        .await;
    // Every date is past, so `sync` parks the row off the queue with a reason
    // (Kestra's `now + 1 year` is deliberately not copied).
    let parked = row(&fx.db, flow).await.expect("a trigger row");
    assert_eq!(parked.next_evaluation_date, None);
    assert!(parked.last_error.is_some(), "{parked:?}");

    // Downtime recovery (`recoverMissedSchedules: ALL`) is what puts a past
    // first date on the queue in production; drive it the same way.
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let d1: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
    let d2: DateTime<Utc> = "2026-01-01T00:05:00Z".parse().unwrap();

    assert_eq!(fx.pass().await.fired, 1);
    assert_eq!(
        row(&fx.db, flow).await.unwrap().next_evaluation_date,
        Some(d2),
        "advance is strictly after the fired date, sorted"
    );
    assert_eq!(fx.pass().await.fired, 1);
    assert_eq!(fx.pass().await, PassReport::default(), "nothing is left");

    assert_eq!(common::scheduled_dates(&fx.db, flow).await, vec![d1, d2]);
    let triggers: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT execution_trigger FROM workflow.executions WHERE flow_id = $1 ORDER BY scheduled_date",
    )
    .bind(flow)
    .fetch_all(&fx.db.pool)
    .await
    .unwrap();
    assert!(
        triggers
            .iter()
            .all(|t| t["type"] == ON_DATES && t["id"] == "s"),
        "{triggers:?}"
    );
    assert_eq!(
        triggers[0]["variables"]["next"],
        "2026-01-01T00:05:00.000000Z"
    );
    assert_eq!(triggers[1]["variables"]["next"], serde_json::Value::Null);
    let after = row(&fx.db, flow).await.unwrap();
    assert_eq!(
        after.next_evaluation_date, None,
        "off the queue once exhausted"
    );
    assert_eq!(after.evaluated_at, Some(d2));
}

#[tokio::test]
async fn schedule_on_dates_honours_inputs_and_the_allow_concurrent_hold() {
    let Some(fx) = fx().await else { return };
    // The flow declares the input the trigger supplies.
    let src = on_dates_yaml(
        "ond-hold",
        &["2026-01-01T00:00:00Z", "2026-01-01T00:05:00Z"],
        "    allowConcurrent: false\n    inputs:\n      who: dates\n",
    )
    .replace(
        "triggers:",
        "inputs:\n  - id: who\n    type: STRING\ntriggers:",
    );
    let flow = fx.flow(&src).await;
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    assert_eq!(fx.pass().await.fired, 1);
    let inputs: serde_json::Value =
        sqlx::query_scalar("SELECT inputs FROM workflow.executions WHERE flow_id = $1")
            .bind(flow)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(inputs["who"], "dates");
    // The first execution is still live: the second date is held, not lost.
    let r = fx.pass().await;
    assert_eq!((r.fired, r.held), (0, 1));
    assert_eq!(executions_of(&fx.db, flow).await, 1);
}

#[tokio::test]
async fn schedule_on_dates_editing_the_dates_reinitialises_the_row() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&on_dates_yaml("ond-edit", &["2026-01-01T00:00:00Z"], ""))
        .await;
    let before = spec_key_of(&fx.db, flow, "s").await.unwrap();
    fx.update(
        flow,
        &on_dates_yaml("ond-edit", &["2099-01-01T00:00:00Z"], ""),
    )
    .await;
    let after = spec_key_of(&fx.db, flow, "s").await.unwrap();
    assert_ne!(before, after);
    let next = row(&fx.db, flow).await.unwrap().next_evaluation_date;
    assert_eq!(next, Some("2099-01-01T00:00:00Z".parse().unwrap()));
}

// ---------------------------------------------------------------------------
// Package 11e Task 2: `http.Trigger` interval scheduling (the poll is Task 3).
// ---------------------------------------------------------------------------

const HTTP_TRIGGER: &str = "io.kestra.plugin.core.http.Trigger";

/// A flow with one `http.Trigger` `s`.
fn http_yaml(id: &str, extra: &str) -> String {
    let src = format!(
        "id: {id}\nnamespace: w12\ntriggers:\n  - id: s\n    type: {HTTP_TRIGGER}\n    uri: https://example.test/health\n{extra}tasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    );
    egret_workflow::spec::parse(&src)
        .unwrap_or_else(|e| panic!("fixture must parse: {e:?}\n{src}"));
    src
}

#[tokio::test]
async fn http_trigger_is_queued_at_now_plus_interval_and_advances_without_firing() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&http_yaml("http-tick", "    interval: PT30S\n"))
        .await;
    let first = due_date(&fx.db, flow).await;
    let now = db_now(&fx.db).await;
    assert!(
        first > now && first <= now + Duration::seconds(31),
        "now + interval: {first} vs {now}"
    );
    assert_eq!(fx.pass().await, PassReport::default(), "not due yet");

    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.errored, r.frozen), (0, 0, 0), "{r:?}");
    let next = due_date(&fx.db, flow).await;
    let now = db_now(&fx.db).await;
    assert!(
        next > now + Duration::seconds(25) && next <= now + Duration::seconds(31),
        "advanced by the interval from now: {next} vs {now}"
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0, "no poll yet");
    assert_eq!(fx.pass().await, PassReport::default());
}

/// #18d-2b Task 2: a served polling plugin trigger is a recognised poller --
/// queued at `now + interval` (60s default), advanced when due, never frozen.
/// No runtime is installed in this binary, so the poll is skipped (the poll
/// itself is exercised below).
#[tokio::test]
async fn plugin_trigger_is_queued_as_a_poller_and_never_frozen() {
    let Some(fx) = fx().await else { return };
    let src = "id: plug-tick\nnamespace: w12\ntriggers:\n  - id: s\n    type: kestra.io.kestra.plugin.jdbc.postgresql.Trigger\n    interval: PT30S\n    sql: select 1\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";
    let flow = fx.flow(src).await;
    let first = due_date(&fx.db, flow).await;
    let now = db_now(&fx.db).await;
    assert!(
        first > now && first <= now + Duration::seconds(31),
        "now + interval: {first} vs {now}"
    );
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.errored, r.frozen), (0, 0, 0), "{r:?}");
    let next = due_date(&fx.db, flow).await;
    let now = db_now(&fx.db).await;
    assert!(
        next > now + Duration::seconds(25) && next <= now + Duration::seconds(31),
        "advanced by the spec interval: {next} vs {now}"
    );
    assert_eq!(executions_of(&fx.db, flow).await, 0);

    let flow = fx
        .flow(
            &src.replace("    interval: PT30S\n", "")
                .replace("plug-tick", "plug-def"),
        )
        .await;
    let next = due_date(&fx.db, flow).await;
    let now = db_now(&fx.db).await;
    assert!(
        next > now + Duration::seconds(55) && next <= now + Duration::seconds(61),
        "default 60s: {next} vs {now}"
    );
}

// ---------------------------------------------------------------------------
// #18d-2b Task 3: a due plugin poller polls the host out-of-lock.
// ---------------------------------------------------------------------------

use egret_workflow::scheduler::test_plugin_runtime;
use egret_workflow::scripts::{RunnerKind, RunnerSpec};
use egret_workflow::worker::commands::{
    CommandsResult, HostFailure, LineObserver, TaskCommands, TaskRunner,
};
use egret_workflow::worker::handlers::kestra::KestraRuntime;
use egret_workflow::worker::handlers::script::FixedFeatureState;
use egret_workflow::worker::TaskInput;
use std::sync::{Arc, Mutex};

/// A runner that answers every run the same way and counts runs/releases.
#[derive(Debug)]
struct Stub {
    answer: Result<CommandsResult, String>,
    internal: bool,
    runs: Mutex<usize>,
    released: Mutex<usize>,
}

impl Stub {
    fn ok(r: CommandsResult) -> Arc<Self> {
        Arc::new(Self {
            answer: Ok(r),
            internal: false,
            runs: Mutex::new(0),
            released: Mutex::new(0),
        })
    }
    /// A runner `Err`: `internal` is an outage, else an `InvalidInput` (what
    /// the 120s timeout surfaces as).
    fn err(message: &str, internal: bool) -> Arc<Self> {
        Arc::new(Self {
            answer: Err(message.to_string()),
            internal,
            runs: Mutex::new(0),
            released: Mutex::new(0),
        })
    }
    fn polled(&self) -> (usize, usize) {
        (*self.runs.lock().unwrap(), *self.released.lock().unwrap())
    }
}

#[async_trait::async_trait]
impl TaskRunner for Stub {
    async fn run(
        &self,
        _task: &TaskInput,
        _commands: &TaskCommands,
        _spec: &RunnerSpec,
        _observer: &dyn LineObserver,
    ) -> egret_core::Result<CommandsResult> {
        *self.runs.lock().unwrap() += 1;
        match &self.answer {
            Ok(r) => Ok(r.clone()),
            Err(m) if self.internal => Err(egret_core::Error::Internal(anyhow::anyhow!("{m}"))),
            Err(m) => Err(egret_core::Error::InvalidInput(m.clone())),
        }
    }
    async fn adopt(
        &self,
        _task: &TaskInput,
        _commands: &TaskCommands,
        _spec: &RunnerSpec,
        _observer: &dyn LineObserver,
    ) -> egret_core::Result<Option<CommandsResult>> {
        Ok(None)
    }
    async fn cancel(
        &self,
        _task: &TaskInput,
        _grace: std::time::Duration,
        _spec: &RunnerSpec,
    ) -> egret_core::Result<()> {
        Ok(())
    }
    async fn release(&self, _task: &TaskInput, _spec: &RunnerSpec) -> egret_core::Result<()> {
        *self.released.lock().unwrap() += 1;
        Ok(())
    }
}

/// Pins the plugin runtime for a test and unpins on drop (this binary's tests
/// are serialised by `SERIAL`, which `Fx` holds).
struct Pinned;

impl Pinned {
    fn runner(stub: &Arc<Stub>) -> Self {
        test_plugin_runtime::pin(Some(Arc::new(KestraRuntime {
            runner: stub.clone(),
            runner_kind: RunnerKind::Docker,
            features: Arc::new(FixedFeatureState(true)),
            plugin_configurations: Default::default(),
            host: egret_config::PluginHostConfig {
                image: Some("registry.example/egret-plugin-host:test".into()),
                ..Default::default()
            },
            secrets: Arc::new(NoSecrets),
            files: None,
            pool: None,
        })));
        Pinned
    }
    fn absent() -> Self {
        test_plugin_runtime::pin(None);
        Pinned
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        test_plugin_runtime::unpin();
    }
}

struct NoSecrets;

#[async_trait::async_trait]
impl egret_workflow::runners::secrets::SecretSource for NoSecrets {
    async fn get(
        &self,
        _workspace: Uuid,
        name: &str,
    ) -> Result<
        std::collections::BTreeMap<String, String>,
        egret_workflow::runners::secrets::SecretError,
    > {
        Err(egret_workflow::runners::secrets::SecretError::NotFound { name: name.into() })
    }
}

fn plugin_yaml(id: &str, concurrent: bool, extra: &str) -> String {
    format!(
        "id: {id}\nnamespace: w12\ntriggers:\n  - id: s\n    type: kestra.io.kestra.plugin.jdbc.postgresql.Trigger\n    interval: PT30S\n    sql: select 1\n    allowConcurrent: {concurrent}\n{extra}tasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    )
}

fn marker(fired: bool) -> CommandsResult {
    CommandsResult {
        trigger: Some(serde_json::json!({"fired": fired, "outputs": {}})),
        ..CommandsResult::default()
    }
}

fn host_exit(code: i32) -> CommandsResult {
    CommandsResult {
        exit_code: code,
        host_failure: Some(HostFailure {
            code,
            message: "host said no".into(),
        }),
        ..CommandsResult::default()
    }
}

/// The tick was consumed: advanced by the spec interval from now.
async fn assert_advanced(fx: &Fx, flow: Uuid) {
    let next = due_date(&fx.db, flow).await;
    let now = db_now(&fx.db).await;
    assert!(
        next > now + Duration::seconds(25) && next <= now + Duration::seconds(31),
        "advanced by the interval: {next} vs {now}"
    );
}

#[tokio::test]
async fn a_due_plugin_poller_that_does_not_fire_advances_and_starts_nothing() {
    let Some(fx) = fx().await else { return };
    let stub = Stub::ok(marker(false));
    let _pin = Pinned::runner(&stub);
    let flow = fx.flow(&plugin_yaml("plug-quiet", true, "")).await;

    // Not due: skipped, the host is not asked.
    assert_eq!(fx.pass().await, PassReport::default());
    assert_eq!(stub.polled(), (0, 0));

    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!(
        (r.fired, r.errored, r.frozen, r.skipped),
        (0, 0, 0, 1),
        "{r:?}"
    );
    assert_eq!(stub.polled(), (1, 1), "polled once, container released");
    assert_advanced(&fx, flow).await;
    assert_eq!(executions_of(&fx.db, flow).await, 0);
    assert_eq!(row(&fx.db, flow).await.unwrap().last_error, None);
}

fn marker_with(outputs: serde_json::Value, labels: &[&str]) -> CommandsResult {
    CommandsResult {
        trigger: Some(
            serde_json::json!({"fired": true, "outputs": outputs, "labels": labels.iter().map(|l| { let (k, v) = l.split_once('=').unwrap(); serde_json::json!({"key": k, "value": v}) }).collect::<Vec<_>>()}),
        ),
        ..CommandsResult::default()
    }
}

async fn trigger_of(db: &Db, flow: Uuid) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT execution_trigger FROM workflow.executions WHERE flow_id = $1")
        .bind(flow)
        .fetch_optional(&db.pool)
        .await
        .unwrap()
}

/// #18d-2b Task 4: a fired marker starts one execution whose `trigger.*` is the
/// outputs; the plugin's labels land minus every `system.*` key.
#[tokio::test]
async fn a_fired_plugin_poller_starts_an_execution_with_outputs_and_filtered_labels() {
    let Some(fx) = fx().await else { return };
    let stub = Stub::ok(marker_with(
        serde_json::json!({"rows": [{"id": 1}], "size": 1}),
        &["team=data", "system.correlationId=abc", "system.from=x"],
    ));
    let _pin = Pinned::runner(&stub);
    let flow = fx.flow(&plugin_yaml("plug-fired", true, "")).await;
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.errored), (1, 0), "{r:?}");
    assert_eq!(stub.polled(), (1, 1));
    assert_advanced(&fx, flow).await;
    assert_eq!(executions_of(&fx.db, flow).await, 1);
    let t = trigger_of(&fx.db, flow).await.expect("a trigger record");
    assert_eq!(t["id"], "s");
    assert_eq!(t["type"], "kestra.io.kestra.plugin.jdbc.postgresql.Trigger");
    assert_eq!(
        t["variables"],
        serde_json::json!({"rows": [{"id": 1}], "size": 1})
    );
    assert_eq!(
        labels_of(&fx.db, flow).await,
        Some(serde_json::json!([{"key": "team", "value": "data"}]))
    );
}

#[tokio::test]
async fn a_plugin_when_gates_the_start_on_trigger_outputs_and_still_advances() {
    let Some(fx) = fx().await else { return };
    let stub = Stub::ok(marker_with(serde_json::json!({"size": 1}), &[]));
    let _pin = Pinned::runner(&stub);
    let falsy = fx
        .flow(&plugin_yaml(
            "plug-when-no",
            true,
            "    when: \"{{ trigger.size > 5 }}\"\n",
        ))
        .await;
    set_next(&fx.db, falsy, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.skipped), (0, 1), "{r:?}");
    assert_advanced(&fx, falsy).await;
    assert_eq!(executions_of(&fx.db, falsy).await, 0);

    let truthy = fx
        .flow(&plugin_yaml(
            "plug-when-yes",
            true,
            "    when: \"{{ trigger.size == 1 }}\"\n",
        ))
        .await;
    set_next(&fx.db, truthy, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!(r.fired, 1, "{r:?}");
    assert_eq!(executions_of(&fx.db, truthy).await, 1);
}

#[tokio::test]
async fn a_host_error_is_a_trigger_error_that_still_advances() {
    let Some(fx) = fx().await else { return };
    // The 120s bound itself is #18d-2a's (`evaluate_trigger_within`); here the
    // runner returns the `InvalidInput` it surfaces as.
    let cases: Vec<(&str, Arc<Stub>, &str)> = vec![
        (
            "exit-refused",
            Stub::ok(host_exit(2)),
            "trigger refused (exit 2)",
        ),
        (
            "exit-threw",
            Stub::ok(host_exit(3)),
            "trigger threw (exit 3)",
        ),
        (
            "exit-unsupported",
            Stub::ok(host_exit(4)),
            "(needs unsupported) (exit 4)",
        ),
        (
            "timeout",
            Stub::err("the trigger host timed out after 120s", false),
            "timed out after 120s",
        ),
        ("outage", Stub::err("daemon down", true), "daemon down"),
    ];
    for (name, stub, said) in cases {
        let _pin = Pinned::runner(&stub);
        let flow = fx
            .flow(&plugin_yaml(&format!("plug-err-{name}"), true, ""))
            .await;
        set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
        let r = fx.pass().await;
        assert_eq!((r.fired, r.errored), (0, 1), "{name}: {r:?}");
        assert_eq!(stub.polled(), (1, 1), "{name}: released");
        assert_advanced(&fx, flow).await;
        assert_eq!(executions_of(&fx.db, flow).await, 0, "{name}");
        let why = row(&fx.db, flow)
            .await
            .unwrap()
            .last_error
            .unwrap_or_default();
        assert!(why.contains(said), "{name}: {why}");
        // No hot loop: the next pass does not poll again.
        assert_eq!(fx.pass().await, PassReport::default(), "{name}");
        assert_eq!(stub.polled(), (1, 1), "{name}");
    }
}

#[tokio::test]
async fn fail_on_trigger_error_turns_a_host_error_into_a_born_failed_execution() {
    let Some(fx) = fx().await else { return };
    let stub = Stub::ok(host_exit(3));
    let _pin = Pinned::runner(&stub);
    let flow = fx
        .flow(&plugin_yaml(
            "plug-failing",
            true,
            "    failOnTriggerError: true\n",
        ))
        .await;
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.errored), (0, 1), "{r:?}");
    assert_advanced(&fx, flow).await;
    assert_eq!(executions_of(&fx.db, flow).await, 1, "born failed");
    let state: String =
        sqlx::query_scalar("SELECT state FROM workflow.executions WHERE flow_id = $1")
            .bind(flow)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(state, "FAILED");
}

#[tokio::test]
async fn no_installed_runtime_skips_the_poll_and_advances() {
    let Some(fx) = fx().await else { return };
    let _pin = Pinned::absent();
    let flow = fx.flow(&plugin_yaml("plug-norun", true, "")).await;
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.errored, r.skipped), (0, 0, 1), "{r:?}");
    assert_advanced(&fx, flow).await;
    assert_eq!(executions_of(&fx.db, flow).await, 0);
}

/// `allowConcurrent: false` (the Kestra default) holds the poll while an
/// execution this trigger started is live: not polled, not advanced.
#[tokio::test]
async fn allow_concurrent_false_holds_a_plugin_poll_while_an_execution_is_live() {
    let Some(fx) = fx().await else { return };
    let stub = Stub::ok(marker(false));
    let _pin = Pinned::runner(&stub);
    let src = plugin_yaml("plug-hold", false, "");
    let flow = fx.flow(&src).await;
    // An undriven execution this trigger started: live. Not a date tick, so no
    // `scheduled_date` (the Schedule-only CHECK).
    let mut tx = fx.db.pool.begin().await.unwrap();
    egret_workflow::worker::start_execution_in(
        &mut tx,
        egret_workflow::worker::NewExecution {
            workspace_id: fx.ws,
            flow_id: Some(flow),
            source: &src,
            inputs: serde_json::json!({}),
            trigger: Some(serde_json::json!({
                "id": "s",
                "type": "kestra.io.kestra.plugin.jdbc.postgresql.Trigger",
                "variables": {}
            })),
            scheduled_date: None,
            trigger_execution_id: None,
            execution_depth: 0,
            flow_trigger_event_id: None,
            born_failed: false,
            replayed_from_execution_id: None,
            id: None,
            input_files: Vec::new(),
            labels: None,
            backfill_id: None,
            variables: None,
            started_by: None,
        },
    )
    .await
    .expect("start a live execution");
    tx.commit().await.unwrap();
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let before = row(&fx.db, flow).await.unwrap();
    let r = fx.pass().await;
    assert_eq!(r.held, 1, "{r:?}");
    assert_eq!(stub.polled(), (0, 0), "not polled while held");
    assert_eq!(
        row(&fx.db, flow).await.unwrap(),
        before,
        "a hold writes nothing"
    );
}

#[tokio::test]
async fn http_trigger_interval_defaults_to_sixty_seconds() {
    let Some(fx) = fx().await else { return };
    let flow = fx.flow(&http_yaml("http-default", "")).await;
    let next = due_date(&fx.db, flow).await;
    let now = db_now(&fx.db).await;
    assert!(
        next > now + Duration::seconds(55) && next <= now + Duration::seconds(61),
        "{next} vs {now}"
    );
}

#[tokio::test]
async fn http_trigger_unmodelled_keys_are_taken_off_the_queue_with_their_reason() {
    let Some(fx) = fx().await else { return };
    let flow = fx
        .flow(&http_yaml(
            "http-refused",
            "    options:\n      timeout: {}\n",
        ))
        .await;
    let r = row(&fx.db, flow).await.expect("a trigger row");
    assert_eq!(r.next_evaluation_date, None);
    assert!(
        r.last_error
            .as_deref()
            .is_some_and(|e| e.contains("options")),
        "{r:?}"
    );
}

/// #18d-2b Task 4 e2e: the REAL plugin host (a local JVM) through `fire_due`.
///
/// Opt-in: `EGRET_TEST_PLUGIN_HOST=1` (+ `JAVA_HOME` at JDK 25, the host built
/// under `plugin-host/target`). Without the opt-in it skips, so CI (no JDK, no
/// host) stays green; with it a missing piece panics rather than pass vacuously.
#[tokio::test]
async fn e2e_a_postgresql_polling_trigger_starts_an_execution_through_fire_due() {
    use egret_workflow::worker::handlers::kestra::LocalHost;
    if std::env::var_os("EGRET_TEST_PLUGIN_HOST").is_none() {
        eprintln!("skipped: set EGRET_TEST_PLUGIN_HOST=1 (+ JAVA_HOME at JDK 25) to run");
        return;
    }
    let Some(fx) = fx().await else { return };
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-host/target");
    for need in ["classes", "lib", "plugins"] {
        assert!(dir.join(need).is_dir(), "{}/{need} missing", dir.display());
    }
    let home = std::path::PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME"));
    let local = Arc::new(LocalHost {
        dir,
        java: home.join("bin/java"),
        max_heap: "256m".into(),
    });
    test_plugin_runtime::pin(Some(Arc::new(KestraRuntime {
        runner: local,
        runner_kind: RunnerKind::Docker,
        features: Arc::new(FixedFeatureState(true)),
        plugin_configurations: Default::default(),
        host: egret_config::PluginHostConfig::default(),
        secrets: Arc::new(NoSecrets),
        files: None,
        pool: None,
    })));
    let _unpin = Pinned;

    sqlx::query("DROP TABLE IF EXISTS plugin_trigger_e2e")
        .execute(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE plugin_trigger_e2e (id int, name text)")
        .execute(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO plugin_trigger_e2e VALUES (1, 'a'), (2, 'b')")
        .execute(&fx.db.pool)
        .await
        .unwrap();

    let u = url::Url::parse(&url).unwrap();
    let extra = format!(
        "    url: jdbc:postgresql://{}:{}{}\n    username: {}\n    password: {}\n    fetchType: FETCH\n",
        u.host_str().unwrap(),
        u.port().unwrap_or(5432),
        u.path(),
        u.username(),
        u.password().unwrap_or_default(),
    );
    let src = plugin_yaml("plug-e2e", true, &extra).replace(
        "sql: select 1",
        "sql: SELECT id, name FROM plugin_trigger_e2e ORDER BY id",
    );
    let flow = fx.flow(&src).await;

    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.errored), (1, 0), "{r:?}");
    assert_eq!(executions_of(&fx.db, flow).await, 1);
    let t = trigger_of(&fx.db, flow).await.expect("trigger record");
    assert_eq!(
        t["variables"],
        serde_json::json!({
            "rows": [{"id": 1, "name": "a"}, {"id": 2, "name": "b"}],
            "size": 2
        })
    );
    let labels = labels_of(&fx.db, flow)
        .await
        .map(|l| l.to_string())
        .unwrap_or_default();
    assert!(!labels.contains("system."), "no system.* label: {labels}");

    sqlx::query("TRUNCATE plugin_trigger_e2e")
        .execute(&fx.db.pool)
        .await
        .unwrap();
    set_next(&fx.db, flow, "2026-01-01T00:00:00Z").await;
    let r = fx.pass().await;
    assert_eq!((r.fired, r.errored), (0, 0), "{r:?}");
    assert_eq!(executions_of(&fx.db, flow).await, 1, "empty: no new run");

    sqlx::query("DROP TABLE plugin_trigger_e2e")
        .execute(&fx.db.pool)
        .await
        .unwrap();
}
