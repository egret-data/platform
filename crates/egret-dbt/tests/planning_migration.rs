//! Migration `0322_dbt_planning.sql`: the nine `dbt.plan_*` tables, the merge mark on
//! `dbt.change_requests`, their keys and indexes, and the seeded planning permissions.
//!
//! DB-gated. With no database a test skips only when `EGRET_ALLOW_DB_SKIP` is set and
//! otherwise fails, as every database-gated suite in this workspace does.

use std::str::FromStr;

use egret_metastore::{Db, MIGRATOR};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgPool};
use uuid::Uuid;

const VERSION: i64 = 322;

const NINE_TABLES: [&str; 9] = [
    "plan_workspaces",
    "plan_milestones",
    "plan_issues",
    "plan_assignees",
    "plan_labels",
    "plan_issue_labels",
    "plan_links",
    "plan_branches",
    "plan_timeline",
];

const INDEXES: [&str; 11] = [
    "dbt_plan_milestones_title",
    "dbt_plan_labels_name",
    "dbt_plan_issues_ws_created",
    "dbt_plan_issues_ws_updated",
    "dbt_plan_issues_parent",
    "dbt_plan_issues_milestone",
    "dbt_plan_assignees_user",
    "dbt_plan_issue_labels_label",
    "dbt_plan_links_cr",
    "dbt_plan_branches_issue",
    "dbt_plan_timeline_issue",
];

/// A private database this test owns. Dropped with `FORCE` when the guard goes, so an
/// aborted test never leaves a database behind.
struct PrivateDb {
    name: String,
    admin_url: String,
    url: String,
}

impl PrivateDb {
    async fn empty() -> Option<Self> {
        let dsn = egret_test_db::url().await?;
        let base = PgConnectOptions::from_str(&dsn).expect("parse DATABASE_URL");
        let name = format!("egret_test_planning_{}", Uuid::new_v4().simple());
        let mut admin = base.connect().await.expect("connect admin");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&mut admin)
            .await
            .expect("create private database");
        admin.close().await.ok();
        let (stem, _) = dsn
            .rsplit_once('/')
            .expect("DATABASE_URL has a database name");
        Some(Self {
            admin_url: format!("{stem}/postgres"),
            url: format!("{stem}/{name}"),
            name,
        })
    }

    /// Every migration strictly before 0322 applied, and no 0322.
    async fn at_0321() -> Option<(Self, PgPool)> {
        let pd = Self::empty().await?;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(&pd.url)
            .await
            .expect("connect private database");
        for m in MIGRATOR.migrations.iter().filter(|m| m.version < VERSION) {
            sqlx::raw_sql(m.sql.clone())
                .execute(&pool)
                .await
                .unwrap_or_else(|e| panic!("migration {} failed to apply: {e}", m.version));
        }
        Some((pd, pool))
    }
}

impl Drop for PrivateDb {
    fn drop(&mut self) {
        let admin_url = self.admin_url.clone();
        let name = self.name.clone();
        let _ = std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(async {
                    if let Ok(mut admin) = sqlx::PgConnection::connect(&admin_url).await {
                        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#
                        )))
                        .execute(&mut admin)
                        .await;
                    }
                });
            }
        })
        .join();
    }
}

async fn fresh() -> Option<(egret_test_db::TestDatabase, PgPool)> {
    let db = egret_test_db::fresh().await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(db.url())
        .await
        .expect("connect fresh database");
    Some((db, pool))
}

async fn apply_0322(pool: &PgPool) {
    let m = MIGRATOR
        .migrations
        .iter()
        .find(|m| m.version == VERSION)
        .expect("migration 0322 is embedded");
    sqlx::raw_sql(m.sql.clone())
        .execute(pool)
        .await
        .expect("0322 applies to the database");
}

async fn seed_user(pool: &PgPool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status) \
         VALUES ($1, 'U', 'local', 'active') RETURNING id",
    )
    .bind(format!("u-{}@test.local", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .expect("seed user")
}

async fn seed_ws(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, 'W')")
        .bind(id)
        .bind(format!("s-{}", id.simple()))
        .execute(pool)
        .await
        .expect("seed workspace");
    id
}

