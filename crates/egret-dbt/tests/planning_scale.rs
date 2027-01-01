//! A10 T9.3: planning and delivery measured on the data of `common::scale`.
//!
//! Both tests are ignored, so CI (which runs no ignored test) builds them and never runs them:
//! they are slow, and the times count only on an idle machine. One command measures, and refuses
//! while the machine is busy:
//!
//! ```sh
//! scripts/measure-planning.sh
//! ```
//!
//! Plans come from `auto_explain`, switched on for this test's private database only, and read
//! from the notices it sends; that needs a superuser, as the test Postgres user is.
//! `EGRET_CI_RUNNING_CMD` stops the timing while a CI job runs.
//! `EGRET_SCALE_ROUND` (requests per round, default 200) and `EGRET_SCALE_FORCE` (time on a
//! busy machine) are for checking the harness; a forced run is never a verdict.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::http::StatusCode;
use common::scale::{seed_scale, Scale, Seeded, PROJECTS};
use common::{Fixture, User};
use serde_json::Value;
use sqlx::Executor as _;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use uuid::Uuid;

const SCALE: Scale = Scale {
    issues: 10_000,
    pull_requests: 5_000,
    releases: 500,
};
/// Statements slower than this have their plan printed.
const SLOW_MS: f64 = 5.0;
/// Tables whose sequential scan the report names.
const BIG: [&str; 4] = [
    "plan_issues",
    "plan_timeline",
    "change_requests",
    "release_contents",
];
const IDLE_LOAD: f64 = 8.0;
const WARM_UP: usize = 30;
const ROUNDS: usize = 8;

async fn count(fx: &Fixture, sql: &'static str, ws: Uuid) -> i64 {
    sqlx::query_scalar(sql)
        .bind(ws)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

#[tokio::test]
#[ignore = "seeds ten thousand issues; run alone"]
async fn the_data_is_what_it_says() {
    let fx = Fixture::new().await;
    let started = Instant::now();
    let (main, other) = seed_scale(&fx, SCALE).await;
    let took = started.elapsed();
    println!("seeded in {took:?}");
    assert!(took.as_secs() < 120, "seeding took {took:?}");
    assert_eq!(main.projects.len() as i64, PROJECTS);

    for (seeded, tenth) in [(&main, 1), (&other, 10)] {
        let ws = seeded.ws.0;
        let expect: &[(&str, i64)] = &[
            ("SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1", 10_000),
            ("SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1 AND status = 'done'", 3_000),
            ("SELECT count(DISTINCT parent_id) FROM dbt.plan_issues WHERE workspace_id = $1", 2_000),
            ("SELECT count(*) FROM dbt.plan_issues c JOIN dbt.plan_issues p ON p.id = c.parent_id \
              WHERE p.workspace_id = $1 AND p.number = 1", 100),
            ("SELECT count(DISTINCT issue_id) FROM dbt.plan_links WHERE workspace_id = $1", 6_000),
            ("SELECT count(*) FROM (SELECT issue_id FROM dbt.plan_links WHERE workspace_id = $1 \
              GROUP BY issue_id HAVING count(*) = 3) t", 200),
            ("SELECT count(*) FROM dbt.plan_timeline WHERE workspace_id = $1", 50_000),
            ("SELECT count(*) FROM dbt.change_requests c JOIN dbt.projects p ON p.id = c.project_id \
              WHERE p.workspace_id = $1", 5_000),
            ("SELECT count(*) FROM dbt.change_request_reverts r JOIN dbt.projects p ON p.id = r.project_id \
              WHERE p.workspace_id = $1", 110),
            ("SELECT count(*) FROM dbt.change_request_reverts a \
              JOIN dbt.change_request_reverts b ON b.change_request_id = a.reverts_id \
              JOIN dbt.projects p ON p.id = a.project_id WHERE p.workspace_id = $1", 10),
        ];
        for (sql, whole) in expect {
            assert_eq!(count(&fx, sql, ws).await, whole / tenth, "{sql}");
        }
    }
    let ws = main.ws.0;
    let levels = count(
        &fx,
        "WITH RECURSIVE t AS (SELECT id, 1 AS d FROM dbt.plan_issues \
           WHERE workspace_id = $1 AND parent_id IS NULL \
           UNION ALL SELECT c.id, t.d + 1 FROM dbt.plan_issues c JOIN t ON c.parent_id = t.id) \
         SELECT max(d)::bigint FROM t",
        ws,
    )
    .await;
    assert_eq!(levels, 3);
    for (sql, n) in [
        (
            "SELECT count(*) FROM dbt.plan_labels WHERE workspace_id = $1",
            60,
        ),
        (
            "SELECT count(*) FROM dbt.plan_milestones WHERE workspace_id = $1",
            50,
        ),
        (
            "SELECT max(c)::bigint FROM (SELECT count(*) c FROM dbt.plan_issue_labels \
           WHERE workspace_id = $1 GROUP BY issue_id) t",
            4,
        ),
        (
            "SELECT count(*) FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id \
           WHERE p.workspace_id = $1",
            500,
        ),
        (
            "SELECT count(*) FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
           WHERE p.workspace_id = $1 AND e.release_id IS NOT NULL",
            12,
        ),
        (
            "SELECT max(cardinality(c.change_requests))::bigint FROM dbt.release_contents c \
           JOIN dbt.projects p ON p.id = c.project_id WHERE p.workspace_id = $1",
            1_250,
        ),
    ] {
        assert_eq!(count(&fx, sql, ws).await, n, "{sql}");
    }
}

/// The plans `auto_explain` sends while `on`.
#[derive(Default, Clone)]
struct Plans(Arc<Mutex<(bool, Vec<String>)>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Plans {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() != "sqlx::postgres::notice" {
            return;
        }
        struct Message(String);
        impl Visit for Message {
            fn record_str(&mut self, f: &Field, v: &str) {
                if f.name() == "message" {
                    self.0 = v.to_string();
                }
            }
            fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
                if f.name() == "message" {
                    self.0 = format!("{v:?}");
                }
            }
        }
        let mut m = Message(String::new());
        event.record(&mut m);
        let mut plans = self.0.lock().unwrap();
        if plans.0 {
            plans.1.push(m.0);
        }
    }
}

