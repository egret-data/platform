//! The rules migration 0336 enforces itself (A4 wave 1, design §4): every named constraint once
//! broken and once obeyed, the triggers of the mapping, two writers at once, and the upgrade of a
//! database that already has a mapping.

use std::str::FromStr;
use std::time::Duration;

use egret_metastore::{Db, MIGRATOR};
use sqlx::{ConnectOptions, Connection, PgPool, Row};
use uuid::Uuid;

const SHA: &str = "1111111111111111111111111111111111111111";
const SUM: &str = "2222222222222222222222222222222222222222222222222222222222222222";

async fn db() -> PgPool {
    let url = egret_test_db::url()
        .await
        .expect("test database (DATABASE_URL)");
    Db::connect(&url, 8).await.expect("connect").pool
}

fn tag() -> String {
    Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// `ok`, or the name of the constraint that refused.
fn refused<T>(r: Result<T, sqlx::Error>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(sqlx::Error::Database(e)) => e
            .constraint()
            .map(str::to_string)
            .unwrap_or_else(|| e.message().to_string()),
        Err(e) => format!("{e}"),
    }
}

async fn run(pool: &PgPool, sql: &str, ids: &[Uuid]) -> String {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        q = q.bind(*id);
    }
    refused(q.execute(pool).await)
}

async fn id_of(pool: &PgPool, sql: &str, ids: &[Uuid]) -> Uuid {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        q = q.bind(*id);
    }
    q.fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .get(0)
}

/// A workspace with a project, a staging environment, a release and a running instance.
struct Seed {
    ws: Uuid,
    project: Uuid,
    env: Uuid,
    release: Uuid,
    instance: Uuid,
}

async fn environment(pool: &PgPool, project: Uuid, kind: &str) -> Uuid {
    id_of(
        pool,
        &format!(
            "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
             target_schema, dbt_version, run_as_principal) \
             VALUES ($1, '{}', '{kind}', 'c', 's', '1.10', 'svc') RETURNING id",
            tag()
        ),
        &[project],
    )
    .await
}

async fn release(pool: &PgPool, project: Uuid, number: i32) -> Uuid {
    id_of(
        pool,
        &format!(
            "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
             VALUES ($1, {number}, '{number:040x}', '1.10', 'manual') RETURNING id"
        ),
        &[project],
    )
    .await
}

async fn seed(pool: &PgPool) -> Seed {
    let ws = id_of(
        pool,
        &format!(
            "INSERT INTO workspaces (slug, name) VALUES ('w{}', 't') RETURNING id",
            tag()
        ),
        &[],
    )
    .await;
    let engine = id_of(
        pool,
        &format!(
            "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
             VALUES ('e{}', 'trino', '127.0.0.1', 1, $1) RETURNING id",
            tag()
        ),
        &[ws],
    )
    .await;
    let project = id_of(
        pool,
        &format!(
            "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, \
             dev_catalog) VALUES ($1, 'p{}', 'https://example.test/r.git', $2, 'c') RETURNING id",
            tag()
        ),
        &[ws, engine],
    )
    .await;
    let env = environment(pool, project, "staging").await;
    let release = release(pool, project, 1).await;
    let instance = id_of(
        pool,
        &format!(
            "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
             phase, max_task_pods) VALUES ('a{0}', 'ns{0}', $1, 't', 'non_production', 'running', 5) \
             RETURNING id",
            tag()
        ),
        &[ws],
    )
    .await;
    Seed {
        ws,
        project,
        env,
        release,
        instance,
    }
}

const MAP: &str = "INSERT INTO airflow.environment_instances (environment_id, instance_id, \
                   project_id) VALUES ($1, $2, $3)";
const UNMAP: &str = "DELETE FROM airflow.environment_instances WHERE environment_id = $1";
const HOLD: &str = "UPDATE airflow.pointers SET holder_kind = 'try', holder_id = $2, \
                    held_since = now() WHERE environment_id = $1";
const SAFE_PUBLISH_ON: &str = "UPDATE dbt.environments SET wap = \
    '{\"enabled\":true,\"adopted\":false,\"gc_enabled\":true}'::jsonb WHERE id = $1";

