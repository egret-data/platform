//! Migration `0329_end_workflow_grants.sql` (Airflow A2 Task 8): the permissions, object grants,
//! folders, bookmarks, tags and switches of the removed user workflows go. Those of every other
//! kind stay, and so do `workflow:use_secrets` and the script step's switch.
//!
//! DB-gated; self-skips only under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS.

use std::str::FromStr;

use egret_metastore::{Db, MIGRATOR};
use sqlx::{ConnectOptions, Connection, PgPool};
use uuid::Uuid;

mod common;

const VERSION: i64 = 329;
const DB_NAME: &str = "egret_test_migration_0329";

async fn db_before() -> Option<PgPool> {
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

async fn strings(pool: &PgPool, sql: &'static str) -> Vec<String> {
    sqlx::query_scalar(sql).fetch_all(pool).await.expect(sql)
}

const PERMISSIONS: &str = "SELECT permission FROM role_permissions WHERE role_id IN \
     (SELECT id FROM roles WHERE name = 't_0329') ORDER BY 1";
const GRANTS: &str = "SELECT object_type FROM access_grants WHERE scope_type = 'object' ORDER BY 1";
const MIRROR: &str =
    "SELECT object_type FROM perm.cedar_grants WHERE scope_type = 'object' ORDER BY 1";
const FOLDERS: &str = "SELECT entity_type FROM analytics.folders ORDER BY 1";
const BOOKMARKS: &str = "SELECT entity_type FROM analytics.bookmarks ORDER BY 1";
const TAGS: &str = "SELECT object_type FROM tag_assignments ORDER BY 1";
const SWITCHES: &str = "SELECT feature FROM workspace_features ORDER BY 1";

#[tokio::test]
async fn only_workflow_grants_go() {
    let Some(pool) = db_before().await else {
        return;
    };
    let db = Db { pool: pool.clone() };
    let (ws, user) = common::seed_workspace(&db).await;

    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', 't_0329', 't') \
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for p in [
        "workflow:read",
        "workflow:manage",
        "workflow:use_secrets",
        "dashboard:read",
        "secret:use",
    ] {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(p)
            .execute(&pool)
            .await
            .unwrap();
    }
    for kind in ["workflow", "dashboard"] {
        sqlx::query(
            "INSERT INTO access_grants \
               (principal_type, principal_id, role_id, scope_type, scope_id, object_type) \
             VALUES ('user', $1, $2, 'object', gen_random_uuid(), $3)",
        )
        .bind(user.0)
        .bind(role)
        .bind(kind)
        .execute(&pool)
        .await
        .unwrap();
    }
    let tag: Uuid =
        sqlx::query_scalar("INSERT INTO tags (key, name) VALUES ('t0329', 't') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    for kind in ["workflow", "chart"] {
        sqlx::query(
            "INSERT INTO tag_assignments (tag_id, object_type, object_id) \
             VALUES ($1, $2, gen_random_uuid())",
        )
        .bind(tag)
        .bind(kind)
        .execute(&pool)
        .await
        .unwrap();
    }
    for kind in ["flow", "dashboard"] {
        sqlx::query(
            "INSERT INTO analytics.folders (workspace_id, entity_type, name) VALUES ($1, $2, 'f')",
        )
        .bind(ws)
        .bind(kind)
        .execute(&pool)
        .await
        .unwrap();
    }
    for kind in ["flow", "workflow", "chart"] {
        sqlx::query(
            "INSERT INTO analytics.bookmarks (user_id, entity_type, entity_id) \
             VALUES ($1, $2, gen_random_uuid())",
        )
        .bind(user.0)
        .bind(kind)
        .execute(&pool)
        .await
        .unwrap();
    }
    for feature in [
        "workflows",
        "workflow_kestra_plugins",
        "workflow_containers",
    ] {
        sqlx::query(
            "INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1, $2, true)",
        )
        .bind(ws)
        .bind(feature)
        .execute(&pool)
        .await
        .unwrap();
    }

    let migration = MIGRATOR
        .migrations
        .iter()
        .find(|m| m.version == VERSION)
        .expect("migration 0329");
    sqlx::raw_sql(migration.sql.clone())
        .execute(&pool)
        .await
        .expect("apply 0329");

    assert_eq!(
        strings(&pool, PERMISSIONS).await,
        ["dashboard:read", "secret:use", "workflow:use_secrets"]
    );
    assert_eq!(strings(&pool, GRANTS).await, ["dashboard"]);
    assert_eq!(strings(&pool, MIRROR).await, ["dashboard"]);
    assert_eq!(strings(&pool, FOLDERS).await, ["dashboard"]);
    assert_eq!(strings(&pool, BOOKMARKS).await, ["chart"]);
    assert_eq!(strings(&pool, TAGS).await, ["chart"]);
    assert_eq!(
        strings(&pool, SWITCHES).await,
        ["dbt", "workflow_containers"]
    );
    // The standard roles: `ws_admin` keeps the secret permission of script steps.
    assert_eq!(
        strings(
            &pool,
            "SELECT DISTINCT r.name || ' ' || p.permission FROM role_permissions p \
             JOIN roles r ON r.id = p.role_id \
             WHERE r.name <> 't_0329' AND p.permission LIKE 'workflow:%' ORDER BY 1",
        )
        .await,
        ["ws_admin workflow:use_secrets"]
    );
}
