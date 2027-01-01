//! Migration `0327_dbt_release_contents.sql`: what a release contains and which pull request
//! reverts which.

use egret_metastore::MIGRATOR;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use uuid::Uuid;

const VERSION: i64 = 327;

async fn database() -> (egret_test_db::TestDatabase, PgPool) {
    let db = egret_test_db::fresh()
        .await
        .expect("a database is required");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(db.url())
        .await
        .expect("connect");
    (db, pool)
}

async fn apply(pool: &PgPool, pick: impl Fn(i64) -> bool) {
    for m in MIGRATOR.migrations.iter().filter(|m| pick(m.version)) {
        sqlx::raw_sql(m.sql.clone())
            .execute(pool)
            .await
            .unwrap_or_else(|e| panic!("migration {} failed to apply: {e}", m.version));
    }
}

async fn one(pool: &PgPool, sql: &str, binds: &[Uuid]) -> Uuid {
    let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()));
    for b in binds {
        q = q.bind(*b);
    }
    q.fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

struct Project {
    id: Uuid,
    release: Uuid,
    cr: [Uuid; 2],
}

async fn project(pool: &PgPool) -> Project {
    let tag = Uuid::new_v4().simple().to_string();
    let ws = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, 'W')")
        .bind(ws)
        .bind(format!("s-{tag}"))
        .execute(pool)
        .await
        .expect("workspace");
    let db = one(
        pool,
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ('db-' || gen_random_uuid(), 'trino', '127.0.0.1', 1, $1) RETURNING id",
        &[ws],
    )
    .await;
    let id = one(
        pool,
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         VALUES ($1, 'p', 'https://example.test/r.git', $2, 'dev') RETURNING id",
        &[ws, db],
    )
    .await;
    let release = one(
        pool,
        "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
         VALUES ($1, 1, repeat('a', 40), '1.10', 'manual') RETURNING id",
        &[id],
    )
    .await;
    let mut cr = [Uuid::nil(); 2];
    for (i, slot) in cr.iter_mut().enumerate() {
        let sql = format!(
            "INSERT INTO dbt.change_requests \
               (project_id, number, title, head_branch, base_branch, head_sha, host_url, author_login) \
             VALUES ($1, {n}, 'PR', 'b{n}', 'main', repeat('b', 40), 'u', 'a') RETURNING id",
            n = i + 1
        );
        *slot = one(pool, &sql, &[id]).await;
    }
    Project { id, release, cr }
}

async fn contents_rows(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM dbt.release_contents), \
                (SELECT count(*) FROM dbt.change_request_reverts)",
    )
    .fetch_one(pool)
    .await
    .expect("counts")
}

#[tokio::test]
async fn applies_on_a_filled_database_and_fills_nothing() {
    let (_db, pool) = database().await;
    // `fresh` may hand out an already migrated database: start from nothing.
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS dbt.release_contents, dbt.change_request_reverts, dbt.revert_reads",
    )
    .execute(&pool)
    .await
    .unwrap();
    project(&pool).await;
    apply(&pool, |v| v == VERSION).await;
    assert_eq!(contents_rows(&pool).await, (0, 0));
}