async fn seed_project(pool: &PgPool, ws: Uuid) -> Uuid {
    let db: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1, 'trino', '127.0.0.1', 1, $2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(pool)
    .await
    .expect("seed database");
    sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         VALUES ($1, $2, 'https://example.test/r.git', $3, 'dev') RETURNING id",
    )
    .bind(ws)
    .bind(format!("p-{}", Uuid::new_v4().simple()))
    .bind(db)
    .fetch_one(pool)
    .await
    .expect("seed project")
}

async fn seed_cr(pool: &PgPool, project: Uuid, number: i32, status: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.change_requests \
           (project_id, number, title, head_branch, base_branch, head_sha, host_url, author_login, status) \
         VALUES ($1, $2, 'PR', $3, 'main', $4, 'https://example.test/pr', 'author', $5) RETURNING id",
    )
    .bind(project)
    .bind(number)
    .bind(format!("b-{number}-{}", Uuid::new_v4().simple()))
    .bind("a".repeat(40))
    .bind(status)
    .fetch_one(pool)
    .await
    .expect("seed change request")
}

async fn seed_issue(pool: &PgPool, ws: Uuid, number: i32) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(ws)
    .bind(number)
    .bind(format!("Issue {number}"))
    .fetch_one(pool)
    .await
    .expect("seed issue")
}

async fn seed_milestone(pool: &PgPool, ws: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_milestones (workspace_id, title) VALUES ($1, $2) RETURNING id",
    )
    .bind(ws)
    .bind(format!("M-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .expect("seed milestone")
}

async fn seed_label(pool: &PgPool, ws: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, $2) RETURNING id",
    )
    .bind(ws)
    .bind(format!("L-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .expect("seed label")
}

struct World {
    ws: Uuid,
    project: Uuid,
    cr: Uuid,
    issue: Uuid,
    milestone: Uuid,
    label: Uuid,
}

async fn world(pool: &PgPool) -> World {
    let ws = seed_ws(pool).await;
    let project = seed_project(pool, ws).await;
    let cr = seed_cr(pool, project, 1, "open").await;
    let issue = seed_issue(pool, ws, 1).await;
    let milestone = seed_milestone(pool, ws).await;
    let label = seed_label(pool, ws).await;
    World {
        ws,
        project,
        cr,
        issue,
        milestone,
        label,
    }
}

async fn json_rows(pool: &PgPool, sql: &str) -> Vec<Value> {
    sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_all(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

struct Snapshot {
    workspaces: Vec<Value>,
    projects: Vec<Value>,
    change_requests: Vec<Value>,
}

async fn snapshot(pool: &PgPool) -> Snapshot {
    Snapshot {
        workspaces: json_rows(pool, "SELECT to_jsonb(t) FROM workspaces t ORDER BY t.id").await,
        projects: json_rows(pool, "SELECT to_jsonb(t) FROM dbt.projects t ORDER BY t.id").await,
        change_requests: json_rows(
            pool,
            "SELECT to_jsonb(t) - 'plan_merge_pending' - 'merge_claimed_at' \
               FROM dbt.change_requests t ORDER BY t.id",
        )
        .await,
    }
}

async fn plan_perms_of(pool: &PgPool, role: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT rp.permission FROM role_permissions rp JOIN roles r ON r.id = rp.role_id \
         WHERE r.scope = 'workspace' AND r.name = $1 AND rp.permission LIKE 'dbt:plan:%' \
         ORDER BY rp.permission",
    )
    .bind(role)
    .fetch_all(pool)
    .await
    .expect("role plan permissions")
}

/// The seed exactly as the migration carries it, run a second time.
async fn run_seed(pool: &PgPool) {
    let m = MIGRATOR
        .migrations
        .iter()
        .find(|m| m.version == VERSION)
        .expect("migration 0322 is embedded");
    let at = m
        .sql
        .as_str()
        .find("INSERT INTO role_permissions")
        .expect("0322 contains the permission seed");
    sqlx::raw_sql(sqlx::AssertSqlSafe(m.sql.as_str()[at..].to_string()))
        .execute(pool)
        .await
        .expect("seed runs");
}

#[tokio::test]
async fn applies_on_an_empty_database() {
    let Some(pd) = PrivateDb::empty().await else {
        return;
    };
    let db = Db::connect(&pd.url, 4).await.expect("connect empty db");
    db.migrate()
        .await
        .expect("migrations apply to an empty database");

    for table in NINE_TABLES {
        let oid: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)::text")
            .bind(format!("dbt.{table}"))
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert!(oid.is_some(), "table dbt.{table} is missing");
    }
    for index in INDEXES {
        let found: Option<String> = sqlx::query_scalar(
            "SELECT indexname FROM pg_indexes WHERE schemaname = 'dbt' AND indexname = $1",
        )
        .bind(index)
        .fetch_optional(&db.pool)
        .await
        .unwrap();
        assert!(found.is_some(), "index dbt.{index} is missing");
    }
    let mark: Option<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns \
         WHERE table_schema = 'dbt' AND table_name = 'change_requests' \
           AND column_name = 'plan_merge_pending'",
    )
    .fetch_optional(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        mark.as_deref(),
        Some("plan_merge_pending"),
        "dbt.change_requests.plan_merge_pending is missing"
    );
    let claimed_at: Option<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns \
         WHERE table_schema = 'dbt' AND table_name = 'change_requests' \
           AND column_name = 'merge_claimed_at'",
    )
    .fetch_optional(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        claimed_at.as_deref(),
        Some("merge_claimed_at"),
        "dbt.change_requests.merge_claimed_at is missing"
    );
}

