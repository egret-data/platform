//! The issues a deployment brings and takes back (A10 T9.1).

mod common;

use axum::http::StatusCode;
use common::delivery::Rig;
use common::delivery_worker::{later, worker};
use common::planning_links::add_project;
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

fn path(rig: &Rig, dep: Uuid) -> String {
    format!("/projects/{}/deployments/{dep}/issues", rig.project.pid)
}

async fn read(rig: &Rig, dep: Uuid) -> Value {
    get(rig, &rig.admin, &path(rig, dep)).await
}

/// The worker reads every release that is due, as it does some minutes after a merge is heard.
async fn settle(rig: &Rig) {
    let (w, _) = worker(rig);
    while w.tick(later(chrono::Duration::minutes(10))).await {}
}

/// `(brings, takes_back)` as issue numbers, of a `ready` answer.
async fn listed(rig: &Rig, dep: Uuid) -> (Vec<i32>, Vec<i32>) {
    settle(rig).await;
    let body = read(rig, dep).await;
    assert_eq!(body["state"], "ready", "{body}");
    assert_eq!(body["same_release"], false, "{body}");
    (numbers(&body["brings"]), numbers(&body["takes_back"]))
}

fn numbers(list: &Value) -> Vec<i32> {
    list.as_array()
        .expect("a list")
        .iter()
        .map(|i| i["number"].as_i64().expect("number") as i32)
        .collect()
}

/// Deploys at once and returns the deployment id.
async fn live(rig: &Rig, env: Uuid, release: Uuid, kind: &str) -> Uuid {
    let d = request(rig, env, release, kind).await;
    assert_eq!(d["status"], "active", "{d}");
    id_of(&d)
}

/// The release of the branch as it is now; each call is a new commit.
async fn release_now(rig: &Rig) -> Uuid {
    rig.release(&rig.git.commit("release")).await
}

/// A merged revert of pull request `of`, whose merge commit is `sha`.
async fn reverted(rig: &Rig, of: i32, sha: &str) {
    let r = rig.open(&format!("revert-{of}"));
    let body = format!("Reverts {}#{of}", rig.project.repo);
    rig.edit(r, |pr| pr.body = Some(body));
    let revert = rig.git.revert(sha, r);
    rig.merged(r, &revert).await;
}

/// `count` issues numbered from `first`, each linked to the pull request `n` of the project.
async fn linked_issues(rig: &Rig, n: i32, first: i32, count: i32) {
    sqlx::query(
        "WITH made AS (\
           INSERT INTO dbt.plan_issues (workspace_id, number, title, status, created_by) \
           SELECT $1, g, 'bulk', 'todo', $2 FROM generate_series($3::int, $3 + $4 - 1) g \
           RETURNING id) \
         INSERT INTO dbt.plan_links (issue_id, change_request_id, project_id, workspace_id, source) \
         SELECT made.id, c.id, c.project_id, $1, 'person' FROM made, dbt.change_requests c \
         WHERE c.project_id = $5 AND c.number = $6",
    )
    .bind(rig.fx.ws.0)
    .bind(rig.admin.id)
    .bind(first)
    .bind(count)
    .bind(rig.project.pid)
    .bind(n)
    .execute(&rig.fx.db.pool)
    .await
    .expect("bulk issues");
}

/// A release before `a` was merged and one after, and a production environment.
struct Two {
    before: Uuid,
    after: Uuid,
    production: Uuid,
    issue: i32,
    n: i32,
    sha: String,
}

async fn two() -> (Rig, Two) {
    let rig = Rig::new().await;
    let before = release_now(&rig).await;
    let (issue, n, sha) = delivered(&rig, "a").await;
    let after = rig.release(&rig.git.head()).await;
    let production = env(&rig, rig.project.pid, "production").await;
    let two = Two {
        before,
        after,
        production,
        issue,
        n,
        sha,
    };
    (rig, two)
}

#[tokio::test]
async fn between_two_releases() {
    let rig = Rig::new().await;
    let (old, _, _) = delivered(&rig, "old").await;
    let first = rig.release(&rig.git.head()).await;
    let mut with_issue = Vec::new();
    for i in 0..60 {
        if i % 20 == 0 {
            with_issue.push(delivered(&rig, &format!("i{i}")).await.0);
        } else {
            let (n, _) = rig.squash_on_host(&format!("p{i}"), None);
            rig.hear_merge(n).await;
        }
    }
    let second = rig.release(&rig.git.head()).await;
    let production = env(&rig, rig.project.pid, "production").await;
    let d1 = live(&rig, production, first, "promote").await;
    let d2 = live(&rig, production, second, "promote").await;

    assert_eq!(listed(&rig, d1).await, (vec![old], vec![]));
    assert_eq!(listed(&rig, d2).await, (with_issue.clone(), vec![]));
    let body = read(&rig, d2).await;
    assert_eq!(body["truncated"], false);
    assert_eq!(body["brings"][0]["key"], format!("EG-{}", with_issue[0]));
    assert_eq!(body["brings"][0]["title"], "i0");

    sql(
        &rig,
        "UPDATE dbt.plan_issues SET deleted_at = now() WHERE title = 'i0' AND workspace_id = $1",
        rig.fx.ws.0,
    )
    .await;
    assert_eq!(listed(&rig, d2).await.0, with_issue[1..]);
}