async fn map(pool: &PgPool, s: &Seed) {
    assert_eq!(run(pool, MAP, &[s.env, s.instance, s.project]).await, "ok");
}

async fn count(pool: &PgPool, sql: &str, id: Uuid) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("count")
        .get(0)
}

// ---------------------------------------------------------------------------------------------
// Named constraints
// ---------------------------------------------------------------------------------------------

async fn archive(pool: &PgPool, project: Uuid, columns: &str, values: &str) -> String {
    run(
        pool,
        &format!("INSERT INTO airflow.archives (project_id, {columns}) VALUES ($1, {values})"),
        &[project],
    )
    .await
}

#[tokio::test]
async fn an_archive_of_a_release_is_named_after_it() {
    let pool = db().await;
    let s = seed(&pool).await;
    let sql = |version: &str| {
        format!(
            "INSERT INTO airflow.archives (version, project_id, release_id, commit) \
             VALUES ({version}, $1, $2, '{SHA}')"
        )
    };
    assert_eq!(
        run(&pool, &sql("gen_random_uuid()"), &[s.project, s.release]).await,
        "archives_version_is_release"
    );
    assert_eq!(run(&pool, &sql("$2"), &[s.project, s.release]).await, "ok");
}

#[tokio::test]
async fn a_ready_archive_has_a_sum_and_a_size() {
    let pool = db().await;
    let s = seed(&pool).await;
    let commit = format!("'{SHA}'");
    for (columns, values) in [
        ("commit, state", format!("{commit}, 'ready'")),
        ("commit, sha256, bytes", format!("{commit}, '{SUM}', 1")),
        (
            "commit, state, sha256",
            format!("{commit}, 'ready', '{SUM}'"),
        ),
        ("commit, bytes", format!("{commit}, 1")),
    ] {
        assert_eq!(
            archive(&pool, s.project, columns, &values).await,
            "archives_ready",
            "{columns}"
        );
    }
    let ok = format!("{commit}, 'ready', '{SUM}', 104857600");
    assert_eq!(
        archive(&pool, s.project, "commit, state, sha256, bytes", &ok).await,
        "ok"
    );
}

#[tokio::test]
async fn a_failed_archive_has_a_reason_and_a_claim_has_a_lease() {
    let pool = db().await;
    let s = seed(&pool).await;
    let c = format!("'{SHA}'");
    assert_eq!(
        archive(&pool, s.project, "commit, state", &format!("{c}, 'failed'")).await,
        "archives_failed"
    );
    assert_eq!(
        archive(
            &pool,
            s.project,
            "commit, reason",
            &format!("{c}, 'archive_failed'")
        )
        .await,
        "archives_failed"
    );
    assert_eq!(
        archive(
            &pool,
            s.project,
            "commit, claim_token",
            &format!("{c}, gen_random_uuid()")
        )
        .await,
        "archives_claim"
    );
    assert_eq!(
        archive(
            &pool,
            s.project,
            "commit, state, reason, claim_token, lease_until",
            &format!("{c}, 'failed', 'archive_failed', gen_random_uuid(), now()")
        )
        .await,
        "ok"
    );
}

#[tokio::test]
async fn one_archive_per_commit_without_a_release() {
    let pool = db().await;
    let s = seed(&pool).await;
    let c = format!("'{SHA}'");
    assert_eq!(archive(&pool, s.project, "commit", &c).await, "ok");
    assert_eq!(
        archive(&pool, s.project, "commit", &c).await,
        "archives_commit"
    );
    let of_release = format!(
        "INSERT INTO airflow.archives (version, project_id, release_id, commit) \
         VALUES ($2, $1, $2, '{SHA}')"
    );
    assert_eq!(run(&pool, &of_release, &[s.project, s.release]).await, "ok");
}

/// An archive of a commit, and the version that names it.
async fn a_version(pool: &PgPool, project: Uuid) -> Uuid {
    id_of(
        pool,
        &format!(
            "INSERT INTO airflow.archives (project_id, commit) VALUES ($1, '{:0>40}') \
             RETURNING version",
            tag()
        ),
        &[project],
    )
    .await
}

