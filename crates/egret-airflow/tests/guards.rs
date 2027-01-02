//! What the database refuses so that a mapping, a workspace and an instance cannot come to
//! disagree (design §4, §8), and the same under two writers at once, in both orders.

use std::time::{Duration, Instant};

use egret_metastore::Db;
use sqlx::Row;
use uuid::Uuid;

async fn db() -> Db {
    let url = egret_test_db::url()
        .await
        .expect("test database (DATABASE_URL)");
    Db::connect(&url, 5).await.expect("connect")
}

fn tag() -> String {
    Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// `ok`, or the SQLSTATE and the name of the rule that refused.
fn state<T>(r: Result<T, sqlx::Error>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(sqlx::Error::Database(e)) => format!(
            "{} {}",
            e.code().unwrap_or_default(),
            e.constraint().unwrap_or_default()
        ),
        Err(e) => format!("{e}"),
    }
}

const ONE_WORKSPACE: &str = "23514 environment_instances_one_workspace";
const TIER: &str = "23514 environment_instances_tier";
const GOING: &str = "23514 environment_instances_instance_going";
const ENV_MAPPED: &str = "23514 environments_airflow_mapped";
const PROJECT_MAPPED: &str = "23514 projects_airflow_mapped";
const INSTANCE_MAPPED: &str = "23514 instances_mapped";
const HAS_INSTANCE: &str = "23514 workspaces_airflow_instance";
const NOT_ACTIVE: &str = "23514 instances_active_workspace";

async fn run(db: &Db, sql: &'static str, id: Uuid) -> String {
    state(sqlx::query(sql).bind(id).execute(&db.pool).await)
}

async fn workspace(db: &Db) -> Uuid {
    sqlx::query("INSERT INTO workspaces (slug, name) VALUES ($1, 'air') RETURNING id")
        .bind(format!("air{}", tag()))
        .fetch_one(&db.pool)
        .await
        .expect("workspace")
        .get(0)
}

async fn project(db: &Db, ws: Uuid) -> Uuid {
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1, 'trino', 'localhost', 8080, $2) RETURNING id",
    )
    .bind(format!("e{}", tag()))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("engine");
    sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, \
         dev_catalog) VALUES ($1, $2, 'https://git.example.test/a.git', $3, 'c') RETURNING id",
    )
    .bind(ws)
    .bind(format!("p{}", tag()))
    .bind(engine)
    .fetch_one(&db.pool)
    .await
    .expect("project")
}

async fn environment(db: &Db, project: Uuid, kind: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
         target_schema, dbt_version, run_as_principal) \
         VALUES ($1, $2, $3, 'c', 's', '1.10', 'svc') RETURNING id",
    )
    .bind(project)
    .bind(format!("env{}", tag()))
    .bind(kind)
    .fetch_one(&db.pool)
    .await
    .expect("environment")
}

#[derive(Clone)]
struct New {
    name: String,
    namespace: String,
    workspace: Uuid,
    tier: &'static str,
}

impl New {
    fn in_ws(workspace: Uuid) -> Self {
        Self {
            name: format!("a{}", tag()),
            namespace: format!("ns{}", tag()),
            workspace,
            tier: "production",
        }
    }

    async fn insert_on(&self, c: &mut sqlx::PgConnection) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
             max_task_pods) VALUES ($1, $2, $3, 'air', $4, 5) RETURNING id",
        )
        .bind(&self.name)
        .bind(&self.namespace)
        .bind(self.workspace)
        .bind(self.tier)
        .fetch_one(c)
        .await
    }

    async fn insert(&self, db: &Db) -> Result<Uuid, sqlx::Error> {
        self.insert_on(&mut *db.pool.acquire().await?).await
    }
}

const MAP: &str = "INSERT INTO airflow.environment_instances \
                   (environment_id, instance_id, project_id) VALUES ($1, $2, $3)";

async fn map(db: &Db, env: Uuid, instance: Uuid, project: Uuid) -> String {
    state(
        sqlx::query(MAP)
            .bind(env)
            .bind(instance)
            .bind(project)
            .execute(&db.pool)
            .await,
    )
}

/// A workspace with an instance and a project with one environment of the instance's tier.
struct Site {
    ws: Uuid,
    instance: Uuid,
    project: Uuid,
    env: Uuid,
}

async fn site(db: &Db) -> Site {
    let ws = workspace(db).await;
    let instance = New::in_ws(ws).insert(db).await.expect("instance");
    let project = project(db, ws).await;
    let env = environment(db, project, "production").await;
    Site {
        ws,
        instance,
        project,
        env,
    }
}

