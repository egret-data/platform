//! Where a merged pull request's change is running, as the API says it (A10 T5.5).

mod common;

use axum::http::StatusCode;
use chrono::Duration;
use common::delivery::Rig;
use common::delivery_worker::{later, worker};
use common::planning_links::{add_project, send_hook, SubProject};
use common::User;
use serde_json::{json, Value};
use uuid::Uuid;

async fn get(rig: &Rig, who: &User, path: &str) -> Value {
    let (s, b) = rig.fx.send("GET", path, Some(who), false).await;
    assert_eq!(s, StatusCode::OK, "{path}: {b}");
    b
}

async fn post(rig: &Rig, who: &User, method: &str, path: &str, body: Value) -> Value {
    let (s, b) = rig
        .fx
        .send_json(method, path, Some(who), true, &body.to_string())
        .await;
    assert!(s.is_success(), "{method} {path}: {s} {b}");
    b
}

async fn detail(rig: &Rig, n: i32) -> Value {
    get(
        rig,
        &rig.admin,
        &format!("/projects/{}/change-requests/{n}", rig.project.pid),
    )
    .await
}

fn id_of(v: &Value) -> Uuid {
    v["id"].as_str().expect("id").parse().expect("uuid")
}

/// An environment that deploys at once.
async fn env(rig: &Rig, pid: Uuid, kind: &str) -> Uuid {
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let e = post(
        rig,
        &rig.admin,
        "POST",
        &format!("/projects/{pid}/environments"),
        json!({"name": format!("e{tag}"), "deployment_type": kind,
               "target_catalog": "analytics", "target_schema": format!("s{tag}")}),
    )
    .await;
    let id = id_of(&e);
    policy(rig, pid, id, 0, 0).await;
    id
}

async fn policy(rig: &Rig, pid: Uuid, env: Uuid, approvals: i32, wait_minutes: i32) {
    post(
        rig,
        &rig.admin,
        "PATCH",
        &format!("/projects/{pid}/environments/{env}/promotion-policy"),
        json!({"mode": "manual", "source_env": null, "required_approvals": approvals,
               "allow_self_approval": false, "wait_minutes": wait_minutes, "freeze_windows": []}),
    )
    .await;
}

async fn request(rig: &Rig, env: Uuid, release: Uuid, kind: &str) -> Value {
    post(
        rig,
        &rig.admin,
        "POST",
        &format!(
            "/projects/{}/environments/{env}/deployments",
            rig.project.pid
        ),
        json!({"release_id": release, "kind": kind, "note": null}),
    )
    .await
}

async fn deploy(rig: &Rig, env: Uuid, release: Uuid, kind: &str) {
    let d = request(rig, env, release, kind).await;
    assert_eq!(d["status"], "active", "{d}");
}

async fn sql(rig: &Rig, sql: &'static str, id: Uuid) {
    sqlx::query(sql)
        .bind(id)
        .execute(&rig.fx.db.pool)
        .await
        .expect("sql");
}

/// A merged pull request that closes a new issue, squash-merged and heard.
async fn delivered(rig: &Rig, branch: &str) -> (i32, i32, String) {
    let issue = issue(rig, branch, None).await;
    let n = rig.open(branch);
    rig.edit(n, |pr| pr.body = Some(format!("Closes EG-{issue}")));
    rig.git.branch(branch, 1);
    let sha = rig.git.squash(branch, n);
    rig.merged(n, &sha).await;
    (issue, n, sha)
}

async fn issue(rig: &Rig, title: &str, parent: Option<i32>) -> i32 {
    let b = post(
        rig,
        &rig.admin,
        "POST",
        "/plan/issues",
        json!({"title": title, "parent": parent}),
    )
    .await;
    b["number"].as_i64().expect("number") as i32
}

/// Every pull request reference anywhere in `v` that has this number.
fn refs<'a>(v: &'a Value, n: i32, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            if map.contains_key("from_description") && map.get("number") == Some(&json!(n)) {
                out.push(v);
            }
            for (key, child) in map {
                // A timeline entry tells what happened then.
                if key != "timeline" {
                    refs(child, n, out);
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|child| refs(child, n, out)),
        _ => {}
    }
}

