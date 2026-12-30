//! A milestone closed or deleted while an issue write sets it answers `milestone_not_found`,
//! never a closed milestone accepted from a stale read and never a 500 (FK violation).

mod common;

use common::{Fixture, User};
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

fn spawn_patch(
    router: axum::Router,
    slug: String,
    token: String,
    n: i32,
    body: Value,
) -> tokio::task::JoinHandle<(axum::http::StatusCode, Value)> {
    tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("PATCH")
            .uri(format!("/api/ws/{slug}/dbt/plan/issues/{n}"))
            .header("Cookie", format!("egret_session={token}; egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
            .header("Content-Type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let resp = tower::ServiceExt::oneshot(router, req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    })
}

/// Waits until at least one other backend of this database waits on a lock while its
/// current query names `dbt.plan_issues` or `dbt.plan_milestones`.
async fn wait_for_plan_waiter(db: &Db) {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT b.pid) FROM pg_locks b \
               JOIN pg_stat_activity a ON a.pid = b.pid \
              WHERE NOT b.granted \
                AND a.datname = current_database() \
                AND b.pid <> pg_backend_pid() \
                AND b.locktype IN ('transactionid', 'tuple') \
                AND (a.query ILIKE '%dbt.plan_milestones%' \
                     OR a.query ILIKE '%dbt.plan_issues%')",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting >= 1 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for a writer blocked on the milestone row");
}

#[tokio::test]
async fn a_milestone_changed_under_the_write_is_not_found() {
    for delete_it in [false, true] {
        let fx = setup().await;
        let writer = fx.member("dbt_plan_writer").await;
        let (_, issue) = create(&fx, &writer, json!({"title": "Takes a milestone"})).await;
        let n = issue["number"].as_i64().unwrap() as i32;
        let ms: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.plan_milestones (workspace_id, title) \
             VALUES ($1, 'Sprint') RETURNING id",
        )
        .bind(fx.ws.0)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();

        // Hold the milestone row so the write blocks while we change it, then let go.
        let mut hold = fx.db.pool.begin().await.unwrap();
        sqlx::query(
            "SELECT id FROM dbt.plan_milestones WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(fx.ws.0)
        .bind(ms)
        .execute(&mut *hold)
        .await
        .unwrap();

        let writer_task = spawn_patch(
            fx.router.clone(),
            fx.slug.clone(),
            writer.token.clone(),
            n,
            json!({"milestone": ms}),
        );
        wait_for_plan_waiter(&fx.db).await;

        if delete_it {
            sqlx::query("DELETE FROM dbt.plan_milestones WHERE workspace_id = $1 AND id = $2")
                .bind(fx.ws.0)
                .bind(ms)
                .execute(&mut *hold)
                .await
                .unwrap();
        } else {
            sqlx::query(
                "UPDATE dbt.plan_milestones SET closed_at = now() \
                 WHERE workspace_id = $1 AND id = $2",
            )
            .bind(fx.ws.0)
            .bind(ms)
            .execute(&mut *hold)
            .await
            .unwrap();
        }
        hold.commit().await.unwrap();

        let (status, body) = writer_task.await.unwrap();
        assert_eq!(
            status, 422,
            "delete={delete_it}: a milestone gone or closed under the write: {body}"
        );
        assert_eq!(
            body["code"], "plan_milestone_not_found",
            "delete={delete_it}"
        );
        let stored: Option<Uuid> = sqlx::query_scalar(
            "SELECT milestone_id FROM dbt.plan_issues WHERE workspace_id = $1 AND number = $2",
        )
        .bind(fx.ws.0)
        .bind(n)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
        assert_eq!(
            stored, None,
            "delete={delete_it}: the issue took no milestone"
        );
    }
}