const TO_STAGING: &str = "UPDATE dbt.environments SET deployment_type = 'staging' WHERE id = $1";
const ARCHIVE: &str = "UPDATE workspaces SET status = 'archived' WHERE id = $1";
const DELETING: &str =
    "UPDATE airflow.instances SET desired = 'deleted', phase = 'deleting' WHERE id = $1";

#[tokio::test]
async fn a_mapping_stays_inside_one_workspace() {
    let db = db().await;
    let a = site(&db).await;
    let b = site(&db).await;
    assert_eq!(map(&db, b.env, a.instance, b.project).await, ONE_WORKSPACE);
    assert_eq!(map(&db, a.env, a.instance, a.project).await, "ok");
    // Nor can a mapping be pointed elsewhere afterwards.
    assert_eq!(
        state(
            sqlx::query("UPDATE airflow.environment_instances SET instance_id = $2 WHERE environment_id = $1")
                .bind(a.env)
                .bind(b.instance)
                .execute(&db.pool)
                .await
        ),
        ONE_WORKSPACE
    );
}

#[tokio::test]
async fn the_type_of_the_environment_fits_the_tier() {
    let db = db().await;
    let s = site(&db).await;
    let staging = environment(&db, s.project, "staging").await;
    assert_eq!(map(&db, staging, s.instance, s.project).await, TIER);
    let mut row = New::in_ws(s.ws);
    row.tier = "non_production";
    let other = row.insert(&db).await.expect("non production");
    assert_eq!(map(&db, s.env, other, s.project).await, TIER);
    assert_eq!(map(&db, staging, other, s.project).await, "ok");
}

#[tokio::test]
async fn an_instance_that_is_going_takes_no_mapping() {
    let db = db().await;
    for going in [
        "UPDATE airflow.instances SET desired = 'deleted' WHERE id = $1",
        "UPDATE airflow.instances SET phase = 'deleting' WHERE id = $1",
        "UPDATE airflow.instances SET phase = 'deleted' WHERE id = $1",
    ] {
        let s = site(&db).await;
        assert_eq!(run(&db, going, s.instance).await, "ok");
        assert_eq!(
            map(&db, s.env, s.instance, s.project).await,
            GOING,
            "{going}"
        );
    }
}

#[tokio::test]
async fn a_mapped_environment_keeps_its_type_and_project() {
    let db = db().await;
    let s = site(&db).await;
    assert_eq!(map(&db, s.env, s.instance, s.project).await, "ok");
    assert_eq!(run(&db, TO_STAGING, s.env).await, ENV_MAPPED);
    let elsewhere = project(&db, s.ws).await;
    assert_eq!(
        state(
            sqlx::query("UPDATE dbt.environments SET project_id = $2 WHERE id = $1")
                .bind(s.env)
                .bind(elsewhere)
                .execute(&db.pool)
                .await
        ),
        ENV_MAPPED
    );
    // What does not change is no change.
    let same = "UPDATE dbt.environments SET deployment_type = deployment_type, \
                project_id = project_id, name = name || 'x' WHERE id = $1";
    assert_eq!(run(&db, same, s.env).await, "ok");
    // Unmapped again, it is free.
    let unmap = "DELETE FROM airflow.environment_instances WHERE environment_id = $1";
    assert_eq!(run(&db, unmap, s.env).await, "ok");
    assert_eq!(run(&db, TO_STAGING, s.env).await, "ok");
}

#[tokio::test]
async fn a_mapped_project_and_instance_stay_in_their_workspace() {
    let db = db().await;
    let s = site(&db).await;
    assert_eq!(map(&db, s.env, s.instance, s.project).await, "ok");
    let other = workspace(&db).await;
    for (sql, id, want) in [
        (
            "UPDATE dbt.projects SET workspace_id = $2 WHERE id = $1",
            s.project,
            PROJECT_MAPPED,
        ),
        (
            "UPDATE airflow.instances SET workspace_id = $2 WHERE id = $1",
            s.instance,
            INSTANCE_MAPPED,
        ),
    ] {
        let r = sqlx::query(sql)
            .bind(id)
            .bind(other)
            .execute(&db.pool)
            .await;
        assert_eq!(state(r), want, "{sql}");
    }
    let tier = "UPDATE airflow.instances SET tier = 'non_production' WHERE id = $1";
    assert_eq!(run(&db, tier, s.instance).await, INSTANCE_MAPPED);
}