#[tokio::test]
async fn a_revert_takes_back() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.after, "promote").await;
    reverted(&rig, t.n, &t.sha).await;
    let without = rig.release(&rig.git.head()).await;
    let d = live(&rig, t.production, without, "promote").await;
    assert_eq!(listed(&rig, d).await, (vec![], vec![t.issue]));
}

#[tokio::test]
async fn a_rollback_is_the_opposite() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.before, "promote").await;
    let forward = live(&rig, t.production, t.after, "promote").await;
    let back = live(&rig, t.production, t.before, "rollback").await;
    assert_eq!(listed(&rig, forward).await, (vec![t.issue], vec![]));
    assert_eq!(listed(&rig, back).await, (vec![], vec![t.issue]));
}

#[tokio::test]
async fn one_issue_two_pull_requests() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.after, "promote").await;
    reverted(&rig, t.n, &t.sha).await;
    let n = rig.open("again");
    rig.edit(n, |pr| pr.body = Some(format!("Closes EG-{}", t.issue)));
    rig.git.branch("again", 1);
    let sha = rig.git.squash("again", n);
    rig.merged(n, &sha).await;
    let next = rig.release(&rig.git.head()).await;
    let d = live(&rig, t.production, next, "promote").await;
    assert_eq!(listed(&rig, d).await, (vec![t.issue], vec![]));
}

#[tokio::test]
async fn first_deployment_is_cut_at_one_hundred() {
    let (rig, t) = two().await;
    linked_issues(&rig, t.n, 1000, 99).await;
    let d = live(&rig, t.production, t.after, "promote").await;
    // The rule is the same the other way: back to the release without them.
    let empty_env = env(&rig, rig.project.pid, "staging").await;
    live(&rig, empty_env, t.before, "promote").await;
    live(&rig, empty_env, t.after, "promote").await;
    let back = live(&rig, empty_env, t.before, "rollback").await;
    settle(&rig).await;
    let body = read(&rig, d).await;
    assert_eq!(numbers(&body["brings"]).len(), 100, "{body}");
    assert_eq!(body["truncated"], false);

    linked_issues(&rig, t.n, 2000, 20).await;
    let body = read(&rig, d).await;
    let want: Vec<i32> = std::iter::once(t.issue).chain(1000..1099).collect();
    assert_eq!(numbers(&body["brings"]), want);
    assert_eq!(body["truncated"], true);

    let body = read(&rig, back).await;
    assert_eq!(numbers(&body["takes_back"]), want);
    assert_eq!(body["truncated"], true);
}

async fn rows(rig: &Rig) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM dbt.release_contents WHERE project_id = $1")
        .bind(rig.project.pid)
        .fetch_one(&rig.fx.db.pool)
        .await
        .expect("count")
}

#[tokio::test]
async fn a_rerun_has_none() {
    let (rig, t) = two().await;
    let again = live(&rig, t.production, t.after, "promote").await;
    // A re-run moves the environment from a release to itself (it needs write-audit-publish
    // to be made through the API).
    sql(
        &rig,
        "UPDATE dbt.deployments SET kind = 'redeploy', from_release_id = release_id WHERE id = $1",
        again,
    )
    .await;
    sql(
        &rig,
        "DELETE FROM dbt.release_contents WHERE release_id = $1",
        t.after,
    )
    .await;
    let before = rows(&rig).await;
    let body = read(&rig, again).await;
    assert_eq!(
        body,
        json!({"state": "ready", "same_release": true, "brings": [], "takes_back": [],
               "truncated": false})
    );
    assert_eq!(rows(&rig).await, before, "no set is asked for");
}