#[tokio::test]
async fn applies_on_a_filled_database() {
    let Some((_pd, pool)) = PrivateDb::at_0321().await else {
        return;
    };
    let ws_a = seed_ws(&pool).await;
    let ws_b = seed_ws(&pool).await;
    let p_a = seed_project(&pool, ws_a).await;
    let p_b = seed_project(&pool, ws_b).await;
    seed_cr(&pool, p_a, 1, "open").await;
    let merged = seed_cr(&pool, p_b, 1, "merged").await;
    sqlx::query("UPDATE dbt.change_requests SET merged_at = now(), merged_sha = $1 WHERE id = $2")
        .bind("b".repeat(40))
        .bind(merged)
        .execute(&pool)
        .await
        .unwrap();
    seed_cr(&pool, p_b, 2, "closed").await;

    let before = snapshot(&pool).await;
    assert_eq!(before.workspaces.len(), 2);
    assert_eq!(before.projects.len(), 2);
    assert_eq!(before.change_requests.len(), 3);

    apply_0322(&pool).await;
    let after = snapshot(&pool).await;
    assert_eq!(
        before.workspaces, after.workspaces,
        "workspaces changed during the upgrade"
    );
    assert_eq!(
        before.projects, after.projects,
        "dbt.projects changed during the upgrade"
    );
    assert_eq!(
        before.change_requests, after.change_requests,
        "old change requests changed during the upgrade"
    );
}