/// `(delivery, reverted_by)` of pull request `n` as each of the five answers says it: the issue,
/// the list, the board, the parent's sub-issues and the pull request page.
async fn answers(rig: &Rig, who: &User, parent: i32, issue: i32, n: i32) -> Vec<(Value, Value)> {
    let mut out = Vec::new();
    for path in [
        format!("/plan/issues/{issue}"),
        "/plan/issues?q=is%3Aclosed".to_string(),
        "/plan/board".to_string(),
        format!("/plan/issues/{parent}"),
    ] {
        let body = get(rig, who, &path).await;
        let mut found = Vec::new();
        refs(&body, n, &mut found);
        assert!(!found.is_empty(), "#{n} is not in {path}: {body}");
        let pair = (
            found[0]["delivery"].clone(),
            found[0]["reverted_by"].clone(),
        );
        out.push(pair);
    }
    let body = get(
        rig,
        who,
        &format!("/projects/{}/change-requests/{n}", rig.project.pid),
    )
    .await;
    let body = body.as_object().expect("an object");
    out.push((body["delivery"].clone(), body["reverted_by"].clone()));
    out
}

struct Story {
    parent: i32,
    issue: i32,
    n: i32,
}

impl Story {
    /// All five answers say `delivery` and `reverted_by`.
    async fn says(&self, rig: &Rig, delivery: Option<&str>, by: Option<i32>) {
        let said = answers(rig, &rig.admin, self.parent, self.issue, self.n).await;
        assert_eq!(said, vec![(json!(delivery), json!(by)); 5], "#{}", self.n);
    }
}

async fn story(rig: &Rig, branch: &str) -> (Story, String) {
    let parent = issue(rig, "Parent", None).await;
    let (issue, n, sha) = delivered(rig, branch).await;
    sqlx::query(
        "UPDATE dbt.plan_issues c SET parent_id = p.id FROM dbt.plan_issues p \
         WHERE c.workspace_id = $1 AND p.workspace_id = $1 AND c.number = $2 AND p.number = $3",
    )
    .bind(rig.fx.ws.0)
    .bind(issue)
    .bind(parent)
    .execute(&rig.fx.db.pool)
    .await
    .expect("parent");
    (Story { parent, issue, n }, sha)
}

#[tokio::test]
async fn detail_has_every_field() {
    let rig = Rig::new().await;
    let n = rig.open("a");
    let (s, b) = rig.deliver("opened", n, false).await;
    assert!(s.is_success(), "{s} {b}");
    let body = detail(&rig, n).await;
    let body = body.as_object().expect("an object");
    assert_eq!(body.get("delivery"), Some(&json!(null)));
    assert_eq!(body.get("reverted_by"), Some(&json!(null)));
}

#[tokio::test]
async fn from_merge_to_production() {
    let rig = Rig::new().await;
    let (story, _) = story(&rig, "a").await;
    story.says(&rig, None, None).await;
    let staging = env(&rig, rig.project.pid, "staging").await;
    let production = env(&rig, rig.project.pid, "production").await;
    story.says(&rig, Some("merged"), None).await;
    let release = rig.release(&rig.git.head()).await;
    story.says(&rig, Some("merged"), None).await;
    deploy(&rig, staging, release, "promote").await;
    story.says(&rig, Some("staging"), None).await;
    deploy(&rig, production, release, "promote").await;
    story.says(&rig, Some("production"), None).await;
}

#[tokio::test]
async fn rollback_and_forward() {
    let rig = Rig::new().await;
    let r1 = rig.release(&rig.git.head()).await;
    let (story, _) = story(&rig, "a").await;
    let r2 = rig.release(&rig.git.head()).await;
    let production = env(&rig, rig.project.pid, "production").await;
    deploy(&rig, production, r1, "promote").await;
    story.says(&rig, Some("merged"), None).await;
    deploy(&rig, production, r2, "promote").await;
    story.says(&rig, Some("production"), None).await;
    deploy(&rig, production, r1, "rollback").await;
    story.says(&rig, Some("merged"), None).await;
    deploy(&rig, production, r2, "promote").await;
    story.says(&rig, Some("production"), None).await;
}