#[tokio::test]
async fn a_workspace_with_an_instance_is_not_archived() {
    let db = db().await;
    let s = site(&db).await;
    for phase in [
        "UPDATE airflow.instances SET phase = 'running' WHERE id = $1",
        DELETING,
    ] {
        assert_eq!(run(&db, phase, s.instance).await, "ok");
        assert_eq!(run(&db, ARCHIVE, s.ws).await, HAS_INSTANCE, "{phase}");
    }
    let gone = "UPDATE airflow.instances SET phase = 'deleted' WHERE id = $1";
    assert_eq!(run(&db, gone, s.instance).await, "ok");
    assert_eq!(run(&db, ARCHIVE, s.ws).await, "ok");
    // An archived workspace gets no new instance, and none is moved into it.
    assert_eq!(state(New::in_ws(s.ws).insert(&db).await), NOT_ACTIVE);
    let live = New::in_ws(workspace(&db).await)
        .insert(&db)
        .await
        .expect("live");
    let moved = sqlx::query("UPDATE airflow.instances SET workspace_id = $2 WHERE id = $1")
        .bind(live)
        .bind(s.ws)
        .execute(&db.pool)
        .await;
    assert_eq!(state(moved), NOT_ACTIVE);
}

#[tokio::test]
async fn a_reason_belongs_to_blocked_only() {
    let db = db().await;
    let s = site(&db).await;
    let with = "UPDATE airflow.instances SET phase = 'blocked', reason = 'quota' WHERE id = $1";
    assert_eq!(run(&db, with, s.instance).await, "ok");
    let leave = "UPDATE airflow.instances SET phase = 'checking' WHERE id = $1";
    assert_eq!(
        run(&db, leave, s.instance).await,
        "23514 instances_reason_only_blocked"
    );
    let clear = "UPDATE airflow.instances SET phase = 'checking', reason = NULL WHERE id = $1";
    assert_eq!(run(&db, clear, s.instance).await, "ok");
}

#[tokio::test]
async fn a_kid_is_used_once() {
    let db = db().await;
    let s = site(&db).await;
    let secret: Uuid =
        sqlx::query_scalar("INSERT INTO secrets (kind) VALUES ('airflow_key') RETURNING id")
            .fetch_one(&db.pool)
            .await
            .expect("secret");
    let add = |instance: Option<Uuid>, purpose: &'static str, kid: String| {
        sqlx::query(
            "INSERT INTO airflow.instance_keys (instance_id, purpose, kid, secret_id, state) \
             VALUES ($1, $2, $3, $4, 'retired')",
        )
        .bind(instance)
        .bind(purpose)
        .bind(kid)
        .bind(secret)
        .execute(&db.pool)
    };
    let kid = tag();
    let of = Some(s.instance);
    assert_eq!(state(add(of, "fernet", kid.clone()).await), "ok");
    assert_eq!(
        state(add(of, "exec_signing", kid.clone()).await),
        "23505 instance_keys_kid"
    );
    // Egret's own key belongs to no instance; its kids are apart, and once each too.
    assert_eq!(state(add(None, "airflow_api", kid.clone()).await), "ok");
    assert_eq!(
        state(add(None, "airflow_api", kid).await),
        "23505 instance_keys_kid_own"
    );
}

// ── two writers at once ─────────────────────────────────────────────────────