#[tokio::test]
async fn change_requests_get_the_mark() {
    let Some((_pd, pool)) = PrivateDb::at_0321().await else {
        return;
    };
    let ws = seed_ws(&pool).await;
    let project = seed_project(&pool, ws).await;
    seed_cr(&pool, project, 1, "open").await;
    let merged = seed_cr(&pool, project, 2, "merged").await;
    sqlx::query("UPDATE dbt.change_requests SET merged_at = now(), merged_sha = $1 WHERE id = $2")
        .bind("c".repeat(40))
        .bind(merged)
        .execute(&pool)
        .await
        .unwrap();
    seed_cr(&pool, project, 3, "closed").await;

    apply_0322(&pool).await;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.change_requests")
        .fetch_one(&pool)
        .await
        .unwrap();
    let pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.change_requests WHERE plan_merge_pending")
            .fetch_one(&pool)
            .await
            .unwrap();
    let merged_pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.change_requests WHERE status = 'merged' AND plan_merge_pending",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(total, 3);
    assert_eq!(
        pending, 0,
        "plan_merge_pending must be false on every old row"
    );
    assert_eq!(merged_pending, 0, "old merged rows must not be marked");

    let nullable: String = sqlx::query_scalar(
        "SELECT is_nullable FROM information_schema.columns \
         WHERE table_schema = 'dbt' AND table_name = 'change_requests' \
           AND column_name = 'plan_merge_pending'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(nullable, "NO", "plan_merge_pending must be NOT NULL");
    let claimed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.change_requests WHERE merge_claimed_at IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(claimed, 0, "old rows must carry no merge claim time");

    let fresh_id = seed_cr(&pool, project, 4, "open").await;
    let is_false: bool =
        sqlx::query_scalar("SELECT NOT plan_merge_pending FROM dbt.change_requests WHERE id = $1")
            .bind(fresh_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(is_false, "a new row must default to false");
}

#[tokio::test]
async fn roles_are_seeded() {
    let Some((_pd, pool)) = PrivateDb::at_0321().await else {
        return;
    };
    for (name, perms) in [
        ("probe_plan_read", vec!["dbt:read"]),
        ("probe_plan_dev", vec!["dbt:develop"]),
        ("probe_plan_both", vec!["dbt:read", "dbt:develop"]),
    ] {
        sqlx::query(
            "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 'probe')",
        )
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
        for p in perms {
            sqlx::query(
                "INSERT INTO role_permissions (role_id, permission) \
                 SELECT id, $2 FROM roles WHERE scope = 'workspace' AND name = $1",
            )
            .bind(name)
            .bind(p)
            .execute(&pool)
            .await
            .unwrap();
        }
    }

    apply_0322(&pool).await;

    assert_eq!(
        plan_perms_of(&pool, "ws_admin").await,
        vec!["dbt:plan:read", "dbt:plan:write"]
    );
    assert_eq!(
        plan_perms_of(&pool, "ws_editor").await,
        vec!["dbt:plan:read", "dbt:plan:write"]
    );
    assert!(
        plan_perms_of(&pool, "ws_viewer").await.is_empty(),
        "ws_viewer must hold neither plan permission"
    );
    assert_eq!(
        plan_perms_of(&pool, "probe_plan_read").await,
        vec!["dbt:plan:read"]
    );
    assert_eq!(
        plan_perms_of(&pool, "probe_plan_dev").await,
        vec!["dbt:plan:write"]
    );
    assert_eq!(
        plan_perms_of(&pool, "probe_plan_both").await,
        vec!["dbt:plan:read", "dbt:plan:write"]
    );

    let before: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT role_id, permission FROM role_permissions ORDER BY role_id, permission",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    run_seed(&pool).await;
    let after: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT role_id, permission FROM role_permissions ORDER BY role_id, permission",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(before, after, "a second run of the seed adds nothing");
}

#[tokio::test]
async fn closed_and_done_are_one() {
    let Some((_db, pool)) = fresh().await else {
        return;
    };
    let ws = seed_ws(&pool).await;

    let done_without_reason = sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, status, closed_at) \
         VALUES ($1, 1, 't', 'done', now())",
    )
    .bind(ws)
    .execute(&pool)
    .await;
    assert!(
        done_without_reason.is_err(),
        "done without a close reason must be refused"
    );

    let reason_without_done = sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, status, close_reason) \
         VALUES ($1, 2, 't', 'todo', 'completed')",
    )
    .bind(ws)
    .execute(&pool)
    .await;
    assert!(
        reason_without_done.is_err(),
        "a close reason on an open issue must be refused"
    );

    let done_without_closed_at = sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, status, close_reason) \
         VALUES ($1, 3, 't', 'done', 'completed')",
    )
    .bind(ws)
    .execute(&pool)
    .await;
    assert!(
        done_without_closed_at.is_err(),
        "done without closed_at must be refused"
    );

    let closed_at_without_done = sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, status, closed_at) \
         VALUES ($1, 4, 't', 'todo', now())",
    )
    .bind(ws)
    .execute(&pool)
    .await;
    assert!(
        closed_at_without_done.is_err(),
        "closed_at on an open issue must be refused"
    );

    sqlx::query(
        "INSERT INTO dbt.plan_issues \
           (workspace_id, number, title, status, close_reason, closed_at) \
         VALUES ($1, 5, 't', 'done', 'completed', now())",
    )
    .bind(ws)
    .execute(&pool)
    .await
    .expect("a closed issue is accepted");
    sqlx::query("INSERT INTO dbt.plan_issues (workspace_id, number, title) VALUES ($1, 6, 't')")
        .bind(ws)
        .execute(&pool)
        .await
        .expect("an open issue is accepted");
}