#[tokio::test]
async fn waiting_failed_and_rejected_answer_too() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.before, "promote").await;
    let want = (vec![t.issue], vec![]);

    policy(&rig, rig.project.pid, t.production, 1, 0).await;
    let d = request(&rig, t.production, t.after, "promote").await;
    assert_eq!(d["status"], "pending_approval", "{d}");
    assert_eq!(listed(&rig, id_of(&d)).await, want);
    let approver = rig.fx.member("ws_admin").await;
    post(
        &rig,
        &approver,
        "POST",
        &format!(
            "/projects/{}/deployments/{}/reject",
            rig.project.pid,
            id_of(&d)
        ),
        json!({"reason": "not now"}),
    )
    .await;
    assert_eq!(listed(&rig, id_of(&d)).await, want);

    policy(&rig, rig.project.pid, t.production, 0, 60).await;
    let d = request(&rig, t.production, t.after, "promote").await;
    assert_eq!(d["status"], "approved", "{d}");
    let id = id_of(&d);
    assert_eq!(listed(&rig, id).await, want);
    for set in [
        "UPDATE dbt.deployments SET status = 'deploying', phase = 'writing' WHERE id = $1",
        "UPDATE dbt.deployments SET status = 'failed', phase = NULL, failed_phase = 'writing', \
         error = 'x', finished_at = now() WHERE id = $1",
        "UPDATE dbt.deployments SET status = 'cancelled', failed_phase = NULL WHERE id = $1",
    ] {
        sql(&rig, set, id).await;
        assert_eq!(listed(&rig, id).await, want, "{set}");
    }
}

/// A pull request that closes a new issue, squash-merged on the host and not heard yet.
async fn merged_unheard(rig: &Rig, branch: &str) -> (i32, i32) {
    let issue = issue(rig, branch, None).await;
    let n = rig.open(branch);
    rig.edit(n, |pr| pr.body = Some(format!("Closes EG-{issue}")));
    let (s, b) = rig.deliver("opened", n, false).await;
    assert!(s.is_success(), "{s} {b}");
    rig.git.branch(branch, 1);
    let sha = rig.git.squash(branch, n);
    rig.merge_on_host(n, &sha);
    (issue, n)
}

/// A release holds a revert that the webhook has not reported: once it is heard, the old sets
/// say nothing, neither while they are due nor after the reads have failed.
#[tokio::test]
async fn an_old_set_gives_no_list_over_a_late_revert() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.after, "promote").await;
    let r = rig.open("r");
    let body = format!("Reverts {}#{}", rig.project.repo, t.n);
    rig.edit(r, |pr| pr.body = Some(body));
    let revert = rig.git.revert(&t.sha, r);
    rig.merge_on_host(r, &revert);
    let without = rig.release(&rig.git.head()).await;
    let d = live(&rig, t.production, without, "promote").await;

    rig.hear_merge(r).await;
    assert_eq!(read(&rig, d).await, empty("pending"));

    let (w, reader) = worker(&rig);
    reader.fail(true);
    for n in 1..=5 {
        assert!(w.tick(later(chrono::Duration::minutes(200 * n))).await);
    }
    assert_eq!(read(&rig, d).await, empty("unavailable"));

    // The release that ran before is pinned nowhere now: the page asks for it again.
    reader.fail(false);
    let day = later(chrono::Duration::days(3));
    while w.tick(day).await {}
    assert_eq!(asked(&rig, d, day).await, "pending");
    assert!(w.tick(day).await);
    assert_eq!(listed(&rig, d).await, (vec![], vec![t.issue]));
}

/// A merge heard late: no deployment says it took back what an earlier one delivered.
#[tokio::test]
async fn a_late_merge_belongs_to_the_deployment_that_brought_it() {
    let rig = Rig::new().await;
    let r0 = release_now(&rig).await;
    let (issue, n) = merged_unheard(&rig, "a").await;
    let r1 = rig.release(&rig.git.head()).await;
    let r2 = release_now(&rig).await;
    let production = env(&rig, rig.project.pid, "production").await;
    live(&rig, production, r0, "promote").await;
    let first = live(&rig, production, r1, "promote").await;
    let second = live(&rig, production, r2, "promote").await;

    rig.hear_merge(n).await;
    for d in [first, second] {
        assert_eq!(read(&rig, d).await, empty("pending"));
    }
    assert_eq!(listed(&rig, first).await, (vec![issue], vec![]));
    assert_eq!(listed(&rig, second).await, (vec![], vec![]));
}

