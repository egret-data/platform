//! Who holds what an Airflow instance loads for a project: one holder at a time, also against
//! an unmap and against the removal of the instance.

mod common;

use std::sync::Arc;

use common::Fixture;
use egret_dbt::pointer::{let_go, lock, take, Holder};
use sqlx::PgPool;
use tokio::sync::Barrier;
use uuid::Uuid;

const ROUNDS: usize = 20;

struct Mapping {
    project: Uuid,
    env: Uuid,
    instance: Uuid,
}

async fn one(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> Uuid {
    let mut q = sqlx::query_scalar(sql);
    for id in ids {
        q = q.bind(*id);
    }
    q.fetch_one(pool).await.expect(sql)
}

/// A project with one environment, mapped to a running instance.
async fn mapping(fx: &Fixture) -> Mapping {
    let pool = &fx.db.pool;
    let database = common::engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let tag = Uuid::new_v4().simple().to_string()[..12].to_string();
    let project: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, default_branch, \
         engine_database_id, dev_catalog, dbt_version) \
         VALUES ($1, $2, 'https://git.example.test:1/a/b.git', 'main', $3, 'dev', '1.10') \
         RETURNING id",
    )
    .bind(fx.ws.0)
    .bind(&tag)
    .bind(database)
    .fetch_one(pool)
    .await
    .expect("project");
    let env = one(
        pool,
        "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
         target_schema, dbt_version, run_as_principal) \
         VALUES ($1, 'staging', 'staging', 'a', 's', '1.10', 'svc') \
         RETURNING id",
        &[project],
    )
    .await;
    // One live instance per workspace and tier: the rounds share it or make their own workspace.
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM airflow.instances WHERE workspace_id = $1 AND phase <> 'deleted'",
    )
    .bind(fx.ws.0)
    .fetch_optional(pool)
    .await
    .expect("instance");
    let instance = match existing {
        Some(id) => id,
        None => sqlx::query_scalar(
            "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
             phase, max_task_pods) VALUES ($1, $1, $2, 't', 'non_production', 'running', 5) \
             RETURNING id",
        )
        .bind(format!("a{tag}"))
        .bind(fx.ws.0)
        .fetch_one(pool)
        .await
        .expect("instance"),
    };
    sqlx::query(
        "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(env)
    .bind(instance)
    .bind(project)
    .execute(pool)
    .await
    .expect("map");
    Mapping {
        project,
        env,
        instance,
    }
}

/// Locks and takes, and says whether `by` holds it now. `false` also when the mapping is gone.
async fn grab(pool: PgPool, project: Uuid, env: Uuid, by: Holder, go: Arc<Barrier>) -> bool {
    let mut tx = pool.begin().await.expect("begin");
    go.wait().await;
    let taken = match lock(&mut tx, project, env).await.expect("lock") {
        Some(p) => take(&mut tx, &p, &by).await.expect("take"),
        None => false,
    };
    tx.commit().await.expect("commit");
    taken
}

async fn holder(pool: &PgPool, env: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT holder_id FROM airflow.pointers WHERE environment_id = $1")
        .bind(env)
        .fetch_optional(pool)
        .await
        .expect("pointer")
        .flatten()
}

#[tokio::test]
async fn of_two_takes_one_wins() {
    let fx = Fixture::new().await;
    let m = mapping(&fx).await;
    for _ in 0..ROUNDS {
        let go = Arc::new(Barrier::new(2));
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let grab = |by| grab(fx.db.pool.clone(), m.project, m.env, by, go.clone());
        let (first, second) = tokio::join!(grab(Holder::Try(a)), grab(Holder::Deployment(b)));
        assert!(first != second, "{first} {second}");
        assert_eq!(
            holder(&fx.db.pool, m.env).await,
            Some(if first { a } else { b })
        );
        sqlx::query(
            "UPDATE airflow.pointers SET holder_kind = NULL, holder_id = NULL, held_since = NULL",
        )
        .execute(&fx.db.pool)
        .await
        .expect("free");
    }
}

/// The statements of an unmap.
async fn unmap(pool: PgPool, env: Uuid, go: Arc<Barrier>) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    go.wait().await;
    sqlx::query("DELETE FROM airflow.environment_instances WHERE environment_id = $1")
        .bind(env)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// The statements of the removal of an instance.
async fn remove(pool: PgPool, instance: Uuid, go: Arc<Barrier>) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    go.wait().await;
    sqlx::query("SELECT id FROM airflow.instances WHERE id = $1 FOR UPDATE")
        .bind(instance)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM airflow.environment_instances WHERE instance_id = $1")
        .bind(instance)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE airflow.instances SET desired = 'deleted' WHERE id = $1")
        .bind(instance)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// One of the two wins: a holder and the mapping stays, or no mapping and no holder.
