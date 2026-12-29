//! Migration `0321_dbt_redeploy_schedule.sql` on a database that already holds data: the
//! upgrade adds the one schedule table without touching existing rows.

use std::str::FromStr;

use egret_metastore::MIGRATOR;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

const DB_NAME: &str = "egret_test_migration_0321";
const VERSION: i64 = 321;

async fn db_before_0321() -> Option<sqlx::PgPool> {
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
async fn upgrade_adds_the_schedule_table_and_keeps_existing_rows() {
    let Some(pool) = db_before_0321().await else {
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
    let migration = MIGRATOR
        .migrations
        .iter()
        .find(|m| m.version == VERSION)
        .expect("0321 migration");
    sqlx::raw_sql(migration.sql.clone())
        .execute(&pool)
        .await
        .expect("0321 applies to the existing database");
    let table: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('dbt.redeploy_schedules')::text")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(table.as_deref(), Some("dbt.redeploy_schedules"));
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM workspaces WHERE id = $1")
        .bind(ws)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 1);
    drop_db().await;
}