/// The list as a page gets it at `at`.
async fn asked(rig: &Rig, dep: Uuid, at: chrono::DateTime<chrono::Utc>) -> String {
    let answer = egret_dbt::delivery::deployment_issues::issues(
        &rig.fx.db,
        rig.fx.ws.0,
        rig.project.pid,
        dep,
        at,
    )
    .await
    .unwrap()
    .expect("the deployment");
    serde_json::to_value(answer.state)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

/// A release no environment runs, given up on as unreachable, is read again when a page asks
/// after its waiting time: once, however many readers ask.
#[tokio::test]
async fn a_page_brings_back_an_unreachable_release() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.before, "promote").await;
    let d = live(&rig, t.production, t.after, "promote").await;
    sql(
        &rig,
        "DELETE FROM dbt.release_contents WHERE release_id = $1",
        t.before,
    )
    .await;
    assert_eq!(asked(&rig, d, chrono::Utc::now()).await, "pending");
    let (w, reader) = worker(&rig);
    reader.fail(true);
    // Five reads over the retry waits, unreachable for some hours.
    for minutes in [2, 10, 45, 170, 300] {
        assert!(w.tick(later(chrono::Duration::minutes(minutes))).await);
    }
    assert_eq!(rig.schedule(t.before).await.state, "failed");

    // Within the waiting time a page changes nothing.
    assert_eq!(
        asked(&rig, d, later(chrono::Duration::hours(4))).await,
        "unavailable"
    );
    assert_eq!(rig.schedule(t.before).await.state, "failed");

    // After it, one read for all who ask; it fails, and the next waits again.
    let day = later(chrono::Duration::days(2));
    for _ in 0..3 {
        assert_eq!(asked(&rig, d, day).await, "pending");
    }
    assert!(w.tick(day).await);
    assert!(!w.tick(day).await);
    assert_eq!(reader.calls(), 6);
    assert_eq!(asked(&rig, d, day).await, "unavailable");

    reader.fail(false);
    let later_on = later(chrono::Duration::days(4));
    assert_eq!(asked(&rig, d, later_on).await, "pending");
    assert!(w.tick(later_on).await);
    assert_eq!(asked(&rig, d, later_on).await, "ready");
    assert_eq!(listed(&rig, d).await, (vec![t.issue], vec![]));
}

/// A commit that is gone or a history that is too long is not asked for again.
#[tokio::test]
async fn a_page_does_not_bring_back_what_cannot_be_read() {
    let (rig, t) = two().await;
    let d = live(&rig, t.production, t.after, "promote").await;
    for reason in ["commit_gone", "history_too_long"] {
        rig.sql(
            &format!(
                "UPDATE dbt.release_contents SET state = 'failed', reason = '{reason}', \
                 next_at = NULL WHERE release_id = $1"
            ),
            t.after,
        )
        .await;
        let at = later(chrono::Duration::days(30));
        assert_eq!(asked(&rig, d, at).await, "unavailable");
        assert_eq!(rig.schedule(t.after).await.state, "failed");
    }
}

fn empty(state: &str) -> Value {
    json!({"state": state, "same_release": false, "brings": [], "takes_back": [],
           "truncated": false})
}

#[tokio::test]
async fn pending_then_ready() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.before, "promote").await;
    let d = live(&rig, t.production, t.after, "promote").await;
    for release in [t.before, t.after] {
        sql(
            &rig,
            "DELETE FROM dbt.release_contents WHERE release_id = $1",
            release,
        )
        .await;
    }
    assert_eq!(read(&rig, d).await, empty("pending"));
    for release in [t.before, t.after] {
        assert_eq!(rig.schedule(release).await.state, "due");
    }
    let (w, _) = worker(&rig);
    assert!(w.tick(later(chrono::Duration::seconds(1))).await);
    assert_eq!(listed(&rig, d).await, (vec![t.issue], vec![]));
}

#[tokio::test]
async fn unavailable() {
    let (rig, t) = two().await;
    live(&rig, t.production, t.before, "promote").await;
    let d = live(&rig, t.production, t.after, "promote").await;
    // Only a `ready` release gives a list; a stored set that is old or failed does not.
    for (set, state) in [
        (
            "UPDATE dbt.release_contents SET state = 'due', next_at = now() WHERE release_id = $1",
            "pending",
        ),
        (
            "UPDATE dbt.release_contents SET state = 'failed', reason = 'commit_gone' \
             WHERE release_id = $1",
            "unavailable",
        ),
    ] {
        sql(&rig, set, t.after).await;
        assert_eq!(read(&rig, d).await, empty(state), "{set}");
    }
    sql(
        &rig,
        "UPDATE dbt.release_contents SET change_requests = NULL, computed_at = NULL \
         WHERE release_id = $1",
        t.after,
    )
    .await;
    assert_eq!(read(&rig, d).await, empty("unavailable"));
    // The other set not read yet changes nothing: this one will never come.
    sql(
        &rig,
        "DELETE FROM dbt.release_contents WHERE release_id = $1",
        t.before,
    )
    .await;
    assert_eq!(read(&rig, d).await, empty("unavailable"));
}