#[tokio::test]
async fn a_check_has_a_reason_when_errored_and_a_claim_has_a_lease() {
    let pool = db().await;
    let s = seed(&pool).await;
    let version = a_version(&pool, s.project).await;
    let sql = |columns: &str, values: &str| {
        format!(
            "INSERT INTO airflow.dag_checks (project_id, version, commit, image, {columns}) \
             VALUES ($1, $2, '{SHA}', 'i{}', {values})",
            tag()
        )
    };
    let ids = [s.project, version];
    assert_eq!(
        run(&pool, &sql("state", "'errored'"), &ids).await,
        "dag_checks_reason"
    );
    assert_eq!(
        run(&pool, &sql("reason", "'check_timeout'"), &ids).await,
        "dag_checks_reason"
    );
    assert_eq!(
        run(&pool, &sql("lease_until", "now()"), &ids).await,
        "dag_checks_claim"
    );
    assert_eq!(
        run(
            &pool,
            &sql(
                "state, reason, claim_token, lease_until",
                "'errored', 'check_timeout', gen_random_uuid(), now()"
            ),
            &ids
        )
        .await,
        "ok"
    );
}

#[tokio::test]
async fn a_holder_has_a_kind_an_id_and_a_time() {
    let pool = db().await;
    let s = seed(&pool).await;
    map(&pool, &s).await;
    for set in [
        "holder_kind = 'try'",
        "holder_id = gen_random_uuid()",
        "held_since = now()",
        "holder_kind = 'try', holder_id = gen_random_uuid()",
    ] {
        let sql = format!("UPDATE airflow.pointers SET {set} WHERE environment_id = $1");
        assert_eq!(run(&pool, &sql, &[s.env]).await, "pointers_holder", "{set}");
    }
    assert_eq!(run(&pool, HOLD, &[s.env, Uuid::new_v4()]).await, "ok");
}

const TRY: &str = "INSERT INTO airflow.tries (project_id, environment_id, version, branch, \
                   commit, dag_id) VALUES ($1, $2, gen_random_uuid(), 'b', \
                   '1111111111111111111111111111111111111111', 'd') RETURNING id";

#[tokio::test]
async fn a_try_is_done_with_an_end_and_an_outcome() {
    let pool = db().await;
    let s = seed(&pool).await;
    let id = id_of(&pool, TRY, &[s.project, s.env]).await;
    let set = |set: &str| format!("UPDATE airflow.tries SET {set} WHERE id = $1");
    for bad in [
        "state = 'done'",
        "state = 'done', outcome = 'passed'",
        "state = 'done', finished_at = now()",
        "finished_at = now()",
    ] {
        assert_eq!(run(&pool, &set(bad), &[id]).await, "tries_done", "{bad}");
    }
    assert_eq!(
        run(&pool, &set("claim_token = gen_random_uuid()"), &[id]).await,
        "tries_claim"
    );
    assert_eq!(
        run(
            &pool,
            &set("claim_token = gen_random_uuid(), lease_until = now()"),
            &[id]
        )
        .await,
        "ok"
    );
    assert_eq!(
        run(
            &pool,
            &set("state = 'done', outcome = 'passed', finished_at = now()"),
            &[id]
        )
        .await,
        "ok"
    );
}

#[tokio::test]
async fn one_try_of_an_environment_is_open() {
    let pool = db().await;
    let s = seed(&pool).await;
    let first = id_of(&pool, TRY, &[s.project, s.env]).await;
    assert_eq!(run(&pool, TRY, &[s.project, s.env]).await, "tries_one_open");
    let end = "UPDATE airflow.tries SET state = 'done', outcome = 'stopped', finished_at = now() \
               WHERE id = $1";
    assert_eq!(run(&pool, end, &[first]).await, "ok");
    assert_eq!(run(&pool, TRY, &[s.project, s.env]).await, "ok");
}

async fn deployment(pool: &PgPool, s: &Seed, status: &str) -> Uuid {
    id_of(
        pool,
        &format!(
            "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, status) \
             VALUES ($1, $2, $3, 'promote', '{status}') RETURNING id"
        ),
        &[s.project, s.env, s.release],
    )
    .await
}

