//! Migration `0330_dbt_project_host_identity.sql` on a database that already holds data: every
//! project with a connection or pull requests learns the API host they belong to.

use std::str::FromStr;

use egret_metastore::MIGRATOR;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

const DB_NAME: &str = "egret_test_migration_0330";
const VERSION: i64 = 330;

async fn db_before_0330() -> Option<sqlx::PgPool> {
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
async fn upgrade_fills_the_api_host_from_the_connection_or_the_pull_requests() {
    let Some(pool) = db_before_0330().await else {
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
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ('e', 'trino', '127.0.0.1', 1, $1) RETURNING id",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    let sealed: Uuid = sqlx::query_scalar(
        "INSERT INTO secrets (kind) VALUES ('t') \
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let token: Uuid = sqlx::query_scalar(
        "INSERT INTO workspace_secrets (workspace_id, name, secret_ref) \
         VALUES ($1, 'gh', $2) RETURNING id",
    )
    .bind(ws)
    .bind(sealed)
    .fetch_one(&pool)
    .await
    .unwrap();

    // (connection's base URL, or none; pull request address, or none; API host expected)
    type Case = (
        Option<Option<&'static str>>,
        Option<&'static str>,
        Option<&'static str>,
    );
    let cases: [Case; 8] = [
        (Some(None), None, Some("api.github.com")),
        (
            Some(Some("https://GHE.example.test./api/v3")),
            None,
            Some("ghe.example.test"),
        ),
        (
            Some(Some("https://ghe.example.test.:8443/api/v3")),
            None,
            Some("ghe.example.test:8443"),
        ),
        // The connection says more than the pull request's address.
        (
            Some(Some("https://api.ghe.example.test")),
            Some("https://github.com/a/b/pull/1"),
            Some("api.ghe.example.test"),
        ),
        (
            None,
            Some("https://github.com/a/b/pull/1"),
            Some("api.github.com"),
        ),
        (
            None,
            Some("https://acme.ghe.com/a/b/pull/1"),
            Some("api.acme.ghe.com"),
        ),
        (
            None,
            Some("https://ghe.example.test/a/b/pull/1"),
            Some("ghe.example.test"),
        ),
        (None, None, None),
    ];
    let mut projects = Vec::new();
    for (k, (connection, pr, _)) in cases.iter().enumerate() {
        let project: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
             VALUES ($1, $2, 'https://github.com/a/b.git', $3, 'dev') RETURNING id",
        )
        .bind(ws)
        .bind(format!("p{k}"))
        .bind(engine)
        .fetch_one(&pool)
        .await
        .unwrap();
        if let Some(api) = connection {
            sqlx::query(
                "INSERT INTO dbt.git_hosts (project_id, kind, api_base_url, token_secret_id) \
                 VALUES ($1, 'github', $2, $3)",
            )
            .bind(project)
            .bind(api)
            .bind(token)
            .execute(&pool)
            .await
            .unwrap();
        }
        if let Some(url) = pr {
            sqlx::query(
                "INSERT INTO dbt.change_requests (project_id, number, title, head_branch, \
                   base_branch, head_sha, host_url, author_login) \
                 VALUES ($1, 1, 't', 'f', 'main', $2, $3, 'a')",
            )
            .bind(project)
            .bind("a".repeat(40))
            .bind(url)
            .execute(&pool)
            .await
            .unwrap();
        }
        projects.push(project);
    }

    let migration = MIGRATOR
        .migrations
        .iter()
        .find(|m| m.version == VERSION)
        .expect("0330 migration");
    sqlx::raw_sql(migration.sql.clone())
        .execute(&pool)
        .await
        .expect("0330 applies to the existing database");

    for (k, (project, (_, _, expected))) in projects.iter().zip(cases).enumerate() {
        let (host, id): (Option<String>, Option<i64>) =
            sqlx::query_as("SELECT pr_api_host, host_repo_id FROM dbt.projects WHERE id = $1")
                .bind(project)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(host.as_deref(), expected, "case {k}");
        assert_eq!(id, None, "case {k}");
    }
    drop_db().await;
}
