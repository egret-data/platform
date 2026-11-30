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
    aggregate, find_by_execution, flow_metric_names, task_metric_names, tasks_with_metrics,
    Aggregation,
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
    // `require_exec`, like the logs / outputs routes: an execution of another
    // workspace is a 404, never an empty page.
    assert_eq!(res.status(), 404);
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

// ---------- aggregation (Task 2) ----------

async fn timed(pool: &sqlx::PgPool, ws: Uuid, ex: Uuid, task: &str, name: &str, v: f64, ts: &str) {
    sqlx::query(
        "INSERT INTO workflow.metrics (workspace_id, execution_id, task_run_id, task_id, \
           namespace, flow_key, type, name, value, tags, timestamp) \
         VALUES ($1, $2, $3, $4, 'ns', 'flow', 'counter', $5, $6, '{}', $7::timestamptz)",
    )
    .bind(ws)
    .bind(ex)
    .bind(Uuid::new_v4())
    .bind(task)
    .bind(name)
    .bind(v)
    .bind(ts)
    .execute(pool)
    .await
    .expect("seed timed metric");
}

fn t(s: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(s)
        .unwrap()
        .with_timezone(&chrono::Utc)
}

/// Metric `tm`: hour 10 holds 10 + 20 (task x) and 4 (task y); hour 11 is
/// empty; hour 12 holds 5. One point is past the window, one is in ws2.
async fn seed_timed(pool: &sqlx::PgPool) -> Seed {
    let s = seed(pool).await;
    timed(
        pool,
        s.ws,
        s.exec_a,
        "x",
        "tm",
        10.0,
        "2026-11-30T10:05:00Z",
    )
    .await;
    timed(
        pool,
        s.ws,
        s.exec_a,
        "x",
        "tm",
        20.0,
        "2026-11-30T10:50:00Z",
    )
    .await;
    timed(pool, s.ws, s.exec_a, "y", "tm", 4.0, "2026-11-30T10:10:00Z").await;
    timed(pool, s.ws, s.exec_a, "x", "tm", 5.0, "2026-11-30T12:00:00Z").await;
    timed(
        pool,
        s.ws,
        s.exec_a,
        "x",
        "tm",
        999.0,
        "2026-11-30T20:00:00Z",
    )
    .await;
    timed(
        pool,
        s.ws2,
        s.exec_c,
        "x",
        "tm",
        777.0,
        "2026-11-30T10:06:00Z",
    )
    .await;
    s
}

#[sqlx::test(migrations = "../../migrations")]
async fn metrics_aggregate_dense_buckets_and_functions(pool: sqlx::PgPool) {
    let s = seed_timed(&pool).await;
    // 7.5h span -> hour buckets
    let (start, end) = (t("2026-11-30T10:00:00Z"), t("2026-11-30T17:30:00Z"));
    let run = |task, agg| aggregate(&pool, s.ws, "ns", "flow", task, "tm", start, end, agg);
    let a = run(None, Aggregation::Sum).await.unwrap();
    assert_eq!(a.group_by, "hour");
    assert_eq!(a.aggregations.len(), 8);
    assert_eq!(a.aggregations[0].value, 34.0);
    assert_eq!(a.aggregations[0].name.as_deref(), Some("tm"));
    assert_eq!(a.aggregations[0].date, t("2026-11-30T10:00:00Z"));
    assert_eq!(a.aggregations[1].value, 0.0);
    assert_eq!(a.aggregations[1].name, None);
    assert_eq!(a.aggregations[2].value, 5.0);
    assert!(a.aggregations[3..].iter().all(|b| b.value == 0.0));
    let avg = run(None, Aggregation::Avg).await.unwrap();
    assert_eq!(avg.aggregations[0].value, 34.0 / 3.0);
    let min = run(None, Aggregation::Min).await.unwrap();
    assert_eq!(min.aggregations[0].value, 4.0);
    let max = run(None, Aggregation::Max).await.unwrap();
    assert_eq!(max.aggregations[0].value, 20.0);
    // task-scoped
    let y = run(Some("y"), Aggregation::Sum).await.unwrap();
    assert_eq!(y.aggregations[0].value, 4.0);
    assert_eq!(y.aggregations[2].value, 0.0);
    // another workspace sees only its own
    let o = aggregate(
        &pool,
        s.ws2,
        "ns",
        "flow",
        None,
        "tm",
        start,
        end,
        Aggregation::Sum,
    )
    .await
    .unwrap();
    assert_eq!(o.aggregations[0].value, 777.0);
    // the unit follows the span: 3 days -> day; 20 minutes -> minute
    let d = aggregate(
        &pool,
        s.ws,
        "ns",
        "flow",
        None,
        "tm",
        t("2026-11-28T00:00:00Z"),
        t("2026-11-30T23:00:00Z"),
        Aggregation::Sum,
    )
    .await
    .unwrap();
    assert_eq!(d.group_by, "day");
    assert_eq!(d.aggregations.len(), 3);
    let m = aggregate(
        &pool,
        s.ws,
        "ns",
        "flow",
        None,
        "tm",
        t("2026-11-30T10:00:00Z"),
        t("2026-11-30T10:20:00Z"),
        Aggregation::Sum,
    )
    .await
    .unwrap();
    assert_eq!(m.group_by, "minute");
    assert_eq!(m.aggregations.len(), 21);
    // an empty window is still a dense zero series
    let e = aggregate(
        &pool,
        s.ws,
        "ns",
        "flow",
        None,
        "nope",
        start,
        end,
        Aggregation::Sum,
    )
    .await
    .unwrap();
    assert_eq!(e.aggregations.len(), 8);
    assert!(e
        .aggregations
        .iter()
        .all(|b| b.value == 0.0 && b.name.is_none()));
}

