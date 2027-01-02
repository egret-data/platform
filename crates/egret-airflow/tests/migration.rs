//! The rules migration 0333 enforces itself (design §4), one test each.

use egret_metastore::Db;
use sqlx::Row;
use uuid::Uuid;

const UNIQUE: &str = "23505";
const FOREIGN_KEY: &str = "23503";
const CHECK: &str = "23514";

async fn db() -> Db {
    let url = egret_test_db::url()
        .await
        .expect("test database (DATABASE_URL)");
    Db::connect(&url, 5).await.expect("connect")
}

fn tag() -> String {
    Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn state<T>(r: Result<T, sqlx::Error>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(sqlx::Error::Database(e)) => e.code().map(|c| c.into_owned()).unwrap_or_default(),
        Err(e) => format!("{e}"),
    }
}

async fn workspace(db: &Db) -> Uuid {
    sqlx::query("INSERT INTO workspaces (slug, name) VALUES ($1, 'air') RETURNING id")
        .bind(format!("air{}", tag()))
        .fetch_one(&db.pool)
        .await
        .expect("workspace")
        .get(0)
}

/// A row of `airflow.instances`; every field a test varies.
struct New {
    name: String,
    namespace: String,
    workspace: Option<Uuid>,
    tier: &'static str,
    phase: &'static str,
    desired: &'static str,
    delete_data: bool,
    max_task_pods: i32,
    reason: Option<&'static str>,
}

impl New {
    fn in_ws(workspace: Uuid) -> Self {
        Self {
            name: format!("a{}", tag()),
            namespace: format!("ns{}", tag()),
            workspace: Some(workspace),
            tier: "production",
            phase: "waiting",
            desired: "running",
            delete_data: false,
            max_task_pods: 5,
            reason: None,
        }
    }

    async fn insert(&self, db: &Db) -> Result<Uuid, sqlx::Error> {
        sqlx::query(
            "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
             phase, desired, delete_data, max_task_pods, reason) \
             VALUES ($1, $2, $3, 'air', $4, $5, $6, $7, $8, $9) RETURNING id",
        )
        .bind(&self.name)
        .bind(&self.namespace)
        .bind(self.workspace)
        .bind(self.tier)
        .bind(self.phase)
        .bind(self.desired)
        .bind(self.delete_data)
        .bind(self.max_task_pods)
        .bind(self.reason)
        .fetch_one(&db.pool)
        .await
        .map(|r| r.get(0))
    }
}

async fn set_phase(db: &Db, id: Uuid, phase: &str) {
    sqlx::query("UPDATE airflow.instances SET phase = $2 WHERE id = $1")
        .bind(id)
        .bind(phase)
        .execute(&db.pool)
        .await
        .expect("phase");
}

/// Two rows that share only what `share` copies: refused while the first lives, allowed once it
/// is `deleted`, and two `deleted` rows may share it.
async fn unique_while_not_deleted(share: impl Fn(&New, &mut New), same_workspace: bool) {
    let db = db().await;
    let ws = workspace(&db).await;
    let first = New::in_ws(ws);
    let id = first.insert(&db).await.expect("first");
    let other_ws = if same_workspace {
        ws
    } else {
        workspace(&db).await
    };
    let mut second = New::in_ws(other_ws);
    share(&first, &mut second);
    assert_eq!(state(second.insert(&db).await), UNIQUE);
    set_phase(&db, id, "deleting").await;
    assert_eq!(
        state(second.insert(&db).await),
        UNIQUE,
        "deleting still holds it"
    );
    set_phase(&db, id, "deleted").await;
    let id2 = second.insert(&db).await.expect("free again once deleted");
    set_phase(&db, id2, "deleted").await;
}

#[tokio::test]
async fn name_is_unique_until_deleted() {
    unique_while_not_deleted(|a, b| b.name = a.name.clone(), false).await;
}

#[tokio::test]
async fn namespace_is_unique_until_deleted() {
    unique_while_not_deleted(|a, b| b.namespace = a.namespace.clone(), false).await;
}

#[tokio::test]
async fn workspace_and_tier_are_unique_until_deleted() {
    unique_while_not_deleted(|_, _| {}, true).await;
}

#[tokio::test]
async fn a_workspace_may_have_one_instance_of_each_tier() {
    let db = db().await;
    let ws = workspace(&db).await;
    New::in_ws(ws).insert(&db).await.expect("production");
    let mut other = New::in_ws(ws);
    other.tier = "non_production";
    other.insert(&db).await.expect("non_production");
    let mut unknown = New::in_ws(workspace(&db).await);
    unknown.tier = "staging";
    assert_eq!(state(unknown.insert(&db).await), CHECK);
}