#[tokio::test]
async fn every_check_refuses_its_wrong_row() {
    let (_db, pool) = database().await;
    let p = project(&pool).await;
    // (change_requests, state, reason, tries, next_at, claim_token, lease_until, computed_at)
    let wrong = [
        ("NULL, 'gone', NULL, 0, NULL, NULL, NULL, NULL", "state"),
        (
            "NULL, 'failed', 'other', 0, NULL, NULL, NULL, NULL",
            "reason",
        ),
        ("NULL, 'due', NULL, 6, now(), NULL, NULL, NULL", "tries"),
        (
            "NULL, 'due', NULL, 0, now(), gen_random_uuid(), NULL, NULL",
            "claim without lease",
        ),
        (
            "NULL, 'due', NULL, 0, now(), NULL, now(), NULL",
            "lease without claim",
        ),
        (
            "'{}', 'due', NULL, 0, now(), NULL, NULL, NULL",
            "set without time",
        ),
        (
            "NULL, 'due', NULL, 0, now(), NULL, NULL, now()",
            "time without set",
        ),
        (
            "NULL, 'ready', NULL, 0, NULL, NULL, NULL, NULL",
            "ready without set",
        ),
        (
            "NULL, 'failed', NULL, 0, NULL, NULL, NULL, NULL",
            "failed without reason",
        ),
        (
            "'{}', 'ready', 'unreachable', 0, NULL, NULL, NULL, now()",
            "reason without failed",
        ),
        (
            "NULL, 'due', NULL, 0, NULL, NULL, NULL, NULL",
            "due without time",
        ),
    ];
    for (row, what) in wrong {
        let sql = format!(
            "INSERT INTO dbt.release_contents (release_id, project_id, change_requests, state, \
               reason, tries, next_at, claim_token, lease_until, computed_at) \
             VALUES ($1, $2, {row})"
        );
        let err = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(p.release)
            .bind(p.id)
            .execute(&pool)
            .await
            .expect_err(what);
        let code = err.as_database_error().and_then(|d| d.code());
        assert_eq!(code.as_deref(), Some("23514"), "{what}: {err}");
    }
    let err = sqlx::query(
        "INSERT INTO dbt.change_request_reverts (change_request_id, reverts_id, project_id) \
         VALUES ($1, $1, $2)",
    )
    .bind(p.cr[0])
    .bind(p.id)
    .execute(&pool)
    .await;
    assert!(err.is_err(), "a pull request cannot revert itself");
}

#[tokio::test]
async fn keys_keep_projects_apart_and_delete_with_them() {
    let (_db, pool) = database().await;
    let (a, b) = (project(&pool).await, project(&pool).await);
    let revert = |by: Uuid, of: Uuid, project: Uuid| {
        sqlx::query(
            "INSERT INTO dbt.change_request_reverts (change_request_id, reverts_id, project_id) \
             VALUES ($1, $2, $3)",
        )
        .bind(by)
        .bind(of)
        .bind(project)
    };
    assert!(revert(a.cr[1], b.cr[0], a.id).execute(&pool).await.is_err());
    assert!(revert(b.cr[0], a.cr[0], a.id).execute(&pool).await.is_err());
    revert(a.cr[1], a.cr[0], a.id).execute(&pool).await.unwrap();
    let row = "INSERT INTO dbt.release_contents (release_id, project_id, state, next_at) \
               VALUES ($1, $2, 'due', now())";
    assert!(
        sqlx::query(row)
            .bind(a.release)
            .bind(b.id)
            .execute(&pool)
            .await
            .is_err(),
        "a release of another project"
    );
    sqlx::query(row)
        .bind(a.release)
        .bind(a.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(contents_rows(&pool).await, (1, 1));
    sqlx::query("DELETE FROM dbt.projects WHERE id = $1")
        .bind(a.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(contents_rows(&pool).await, (0, 0));
}

/// The pull requests already there whose description may name a revert are queued to be read.
#[tokio::test]
async fn open_and_merged_descriptions_are_queued() {
    let (_db, pool) = database().await;
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS dbt.release_contents, dbt.change_request_reverts, dbt.revert_reads",
    )
    .execute(&pool)
    .await
    .unwrap();
    let p = project(&pool).await;
    for (cr, status, text) in [
        (p.cr[0], "merged", "REVERTS #1"),
        (p.cr[1], "closed", "Reverts #1"),
    ] {
        sqlx::query("UPDATE dbt.change_requests SET status = $2, description = $3 WHERE id = $1")
            .bind(cr)
            .bind(status)
            .bind(text)
            .execute(&pool)
            .await
            .unwrap();
    }
    apply(&pool, |v| v == VERSION).await;
    let queued: Vec<Uuid> = sqlx::query_scalar("SELECT change_request_id FROM dbt.revert_reads")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(queued, [p.cr[0]]);
}