/// Runs `first` in a transaction, starts `second`, waits until it is held up by the first,
/// commits the first and says how both ended. A `second` that does not wait fails the test.
async fn race(
    db: &Db,
    first: (&'static str, Vec<Uuid>),
    second: (&'static str, Vec<Uuid>),
) -> String {
    let mut tx = db.pool.begin().await.expect("begin");
    let mut q = sqlx::query(first.0);
    for id in first.1 {
        q = q.bind(id);
    }
    q.execute(&mut *tx).await.expect("first");
    let pool = db.pool.clone();
    let other = tokio::spawn(async move {
        let mut q = sqlx::query(second.0);
        for id in second.1 {
            q = q.bind(id);
        }
        state(q.execute(&pool).await)
    });
    held_up(db, &mut tx, &other).await;
    tx.commit().await.expect("commit");
    other.await.expect("second")
}

async fn held_up<T>(
    db: &Db,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    other: &tokio::task::JoinHandle<T>,
) {
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut **tx)
        .await
        .expect("pid");
    let start = Instant::now();
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(pid)
        .fetch_one(&db.pool)
        .await
        .expect("activity");
        if waiting {
            return;
        }
        assert!(!other.is_finished(), "the second writer did not wait");
        assert!(start.elapsed() < Duration::from_secs(10), "nothing waits");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn map_and_change_of_type() {
    let db = db().await;
    let s = site(&db).await;
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    assert_eq!(
        race(&db, mapping, (TO_STAGING, vec![s.env])).await,
        ENV_MAPPED
    );

    let s = site(&db).await;
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    assert_eq!(race(&db, (TO_STAGING, vec![s.env]), mapping).await, TIER);
}

#[tokio::test]
async fn map_and_delete_of_the_instance() {
    let db = db().await;
    let s = site(&db).await;
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    // The delete waits for the mapping, and then removes it with the instance (a later task).
    assert_eq!(race(&db, mapping, (DELETING, vec![s.instance])).await, "ok");

    let s = site(&db).await;
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    assert_eq!(
        race(&db, (DELETING, vec![s.instance]), mapping).await,
        GOING
    );
}

#[tokio::test]
async fn map_and_delete_of_the_project() {
    let db = db().await;
    let delete = "DELETE FROM dbt.projects WHERE id = $1";
    let s = site(&db).await;
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    assert_eq!(
        race(&db, mapping, (delete, vec![s.project])).await,
        "23503 environment_instances_environment"
    );

    let s = site(&db).await;
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    let ended = race(&db, (delete, vec![s.project]), mapping).await;
    assert!(ended.starts_with("23503 "), "{ended}");
}

#[tokio::test]
async fn map_and_move_of_the_project() {
    let db = db().await;
    let to = "UPDATE dbt.projects SET workspace_id = $2 WHERE id = $1";
    let (s, other) = (site(&db).await, workspace(&db).await);
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    assert_eq!(
        race(&db, mapping, (to, vec![s.project, other])).await,
        PROJECT_MAPPED
    );

    let (s, other) = (site(&db).await, workspace(&db).await);
    let mapping = (MAP, vec![s.env, s.instance, s.project]);
    assert_eq!(
        race(&db, (to, vec![s.project, other]), mapping).await,
        ONE_WORKSPACE
    );
}

const CREATE: &str = "INSERT INTO airflow.instances (name, namespace, workspace_id, \
                      workspace_name, tier, max_task_pods) \
                      VALUES ('r' || left($1::text, 8), 'r' || left($1::text, 8), $2, 'air', \
                      'production', 5)";

#[tokio::test]
async fn create_and_archive() {
    let db = db().await;
    let ws = workspace(&db).await;
    let create = (CREATE, vec![Uuid::new_v4(), ws]);
    assert_eq!(race(&db, create, (ARCHIVE, vec![ws])).await, HAS_INSTANCE);

    let ws = workspace(&db).await;
    let create = (CREATE, vec![Uuid::new_v4(), ws]);
    assert_eq!(race(&db, (ARCHIVE, vec![ws]), create).await, NOT_ACTIVE);
}

/// Two creates that share only what `share` copies, each of the two going first once.
async fn two_creates(share: fn(&New, &mut New), same_workspace: bool, rule: &str) {
    let db = db().await;
    for swapped in [false, true] {
        let ws = workspace(&db).await;
        let a = New::in_ws(ws);
        let mut b = New::in_ws(if same_workspace {
            ws
        } else {
            workspace(&db).await
        });
        share(&a, &mut b);
        let (first, second) = if swapped { (b, a) } else { (a, b) };
        let mut tx = db.pool.begin().await.expect("begin");
        first.insert_on(&mut tx).await.expect("first");
        let other_db = db.clone();
        let other = tokio::spawn(async move { state(second.insert(&other_db).await) });
        held_up(&db, &mut tx, &other).await;
        tx.commit().await.expect("commit");
        assert_eq!(other.await.expect("second"), format!("23505 {rule}"));
    }
}

#[tokio::test]
async fn two_creates_with_one_name() {
    two_creates(
        |a, b| b.name.clone_from(&a.name),
        false,
        "instances_name_live",
    )
    .await;
}

#[tokio::test]
async fn two_creates_with_one_namespace() {
    two_creates(
        |a, b| b.namespace.clone_from(&a.namespace),
        false,
        "instances_namespace_live",
    )
    .await;
}

#[tokio::test]
async fn two_creates_of_one_tier() {
    two_creates(|_, _| {}, true, "instances_workspace_tier_live").await;
}
