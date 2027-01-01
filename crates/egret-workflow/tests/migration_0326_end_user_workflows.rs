//! Migration `0326_end_user_workflows.sql` on a database that already has
//! user-written and hidden flows with their runs (Airflow A2 Task 4). The
//! user flows, their executions, task runs, logs and files are deleted; every
//! row of the hidden dbt flows (`managed_by` `dbt` and `release`, namespaces
//! `egret.dbt` and `egret.dbt.*`) stays as it was.
//!
//! DB-gated; self-skips only under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS.

use std::str::FromStr;

use egret_metastore::{Db, MIGRATOR};
use serde_json::json;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

mod common;

const VERSION: i64 = 326;
const DB_NAME: &str = "egret_test_migration_0326";

async fn db_before_0326() -> Option<sqlx::PgPool> {
    let dsn = egret_test_db::url().await?;
    let base = sqlx::postgres::PgConnectOptions::from_str(&dsn).expect("parse DATABASE_URL");
    let mut admin = base.clone().connect().await.expect("connect");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {DB_NAME} WITH (FORCE)"
    )))
    .execute(&mut admin)
    .await
    .expect("drop the previous run's database");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {DB_NAME}")))
        .execute(&mut admin)
        .await
        .expect("create the private database");
    admin.close().await.ok();

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(base.database(DB_NAME))
        .await
        .expect("connect the private database");
    for m in MIGRATOR.migrations.iter().filter(|m| m.version < VERSION) {
        sqlx::raw_sql(m.sql.clone())
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("migration {} failed to apply: {e}", m.version));
    }
    Some(pool)
}

fn log_flow(id: &str, namespace: &str) -> String {
    format!(
        "id: {id}\nnamespace: {namespace}\ntasks:\n  - id: a\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n"
    )
}

/// File `source` as a flow, hidden when `managed_by` is set.
async fn file_flow(
    pool: &sqlx::PgPool,
    ws: Uuid,
    by: egret_core::UserId,
    source: &str,
    managed_by: Option<&str>,
) -> Uuid {
    let flow = egret_workflow::spec::parse(source).expect("the fixture flow parses");
    let input = egret_workflow::CreateFlowInput {
        namespace: flow.namespace.clone(),
        flow_id: flow.id.clone(),
        source: source.to_string(),
        plan: serde_json::to_value(&flow).expect("a parsed flow serialises"),
        folder_id: None,
    };
    let id = egret_workflow::FlowRepo::new(Db { pool: pool.clone() })
        .create(ws, by, &input)
        .await
        .expect("file the flow")
        .id;
    sqlx::query("UPDATE workflow.flows SET managed_by = $2 WHERE id = $1")
        .bind(id)
        .bind(managed_by)
        .execute(pool)
        .await
        .expect("mark the flow");
    sqlx::query(
        "INSERT INTO workflow.flow_versions (flow_id, version, snapshot) VALUES ($1, 1, '{}')",
    )
    .bind(id)
    .execute(pool)
    .await
    .expect("a version");
    sqlx::query(
        "INSERT INTO workflow.triggers (flow_id, trigger_id, workspace_id, spec_key, disabled) \
         VALUES ($1, 'schedule', $2, 'cron', false)",
    )
    .bind(id)
    .bind(ws)
    .execute(pool)
    .await
    .expect("a trigger");
    id
}

/// Start `source` as an execution of `flow`, with one log line and one file.
async fn run(pool: &sqlx::PgPool, ws: Uuid, flow: Option<Uuid>, source: &str) -> Uuid {
    let ex = egret_workflow::worker::start_execution(pool, ws, None, source, json!({}))
        .await
        .expect("start execution");
    sqlx::query("UPDATE workflow.executions SET flow_id = $2 WHERE id = $1")
        .bind(ex)
        .bind(flow)
        .execute(pool)
        .await
        .expect("link the flow");
    sqlx::query(
        "INSERT INTO workflow.task_logs (workspace_id, execution_id, task_run_id, task_id, \
            attempt, level, ts, message) \
         SELECT $1, $2, id, task_id, 0, 2, now(), 'line' FROM workflow.task_runs \
          WHERE execution_id = $2 LIMIT 1",
    )
    .bind(ws)
    .bind(ex)
    .execute(pool)
    .await
    .expect("a log line");
    sqlx::query(
        "INSERT INTO workflow.execution_files (workspace_id, execution_id, uri, size) \
         VALUES ($1, $2, 'kestra:///' || $2::text, 1)",
    )
    .bind(ws)
    .bind(ex)
    .execute(pool)
    .await
    .expect("a file row");
    ex
}

const HIDDEN_NS: &str = "(namespace = 'egret.dbt' OR starts_with(namespace, 'egret.dbt.'))";

/// Every row of `table` that belongs to a hidden flow, or (`hidden` false)
/// every row of the table.
async fn rows(pool: &sqlx::PgPool, table: &str, hidden: bool) -> Vec<String> {
    let filter = match table {
        _ if !hidden => "true".to_string(),
        "flows" => "managed_by IN ('dbt', 'release')".to_string(),
        "flow_versions" | "triggers" => "flow_id IN (SELECT id FROM workflow.flows \
             WHERE managed_by IN ('dbt', 'release'))"
            .to_string(),
        "executions" => HIDDEN_NS.to_string(),
        _ => format!("execution_id IN (SELECT id FROM workflow.executions WHERE {HIDDEN_NS})"),
    };
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT to_jsonb(t)::text FROM workflow.{table} t WHERE {filter} ORDER BY 1"
    )))
    .fetch_all(pool)
    .await
    .expect("read the rows")
}

