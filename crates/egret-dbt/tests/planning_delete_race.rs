//! Deleting a parent while a merge closes the parent and its child: never a deadlock (40P01).

mod common;

use common::{Fixture, User};
use egret_dbt_api::DbtPlanningCloseReason;
use egret_metastore::Db;
use serde_json::{json, Value};
use uuid::Uuid;

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

async fn create(fx: &Fixture, who: &User, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json("POST", "/plan/issues", Some(who), true, &body.to_string())
        .await
}

async fn patch(fx: &Fixture, who: &User, n: i32, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json(
        "PATCH",
        &format!("/plan/issues/{n}"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn issue_id(fx: &Fixture, number: i32) -> Uuid {
    sqlx::query_scalar("SELECT id FROM dbt.plan_issues WHERE workspace_id = $1 AND number = $2")
        .bind(fx.ws.0)
        .bind(number)
        .fetch_one(&fx.db.pool)
        .await
        .expect("issue id")
}

/// Waits until at least `n` other backends of this database wait on a lock while their
/// current query names `dbt.plan_issues`.
async fn wait_for_issue_waiters(db: &Db, n: i64) {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT b.pid) FROM pg_locks b \
               JOIN pg_stat_activity a ON a.pid = b.pid \
              WHERE NOT b.granted \
                AND a.datname = current_database() \
                AND b.pid <> pg_backend_pid() \
                AND b.locktype IN ('transactionid', 'tuple') \
                AND a.query ILIKE '%dbt.plan_issues%'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {n} waiter(s) on dbt.plan_issues");
}

/// A merge closing both a child and its parent while someone deletes the parent: the
/// two writers must never deadlock (40P01). Forced: a test transaction holds the child's
/// row; the closer queues behind it (locking by number), the delete queues behind the
/// closer; letting go lets the closer take the child first, and the old lock order
/// (parent, then children in any order) would deadlock.
#[tokio::test]
async fn closing_while_deleting_the_parent_never_deadlocks() {
    use egret_dbt::planning::store::{self, Actor};

    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    // Child is #1, parent is #2 (the lock order that deadlocks the old delete).
    let (status, child) = create(&fx, &writer, json!({"title": "Child"})).await;
    assert_eq!(status, 201, "{child}");
    let (status, parent) = create(&fx, &writer, json!({"title": "Parent"})).await;
    assert_eq!(status, 201, "{parent}");
    let (status, body) = patch(&fx, &writer, 1, json!({"parent": 2})).await;
    assert_eq!(status, 200, "{body}");
    let child_id = issue_id(&fx, 1).await;
    let parent_id = issue_id(&fx, 2).await;

    // Hold the child's row: the closer queues at its first lock, then the delete queues
    // behind the closer.
    let mut hold = fx.db.pool.begin().await.unwrap();
    sqlx::query(
        "SELECT id FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2 FOR NO KEY UPDATE",
    )
    .bind(fx.ws.0)
    .bind(child_id)
    .execute(&mut *hold)
    .await
    .unwrap();

    let closer = {
        let pool = fx.db.pool.clone();
        let ws = fx.ws.0;
        let nobody = writer.id;
        tokio::spawn(async move {
            let mut tx = pool.begin().await.unwrap();
            let res = store::close(
                &mut tx,
                ws,
                &Actor::User(nobody),
                &[child_id, parent_id],
                DbtPlanningCloseReason::Completed,
            )
            .await;
            if res.is_ok() {
                tx.commit().await.unwrap();
            }
            res.map(|_| ())
        })
    };
    wait_for_issue_waiters(&fx.db, 1).await;

    let deleting = {
        let pool = fx.db.pool.clone();
        let ws = fx.ws.0;
        let nobody = writer.id;
        tokio::spawn(async move {
            let mut tx = pool.begin().await.unwrap();
            let res = store::delete(&mut tx, ws, nobody, 2).await;
            if res.is_ok() {
                tx.commit().await.unwrap();
            }
            res
        })
    };
    // Give the delete time to reach its second lock (the child) while still holding the parent.
    wait_for_issue_waiters(&fx.db, 2).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Let them go.
    hold.rollback().await.unwrap();
    let closer_res = closer.await.unwrap();
    let delete_res = deleting.await.unwrap();
    assert!(closer_res.is_ok(), "closer failed: {closer_res:?}");
    assert!(delete_res.is_ok(), "delete failed: {delete_res:?}");

    // The child is free (top-level) and closed; the parent is deleted.
    let row: (Option<Uuid>, String) = sqlx::query_as(
        "SELECT parent_id, status FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2",
    )
    .bind(fx.ws.0)
    .bind(child_id)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(row.0, None, "the child became a top issue");
    assert_eq!(row.1, "done", "the closer closed it");
    let deleted: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT deleted_at FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2",
    )
    .bind(fx.ws.0)
    .bind(parent_id)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert!(deleted.is_some(), "the parent was soft-deleted");
}