struct Statement {
    ms: f64,
    blocks: i64,
    rows: i64,
    seq_scans: Vec<String>,
    query: String,
    plan: Value,
}

fn parse(notice: &str) -> Option<Statement> {
    let (head, json) = notice.split_once("plan:\n")?;
    let ms = head.split_whitespace().nth(1)?.parse().ok()?;
    let v: Value = serde_json::from_str(json).expect("plan json");
    let root = &v["Plan"];
    let mut seq_scans = Vec::new();
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        if node["Node Type"] == "Seq Scan" {
            if let Some(t) = node["Relation Name"].as_str().filter(|t| BIG.contains(t)) {
                seq_scans.push(t.to_string());
            }
        }
        nodes.extend(node["Plans"].as_array().into_iter().flatten());
    }
    Some(Statement {
        ms,
        blocks: root["Shared Hit Blocks"].as_i64().unwrap_or(0)
            + root["Shared Read Blocks"].as_i64().unwrap_or(0),
        rows: root["Actual Rows"].as_f64().unwrap_or(0.0) as i64,
        seq_scans,
        query: v["Query Text"].as_str().unwrap_or_default().to_string(),
        plan: root.clone(),
    })
}

struct Request {
    name: &'static str,
    path: String,
    /// The goal of spec 13 for the 95th percentile, in milliseconds.
    goal: Option<f64>,
    /// Says the answer holds what the request is meant to measure.
    holds: fn(&Value) -> bool,
}

async fn get(fx: &Fixture, who: &User, path: &str) -> Value {
    let (s, b) = fx.send("GET", path, Some(who), false).await;
    assert_eq!(s, StatusCode::OK, "{path}: {b}");
    b
}