async fn child_executions(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM workflow.executions WHERE parent_execution_id IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .expect("count the children")
}

const TABLES: [&str; 7] = [
    "flows",
    "flow_versions",
    "triggers",
    "executions",
    "task_runs",
    "task_logs",
    "execution_files",
];

#[tokio::test]
async fn user_flows_and_their_runs_go_and_hidden_flows_stay() {
    let Some(pool) = db_before_0326().await else {
        return;
    };
    let db = Db { pool: pool.clone() };
    let (ws, user) = common::seed_workspace(&db).await;

    // A user parent with a loop and a subflow, first, so the tick below steps nothing else.
    file_flow(&pool, ws, user, &log_flow("child", "t"), None).await;
    let parent_src = "id: parent\nnamespace: t\ntasks:\n  - id: par\n    type: io.kestra.plugin.core.flow.Parallel\n    tasks:\n\
         \x20     - id: loop\n        type: io.kestra.plugin.core.flow.Loop\n        values: '[\"1\", \"2\"]'\n\
         \x20       concurrencyLimit: 1\n        tasks:\n          - id: body\n\
         \x20           type: io.kestra.plugin.core.log.Log\n            message: hi\n\
         \x20     - id: sub\n        type: io.kestra.plugin.core.flow.Subflow\n        namespace: t\n\
         \x20       flowId: child\n";
    let parent_flow = file_flow(&pool, ws, user, parent_src, None).await;
    run(&pool, ws, Some(parent_flow), parent_src).await;
    // The loop child and the subflow child appear as the worker steps the parent.
    for _ in 0..5 {
        egret_workflow::worker::tick(&pool, 10, &common::Answering(true))
            .await
            .expect("a worker tick");
        if child_executions(&pool).await >= 2 {
            break;
        }
    }
    let states: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT task_id, state, message FROM workflow.task_runs ORDER BY task_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(child_executions(&pool).await, 2, "the fixture: {states:?}");

    // Hidden flows: a running job, one whose job was deleted meanwhile, a
    // finished one and a running pipeline.
    let job_src = log_flow("job-1", "egret.dbt");
    let job = file_flow(&pool, ws, user, &job_src, Some("dbt")).await;
    let pipe_src = log_flow("pipeline-1", "egret.dbt.pipeline");
    let pipe = file_flow(&pool, ws, user, &pipe_src, Some("release")).await;
    let dbt_running = run(&pool, ws, Some(job), &job_src).await;
    run(&pool, ws, None, &log_flow("job-gone", "egret.dbt")).await;
    run(&pool, ws, Some(pipe), &pipe_src).await;
    let dbt_done = run(&pool, ws, Some(job), &job_src).await;
    egret_workflow::worker::kill_execution(&pool, ws, dbt_done, true)
        .await
        .expect("end a hidden run");

    // User flows: live, trashed, a parent with a loop and a subflow, a run
    // whose flow is gone, a run in a look-alike namespace, and flow-triggered
    // runs whose source is a user run and a hidden run.
    let user_src = log_flow("mine", "t");
    let mine = file_flow(&pool, ws, user, &user_src, None).await;
    let trashed = file_flow(&pool, ws, user, &log_flow("trashed", "t"), None).await;
    sqlx::query("UPDATE workflow.flows SET deleted_at = now() WHERE id = $1")
        .bind(trashed)
        .execute(&pool)
        .await
        .unwrap();
    let running = run(&pool, ws, Some(mine), &user_src).await;
    run(&pool, ws, None, &log_flow("orphan", "t")).await;
    run(&pool, ws, None, &log_flow("lookalike", "egret.dbtx")).await;
    for source in [running, dbt_running] {
        let triggered = run(&pool, ws, Some(mine), &user_src).await;
        sqlx::query("UPDATE workflow.executions SET trigger_execution_id = $2 WHERE id = $1")
            .bind(triggered)
            .bind(source)
            .execute(&pool)
            .await
            .expect("a flow-triggered run");
    }
    let mut kept = Vec::new();
    for table in TABLES {
        let hidden = rows(&pool, table, true).await;
        assert!(!hidden.is_empty(), "the fixture has hidden {table}");
        assert!(
            rows(&pool, table, false).await.len() > hidden.len(),
            "the fixture has user {table}"
        );
        kept.push((table, hidden));
    }

    let m = MIGRATOR
        .migrations
        .iter()
        .find(|m| m.version == VERSION)
        .expect("0326 migration");
    sqlx::raw_sql(m.sql.clone())
        .execute(&pool)
        .await
        .expect("apply 0326");

    for (table, hidden) in kept {
        assert_eq!(rows(&pool, table, false).await, hidden, "{table}");
    }
    // Nothing of a user's flow is left for a worker.
    let hidden: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM workflow.executions")
        .fetch_all(&pool)
        .await
        .unwrap();
    let claimed = egret_workflow::worker::claim(&pool, 100)
        .await
        .expect("claim");
    assert!(!claimed.is_empty(), "the hidden runs are still offered");
    assert!(claimed.iter().all(|c| hidden.contains(&c.execution_id)));

    pool.close().await;
}