#[tokio::test]
async fn delete_data_needs_desired_deleted() {
    let db = db().await;
    let mut row = New::in_ws(workspace(&db).await);
    row.delete_data = true;
    for desired in ["running", "stopped"] {
        row.desired = desired;
        assert_eq!(state(row.insert(&db).await), CHECK, "{desired}");
    }
    row.desired = "deleted";
    row.insert(&db).await.expect("with deleted");
}

#[tokio::test]
async fn max_task_pods_is_at_least_one() {
    let db = db().await;
    let mut row = New::in_ws(workspace(&db).await);
    row.max_task_pods = 0;
    assert_eq!(state(row.insert(&db).await), CHECK);
    row.max_task_pods = 1;
    row.insert(&db).await.expect("one");
}

#[tokio::test]
async fn name_is_a_short_lowercase_label() {
    let db = db().await;
    let t = tag();
    let forty = format!("{t}{}", "a".repeat(40 - t.len()));
    let forty_one = format!("{forty}a");
    let one = "q".to_string();
    for (name, want) in [
        (one.as_str(), "ok"),
        (forty.as_str(), "ok"),
        (forty_one.as_str(), CHECK),
        ("", CHECK),
        ("Upper", CHECK),
        ("-leading", CHECK),
        ("trailing-", CHECK),
        ("under_score", CHECK),
    ] {
        let mut row = New::in_ws(workspace(&db).await);
        row.name = name.to_string();
        assert_eq!(state(row.insert(&db).await), want, "name {name:?}");
    }
}

#[tokio::test]
async fn phase_and_reason_are_closed_lists() {
    let db = db().await;
    for phase in [
        "waiting",
        "checking",
        "installing",
        "migrating",
        "starting",
        "running",
        "degraded",
        "stopping",
        "stopped",
        "blocked",
        "deleting",
        "deleted",
    ] {
        let mut row = New::in_ws(workspace(&db).await);
        row.phase = phase;
        assert_eq!(state(row.insert(&db).await), "ok", "{phase}");
    }
    for reason in [
        "namespace",
        "admission_policy",
        "network_policy",
        "database_access",
        "database_unreachable",
        "keys",
        "log_store",
        "image",
        "migration",
        "quota",
    ] {
        let mut row = New::in_ws(workspace(&db).await);
        row.phase = "blocked";
        row.reason = Some(reason);
        assert_eq!(state(row.insert(&db).await), "ok", "{reason}");
    }
    let mut row = New::in_ws(workspace(&db).await);
    row.phase = "paused";
    assert_eq!(state(row.insert(&db).await), CHECK);
    let mut row = New::in_ws(workspace(&db).await);
    row.reason = Some("connection refused: 10.0.0.1");
    assert_eq!(state(row.insert(&db).await), CHECK);
}

#[tokio::test]
async fn only_a_deleted_instance_has_no_workspace() {
    let db = db().await;
    let mut row = New::in_ws(workspace(&db).await);
    row.workspace = None;
    assert_eq!(state(row.insert(&db).await), CHECK);
    row.phase = "deleted";
    row.insert(&db).await.expect("deleted without a workspace");
}

async fn delete_workspace(db: &Db, ws: Uuid) -> String {
    state(
        sqlx::query("DELETE FROM workspaces WHERE id = $1")
            .bind(ws)
            .execute(&db.pool)
            .await,
    )
}

#[tokio::test]
async fn a_workspace_with_a_living_instance_cannot_be_deleted() {
    let db = db().await;
    let ws = workspace(&db).await;
    let id = New::in_ws(ws).insert(&db).await.expect("instance");
    assert_eq!(delete_workspace(&db, ws).await, CHECK);
    set_phase(&db, id, "deleting").await;
    assert_eq!(delete_workspace(&db, ws).await, CHECK);
}

#[tokio::test]
async fn deleting_a_workspace_keeps_its_deleted_instances_and_the_name() {
    let db = db().await;
    let ws = workspace(&db).await;
    let mut row = New::in_ws(ws);
    row.phase = "deleted";
    let id = row.insert(&db).await.expect("instance");
    assert_eq!(delete_workspace(&db, ws).await, "ok");
    let kept =
        sqlx::query("SELECT workspace_id, workspace_name FROM airflow.instances WHERE id = $1")
            .bind(id)
            .fetch_one(&db.pool)
            .await
            .expect("the row stays");
    assert_eq!(kept.get::<Option<Uuid>, _>(0), None);
    assert_eq!(kept.get::<String, _>(1), "air");
}