#[tokio::test]
async fn bad_parents_are_refused() {
    let Some((_db, pool)) = fresh().await else {
        return;
    };
    let ws_a = seed_ws(&pool).await;
    let ws_b = seed_ws(&pool).await;

    let own = Uuid::new_v4();
    let itself = sqlx::query(
        "INSERT INTO dbt.plan_issues (id, workspace_id, number, title, parent_id) \
         VALUES ($1, $2, 1, 't', $1)",
    )
    .bind(own)
    .bind(ws_a)
    .execute(&pool)
    .await;
    assert!(itself.is_err(), "an issue cannot be its own parent");

    let parent_b = seed_issue(&pool, ws_b, 1).await;
    let other_ws = sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, parent_id) \
         VALUES ($1, 2, 't', $2)",
    )
    .bind(ws_a)
    .bind(parent_b)
    .execute(&pool)
    .await;
    assert!(
        other_ws.is_err(),
        "a parent in another workspace must be refused"
    );

    let parent_a = seed_issue(&pool, ws_a, 3).await;
    let deleted_with_parent = sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, parent_id, deleted_at) \
         VALUES ($1, 4, 't', $2, now())",
    )
    .bind(ws_a)
    .bind(parent_a)
    .execute(&pool)
    .await;
    assert!(
        deleted_with_parent.is_err(),
        "a deleted issue may not keep a parent"
    );

    let child: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, parent_id) \
         VALUES ($1, 5, 't', $2) RETURNING id",
    )
    .bind(ws_a)
    .bind(parent_a)
    .fetch_one(&pool)
    .await
    .expect("a child in the same workspace is accepted");
    let delete_child = sqlx::query("UPDATE dbt.plan_issues SET deleted_at = now() WHERE id = $1")
        .bind(child)
        .execute(&pool)
        .await;
    assert!(
        delete_child.is_err(),
        "deleting an issue that still has a parent must be refused"
    );
}

