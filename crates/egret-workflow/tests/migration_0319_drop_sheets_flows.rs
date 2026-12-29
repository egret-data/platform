//! Migration `0319_drop_sheets_flows.sql` on a database that already has Sheets flows,
//! executions and scheduled policies (Airflow A1 Task 7). It ends unfinished `egret.sheets`
//! executions as KILLED, deletes the hidden flows and their triggers, leaves dbt/release flows
//! and finished executions, and narrows `flows_managed_by_check` back to ('dbt', 'release').
//!
//! DB-gated; self-skips only under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS.

use std::str::FromStr;

use chrono::{DateTime, SubsecRound, Utc};
use egret_metastore::MIGRATOR;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

const VERSION: i64 = 319;
const DB_NAME: &str = "egret_test_migration_0319";

async fn db_before_0319() -> Option<sqlx::PgPool> {
    let dsn = egret_test_db::url().await?;
    let base = sqlx::postgres::PgConnectOptions::from_str(&dsn).expect("parse DATABASE_URL");
    let mut admin = base.clone().connect().await.expect("connect");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = '{DB_NAME}' AND pid <> pg_backend_pid()"
    )))
    .execute(&mut admin)
    .await
    .ok();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {DB_NAME}"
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
        .max_connections(2)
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

async fn drop_db() {
    if let Some(dsn) = egret_test_db::url().await {
        if let Ok(base) = sqlx::postgres::PgConnectOptions::from_str(&dsn) {
            if let Ok(mut admin) = base.connect().await {
                let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP DATABASE IF EXISTS {DB_NAME} WITH (FORCE)"
                )))
                .execute(&mut admin)
                .await;
                let _ = admin.close().await;
            }
        }
    }
}

#[tokio::test]
async fn upgrade_leaves_one_row_per_schedule_and_no_flow() {
    let Some(pool) = db_before_0319().await else {
        return;
    };
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status, password_hash) \
         VALUES ($1, 't', 'local', 'active', 'x') RETURNING id",
    )
    .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let ws = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 't', $3)")
        .bind(ws)
        .bind(ws.to_string())
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();

    let insert_flow = |managed: &'static str, namespace: &'static str, flow_id: String| {
        let pool = pool.clone();
        async move {
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO workflow.flows \
                    (workspace_id, namespace, flow_id, source, plan, managed_by, created_by) \
                 VALUES ($1, $2, $3, 'id: x', '{}'::jsonb, $4, $5) RETURNING id",
            )
            .bind(ws)
            .bind(namespace)
            .bind(flow_id)
            .bind(managed)
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap();
            id
        }
    };
    let sheets1 = insert_flow(
        "sheets",
        "egret.sheets",
        format!("refresh-{}", Uuid::new_v4()),
    )
    .await;
    let sheets2 = insert_flow(
        "sheets",
        "egret.sheets",
        format!("refresh-{}", Uuid::new_v4()),
    )
    .await;
    let dbt = insert_flow("dbt", "egret.dbt", "job-1".into()).await;
    let release = insert_flow("release", "egret.dbt.pipeline", "pipeline-1".into()).await;
    for flow in [sheets1, sheets2] {
        sqlx::query(
            "INSERT INTO workflow.triggers \
                (flow_id, trigger_id, workspace_id, spec_key, disabled) \
             VALUES ($1, 'schedule', $2, 'cron', false)",
        )
        .bind(flow)
        .bind(ws)
        .execute(&pool)
        .await
        .unwrap();
    }

    let started = (Utc::now() - chrono::Duration::hours(1)).trunc_subsecs(6);
    let ended = (Utc::now() - chrono::Duration::minutes(30)).trunc_subsecs(6);
    let running: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.executions \
            (workspace_id, flow_id, namespace, flow_key, source, state, history, started_at) \
         VALUES ($1, $2, 'egret.sheets', 'refresh-1', 'id: x', 'RUNNING', \
                 '[\"CREATED\",\"RUNNING\"]'::jsonb, $3) RETURNING id",
    )
    .bind(ws)
    .bind(sheets1)
    .bind(started)
    .fetch_one(&pool)
    .await
    .unwrap();
    let finished: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.executions \
            (workspace_id, flow_id, namespace, flow_key, source, state, history, \
             started_at, ended_at) \
         VALUES ($1, $2, 'egret.sheets', 'refresh-2', 'id: x', 'SUCCESS', \
                 '[\"CREATED\",\"RUNNING\",\"SUCCESS\"]'::jsonb, $3, $4) RETURNING id",
    )
    .bind(ws)
    .bind(sheets2)
    .bind(started)
    .bind(ended)
    .fetch_one(&pool)
    .await
    .unwrap();

    for _ in 0..2 {
        let wb = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(wb)
        .bind(ws)
        .bind(format!("wb {wb}"))
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sheets.refresh_policies \
                (workbook_id, mode, schedule, enabled, updated_by) \
             VALUES ($1, 'scheduled', '{}'::jsonb, true, $2)",
        )
        .bind(wb)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    }

    let m = MIGRATOR
        .migrations
        .iter()
        .find(|m| m.version == VERSION)
        .expect("0319 migration");
    sqlx::raw_sql(m.sql.clone())
        .execute(&pool)
        .await
        .expect("apply 0319");

    let sheets_flows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workflow.flows WHERE managed_by = 'sheets'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sheets_flows, 0, "no Sheets flow survives");
    let triggers: i64 = sqlx::query_scalar("SELECT count(*) FROM workflow.triggers")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(triggers, 0, "their triggers went with them");
    let kept: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT flow_id, managed_by FROM workflow.flows ORDER BY flow_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        kept,
        vec![
            ("job-1".to_string(), Some("dbt".to_string())),
            ("pipeline-1".to_string(), Some("release".to_string())),
        ]
    );
    assert!(kept.iter().all(|(_, m)| m.is_some()));
    let _ = (dbt, release);

    type ExecutionT = (
        String,
        Vec<String>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<Uuid>,
    );
    let (state, hist, started_at, ended_at, flow_id): ExecutionT = sqlx::query_as(
        "SELECT state, array(SELECT jsonb_array_elements_text(history)), started_at, \
                ended_at, flow_id FROM workflow.executions WHERE id = $1",
    )
    .bind(running)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, "KILLED");
    assert_eq!(hist.last().map(String::as_str), Some("KILLED"));
    assert_eq!(started_at, Some(started), "the start is kept");
    assert!(ended_at.is_some(), "the end is written");
    assert!(
        flow_id.is_none(),
        "the deleted flow is cleared from history"
    );

    let (state, hist, ended_at): (String, Vec<String>, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT state, array(SELECT jsonb_array_elements_text(history)), ended_at \
           FROM workflow.executions WHERE id = $1",
    )
    .bind(finished)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, "SUCCESS");
    assert_eq!(hist, vec!["CREATED", "RUNNING", "SUCCESS"]);
    assert_eq!(ended_at, Some(ended), "the finished execution is unchanged");

    let policies: i64 = sqlx::query_scalar("SELECT count(*) FROM sheets.refresh_policies")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(policies, 2, "both scheduled policies are kept");

    let refused = sqlx::query(
        "INSERT INTO workflow.flows \
            (workspace_id, namespace, flow_id, source, plan, managed_by, created_by) \
         VALUES ($1, 'egret.sheets', 'refresh-x', 'x', '{}'::jsonb, 'sheets', $2)",
    )
    .bind(ws)
    .bind(user)
    .execute(&pool)
    .await;
    assert!(refused.is_err(), "managed_by = 'sheets' is refused");
    drop(pool);
    drop_db().await;
}