/// A dbt project in `ws` with one environment of type `kind`.
async fn environment(db: &Db, ws: Uuid, project: Option<Uuid>, kind: &str) -> (Uuid, Uuid) {
    let project = match project {
        Some(p) => p,
        None => {
            let engine: Uuid = sqlx::query(
                "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
                 VALUES ($1, 'trino', 'localhost', 8080, $2) RETURNING id",
            )
            .bind(format!("e{}", tag()))
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .expect("engine")
            .get(0);
            sqlx::query(
                "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, \
                 dev_catalog) VALUES ($1, $2, 'https://git.example.test/a.git', $3, 'c') \
                 RETURNING id",
            )
            .bind(ws)
            .bind(format!("p{}", tag()))
            .bind(engine)
            .fetch_one(&db.pool)
            .await
            .expect("project")
            .get(0)
        }
    };
    let env = sqlx::query(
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
    .get(0);
    (project, env)
}

async fn map(db: &Db, env: Uuid, instance: Uuid, project: Uuid) -> String {
    state(
        sqlx::query(
            "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
             VALUES ($1, $2, $3)",
        )
        .bind(env)
        .bind(instance)
        .bind(project)
        .execute(&db.pool)
        .await,
    )
}

#[tokio::test]
async fn an_environment_has_one_instance() {
    let db = db().await;
    let ws = workspace(&db).await;
    let a = New::in_ws(ws).insert(&db).await.expect("a");
    let (project, env) = environment(&db, ws, None, "production").await;
    assert_eq!(map(&db, env, a, project).await, "ok");
    // Another instance that the environment would fit: the first one's successor.
    set_phase(&db, a, "deleted").await;
    let b = New::in_ws(ws).insert(&db).await.expect("b");
    assert_eq!(map(&db, env, b, project).await, UNIQUE);
}

#[tokio::test]
async fn an_instance_has_one_environment_per_project() {
    let db = db().await;
    let ws = workspace(&db).await;
    let mut row = New::in_ws(ws);
    row.tier = "non_production";
    let a = row.insert(&db).await.expect("a");
    let (project, one) = environment(&db, ws, None, "staging").await;
    let (_, two) = environment(&db, ws, Some(project), "staging").await;
    assert_eq!(map(&db, one, a, project).await, "ok");
    assert_eq!(map(&db, two, a, project).await, UNIQUE);
    let (other_project, other) = environment(&db, ws, None, "staging").await;
    assert_eq!(map(&db, other, a, other_project).await, "ok");
}

#[tokio::test]
async fn a_mapped_environment_belongs_to_the_mapped_project() {
    let db = db().await;
    let ws = workspace(&db).await;
    let a = New::in_ws(ws).insert(&db).await.expect("a");
    let (_, env) = environment(&db, ws, None, "production").await;
    let (other_project, _) = environment(&db, ws, None, "production").await;
    assert_eq!(map(&db, env, a, other_project).await, FOREIGN_KEY);
}

#[tokio::test]
async fn a_mapped_environment_cannot_be_deleted() {
    let db = db().await;
    let ws = workspace(&db).await;
    let a = New::in_ws(ws).insert(&db).await.expect("a");
    let (project, env) = environment(&db, ws, None, "production").await;
    assert_eq!(map(&db, env, a, project).await, "ok");
    let gone = sqlx::query("DELETE FROM dbt.environments WHERE id = $1")
        .bind(env)
        .execute(&db.pool)
        .await;
    assert_eq!(state(gone), FOREIGN_KEY);
}

async fn key(db: &Db, instance: Option<Uuid>, purpose: &str, st: &str) -> String {
    let secret: Uuid = sqlx::query(
        "INSERT INTO secrets (kind) VALUES ('airflow_key') \
         RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .expect("secret")
    .get(0);
    state(
        sqlx::query(
            "INSERT INTO airflow.instance_keys (instance_id, purpose, kid, secret_id, state) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(instance)
        .bind(purpose)
        .bind(tag())
        .bind(secret)
        .bind(st)
        .execute(&db.pool)
        .await,
    )
}

#[tokio::test]
async fn only_egrets_own_key_has_no_instance() {
    let db = db().await;
    let a = New::in_ws(workspace(&db).await)
        .insert(&db)
        .await
        .expect("a");
    for purpose in [
        "exec_signing",
        "fernet",
        "api_secret",
        "db_password",
        "log_store",
    ] {
        assert_eq!(key(&db, None, purpose, "next").await, CHECK, "{purpose}");
        assert_eq!(key(&db, Some(a), purpose, "next").await, "ok", "{purpose}");
    }
    assert_eq!(key(&db, None, "airflow_api", "next").await, "ok");
    assert_eq!(key(&db, Some(a), "other", "next").await, CHECK);
    assert_eq!(key(&db, Some(a), "fernet", "lost").await, CHECK);
}

#[tokio::test]
async fn one_active_key_per_instance_and_purpose() {
    let db = db().await;
    let a = New::in_ws(workspace(&db).await)
        .insert(&db)
        .await
        .expect("a");
    assert_eq!(key(&db, Some(a), "fernet", "active").await, "ok");
    assert_eq!(key(&db, Some(a), "fernet", "active").await, UNIQUE);
    assert_eq!(key(&db, Some(a), "fernet", "next").await, "ok");
    assert_eq!(key(&db, Some(a), "fernet", "retired").await, "ok");
    assert_eq!(key(&db, Some(a), "api_secret", "active").await, "ok");
}

/// Its own database: Egret's key (no instance) is one per installation.
#[tokio::test]
async fn one_active_key_of_egrets_own() {
    let fresh = egret_test_db::fresh().await.expect("test database");
    let db = Db::connect(fresh.url(), 2).await.expect("connect");
    assert_eq!(key(&db, None, "airflow_api", "active").await, "ok");
    assert_eq!(key(&db, None, "airflow_api", "active").await, UNIQUE);
    assert_eq!(key(&db, None, "airflow_api", "retired").await, "ok");
    db.pool.close().await;
}

#[tokio::test]
async fn an_event_takes_codes_only() {
    let db = db().await;
    let a = New::in_ws(workspace(&db).await)
        .insert(&db)
        .await
        .expect("a");
    let event = |phase: &'static str, reason: Option<&'static str>| {
        sqlx::query(
            "INSERT INTO airflow.instance_events (instance_id, phase, reason) VALUES ($1, $2, $3)",
        )
        .bind(a)
        .bind(phase)
        .bind(reason)
        .execute(&db.pool)
    };
    assert_eq!(state(event("blocked", Some("quota")).await), "ok");
    assert_eq!(state(event("running", None).await), "ok");
    assert_eq!(state(event("blocked", Some("raw error")).await), CHECK);
    assert_eq!(state(event("paused", None).await), CHECK);
}

// ── what the reconciler writes and the screens read (design §8) ─────────────

async fn run(db: &Db, id: Uuid, sql: &'static str) -> String {
    state(sqlx::query(sql).bind(id).execute(&db.pool).await)
}

#[tokio::test]
async fn the_first_time_an_instance_ran_is_kept() {
    let db = db().await;
    let a = New::in_ws(workspace(&db).await)
        .insert(&db)
        .await
        .expect("a");
    let first = |db: Db| async move {
        sqlx::query("SELECT first_ran_at::text FROM airflow.instances WHERE id = $1")
            .bind(a)
            .fetch_one(&db.pool)
            .await
            .expect("row")
            .get::<Option<String>, _>(0)
    };
    set_phase(&db, a, "starting").await;
    assert_eq!(first(db.clone()).await, None);
    set_phase(&db, a, "running").await;
    let ran = first(db.clone()).await;
    assert!(ran.is_some());
    set_phase(&db, a, "stopped").await;
    set_phase(&db, a, "running").await;
    assert_eq!(first(db.clone()).await, ran);
}

#[tokio::test]
async fn components_and_checks_are_closed_lists_with_one_row_each() {
    let db = db().await;
    let a = New::in_ws(workspace(&db).await)
        .insert(&db)
        .await
        .expect("a");
    let component = "INSERT INTO airflow.instance_components (instance_id, component) \
                     VALUES ($1, 'scheduler')";
    assert_eq!(run(&db, a, component).await, "ok");
    assert_eq!(run(&db, a, component).await, UNIQUE);
    for bad in [
        "INSERT INTO airflow.instance_components (instance_id, component) VALUES ($1, 'worker')",
        "INSERT INTO airflow.instance_components (instance_id, component, replicas) \
         VALUES ($1, 'triggerer', -1)",
        "INSERT INTO airflow.instance_checks (instance_id, check_name, state) \
         VALUES ($1, 'dns', 'passed')",
        "INSERT INTO airflow.instance_checks (instance_id, check_name, state) \
         VALUES ($1, 'network', 'connection refused')",
        "UPDATE airflow.instances SET running_task_pods = -1 WHERE id = $1",
    ] {
        assert_eq!(run(&db, a, bad).await, CHECK, "{bad}");
    }
    let check = "INSERT INTO airflow.instance_checks (instance_id, check_name, state, checked_at) \
                 VALUES ($1, 'network', 'passed', now())";
    assert_eq!(run(&db, a, check).await, "ok");
    assert_eq!(run(&db, a, check).await, UNIQUE);
}
