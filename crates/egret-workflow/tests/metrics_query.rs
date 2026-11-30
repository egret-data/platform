//! The metrics read repository and its four read routes (package #15b Task 1):
//!
//! ```text
//! GET /api/ws/{workspace}/workflows/metrics/executions/{execution}
//! GET /api/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}
//! GET /api/ws/{workspace}/workflows/metrics/names/{namespace}/{flow}/{taskId}
//! GET /api/ws/{workspace}/workflows/metrics/tasks/{namespace}/{flow}
//! ```
//!
//! Run with:
//!   export DATABASE_URL=postgres://egret:egret@127.0.0.1:55436/egret_test
//!   cargo test -p egret-workflow --test metrics_query

use egret_metastore::Db;
use egret_workflow::metrics::{
    find_by_execution, flow_metric_names, task_metric_names, tasks_with_metrics,
};
use egret_workflow::repo::Page;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

const FLOW: &str = "id: flow\nnamespace: ns\ntasks:\n  - id: x\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";

async fn start(db: &Db, ws: Uuid, flow: Uuid) -> Uuid {
    egret_workflow::worker::start_execution(&db.pool, ws, Some(flow), FLOW, json!({}))
        .await
        .expect("start execution")
}

async fn metric(
    pool: &sqlx::PgPool,
    ws: Uuid,
    ex: Uuid,
    run: Uuid,
    task: &str,
    name: &str,
    secs: f64,
) {
    sqlx::query(
        "INSERT INTO workflow.metrics (workspace_id, execution_id, task_run_id, task_id, \
           namespace, flow_key, type, name, value, tags, timestamp) \
         VALUES ($1, $2, $3, $4, 'ns', 'flow', 'counter', $5, 1.5, '{\"k\":\"v\"}', \
                 '2026-11-30T10:00:00Z'::timestamptz + make_interval(secs => $6))",
    )
    .bind(ws)
    .bind(ex)
    .bind(run)
    .bind(task)
    .bind(name)
    .bind(secs)
    .execute(pool)
    .await
    .expect("seed metric");
}

struct Seed {
    ws: Uuid,
    user: egret_core::UserId,
    ws2: Uuid,
    user2: egret_core::UserId,
    exec_a: Uuid,
    exec_c: Uuid,
    run_x: Uuid,
    app: common::App,
}

/// ws1: exec A (task x: m1,m2 ; task y: m1), exec B (task x: m1);
/// ws2: exec C (task z: m9).
async fn seed(pool: &sqlx::PgPool) -> Seed {
    egret_test_db::assert_database_url_is_exported();
    let db = Db { pool: pool.clone() };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:manage", "workflow:read"]).await;
    let (ws2, user2) = common::seed_workspace(&db).await;
    common::grant(&db, ws2, user2, &["workflow:manage", "workflow:read"]).await;
    let app = common::app(&db).await;
    let flow1 = common::seed_flow(&db, ws, user, FLOW, "draft").await;
    let flow2 = common::seed_flow(&db, ws2, user2, FLOW, "draft").await;
    let exec_a = start(&db, ws, flow1).await;
    let exec_b = start(&db, ws, flow1).await;
    let exec_c = start(&db, ws2, flow2).await;
    let run_x = Uuid::new_v4();
    metric(pool, ws, exec_a, run_x, "x", "m1", 0.0).await;
    metric(pool, ws, exec_a, run_x, "x", "m2", 1.0).await;
    metric(pool, ws, exec_a, Uuid::new_v4(), "y", "m1", 2.0).await;
    metric(pool, ws, exec_b, Uuid::new_v4(), "x", "m1", 3.0).await;
    metric(pool, ws2, exec_c, Uuid::new_v4(), "z", "m9", 4.0).await;
    Seed {
        ws,
        user,
        ws2,
        user2,
        exec_a,
        exec_c,
        run_x,
        app,
    }
}

fn pg() -> Page {
    Page::default()
}