#[tokio::test]
async fn a_deployment_that_waits_or_fails_moves_nothing() {
    let rig = Rig::new().await;
    let (story, _) = story(&rig, "a").await;
    let release = rig.release(&rig.git.head()).await;
    let production = env(&rig, rig.project.pid, "production").await;
    let dep = format!("/projects/{}/deployments", rig.project.pid);

    policy(&rig, rig.project.pid, production, 1, 0).await;
    let d = request(&rig, production, release, "promote").await;
    assert_eq!(d["status"], "pending_approval", "{d}");
    story.says(&rig, Some("merged"), None).await;
    let approver = rig.fx.member("ws_admin").await;
    post(
        &rig,
        &approver,
        "POST",
        &format!("{dep}/{}/reject", id_of(&d)),
        json!({"reason": "not now"}),
    )
    .await;
    story.says(&rig, Some("merged"), None).await;

    policy(&rig, rig.project.pid, production, 0, 60).await;
    let d = request(&rig, production, release, "promote").await;
    assert_eq!(d["status"], "approved", "{d}");
    story.says(&rig, Some("merged"), None).await;
    let id = id_of(&d);
    for set in [
        "UPDATE dbt.deployments SET status = 'deploying', phase = 'granting' WHERE id = $1",
        "UPDATE dbt.deployments SET status = 'deploying', phase = 'writing' WHERE id = $1",
        "UPDATE dbt.deployments SET status = 'deploying', phase = 'auditing' WHERE id = $1",
        "UPDATE dbt.deployments SET status = 'deploying', phase = 'publishing' WHERE id = $1",
        "UPDATE dbt.deployments SET status = 'failed', phase = NULL, failed_phase = 'writing', \
         error = 'x', finished_at = now() WHERE id = $1",
    ] {
        sql(&rig, set, id).await;
        story.says(&rig, Some("merged"), None).await;
    }
}

#[tokio::test]
async fn a_rerun_changes_nothing() {
    let rig = Rig::new().await;
    let (story, _) = story(&rig, "a").await;
    let release = rig.release(&rig.git.head()).await;
    let production = env(&rig, rig.project.pid, "production").await;
    deploy(&rig, production, release, "promote").await;
    // A re-run and taking it back move an environment from a release to itself.
    for kind in ["redeploy", "rollback"] {
        sql(
            &rig,
            "UPDATE dbt.deployments SET status = 'superseded', superseded_at = now() \
             WHERE environment_id = $1 AND status = 'active'",
            production,
        )
        .await;
        sqlx::query(
            "INSERT INTO dbt.deployments \
               (project_id, environment_id, release_id, from_release_id, kind, status, \
                required_approvals, requested_at, finished_at) \
             VALUES ($1, $2, $3, $3, $4, 'active', 0, now(), now())",
        )
        .bind(rig.project.pid)
        .bind(production)
        .bind(release)
        .bind(kind)
        .execute(&rig.fx.db.pool)
        .await
        .expect("deployment row");
        story.says(&rig, Some("production"), None).await;
    }
}

#[tokio::test]
async fn reverted_and_reverted_again() {
    let rig = Rig::new().await;
    let (story, squash) = story(&rig, "a").await;
    let production = env(&rig, rig.project.pid, "production").await;
    let r1 = rig.release(&rig.git.head()).await;
    deploy(&rig, production, r1, "promote").await;
    story.says(&rig, Some("production"), None).await;

    let r = rig.open("r");
    let body = format!("Reverts {}#{}", rig.project.repo, story.n);
    rig.edit(r, |pr| pr.body = Some(body));
    let revert = rig.git.revert(&squash, r);
    rig.merged(r, &revert).await;
    // r1 was made within ten minutes before the merge: nothing is said until it is read again.
    story.says(&rig, Some("pending"), None).await;
    let (worker, _) = worker(&rig);
    assert!(worker.tick(later(Duration::minutes(10))).await);
    // Merged, not yet running anywhere: the change is still live.
    story.says(&rig, Some("production"), None).await;
    let r2 = rig.release(&rig.git.head()).await;
    deploy(&rig, production, r2, "promote").await;
    story.says(&rig, Some("reverted"), Some(r)).await;

    let x = rig.open("x");
    let body = format!("Reverts {}#{r}", rig.project.repo);
    rig.edit(x, |pr| pr.body = Some(body));
    let back = rig.git.revert(&revert, x);
    rig.merged(x, &back).await;
    story.says(&rig, Some("pending"), None).await;
    assert!(worker.tick(later(Duration::minutes(30))).await);
    story.says(&rig, Some("merged"), None).await;
    let r3 = rig.release(&rig.git.head()).await;
    deploy(&rig, production, r3, "promote").await;
    story.says(&rig, Some("production"), None).await;
}