#[tokio::test]
async fn keys_stop_other_workspaces() {
    let Some((_db, pool)) = fresh().await else {
        return;
    };
    let a = world(&pool).await;
    let b = world(&pool).await;

    // milestone: the composite (milestone_id, workspace_id) key
    let milestone = sqlx::query("UPDATE dbt.plan_issues SET milestone_id = $1 WHERE id = $2")
        .bind(b.milestone)
        .bind(a.issue)
        .execute(&pool)
        .await;
    assert!(
        milestone.is_err(),
        "a milestone from another workspace must be refused"
    );
    sqlx::query("UPDATE dbt.plan_issues SET milestone_id = $1 WHERE id = $2")
        .bind(a.milestone)
        .bind(a.issue)
        .execute(&pool)
        .await
        .expect("a milestone of the same workspace is accepted");

    // assignees: the composite (issue_id, workspace_id) key
    let user = seed_user(&pool).await;
    let assignee = |issue: Uuid, user: Uuid, ws: Uuid| {
        sqlx::query(
            "INSERT INTO dbt.plan_assignees (issue_id, user_id, workspace_id) VALUES ($1, $2, $3)",
        )
        .bind(issue)
        .bind(user)
        .bind(ws)
        .execute(&pool)
    };
    assert!(
        assignee(a.issue, user, b.ws).await.is_err(),
        "an assignment claiming another workspace must be refused"
    );
    assert!(
        assignee(b.issue, user, a.ws).await.is_err(),
        "an assignment of an issue from another workspace must be refused"
    );
    assignee(a.issue, user, a.ws)
        .await
        .expect("an assignment inside one workspace is accepted");

    // timeline: the composite (issue_id, workspace_id) key
    let entry = |issue: Uuid, ws: Uuid| {
        sqlx::query(
            "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, event, data) \
             VALUES ($1, $2, 'event', 'closed', '{}'::jsonb)",
        )
        .bind(issue)
        .bind(ws)
        .execute(&pool)
    };
    assert!(
        entry(a.issue, b.ws).await.is_err(),
        "a timeline entry claiming another workspace must be refused"
    );
    assert!(
        entry(b.issue, a.ws).await.is_err(),
        "a timeline entry of an issue from another workspace must be refused"
    );
    entry(a.issue, a.ws)
        .await
        .expect("a timeline entry inside one workspace is accepted");

    // label
    let label = sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) VALUES ($1, $2, $3)",
    )
    .bind(a.issue)
    .bind(b.label)
    .bind(a.ws)
    .execute(&pool)
    .await;
    assert!(
        label.is_err(),
        "a label from another workspace must be refused"
    );
    let label_wrong_ws = sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) VALUES ($1, $2, $3)",
    )
    .bind(a.issue)
    .bind(a.label)
    .bind(b.ws)
    .execute(&pool)
    .await;
    assert!(
        label_wrong_ws.is_err(),
        "an issue label under another workspace must be refused"
    );
    sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) VALUES ($1, $2, $3)",
    )
    .bind(a.issue)
    .bind(a.label)
    .bind(a.ws)
    .execute(&pool)
    .await
    .expect("a label of the same workspace is accepted");

    // links: issue, dbt project and change request in every wrong mix
    let link = |issue: Uuid, cr: Uuid, project: Uuid, ws: Uuid| {
        sqlx::query(
            "INSERT INTO dbt.plan_links \
               (issue_id, change_request_id, project_id, workspace_id, source) \
             VALUES ($1, $2, $3, $4, 'person')",
        )
        .bind(issue)
        .bind(cr)
        .bind(project)
        .bind(ws)
        .execute(&pool)
    };
    assert!(
        link(a.issue, b.cr, a.project, a.ws).await.is_err(),
        "a change request of another workspace must be refused"
    );
    assert!(
        link(a.issue, b.cr, b.project, a.ws).await.is_err(),
        "a project of another workspace must be refused"
    );
    assert!(
        link(b.issue, a.cr, a.project, a.ws).await.is_err(),
        "an issue of another workspace must be refused"
    );
    assert!(
        link(b.issue, b.cr, b.project, a.ws).await.is_err(),
        "a link claiming another workspace must be refused"
    );
    assert!(
        link(a.issue, a.cr, b.project, a.ws).await.is_err(),
        "a change request of another project must be refused"
    );
    link(a.issue, a.cr, a.project, a.ws)
        .await
        .expect("a link inside one workspace is accepted");

    // branches
    let branch = |name: &str, issue: Uuid, project: Uuid, ws: Uuid| {
        sqlx::query(
            "INSERT INTO dbt.plan_branches (project_id, workspace_id, name, issue_id) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(project)
        .bind(ws)
        .bind(name.to_string())
        .bind(issue)
        .execute(&pool)
    };
    assert!(
        branch("b1", a.issue, b.project, a.ws).await.is_err(),
        "a branch on a project of another workspace must be refused"
    );
    assert!(
        branch("b2", b.issue, a.project, a.ws).await.is_err(),
        "a branch on an issue of another workspace must be refused"
    );
    assert!(
        branch("b3", b.issue, b.project, a.ws).await.is_err(),
        "a branch claiming another workspace must be refused"
    );
    branch("b4", a.issue, a.project, a.ws)
        .await
        .expect("a branch inside one workspace is accepted");
}