fn one_of_them(taken: bool, gone: Result<(), sqlx::Error>) {
    match gone {
        Ok(()) => assert!(!taken, "a held mapping was removed"),
        Err(e) => {
            assert!(taken, "nobody holds it, and it was refused: {e}");
            let constraint = e.as_database_error().and_then(|d| d.constraint());
            assert_eq!(constraint, Some("pointers_held"), "{e}");
        }
    }
}

#[tokio::test]
async fn a_take_against_an_unmap() {
    let fx = Fixture::new().await;
    for _ in 0..ROUNDS {
        let m = mapping(&fx).await;
        let go = Arc::new(Barrier::new(2));
        let (taken, gone) = tokio::join!(
            grab(
                fx.db.pool.clone(),
                m.project,
                m.env,
                Holder::Try(Uuid::new_v4()),
                go.clone()
            ),
            unmap(fx.db.pool.clone(), m.env, go)
        );
        one_of_them(taken, gone);
        sqlx::query(
            "UPDATE airflow.pointers SET holder_kind = NULL, holder_id = NULL, held_since = NULL",
        )
        .execute(&fx.db.pool)
        .await
        .expect("free");
    }
}

#[tokio::test]
async fn a_take_against_the_removal_of_the_instance() {
    let fx = Fixture::new().await;
    for _ in 0..ROUNDS {
        let m = mapping(&fx).await;
        let go = Arc::new(Barrier::new(2));
        let (taken, gone) = tokio::join!(
            grab(
                fx.db.pool.clone(),
                m.project,
                m.env,
                Holder::Try(Uuid::new_v4()),
                go.clone()
            ),
            remove(fx.db.pool.clone(), m.instance, go)
        );
        one_of_them(taken, gone);
        // The next round maps to a new instance.
        sqlx::query(
            "UPDATE airflow.pointers SET holder_kind = NULL, holder_id = NULL, held_since = NULL",
        )
        .execute(&fx.db.pool)
        .await
        .expect("free");
        sqlx::query(
            "UPDATE airflow.instances SET desired = 'deleted', phase = 'deleted' WHERE id = $1",
        )
        .bind(m.instance)
        .execute(&fx.db.pool)
        .await
        .expect("retire");
    }
}

#[tokio::test]
async fn the_holder_takes_again_and_a_stranger_lets_nothing_go() {
    let fx = Fixture::new().await;
    let m = mapping(&fx).await;
    let mine = Holder::Deployment(Uuid::new_v4());
    let mut tx = fx.db.pool.begin().await.expect("begin");
    let p = lock(&mut tx, m.project, m.env)
        .await
        .expect("lock")
        .expect("mapped");
    assert_eq!(p.instance_id, m.instance);
    assert!(p.instance_ready);
    assert!(p.holder.is_none() && p.version.is_none());
    assert!(take(&mut tx, &p, &mine).await.expect("take"));
    let since = lock(&mut tx, m.project, m.env)
        .await
        .expect("lock")
        .expect("mapped")
        .holder
        .expect("held")
        .1;
    assert!(take(&mut tx, &p, &mine).await.expect("again"));
    // The same id of the other kind is somebody else.
    let Holder::Deployment(id) = mine else {
        unreachable!()
    };
    for stranger in [Holder::Try(id), Holder::Deployment(Uuid::new_v4())] {
        assert!(!take(&mut tx, &p, &stranger).await.expect("stranger"));
        let_go(&mut tx, &p, &stranger).await.expect("let go");
        let now = lock(&mut tx, m.project, m.env).await.expect("lock");
        assert_eq!(now.expect("mapped").holder, Some((mine, since)));
    }
    let_go(&mut tx, &p, &mine).await.expect("let go");
    let now = lock(&mut tx, m.project, m.env).await.expect("lock");
    assert!(now.expect("mapped").holder.is_none());
}

#[tokio::test]
async fn the_pointer_says_whether_its_instance_is_ready_and_none_without_a_mapping() {
    let fx = Fixture::new().await;
    let m = mapping(&fx).await;
    for (set, ready) in [
        ("phase = 'degraded'", true),
        ("phase = 'starting'", false),
        ("phase = 'running', desired = 'stopped'", false),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE airflow.instances SET {set} WHERE id = $1"
        )))
        .bind(m.instance)
        .execute(&fx.db.pool)
        .await
        .expect(set);
        let mut tx = fx.db.pool.begin().await.expect("begin");
        let p = lock(&mut tx, m.project, m.env).await.expect("lock");
        assert_eq!(p.expect("mapped").instance_ready, ready, "{set}");
    }
    let mut tx = fx.db.pool.begin().await.expect("begin");
    for (project, env) in [(Uuid::new_v4(), m.env), (m.project, Uuid::new_v4())] {
        assert!(lock(&mut tx, project, env).await.expect("lock").is_none());
    }
}