#[tokio::test]
async fn an_open_revert_says_nothing() {
    let rig = Rig::new().await;
    let (story, _) = story(&rig, "a").await;
    env(&rig, rig.project.pid, "production").await;
    let r = rig.open("r");
    let body = format!("Reverts #{}", story.n);
    rig.edit(r, |pr| pr.body = Some(body));
    let (s, b) = rig.deliver("opened", r, false).await;
    assert!(s.is_success(), "{s} {b}");
    story.says(&rig, Some("merged"), None).await;
}

#[tokio::test]
async fn no_set_yet_says_nothing() {
    let rig = Rig::new().await;
    let (story, _) = story(&rig, "a").await;
    let release = rig.release(&rig.git.head()).await;
    let production = env(&rig, rig.project.pid, "production").await;
    deploy(&rig, production, release, "promote").await;
    sql(
        &rig,
        "UPDATE dbt.release_contents SET state = 'due', next_at = now() WHERE release_id = $1",
        release,
    )
    .await;
    story.says(&rig, Some("production"), None).await;
    sql(
        &rig,
        "UPDATE dbt.release_contents SET state = 'failed', reason = 'commit_gone' \
         WHERE release_id = $1",
        release,
    )
    .await;
    story.says(&rig, Some("production"), None).await;
    sql(
        &rig,
        "UPDATE dbt.release_contents SET change_requests = NULL, computed_at = NULL \
         WHERE release_id = $1",
        release,
    )
    .await;
    story.says(&rig, Some("pending"), None).await;
    sql(
        &rig,
        "DELETE FROM dbt.release_contents WHERE release_id = $1",
        release,
    )
    .await;
    story.says(&rig, Some("pending"), None).await;
}

#[tokio::test]
async fn only_merged_ones_have_a_stage() {
    let rig = Rig::new().await;
    env(&rig, rig.project.pid, "production").await;
    for (branch, draft, close) in [
        ("open", false, false),
        ("draft", true, false),
        ("closed", false, true),
    ] {
        let issue = issue(&rig, branch, None).await;
        let n = rig.open(branch);
        rig.edit(n, |pr| {
            pr.body = Some(format!("Closes EG-{issue}"));
            pr.draft = draft;
            if close {
                pr.state = egret_dbt::githost::PrState::Closed;
            }
        });
        let action = if close { "closed" } else { "opened" };
        let (s, b) = rig.deliver(action, n, false).await;
        assert!(s.is_success(), "{s} {b}");
        let body = get(&rig, &rig.admin, &format!("/plan/issues/{issue}")).await;
        let mut found = Vec::new();
        refs(&body, n, &mut found);
        assert_eq!(found[0]["delivery"], Value::Null, "{branch}");
        assert_eq!(detail(&rig, n).await["delivery"], Value::Null, "{branch}");
    }
}

#[tokio::test]
async fn without_environment_read_nothing_is_said() {
    let rig = Rig::new().await;
    let (story, squash) = story(&rig, "a").await;
    let production = env(&rig, rig.project.pid, "production").await;
    let r = rig.open("r");
    let body = format!("Reverts #{}", story.n);
    rig.edit(r, |pr| pr.body = Some(body));
    let revert = rig.git.revert(&squash, r);
    rig.merged(r, &revert).await;
    let release = rig.release(&rig.git.head()).await;
    deploy(&rig, production, release, "promote").await;
    story.says(&rig, Some("reverted"), Some(r)).await;

    // `dbt:cr:read` without `dbt:environment:read`.
    let writer = rig.fx.member("dbt_plan_writer").await;
    let said = answers(&rig, &writer, story.parent, story.issue, story.n).await;
    assert_eq!(said, vec![(Value::Null, Value::Null); 5]);
    // Without `dbt:cr:read` there is no pull request at all.
    let reader = rig.fx.member("dbt_plan_reader").await;
    let body = get(&rig, &reader, &format!("/plan/issues/{}", story.issue)).await;
    assert_eq!(body["pull_requests"], Value::Null, "{body}");
}

/// A pull request of another dbt project that closes `issue`, merged.
async fn merged_elsewhere(rig: &Rig, other: &SubProject, branch: &str, issue: i32) -> i32 {
    let n = common::forge_open(&other.repo, branch, false);
    common::forge_change(&other.repo, n, |pr| {
        pr.body = Some(format!("Closes EG-{issue}"));
        pr.state = egret_dbt::githost::PrState::Closed;
        pr.merged = true;
        pr.merged_sha = Some("b".repeat(40));
    });
    let (s, b) = send_hook(
        &rig.fx,
        other.pid,
        &other.repo,
        &other.secret,
        "pull_request",
        &Uuid::new_v4().to_string(),
        "closed",
        n,
        true,
    )
    .await;
    assert!(s.is_success(), "{s} {b}");
    n
}