#[tokio::test]
async fn deletes_cascade_or_detach() {
    let Some((_db, pool)) = fresh().await else {
        return;
    };
    let user = seed_user(&pool).await;
    let ws = seed_ws(&pool).await;
    let project = seed_project(&pool, ws).await;
    let cr = seed_cr(&pool, project, 1, "open").await;
    let milestone = seed_milestone(&pool, ws).await;
    let issue = seed_issue(&pool, ws, 1).await;
    sqlx::query("UPDATE dbt.plan_issues SET milestone_id = $1, created_by = $2 WHERE id = $3")
        .bind(milestone)
        .bind(user)
        .bind(issue)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_links \
           (issue_id, change_request_id, project_id, workspace_id, source, created_by) \
         VALUES ($1, $2, $3, $4, 'person', $5)",
    )
    .bind(issue)
    .bind(cr)
    .bind(project)
    .bind(ws)
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_branches (project_id, workspace_id, name, issue_id, created_by) \
         VALUES ($1, $2, 'branch-1', $3, $4)",
    )
    .bind(project)
    .bind(ws)
    .bind(issue)
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_assignees (issue_id, user_id, workspace_id) VALUES ($1, $2, $3)",
    )
    .bind(issue)
    .bind(user)
    .bind(ws)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, actor, event, data) \
         VALUES ($1, $2, 'event', $3, 'closed', '{}'::jsonb)",
    )
    .bind(issue)
    .bind(ws)
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();

    // Milestone deleted: the issue stays with its workspace and no milestone.
    sqlx::query("DELETE FROM dbt.plan_milestones WHERE id = $1")
        .bind(milestone)
        .execute(&pool)
        .await
        .unwrap();
    let (still_ws, milestone_now): (Uuid, Option<Uuid>) =
        sqlx::query_as("SELECT workspace_id, milestone_id FROM dbt.plan_issues WHERE id = $1")
            .bind(issue)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(still_ws, ws);
    assert_eq!(
        milestone_now, None,
        "deleting a milestone detaches its issues"
    );

    // dbt project deleted: links and branches go, the issue stays.
    sqlx::query("DELETE FROM dbt.projects WHERE id = $1")
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.plan_links WHERE issue_id = $1")
        .bind(issue)
        .fetch_one(&pool)
        .await
        .unwrap();
    let branches: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.plan_branches WHERE issue_id = $1")
            .bind(issue)
            .fetch_one(&pool)
            .await
            .unwrap();
    let issue_left: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.plan_issues WHERE id = $1")
        .bind(issue)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(links, 0, "deleting the dbt project removes its links");
    assert_eq!(branches, 0, "deleting the dbt project removes its branches");
    assert_eq!(
        issue_left, 1,
        "the issue stays when its dbt project is deleted"
    );

    // User deleted: author null, assignment gone, timeline actor null.
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    let author: Option<Uuid> =
        sqlx::query_scalar("SELECT created_by FROM dbt.plan_issues WHERE id = $1")
            .bind(issue)
            .fetch_one(&pool)
            .await
            .unwrap();
    let assignments: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.plan_assignees WHERE issue_id = $1")
            .bind(issue)
            .fetch_one(&pool)
            .await
            .unwrap();
    let actor: Option<Uuid> =
        sqlx::query_scalar("SELECT actor FROM dbt.plan_timeline WHERE issue_id = $1")
            .bind(issue)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(author, None, "a deleted user is detached as author");
    assert_eq!(assignments, 0, "a deleted user loses their assignments");
    assert_eq!(actor, None, "a deleted user is detached from the timeline");

    // Workspace deleted: nothing of it is left in any of the nine tables.
    let w = world(&pool).await;
    let other_user = seed_user(&pool).await;
    sqlx::query("INSERT INTO dbt.plan_workspaces (workspace_id, last_number) VALUES ($1, 1)")
        .bind(w.ws)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO dbt.plan_issues (workspace_id, number, title, created_by) VALUES ($1, 2, 'x', $2)")
        .bind(w.ws)
        .bind(other_user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_assignees (issue_id, user_id, workspace_id) VALUES ($1, $2, $3)",
    )
    .bind(w.issue)
    .bind(other_user)
    .bind(w.ws)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) VALUES ($1, $2, $3)",
    )
    .bind(w.issue)
    .bind(w.label)
    .bind(w.ws)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_links \
           (issue_id, change_request_id, project_id, workspace_id, source) \
         VALUES ($1, $2, $3, $4, 'person')",
    )
    .bind(w.issue)
    .bind(w.cr)
    .bind(w.project)
    .bind(w.ws)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_branches (project_id, workspace_id, name, issue_id) \
         VALUES ($1, $2, 'wb', $3)",
    )
    .bind(w.project)
    .bind(w.ws)
    .bind(w.issue)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, event, data) \
         VALUES ($1, $2, 'event', 'closed', '{}'::jsonb)",
    )
    .bind(w.issue)
    .bind(w.ws)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(w.ws)
        .execute(&pool)
        .await
        .unwrap();

    let left: (i64, i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT \
           (SELECT count(*) FROM dbt.plan_workspaces WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_milestones WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_assignees WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_labels WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_issue_labels WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_links WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_branches WHERE workspace_id = $1), \
           (SELECT count(*) FROM dbt.plan_timeline WHERE workspace_id = $1)",
    )
    .bind(w.ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        left,
        (0, 0, 0, 0, 0, 0, 0, 0, 0),
        "deleting a workspace leaves planning rows behind"
    );
}