#[test]
fn aggregation_parses_and_rejects() {
    assert_eq!(Aggregation::parse("avg").unwrap().sql(), "avg");
    assert_eq!(Aggregation::default().sql(), "sum");
    assert!(Aggregation::parse("sum; drop table x").is_err());
}

#[sqlx::test(migrations = "../../migrations")]
async fn aggregate_routes(pool: sqlx::PgPool) {
    let s = seed_timed(&pool).await;
    let b = base(s.ws);
    let win = "startDate=2026-11-30T10:00:00Z&endDate=2026-11-30T17:30:00Z";
    let res = common::get(&s.app, &format!("{b}/aggregates/ns/flow/tm?{win}"), s.user).await;
    assert_eq!(res.status(), 200);
    let body: Value = common::json(res).await;
    assert_eq!(body["group_by"], "hour");
    assert_eq!(body["aggregations"].as_array().unwrap().len(), 8);
    assert_eq!(body["aggregations"][0]["value"], 34.0);
    assert_eq!(body["aggregations"][1]["name"], Value::Null);
    let res = common::get(
        &s.app,
        &format!("{b}/aggregates/ns/flow/y/tm?{win}&aggregation=max"),
        s.user,
    )
    .await;
    let body: Value = common::json(res).await;
    assert_eq!(body["aggregations"][0]["value"], 4.0);
    // bad aggregation / date / reversed window -> 400
    for q in [
        "aggregation=median",
        "startDate=yesterday",
        "startDate=2026-11-30T16:00:00Z&endDate=2026-11-30T10:00:00Z",
    ] {
        let res = common::get(&s.app, &format!("{b}/aggregates/ns/flow/tm?{q}"), s.user).await;
        assert_eq!(res.status(), 400, "{q}");
    }
    // defaults: 30-day window -> day buckets
    let res = common::get(&s.app, &format!("{b}/aggregates/ns/flow/tm"), s.user).await;
    assert_eq!(common::json(res).await["group_by"], "day");
    // not a member: refused
    let res = common::get(&s.app, &format!("{b}/aggregates/ns/flow/tm"), s.user2).await;
    assert!(res.status() == 403 || res.status() == 404);
}

/// A fresh user with NO workspace role, holding `workflow:read` on the single
/// flow `flow` (the object-scope row the share API writes).
async fn read_guest_on(db: &Db, owner: egret_core::UserId, flow: Uuid) -> egret_core::UserId {
    let uid: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status, password_hash) \
         VALUES ($1, 'g', 'local', 'active', 'x') RETURNING id",
    )
    .bind(format!("g_{}@t.local", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("guest");
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(format!("test_metrics_share_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("role");
    sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, 'workflow:read')")
        .bind(role)
        .execute(&db.pool)
        .await
        .expect("perm");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect, granted_by) \
         VALUES ('user', $1, $2, 'object', 'workflow', $3, 'allow', $4)",
    )
    .bind(uid)
    .bind(role)
    .bind(flow)
    .bind(owner.0)
    .execute(&db.pool)
    .await
    .expect("share");
    egret_core::UserId(uid)
}

/// The metric routes gate at OBJECT level (like the logs / outputs routes): a
/// caller holding `workflow:read` on one flow only reads that flow's metrics
/// and is refused (403) another flow's, on every one of the 6 routes.
#[sqlx::test(migrations = "../../migrations")]
async fn metric_routes_are_gated_at_object_level(pool: sqlx::PgPool) {
    egret_test_db::assert_database_url_is_exported();
    let db = Db { pool: pool.clone() };
    let (ws, owner) = common::seed_workspace(&db).await;
    common::grant(&db, ws, owner, &["workflow:manage", "workflow:read"]).await;
    let other_yaml = "id: other\nnamespace: ns\ntasks:\n  - id: x\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";
    let flow = common::seed_flow(&db, ws, owner, FLOW, "draft").await;
    let other = common::seed_flow(&db, ws, owner, other_yaml, "draft").await;
    let ex = start(&db, ws, flow).await;
    let ex_other = start(&db, ws, other).await;
    metric(&pool, ws, ex, Uuid::new_v4(), "x", "m1", 0.0).await;
    let guest = read_guest_on(&db, owner, flow).await;
    // Built AFTER the grants: the PDP snapshots them.
    let app = common::app(&db).await;
    let b = base(ws);
    let win = "startDate=2026-11-30T10:00:00Z&endDate=2026-11-30T11:00:00Z";

    // The granted flow and its execution: reachable.
    for url in [
        format!("{b}/executions/{ex}"),
        format!("{b}/names/ns/flow"),
        format!("{b}/names/ns/flow/x"),
        format!("{b}/tasks/ns/flow"),
        format!("{b}/aggregates/ns/flow/m1?{win}"),
        format!("{b}/aggregates/ns/flow/x/m1?{win}"),
    ] {
        let res = common::get(&app, &url, guest).await;
        assert_eq!(res.status(), 200, "granted: {url}");
    }
    // A sibling flow and its execution: object-denied on all 6.
    for url in [
        format!("{b}/executions/{ex_other}"),
        format!("{b}/names/ns/other"),
        format!("{b}/names/ns/other/x"),
        format!("{b}/tasks/ns/other"),
        format!("{b}/aggregates/ns/other/m1?{win}"),
        format!("{b}/aggregates/ns/other/x/m1?{win}"),
    ] {
        let res = common::get(&app, &url, guest).await;
        assert_eq!(res.status(), 403, "object-denied: {url}");
    }
}