async fn another_project(rig: &Rig) -> SubProject {
    let repo = format!("acme/other-{}", &Uuid::new_v4().simple().to_string()[..12]);
    add_project(&rig.fx, &rig.admin, &repo).await
}

#[tokio::test]
async fn two_dbt_projects_on_one_issue() {
    let rig = Rig::new().await;
    let (story, _) = story(&rig, "a").await;
    let production = env(&rig, rig.project.pid, "production").await;
    let release = rig.release(&rig.git.head()).await;
    deploy(&rig, production, release, "promote").await;
    let other = another_project(&rig).await;
    env(&rig, other.pid, "production").await;
    // Both forges number from 1; three more keep the numbers apart.
    for head in ["x", "y", "z"] {
        common::forge_open(&other.repo, head, false);
    }
    let theirs = merged_elsewhere(&rig, &other, "b", story.issue).await;
    let body = get(&rig, &rig.admin, &format!("/plan/issues/{}", story.issue)).await;
    for (n, delivery) in [(story.n, "production"), (theirs, "merged")] {
        let mut found = Vec::new();
        refs(&body, n, &mut found);
        assert_eq!(found[0]["delivery"], json!(delivery), "#{n}: {body}");
    }
}

#[tokio::test]
async fn other_workspaces_are_not_read() {
    let rig = Rig::new().await;
    let (story, _) = story(&rig, "a").await;
    let production = env(&rig, rig.project.pid, "production").await;
    let release = rig.release(&rig.git.head()).await;
    deploy(&rig, production, release, "promote").await;
    let cr: Uuid = sqlx::query_scalar(
        "SELECT id FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
    )
    .bind(rig.project.pid)
    .bind(story.n)
    .fetch_one(&rig.fx.db.pool)
    .await
    .unwrap();
    let asked = [(rig.project.pid, cr)];
    let mine = egret_dbt::delivery::read::stages(&rig.fx.db, rig.fx.ws.0, &asked)
        .await
        .unwrap();
    assert!(mine.contains_key(&cr));
    let theirs = egret_dbt::delivery::read::stages(&rig.fx.db, Uuid::new_v4(), &asked)
        .await
        .unwrap();
    assert!(theirs.is_empty());
}

// ── Query count ─────────────────────────────────────────────────────────────

type Captured = (std::thread::ThreadId, String);
type QueryLog = std::sync::Mutex<Vec<Captured>>;

static QUERY_LOG: std::sync::OnceLock<std::sync::Arc<QueryLog>> = std::sync::OnceLock::new();

#[derive(Clone)]
struct QueryCapture(std::sync::Arc<QueryLog>);

impl<S> tracing_subscriber::Layer<S> for QueryCapture
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        struct Sql(String);
        impl tracing::field::Visit for Sql {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(&format!("{v:?} "));
                }
            }
            fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(v);
                    self.0.push(' ');
                }
            }
        }
        let mut sql = Sql(String::new());
        event.record(&mut sql);
        // The pool's own check before it hands a connection out.
        if sql.0.contains("pool_check") {
            return;
        }
        self.0
            .lock()
            .unwrap()
            .push((std::thread::current().id(), sql.0));
    }
}

fn install_query_capture() {
    use tracing_subscriber::layer::SubscriberExt;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let seen = QUERY_LOG
            .get_or_init(|| std::sync::Arc::new(std::sync::Mutex::new(Vec::new())))
            .clone();
        let subscriber =
            tracing_subscriber::registry().with(tracing_subscriber::Layer::with_filter(
                QueryCapture(seen),
                tracing_subscriber::filter::Targets::new()
                    .with_target("sqlx::query", tracing::Level::TRACE),
            ));
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
}

async fn count_statements_text<T>(fut: impl std::future::Future<Output = T>) -> (T, Vec<String>) {
    install_query_capture();
    let me = std::thread::current().id();
    let log = QUERY_LOG.get().expect("installed");
    let before = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(thread, _)| *thread == me)
        .count();
    let out = fut.await;
    let all = log.lock().unwrap();
    let texts: Vec<String> = all
        .iter()
        .filter(|(thread, _)| *thread == me)
        .skip(before)
        .map(|(_, sql)| sql.clone())
        .collect();
    (out, texts)
}