#[tokio::test]
async fn texts_have_limits() {
    let Some((_db, pool)) = fresh().await else {
        return;
    };
    let ws = seed_ws(&pool).await;
    let issue = seed_issue(&pool, ws, 1).await;

    // title: 1..=200 characters
    for (number, title, label) in [
        (2, String::new(), "empty"),
        (3, "x".repeat(201), "201 characters"),
    ] {
        let r = sqlx::query(
            "INSERT INTO dbt.plan_issues (workspace_id, number, title) VALUES ($1, $2, $3)",
        )
        .bind(ws)
        .bind(number)
        .bind(title)
        .execute(&pool)
        .await;
        assert!(r.is_err(), "a title that is {label} must be refused");
    }
    let four_byte = "😀".repeat(200);
    assert_eq!(four_byte.chars().count(), 200);
    sqlx::query("INSERT INTO dbt.plan_issues (workspace_id, number, title) VALUES ($1, 4, $2)")
        .bind(ws)
        .bind(four_byte)
        .execute(&pool)
        .await
        .expect("200 four-byte characters pass");
    sqlx::query("INSERT INTO dbt.plan_issues (workspace_id, number, title) VALUES ($1, 5, $2)")
        .bind(ws)
        .bind("😀".repeat(201))
        .execute(&pool)
        .await
        .expect_err("201 four-byte characters are refused");

    // description: at most 60,000 characters
    let r = sqlx::query("UPDATE dbt.plan_issues SET description = $1 WHERE id = $2")
        .bind("x".repeat(60_001))
        .bind(issue)
        .execute(&pool)
        .await;
    assert!(
        r.is_err(),
        "a description of 60,001 characters must be refused"
    );
    sqlx::query("UPDATE dbt.plan_issues SET description = $1 WHERE id = $2")
        .bind("x".repeat(60_000))
        .bind(issue)
        .execute(&pool)
        .await
        .expect("a description of 60,000 characters passes");

    // comment: at most 10,000 characters
    let r = sqlx::query(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, body_md) \
         VALUES ($1, $2, 'comment', $3)",
    )
    .bind(issue)
    .bind(ws)
    .bind("x".repeat(10_001))
    .execute(&pool)
    .await;
    assert!(r.is_err(), "a comment of 10,001 characters must be refused");
    sqlx::query(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, body_md) \
         VALUES ($1, $2, 'comment', $3)",
    )
    .bind(issue)
    .bind(ws)
    .bind("x".repeat(10_000))
    .execute(&pool)
    .await
    .expect("a comment of 10,000 characters passes");

    // label name: 1..=50 characters
    let r = sqlx::query("INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, $2)")
        .bind(ws)
        .bind("l".repeat(51))
        .execute(&pool)
        .await;
    assert!(r.is_err(), "a label name of 51 characters must be refused");
    sqlx::query("INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, $2)")
        .bind(ws)
        .bind("l".repeat(50))
        .execute(&pool)
        .await
        .expect("a label name of 50 characters passes");

    // milestone title: 1..=100 characters
    let r = sqlx::query("INSERT INTO dbt.plan_milestones (workspace_id, title) VALUES ($1, $2)")
        .bind(ws)
        .bind("m".repeat(101))
        .execute(&pool)
        .await;
    assert!(
        r.is_err(),
        "a milestone title of 101 characters must be refused"
    );
    sqlx::query("INSERT INTO dbt.plan_milestones (workspace_id, title) VALUES ($1, $2)")
        .bind(ws)
        .bind("m".repeat(100))
        .execute(&pool)
        .await
        .expect("a milestone title of 100 characters passes");

    // board name: 1..=80 characters
    for name in [String::new(), "b".repeat(81)] {
        let r = sqlx::query(
            "INSERT INTO dbt.plan_workspaces (workspace_id, board_name) VALUES ($1, $2)",
        )
        .bind(ws)
        .bind(name)
        .execute(&pool)
        .await;
        assert!(r.is_err(), "a board name outside 1..=80 must be refused");
    }
    sqlx::query("INSERT INTO dbt.plan_workspaces (workspace_id, board_name) VALUES ($1, $2)")
        .bind(ws)
        .bind("b".repeat(80))
        .execute(&pool)
        .await
        .expect("a board name of 80 characters passes");
}