#[tokio::test]
async fn permissions() {
    let (rig, t) = two().await;
    let d = live(&rig, t.production, t.after, "promote").await;
    for (role, missing) in [
        ("dbt_plan_reader".to_owned(), "dbt:release:read"),
        (common::only_role("dbt:release:read"), "dbt:plan:read"),
        ("dbt_issue_noread".to_owned(), "dbt:read"),
    ] {
        let who = rig.fx.member(&role).await;
        for path in [
            path(&rig, d),
            format!(
                "/projects/{}/deployments/{}/issues",
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
        ] {
            let (s, b) = rig.fx.send("GET", &path, Some(&who), false).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{role}: {b}");
            let said = b["error"].as_str().unwrap_or_default();
            assert!(
                said.starts_with(&format!("You need {missing} to ")),
                "{role}: {b}"
            );
        }
    }
}

#[tokio::test]
async fn unknown_and_elsewhere_are_one_answer() {
    let (rig, t) = two().await;
    let d = live(&rig, t.production, t.after, "promote").await;
    let repo = format!("acme/other-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let other = add_project(&rig.fx, &rig.admin, &repo).await;
    let mut said = Vec::new();
    for (project, dep) in [
        (Uuid::new_v4(), d),
        (rig.project.pid, Uuid::new_v4()),
        (other.pid, d),
    ] {
        let path = format!("/projects/{project}/deployments/{dep}/issues");
        let (s, b) = rig.fx.send("GET", &path, Some(&rig.admin), false).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{path}: {b}");
        said.push(b);
    }
    assert!(said.windows(2).all(|w| w[0] == w[1]), "{said:?}");
    let here = |ws| {
        egret_dbt::delivery::deployment_issues::issues(
            &rig.fx.db,
            ws,
            rig.project.pid,
            d,
            chrono::Utc::now(),
        )
    };
    assert!(here(rig.fx.ws.0).await.unwrap().is_some());
    assert!(here(Uuid::new_v4()).await.unwrap().is_none());
}

#[tokio::test]
async fn another_workspaces_issue_of_the_same_number_is_not_shown() {
    let (rig, t) = two().await;
    let d = live(&rig, t.production, t.after, "promote").await;
    // Sorts after this workspace, so an unscoped lookup reads their row last.
    let ws = Uuid::from_u128(Uuid::new_v4().as_u128() | (u128::from(u32::MAX) << 96));
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, 'W')")
        .bind(ws)
        .bind(format!("w{}", ws.simple()))
        .execute(&rig.fx.db.pool)
        .await
        .expect("workspace");
    sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, status) \
         VALUES ($1, $2, 'theirs', 'todo')",
    )
    .bind(ws)
    .bind(t.issue)
    .execute(&rig.fx.db.pool)
    .await
    .expect("their issue");
    let body = read(&rig, d).await;
    assert_eq!(numbers(&body["brings"]), vec![t.issue], "{body}");
    assert_eq!(body["brings"][0]["title"], "a", "{body}");
}

#[tokio::test]
async fn no_pull_request_in_the_answer() {
    let (rig, t) = two().await;
    let d = live(&rig, t.production, t.after, "promote").await;
    let viewer = rig.fx.member("dbt_issue_viewer").await;
    let body = get(&rig, &viewer, &path(&rig, d)).await;
    let keys = |v: &Value| -> Vec<String> {
        let mut keys: Vec<String> = v.as_object().expect("object").keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(&body),
        ["brings", "same_release", "state", "takes_back", "truncated"]
    );
    assert_eq!(
        keys(&body["brings"][0]),
        ["close_reason", "key", "number", "state", "status", "title"]
    );
}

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

async fn statements(rig: &Rig, dep: Uuid) -> usize {
    let (body, texts) = count_statements_text(read(rig, dep)).await;
    assert_eq!(body["state"], "ready", "{body}");
    texts.iter().filter(|s| s.contains("dbt.")).count()
}

#[tokio::test]
async fn query_count_is_fixed_for_3_and_300() {
    let (rig, t) = two().await;
    linked_issues(&rig, t.n, 1000, 2).await;
    live(&rig, t.production, t.before, "promote").await;
    let d = live(&rig, t.production, t.after, "promote").await;
    settle(&rig).await;
    statements(&rig, d).await;
    let three = statements(&rig, d).await;
    assert!(three > 0, "the counter saw the queries");
    linked_issues(&rig, t.n, 2000, 297).await;
    assert_eq!(statements(&rig, d).await, three);
}