fn len(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

async fn requests(fx: &Fixture, who: &User, main: &Seeded) -> Vec<Request> {
    let project = main.projects[0];
    // A label and a person that an open issue with the word really has.
    let (label, person): (String, Uuid) = sqlx::query_as(
        "SELECT l.name, a.user_id FROM dbt.plan_issues i \
         JOIN dbt.plan_issue_labels il ON il.issue_id = i.id \
         JOIN dbt.plan_labels l ON l.id = il.label_id \
         JOIN dbt.plan_assignees a ON a.issue_id = i.id \
         WHERE i.workspace_id = $1 AND i.status <> 'done' AND i.title LIKE '%freshness%' \
         ORDER BY i.number, l.name LIMIT 1",
    )
    .bind(main.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .expect("a matching issue");
    // A leaf with one pull request.
    let ordinary: i32 = sqlx::query_scalar(
        "SELECT i.number FROM dbt.plan_issues i JOIN dbt.plan_links l ON l.issue_id = i.id \
         WHERE i.workspace_id = $1 AND i.number > 5000 GROUP BY i.number \
         HAVING count(*) = 1 ORDER BY i.number LIMIT 1",
    )
    .bind(main.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .expect("an ordinary issue");
    // staging_b's first deployment: every pull request of the project's newest release.
    let deployment: Uuid = sqlx::query_scalar(
        "SELECT d.id FROM dbt.deployments d JOIN dbt.environments e ON e.id = d.environment_id \
         WHERE d.project_id = $1 AND e.name = 'staging_b'",
    )
    .bind(project)
    .fetch_one(&fx.db.pool)
    .await
    .expect("deployment");
    let first = get(fx, who, "/plan/issues?q=is%3Aopen").await;
    let cursor = first["next_cursor"].as_str().expect("a second page");

    let list = |name, path: String| Request {
        name,
        path,
        goal: Some(300.0),
        holds: |v| len(&v["items"]) > 0,
    };
    let issue = |name, n: i32, holds| Request {
        name,
        path: format!("/plan/issues/{n}"),
        goal: Some(200.0),
        holds,
    };
    vec![
        list("list is:open", "/plan/issues?q=is%3Aopen".into()),
        list(
            "list label, assignee, word",
            format!("/plan/issues?q=is%3Aopen+label%3A{label}+assignee%3A{person}+freshness"),
        ),
        list(
            "list second page",
            format!("/plan/issues?q=is%3Aopen&cursor={cursor}"),
        ),
        Request {
            name: "board",
            path: "/plan/board".into(),
            goal: Some(300.0),
            holds: |v| len(&v["columns"]) == 4,
        },
        issue("issue with 100 sub-issues", 1, |v| {
            len(&v["children"]) == 100
        }),
        issue("ordinary issue", ordinary, |v| v["number"].is_i64()),
        Request {
            name: "pull request page",
            path: format!("/projects/{project}/change-requests/1"),
            goal: None,
            holds: |v| len(&v["timeline"]["items"]) > 0,
        },
        Request {
            name: "deployment issues (1,250 pull requests)",
            path: format!("/projects/{project}/deployments/{deployment}/issues"),
            goal: None,
            holds: |v| v["state"] == "ready" && len(&v["brings"]) > 0,
        },
    ]
}

/// The statements of one request, after one unmeasured call that fills the caches.
async fn statements(fx: &Fixture, who: &User, plans: &Plans, r: &Request) -> Vec<Statement> {
    let body = get(fx, who, &r.path).await;
    assert!((r.holds)(&body), "{}: nothing to measure in {body}", r.name);
    *plans.0.lock().unwrap() = (true, Vec::new());
    get(fx, who, &r.path).await;
    let notices = std::mem::take(&mut *plans.0.lock().unwrap()).1;
    let statements: Vec<_> = notices.iter().filter_map(|n| parse(n)).collect();
    assert!(!statements.is_empty(), "no plan arrived from auto_explain");
    statements
}

fn summary(statements: &[Statement]) -> (usize, i64, Vec<String>) {
    let mut scans: Vec<_> = statements
        .iter()
        .flat_map(|s| s.seq_scans.clone())
        .collect();
    scans.sort();
    scans.dedup();
    (
        statements.len(),
        statements.iter().map(|s| s.blocks).sum(),
        scans,
    )
}

fn load() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(f64::MAX)
}

/// Stops the timing while a CI job runs, as far as `EGRET_CI_RUNNING_CMD` can tell: a shell
/// command that exits 0 while one runs and 1 while none does (`scripts/measure-planning.sh`).
fn refuse_while_ci_runs() {
    let Some(cmd) = std::env::var_os("EGRET_CI_RUNNING_CMD").filter(|c| !c.is_empty()) else {
        return;
    };
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .status()
        .expect("sh");
    match status.code() {
        Some(1) => {}
        Some(0) => panic!("Not measured: a CI job is running."),
        _ => panic!("Not measured: the command in EGRET_CI_RUNNING_CMD failed with {status}."),
    }
}

/// `(median, 95th percentile)` in milliseconds.
fn percentiles(mut ms: Vec<f64>) -> (f64, f64) {
    ms.sort_by(f64::total_cmp);
    (ms[ms.len() / 2], ms[(ms.len() * 95).div_ceil(100) - 1])
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

async fn timed(fx: &Fixture, who: &User, path: &str, n: usize) -> (f64, f64) {
    let mut ms = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        get(fx, who, path).await;
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    percentiles(ms)
}

#[tokio::test]
#[ignore = "a measurement; run alone"]
async fn measure_planning() {
    let plans = Plans::default();
    let _capture =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(plans.clone()));

    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let (main, _) = seed_scale(&fx, SCALE).await;
    let who = fx.member("ws_admin").await;
    let all = requests(&fx, &who, &main).await;

    // Plans: a second fixture on the same database, whose new connections load auto_explain.
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&fx.db.pool)
        .await
        .expect("database name");
    for setting in [
        "session_preload_libraries = 'auto_explain'",
        "auto_explain.log_min_duration = 0",
        "auto_explain.log_analyze = on",
        "auto_explain.log_buffers = on",
        "auto_explain.log_format = 'json'",
        "auto_explain.log_level = 'notice'",
    ] {
        let sql = format!("ALTER DATABASE \"{name}\" SET {setting}");
        fx.db
            .pool
            .execute(sqlx::AssertSqlSafe(sql))
            .await
            .expect("auto_explain");
    }
    let url = egret_test_db::url().await.expect("test database");
    let mut explained = Fixture::new_on(&url).await;
    explained.ws = fx.ws;
    explained.slug = fx.slug.clone();

    println!("\n| request | statements | blocks | sequential scans |\n|---|---|---|---|");
    let mut slow = Vec::new();
    for r in &all {
        let s = statements(&explained, &who, &plans, r).await;
        let (count, blocks, scans) = summary(&s);
        println!("| {} | {count} | {blocks} | {} |", r.name, scans.join(", "));
        slow.extend(
            s.into_iter()
                .filter(|s| s.ms > SLOW_MS)
                .map(|s| (r.name, s)),
        );
    }
    println!("\nStatements over {SLOW_MS} ms (with the cost of EXPLAIN ANALYZE):");
    for (name, s) in &slow {
        println!(
            "\n### {name}: {:.1} ms, {} blocks, {} rows, seq scans {:?}\n{}\n{}",
            s.ms,
            s.blocks,
            s.rows,
            s.seq_scans,
            s.query,
            serde_json::to_string_pretty(&s.plan).unwrap()
        );
    }

    // The measurement can fail: without the timeline index the issue page reads far more.
    let issue = all.iter().find(|r| r.name == "ordinary issue").unwrap();
    let (_, before, scans) = summary(&statements(&explained, &who, &plans, issue).await);
    assert!(!scans.iter().any(|t| t == "plan_timeline"), "{scans:?}");
    sqlx::query("DROP INDEX dbt.dbt_plan_timeline_issue")
        .execute(&fx.db.pool)
        .await
        .expect("drop index");
    let (_, after, scans) = summary(&statements(&explained, &who, &plans, issue).await);
    sqlx::query(
        "CREATE INDEX dbt_plan_timeline_issue ON dbt.plan_timeline (issue_id, created_at, id)",
    )
    .execute(&fx.db.pool)
    .await
    .expect("create index");
    println!(
        "\nordinary issue without dbt_plan_timeline_issue: {before} -> {after} blocks, {scans:?}"
    );
    assert!(after > before * 2, "{before} -> {after}");
    assert!(scans.iter().any(|t| t == "plan_timeline"), "{scans:?}");

    // Times: on `fx`, whose connections have no auto_explain.
    let round: usize = std::env::var("EGRET_SCALE_ROUND")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let forced = std::env::var_os("EGRET_SCALE_FORCE").is_some();
    refuse_while_ci_runs();
    if load() >= IDLE_LOAD && !forced {
        println!(
            "\nTimes: not measured, the load average is {:.1} (needs under {IDLE_LOAD}).",
            load()
        );
        return;
    }
    println!(
        "\nTimes ({} build):\n| request | valid rounds | load | median ms | p95 ms | goal | verdict |\n|---|---|---|---|---|---|---|",
        if cfg!(debug_assertions) { "debug" } else { "release" }
    );
    for r in &all {
        timed(&fx, &who, &r.path, WARM_UP).await;
        let (mut valid, mut any) = (Vec::new(), Vec::new());
        let mut loads = (f64::MAX, 0.0f64);
        for _ in 0..ROUNDS {
            refuse_while_ci_runs();
            let before = load();
            let result = timed(&fx, &who, &r.path, round).await;
            let after = load();
            refuse_while_ci_runs();
            loads = (
                loads.0.min(before.min(after)),
                loads.1.max(before.max(after)),
            );
            any.push(result);
            if before < IDLE_LOAD && after < IDLE_LOAD {
                valid.push(result);
            }
            if valid.len() == 3 {
                break;
            }
        }
        let measured = valid.len() >= 3 && round >= 200 && !forced;
        let shown = if valid.is_empty() { &any } else { &valid };
        let p50 = median(shown.iter().map(|r| r.0).collect());
        let p95 = median(shown.iter().map(|r| r.1).collect());
        let verdict = match r.goal {
            _ if !measured => "not measured",
            Some(goal) if p95 <= goal => "reached",
            Some(_) => "missed",
            None => "no goal",
        };
        let goal = r.goal.map_or("none".to_string(), |g| format!("{g} ms"));
        println!(
            "| {} | {} | {:.1} to {:.1} | {p50:.1} | {p95:.1} | {goal} | {verdict} |",
            r.name,
            valid.len(),
            loads.0,
            loads.1
        );
    }
}