/// The statements about `dbt.` of one page of closed issues.
async fn page(rig: &Rig, who: &User, limit: u32) -> usize {
    let path = format!("/plan/issues?q=is%3Aclosed&limit={limit}");
    let (body, texts) = count_statements_text(get(rig, who, &path)).await;
    assert!(body.is_object(), "{body}");
    texts.iter().filter(|s| s.contains("dbt.")).count()
}

#[tokio::test]
async fn query_count_is_fixed() {
    let rig = Rig::new().await;
    let writer = rig.fx.member("dbt_plan_writer").await;
    env(&rig, rig.project.pid, "production").await;
    delivered(&rig, "a").await;
    page(&rig, &rig.admin, 1).await;
    let one = page(&rig, &rig.admin, 100).await;
    let blind = page(&rig, &writer, 100).await;
    assert!(blind > 0, "the counter saw the planning queries");
    assert_eq!(one, blind + 3, "three more with dbt:environment:read");

    // A hundred issues whose pull requests are in four dbt projects.
    let mut projects = vec![rig.project.pid];
    // Past the 30 a minute the API takes: these issues are written directly.
    for number in 1000..1099 {
        sqlx::query(
            "INSERT INTO dbt.plan_issues (workspace_id, number, title, status, created_by) \
             VALUES ($1, $2, 'bulk', 'todo', $3)",
        )
        .bind(rig.fx.ws.0)
        .bind(number)
        .bind(rig.admin.id)
        .execute(&rig.fx.db.pool)
        .await
        .expect("issue");
    }
    for _ in 0..3 {
        let other = another_project(&rig).await;
        env(&rig, other.pid, "production").await;
        projects.push(other.pid);
        merged_elsewhere(&rig, &other, "b", 999 + projects.len() as i32 - 1).await;
    }
    for i in 0..96 {
        merged_elsewhere(&rig, &rig.project, &format!("b{i}"), 1003 + i).await;
    }
    assert_eq!(page(&rig, &rig.admin, 100).await, one);
    assert_eq!(page(&rig, &rig.admin, 1).await, one);
}

async fn statements(rig: &Rig, who: &User) -> usize {
    let (_, texts) = count_statements_text(get(rig, who, "/plan/issues")).await;
    texts.iter().filter(|s| s.contains("dbt.")).count()
}

#[tokio::test]
async fn nothing_is_read_when_nothing_on_the_page_is_merged() {
    let rig = Rig::new().await;
    let writer = rig.fx.member("dbt_plan_writer").await;
    env(&rig, rig.project.pid, "production").await;
    let n = issue(&rig, "open", None).await;
    let pr = rig.open("open");
    rig.edit(pr, |pr| pr.body = Some(format!("Refs EG-{n}")));
    let (s, b) = rig.deliver("opened", pr, false).await;
    assert!(s.is_success(), "{s} {b}");
    let seeing = statements(&rig, &rig.admin).await;
    assert_eq!(seeing, statements(&rig, &writer).await);
}

/// A release holds a change and its revert, and the webhook of the revert is late. Once it is
/// heard the stored set is old: nothing is said until the release has been read again.
#[tokio::test]
async fn an_old_set_never_says_live_over_a_revert() {
    let rig = Rig::new().await;
    let (story, squash) = story(&rig, "a").await;
    let r = rig.open("r");
    let body = format!("Reverts #{}", story.n);
    rig.edit(r, |pr| pr.body = Some(body));
    let (s, b) = rig.deliver("opened", r, false).await;
    assert!(s.is_success(), "{s} {b}");
    let revert = rig.git.revert(&squash, r);
    let release = rig.release(&rig.git.head()).await;
    let production = env(&rig, rig.project.pid, "production").await;
    deploy(&rig, production, release, "promote").await;
    story.says(&rig, Some("production"), None).await;

    rig.merged(r, &revert).await;
    story.says(&rig, Some("pending"), None).await;

    let (worker, reader) = worker(&rig);
    reader.fail(true);
    for n in 1..=5 {
        assert!(worker.tick(later(Duration::minutes(200 * n))).await);
        story.says(&rig, Some("pending"), None).await;
    }
    assert_eq!(rig.schedule(release).await.state, "failed");

    reader.fail(false);
    assert!(worker.tick(later(Duration::days(3))).await);
    story.says(&rig, Some("reverted"), Some(r)).await;
}