#[tokio::test]
async fn a_rollout_claim_has_a_lease() {
    let pool = db().await;
    let s = seed(&pool).await;
    let dep = deployment(&pool, &s, "deploying").await;
    let sql = |columns: &str, values: &str| {
        format!(
            "INSERT INTO airflow.rollouts (deployment_id, version, {columns}) \
             VALUES ($1, gen_random_uuid(), {values})"
        )
    };
    assert_eq!(
        run(&pool, &sql("claim_token", "gen_random_uuid()"), &[dep]).await,
        "rollouts_claim"
    );
    assert_eq!(
        run(
            &pool,
            &sql("claim_token, lease_until", "gen_random_uuid(), now()"),
            &[dep]
        )
        .await,
        "ok"
    );
}

#[tokio::test]
async fn a_step_has_one_owner_and_ends_with_a_time() {
    let pool = db().await;
    let s = seed(&pool).await;
    let dep = deployment(&pool, &s, "deploying").await;
    let tried = id_of(&pool, TRY, &[s.project, s.env]).await;
    let ids = [dep, tried];
    let sql = |columns: &str, values: &str| {
        format!("INSERT INTO airflow.steps ({columns}) VALUES ({values})")
    };
    assert_eq!(
        run(&pool, &sql("step, state", "'checking', 'running'"), &[]).await,
        "steps_one_owner"
    );
    assert_eq!(
        run(
            &pool,
            &sql(
                "deployment_id, try_id, step, state",
                "$1, $2, 'checking', 'running'"
            ),
            &ids
        )
        .await,
        "steps_one_owner"
    );
    assert_eq!(
        run(
            &pool,
            &sql("deployment_id, step, state", "$1, 'checking', 'done'"),
            &[dep]
        )
        .await,
        "steps_end"
    );
    assert_eq!(
        run(
            &pool,
            &sql(
                "deployment_id, step, state, finished_at",
                "$1, 'checking', 'running', now()"
            ),
            &[dep]
        )
        .await,
        "steps_end"
    );
    assert_eq!(
        run(
            &pool,
            &sql("deployment_id, step, state", "$1, 'checking', 'running'"),
            &[dep]
        )
        .await,
        "ok"
    );
    assert_eq!(
        run(
            &pool,
            &sql(
                "try_id, step, state, finished_at",
                "$1, 'draining', 'done', now()"
            ),
            &[tried]
        )
        .await,
        "ok"
    );
}

#[tokio::test]
async fn only_an_approved_deployment_waits_for_a_try() {
    let pool = db().await;
    let s = seed(&pool).await;
    let dep = deployment(&pool, &s, "deploying").await;
    let tried = id_of(&pool, TRY, &[s.project, s.env]).await;
    let wait = "UPDATE dbt.deployments SET waits_for_try = $2 WHERE id = $1";
    assert_eq!(
        run(&pool, wait, &[dep, tried]).await,
        "deployments_waits_approved"
    );
    let approve = "UPDATE dbt.deployments SET status = 'approved' WHERE id = $1";
    assert_eq!(run(&pool, approve, &[dep]).await, "ok");
    assert_eq!(run(&pool, wait, &[dep, tried]).await, "ok");
}