#[sqlx::test(migrations = "../../migrations")]
async fn metrics_query_filters_and_isolates(pool: sqlx::PgPool) {
    let s = seed(&pool).await;
    let all = find_by_execution(&pool, s.ws, s.exec_a, None, None, pg())
        .await
        .unwrap();
    assert_eq!(all.total, 3);
    assert_eq!(all.rows.len(), 3);
    // newest first
    assert_eq!(all.rows[0].task_id, "y");
    assert_eq!(all.rows[0].tags, json!({"k": "v"}));
    assert_eq!(all.rows[0].kind, "counter");
    // workspace isolation: ws1 cannot read ws2's execution
    let foreign = find_by_execution(&pool, s.ws, s.exec_c, None, None, pg())
        .await
        .unwrap();
    assert!(foreign.rows.is_empty());
    assert_eq!(foreign.total, 0);
    let by_task = find_by_execution(&pool, s.ws, s.exec_a, Some("x"), None, pg())
        .await
        .unwrap();
    assert_eq!(by_task.total, 2);
    let by_run = find_by_execution(&pool, s.ws, s.exec_a, None, Some(s.run_x), pg())
        .await
        .unwrap();
    assert_eq!(by_run.total, 2);
    let none = find_by_execution(&pool, s.ws, s.exec_a, Some("y"), Some(s.run_x), pg())
        .await
        .unwrap();
    assert_eq!(none.total, 0);
    // paging: total is the whole match
    let p = find_by_execution(
        &pool,
        s.ws,
        s.exec_a,
        None,
        None,
        Page {
            limit: 1,
            offset: 1,
        },
    )
    .await
    .unwrap();
    assert_eq!((p.rows.len(), p.total), (1, 3));
    assert_eq!(p.rows[0].name, "m2");

    assert_eq!(
        flow_metric_names(&pool, s.ws, "ns", "flow").await.unwrap(),
        vec!["m1", "m2"]
    );
    assert_eq!(
        task_metric_names(&pool, s.ws, "ns", "flow", "x")
            .await
            .unwrap(),
        vec!["m1", "m2"]
    );
    assert_eq!(
        task_metric_names(&pool, s.ws, "ns", "flow", "y")
            .await
            .unwrap(),
        vec!["m1"]
    );
    assert_eq!(
        tasks_with_metrics(&pool, s.ws, "ns", "flow").await.unwrap(),
        vec!["x", "y"]
    );
    assert_eq!(
        tasks_with_metrics(&pool, s.ws2, "ns", "flow")
            .await
            .unwrap(),
        vec!["z"]
    );
}

fn base(ws: Uuid) -> String {
    format!("/api/ws/{ws}/workflows/metrics")
}

#[sqlx::test(migrations = "../../migrations")]
async fn execution_route_pages_and_filters(pool: sqlx::PgPool) {
    let s = seed(&pool).await;
    let url = format!("{}/executions/{}", base(s.ws), s.exec_a);
    let res = common::get(&s.app, &url, s.user).await;
    assert_eq!(res.status(), 200);
    let body: Value = common::json(res).await;
    assert_eq!(body["total"], 3);
    assert_eq!(body["limit"], 50);
    assert_eq!(body["offset"], 0);
    assert_eq!(body["rows"].as_array().unwrap().len(), 3);
    assert_eq!(body["rows"][0]["name"], "m1");
    assert_eq!(body["rows"][0]["type"], "counter");
    let res = common::get(&s.app, &format!("{url}?taskId=x&limit=1"), s.user).await;
    let body = common::json(res).await;
    assert_eq!(body["total"], 2);
    assert_eq!(body["limit"], 1);
    assert_eq!(body["rows"].as_array().unwrap().len(), 1);
    let res = common::get(&s.app, &format!("{url}?taskRunId={}", s.run_x), s.user).await;
    assert_eq!(common::json(res).await["total"], 2);
    // another workspace's member, naming its own workspace: nothing leaks
    let res = common::get(
        &s.app,
        &format!("{}/executions/{}", base(s.ws2), s.exec_a),
        s.user2,
    )
    .await;
    assert_eq!(res.status(), 200);
    let body = common::json(res).await;
    assert_eq!(body["total"], 0);
    assert!(body["rows"].as_array().unwrap().is_empty());
    // not a member of ws: refused
    let res = common::get(&s.app, &url, s.user2).await;
    assert!(res.status() == 403 || res.status() == 404);
}

#[sqlx::test(migrations = "../../migrations")]
async fn names_and_tasks_routes(pool: sqlx::PgPool) {
    let s = seed(&pool).await;
    let b = base(s.ws);
    let res = common::get(&s.app, &format!("{b}/names/ns/flow"), s.user).await;
    assert_eq!(res.status(), 200);
    assert_eq!(common::json(res).await, json!(["m1", "m2"]));
    let res = common::get(&s.app, &format!("{b}/names/ns/flow/y"), s.user).await;
    assert_eq!(common::json(res).await, json!(["m1"]));
    let res = common::get(&s.app, &format!("{b}/tasks/ns/flow"), s.user).await;
    assert_eq!(common::json(res).await, json!(["x", "y"]));
    // the other workspace sees only its own
    let b2 = base(s.ws2);
    let res = common::get(&s.app, &format!("{b2}/tasks/ns/flow"), s.user2).await;
    assert_eq!(common::json(res).await, json!(["z"]));
    let res = common::get(&s.app, &format!("{b2}/names/ns/flow/x"), s.user2).await;
    assert_eq!(common::json(res).await, json!([]));
    // not a member: refused
    let res = common::get(&s.app, &format!("{b}/tasks/ns/flow"), s.user2).await;
    assert!(res.status() == 403 || res.status() == 404);
}