#[tokio::test]
async fn a_deployment_has_the_phases_of_airflow_beside_its_own() {
    let pool = db().await;
    let s = seed(&pool).await;
    let dep = deployment(&pool, &s, "deploying").await;
    for (column, name) in [
        ("phase", "deployments_phase_check"),
        ("failed_phase", "deployments_failed_phase_check"),
    ] {
        let sql = |v: &str| format!("UPDATE dbt.deployments SET {column} = '{v}' WHERE id = $1");
        assert_eq!(run(&pool, &sql("draining"), &[dep]).await, name);
        for v in [
            "granting",
            "writing",
            "auditing",
            "publishing",
            "gc",
            "checking",
            "pointing",
            "confirming",
            "starting",
            "returning",
        ] {
            assert_eq!(run(&pool, &sql(v), &[dep]).await, "ok", "{column} {v}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The mapping and its pointer
// ---------------------------------------------------------------------------------------------

const POINTERS: &str = "SELECT count(*) FROM airflow.pointers WHERE environment_id = $1";
const NAMES: &str = "SELECT count(*) FROM airflow.instance_dags WHERE instance_id = $1";

async fn name_a_dag(pool: &PgPool, s: &Seed) {
    let sql = "INSERT INTO airflow.instance_dags (instance_id, dag_id, project_id) \
               VALUES ($1, 'daily', $2)";
    assert_eq!(run(pool, sql, &[s.instance, s.project]).await, "ok");
}

#[tokio::test]
async fn a_mapping_makes_its_pointer_and_unmapping_removes_it_with_the_names() {
    let pool = db().await;
    let s = seed(&pool).await;
    map(&pool, &s).await;
    let row = sqlx::query(
        "SELECT instance_id, project_id, version, holder_kind FROM airflow.pointers \
         WHERE environment_id = $1",
    )
    .bind(s.env)
    .fetch_one(&pool)
    .await
    .expect("pointer");
    assert_eq!(row.get::<Uuid, _>(0), s.instance);
    assert_eq!(row.get::<Uuid, _>(1), s.project);
    assert_eq!(row.get::<Option<Uuid>, _>(2), None);
    assert_eq!(row.get::<Option<String>, _>(3), None);
    name_a_dag(&pool, &s).await;
    assert_eq!(run(&pool, UNMAP, &[s.env]).await, "ok");
    assert_eq!(count(&pool, POINTERS, s.env).await, 0);
    assert_eq!(count(&pool, NAMES, s.instance).await, 0);
}

/// A holder that is being taken counts: the unmap waits for it and is refused.
#[tokio::test]
async fn an_unmap_waits_for_a_holder_being_taken() {
    let pool = db().await;
    let s = seed(&pool).await;
    map(&pool, &s).await;
    let mut taking = pool.begin().await.expect("begin");
    sqlx::query(HOLD)
        .bind(s.env)
        .bind(Uuid::new_v4())
        .execute(&mut *taking)
        .await
        .expect("hold");
    let commit_when_waited_for = async {
        for _ in 0..500 {
            let waiting = sqlx::query(
                "SELECT 1 FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_optional(&pool)
            .await
            .expect("activity");
            if waiting.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        taking.commit().await.expect("commit");
    };
    let env = [s.env];
    let (unmapped, ()) = tokio::join!(run(&pool, UNMAP, &env), commit_when_waited_for);
    assert_eq!(unmapped, "pointers_held");
}

#[tokio::test]
async fn a_held_pointer_keeps_its_mapping_and_its_instance() {
    let pool = db().await;
    let s = seed(&pool).await;
    map(&pool, &s).await;
    assert_eq!(run(&pool, HOLD, &[s.env, Uuid::new_v4()]).await, "ok");
    assert_eq!(run(&pool, UNMAP, &[s.env]).await, "pointers_held");
    // Removing the instance row takes the mapping with it, and is refused the same way.
    let remove = "DELETE FROM airflow.instances WHERE id = $1";
    assert_eq!(run(&pool, remove, &[s.instance]).await, "pointers_held");
    let let_go = "UPDATE airflow.pointers SET holder_kind = NULL, holder_id = NULL, \
                  held_since = NULL WHERE environment_id = $1";
    assert_eq!(run(&pool, let_go, &[s.env]).await, "ok");
    assert_eq!(run(&pool, UNMAP, &[s.env]).await, "ok");
}

#[tokio::test]
async fn an_archive_a_pointer_names_stays() {
    let pool = db().await;
    let s = seed(&pool).await;
    map(&pool, &s).await;
    let version = a_version(&pool, s.project).await;
    let point = "UPDATE airflow.pointers SET version = $2 WHERE environment_id = $1";
    assert_eq!(run(&pool, point, &[s.env, version]).await, "ok");
    let delete = "DELETE FROM airflow.archives WHERE version = $1";
    assert_eq!(
        run(&pool, delete, &[version]).await,
        "pointers_version_fkey"
    );
    assert_eq!(run(&pool, UNMAP, &[s.env]).await, "ok");
    assert_eq!(run(&pool, delete, &[version]).await, "ok");
}

#[tokio::test]
async fn a_deleted_release_takes_its_archive_and_checks_and_leaves_try_and_rollout() {
    let pool = db().await;
    let s = seed(&pool).await;
    let old = release(&pool, s.project, 2).await;
    let archive = format!(
        "INSERT INTO airflow.archives (version, project_id, release_id, commit) \
         VALUES ($2, $1, $2, '{SHA}')"
    );
    assert_eq!(run(&pool, &archive, &[s.project, old]).await, "ok");
    let check = id_of(
        &pool,
        &format!(
            "INSERT INTO airflow.dag_checks (project_id, version, commit, image) \
             VALUES ($1, $2, '{SHA}', 'i') RETURNING id"
        ),
        &[s.project, old],
    )
    .await;
    let tried = id_of(&pool, TRY, &[s.project, s.env]).await;
    let dep = deployment(&pool, &s, "deploying").await;
    assert_eq!(
        run(
            &pool,
            "UPDATE airflow.tries SET dag_check_id = $2 WHERE id = $1",
            &[tried, check]
        )
        .await,
        "ok"
    );
    assert_eq!(
        run(
            &pool,
            "INSERT INTO airflow.rollouts (deployment_id, version, dag_check_id) \
             VALUES ($1, $2, $3)",
            &[dep, old, check]
        )
        .await,
        "ok"
    );
    assert_eq!(
        run(&pool, "DELETE FROM dbt.releases WHERE id = $1", &[old]).await,
        "ok"
    );
    let archives = "SELECT count(*) FROM airflow.archives WHERE version = $1";
    assert_eq!(count(&pool, archives, old).await, 0);
    let checks = "SELECT count(*) FROM airflow.dag_checks WHERE id = $1";
    assert_eq!(count(&pool, checks, check).await, 0);
    let kept_try = "SELECT count(*) FROM airflow.tries WHERE id = $1 AND dag_check_id IS NULL";
    assert_eq!(count(&pool, kept_try, tried).await, 1);
    let kept_rollout =
        "SELECT count(*) FROM airflow.rollouts WHERE deployment_id = $1 AND dag_check_id IS NULL";
    assert_eq!(count(&pool, kept_rollout, dep).await, 1);
}

#[tokio::test]
async fn safe_publish_and_a_mapping_exclude_each_other() {
    let pool = db().await;
    let s = seed(&pool).await;
    assert_eq!(run(&pool, SAFE_PUBLISH_ON, &[s.env]).await, "ok");
    assert_eq!(
        run(&pool, MAP, &[s.env, s.instance, s.project]).await,
        "environment_instances_safe_publish"
    );
    let off = "UPDATE dbt.environments SET wap = jsonb_set(wap, '{enabled}', 'false') \
               WHERE id = $1";
    assert_eq!(run(&pool, off, &[s.env]).await, "ok");
    map(&pool, &s).await;
    assert_eq!(
        run(&pool, SAFE_PUBLISH_ON, &[s.env]).await,
        "environments_airflow_safe_publish"
    );
    // Another setting of a mapped environment still changes.
    assert_eq!(run(&pool, off, &[s.env]).await, "ok");
    assert_eq!(run(&pool, UNMAP, &[s.env]).await, "ok");
    assert_eq!(run(&pool, SAFE_PUBLISH_ON, &[s.env]).await, "ok");
}

/// `first` in an open transaction, `second` from another connection; then the first commits.
/// Returns what `second` got. Neither side may wait for ever.
async fn one_after_the_other(
    pool: &PgPool,
    first: (&str, Vec<Uuid>),
    second: (&'static str, Vec<Uuid>),
) -> String {
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET LOCAL statement_timeout = '5s'")
        .execute(&mut *tx)
        .await
        .expect("timeout");
    let mut q = sqlx::query(sqlx::AssertSqlSafe(first.0.to_string()));
    for id in &first.1 {
        q = q.bind(*id);
    }
    q.execute(&mut *tx).await.expect("first writer");

    let other = pool.clone();
    let waiting = tokio::spawn(async move {
        let mut tx = other.begin().await.expect("begin");
        sqlx::query("SET LOCAL statement_timeout = '5s'")
            .execute(&mut *tx)
            .await
            .expect("timeout");
        let mut q = sqlx::query(second.0);
        for id in &second.1 {
            q = q.bind(*id);
        }
        let got = refused(q.execute(&mut *tx).await);
        if got == "ok" {
            tx.commit().await.expect("commit");
        }
        got
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !waiting.is_finished(),
        "the second writer did not wait for the first"
    );
    tx.commit().await.expect("commit");
    waiting.await.expect("join")
}

#[tokio::test]
async fn safe_publish_first_then_mapping() {
    let pool = db().await;
    let s = seed(&pool).await;
    let got = one_after_the_other(
        &pool,
        (SAFE_PUBLISH_ON, vec![s.env]),
        (MAP, vec![s.env, s.instance, s.project]),
    )
    .await;
    assert_eq!(got, "environment_instances_safe_publish");
}

#[tokio::test]
async fn mapping_first_then_safe_publish() {
    let pool = db().await;
    let s = seed(&pool).await;
    let got = one_after_the_other(
        &pool,
        (MAP, vec![s.env, s.instance, s.project]),
        (SAFE_PUBLISH_ON, vec![s.env]),
    )
    .await;
    assert_eq!(got, "environments_airflow_safe_publish");
}

/// The unmapping reads the holder under a lock: one taken a moment earlier counts.
#[tokio::test]
async fn unmapping_waits_for_who_is_taking_the_pointer() {
    let pool = db().await;
    let s = seed(&pool).await;
    map(&pool, &s).await;
    let got = one_after_the_other(
        &pool,
        (HOLD, vec![s.env, Uuid::new_v4()]),
        (UNMAP, vec![s.env]),
    )
    .await;
    assert_eq!(got, "pointers_held");
}

#[tokio::test]
async fn the_mapping_keeps_its_other_rules() {
    let pool = db().await;
    let s = seed(&pool).await;
    let prod = environment(&pool, s.project, "production").await;
    assert_eq!(
        run(&pool, MAP, &[prod, s.instance, s.project]).await,
        "environment_instances_tier"
    );
    let other = seed(&pool).await;
    assert_ne!(other.ws, s.ws);
    assert_eq!(
        run(&pool, MAP, &[s.env, other.instance, s.project]).await,
        "environment_instances_one_workspace"
    );
}

// ---------------------------------------------------------------------------------------------
// Upgrade
// ---------------------------------------------------------------------------------------------

const UPGRADE_DB: &str = "egret_test_migration_0336";

async fn private_db_before(version: i64) -> (PgPool, sqlx::postgres::PgConnectOptions) {
    let dsn = egret_test_db::url()
        .await
        .expect("test database (DATABASE_URL)");
    let base = sqlx::postgres::PgConnectOptions::from_str(&dsn).expect("parse DATABASE_URL");
    let mut admin = base.clone().connect().await.expect("connect");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {UPGRADE_DB} WITH (FORCE)"
    )))
    .execute(&mut admin)
    .await
    .expect("drop the previous run's database");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {UPGRADE_DB}")))
        .execute(&mut admin)
        .await
        .expect("create the private database");
    admin.close().await.ok();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(base.clone().database(UPGRADE_DB))
        .await
        .expect("connect the private database");
    for m in MIGRATOR.migrations.iter().filter(|m| m.version < version) {
        sqlx::raw_sql(m.sql.clone())
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("migration {} failed to apply: {e}", m.version));
    }
    (pool, base)
}

#[tokio::test]
async fn an_upgrade_gives_every_mapping_its_pointer() {
    let (pool, base) = private_db_before(335).await;
    let s = seed(&pool).await;
    map(&pool, &s).await;
    for m in MIGRATOR.migrations.iter().filter(|m| m.version >= 335) {
        sqlx::raw_sql(m.sql.clone())
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("migration {} failed to apply: {e}", m.version));
    }
    assert_eq!(count(&pool, POINTERS, s.env).await, 1);
    let folder: String = sqlx::query_scalar("SELECT dags_folder FROM dbt.projects WHERE id = $1")
        .bind(s.project)
        .fetch_one(&pool)
        .await
        .expect("folder");
    assert_eq!(folder, "dags");
    pool.close().await;
    let mut admin = base.connect().await.expect("connect");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {UPGRADE_DB} WITH (FORCE)"
    )))
    .execute(&mut admin)
    .await
    .expect("drop");
    admin.close().await.ok();
}
