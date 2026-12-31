//! "Create a branch" on an issue (slice A10, T7): `POST …/plan/issues/{n}/branches`.

mod common;

use axum::http::StatusCode;
use common::planning_links::{add_project, ctx, ctx_in, LinkCtx, DEFAULT_BRANCH};
use common::{main_sha, refs, User};
use egret_dbt::githost::GitHostError;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

async fn create(c: &LinkCtx, who: &User, n: i32, body: Value) -> (StatusCode, Value) {
    c.fx.send_json(
        "POST",
        &format!("/plan/issues/{n}/branches"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn rows(c: &LinkCtx) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM dbt.plan_branches WHERE project_id = $1 ORDER BY name")
        .bind(c.pid)
        .fetch_all(&c.fx.db.pool)
        .await
        .unwrap()
}

async fn events(c: &LinkCtx, n: i32) -> Vec<Value> {
    c.issue_events(n)
        .await
        .into_iter()
        .filter(|(e, _, _)| e == "branch_created")
        .map(|(_, _, data)| data)
        .collect()
}

async fn audits(c: &LinkCtx) -> Vec<String> {
    c.fx.drain_audit()
        .await
        .iter()
        .map(|e| format!("{e:?}"))
        .filter(|e| e.contains("dbt_plan_issue:create_branch"))
        .collect()
}

fn host_calls(c: &LinkCtx) -> Vec<(String, String)> {
    refs(&c.repo, |r| r.calls.clone())
}

fn message(b: &Value) -> &str {
    b["error"].as_str().unwrap_or_default()
}

fn code(b: &Value) -> &str {
    b["code"].as_str().unwrap_or_default()
}

/// A writer with every right the operation needs, and one issue of theirs.
async fn setup(title: &str) -> (LinkCtx, User, i32) {
    let c = ctx().await;
    let who = c.fx.member("dbt_brancher").await;
    let n = c.issue(&who, title).await;
    (c, who, n)
}

#[tokio::test]
async fn creates_the_branch_from_the_default_branch() {
    let (c, who, n) = setup("Số đơn hàng đã giao").await;
    let (s, detail) = c.issue_detail(&who, n).await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    assert_eq!(detail["viewer"]["can_create_branch"], true);
    assert_eq!(
        detail["viewer"]["branch_name"],
        format!("{n}-so-don-hang-da-giao")
    );
    assert_eq!(
        detail["viewer"]["branch_projects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (s, b) = create(&c, &who, n, json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let name = format!("{n}-so-don-hang-da-giao");
    assert_eq!(b["name"], name);
    assert_eq!(b["project"]["id"], c.pid.to_string());
    assert_eq!(b["git_command"], format!("git fetch && git switch {name}"));
    assert_eq!(b["studio_href"], Value::Null);
    assert_eq!(host_calls(&c), vec![(name.clone(), main_sha())]);
    assert_eq!(rows(&c).await, vec![name.clone()]);
    assert_eq!(
        events(&c, n).await,
        vec![json!({"project_id": c.pid, "name": name})]
    );
    let audit = audits(&c).await;
    assert_eq!(audit.len(), 1);
    assert!(
        !audit[0].contains(&name),
        "the audit row carries no name or title"
    );

    let (_, detail) = c.issue_detail(&who, n).await;
    assert_eq!(detail["branches"], json!([b]));
    assert_eq!(detail["status"], "todo");
    assert_eq!(detail["assignees"], json!([]));
}

#[tokio::test]
async fn a_given_name_is_checked_and_quoted() {
    let (c, who, n) = setup("x").await;
    for bad in ["", "main", "a b", "a..b", "-a", "a.lock", "a\u{202e}b"] {
        let (s, b) = create(&c, &who, n, json!({"name": bad})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?} {b}");
        assert_eq!(code(&b), "invalid_input", "{bad:?} {b}");
    }
    assert!(host_calls(&c).is_empty());
    assert!(rows(&c).await.is_empty());

    let (s, b) = create(&c, &who, n, json!({"name": "fix/it's-$HOME"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(
        b["git_command"],
        r"git fetch && git switch 'fix/it'\''s-$HOME'"
    );
}

#[tokio::test]
async fn a_name_that_exists_is_409() {
    let (c, who, n) = setup("x").await;
    refs(&c.repo, |r| {
        r.branches.insert("taken".into(), "abc".into());
    });
    let (s, b) = create(&c, &who, n, json!({"name": "taken"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(code(&b), "plan_branch_exists");
    assert!(host_calls(&c).is_empty());
    assert!(rows(&c).await.is_empty());
    assert!(events(&c, n).await.is_empty());
}

#[tokio::test]
async fn two_people_with_one_name_at_once() {
    let (c, who, n) = setup("x").await;
    let other = c.fx.member("dbt_brancher").await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    refs(&c.repo, |r| r.hold = Some(gate.clone()));
    let first = create(&c, &who, n, json!({"name": "same"}));
    let second = async {
        // Wait until the first one is inside the host call.
        while host_calls(&c).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let r = create(&c, &other, n, json!({"name": "same"})).await;
        gate.add_permits(10);
        r
    };
    let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(first, second)
    })
    .await
    .expect("no call waits for the other");
    assert_eq!(a.0, StatusCode::CREATED, "{}", a.1);
    assert_eq!(b.0, StatusCode::CONFLICT, "{}", b.1);
    assert_eq!(code(&b.1), "plan_branch_exists");
    assert_eq!(host_calls(&c).len(), 1);
    assert_eq!(rows(&c).await, vec!["same".to_string()]);
    assert_eq!(events(&c, n).await.len(), 1);
}

#[tokio::test]
async fn a_client_that_goes_away_still_gets_its_branch_recorded() {
    let (c, who, n) = setup("x").await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    refs(&c.repo, |r| r.hold = Some(gate.clone()));
    let gone = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        create(&c, &who, n, json!({"name": "left"})),
    )
    .await;
    assert!(gone.is_err(), "the host has not answered yet");
    gate.add_permits(10);
    for _ in 0..200 {
        if !events(&c, n).await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(events(&c, n).await.len(), 1);
    assert_eq!(rows(&c).await, vec!["left".to_string()]);
}

async fn listed(c: &LinkCtx, who: &User, n: i32) -> Vec<String> {
    let (s, detail) = c.issue_detail(who, n).await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    detail["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_branch_is_listed_only_once_its_creation_is_confirmed() {
    let (c, who, n) = setup("x").await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    refs(&c.repo, |r| r.hold = Some(gate.clone()));
    let gone = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        create(&c, &who, n, json!({"name": "slow"})),
    )
    .await;
    assert!(gone.is_err(), "the host has not answered yet");
    assert_eq!(rows(&c).await, vec!["slow".to_string()]);
    assert!(listed(&c, &who, n).await.is_empty(), "during the host call");
    gate.add_permits(10);
    for _ in 0..200 {
        if !events(&c, n).await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(listed(&c, &who, n).await, ["slow"]);

    // What a request that died after its insert leaves behind.
    c.add_unconfirmed_branch("crashed", n).await;
    assert_eq!(listed(&c, &who, n).await, ["slow"]);
}

#[tokio::test]
async fn an_earlier_creation_of_the_name_does_not_confirm_a_later_one() {
    let (c, who, n) = setup("x").await;
    let (s, b) = create(&c, &who, n, json!({"name": "again"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let pr = c.open_pr("again", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", pr).await.0, StatusCode::OK);
    assert!(rows(&c).await.is_empty());

    c.add_unconfirmed_branch("again", n).await;
    assert!(listed(&c, &who, n).await.is_empty());
    // Another issue's creation of the name is no proof either.
    let other = c.issue(&who, "other").await;
    sqlx::query("DELETE FROM dbt.plan_branches WHERE project_id = $1")
        .bind(c.pid)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    c.add_unconfirmed_branch("again", other).await;
    assert!(listed(&c, &who, other).await.is_empty());
}

#[tokio::test]
async fn each_host_refusal_is_a_sentence_and_leaves_no_row() {
    let cases: [(GitHostError, &str, &str); 6] = [
        (
            GitHostError::Unauthorized,
            "git_host_unauthorized",
            "may not create",
        ),
        (
            GitHostError::NotFound,
            "git_host_unauthorized",
            "may not create",
        ),
        (
            GitHostError::Host("422 Repository rule violations found SECRET-TEXT".into()),
            "git_host_error",
            "rule or protection",
        ),
        (
            GitHostError::Host("429 slow down SECRET-TEXT".into()),
            "git_host_error",
            "rate limit",
        ),
        (
            GitHostError::Host("403 API rate limit exceeded SECRET-TEXT".into()),
            "git_host_error",
            "rate limit",
        ),
        (
            GitHostError::Host("422 SECRET-TEXT".into()),
            "git_host_error",
            "refused",
        ),
    ];
    let (c, who, n) = setup("x").await;
    for (error, want_code, want) in cases {
        refs(&c.repo, |r| r.create_fails = Some((error.clone(), false)));
        let (s, b) = create(&c, &who, n, json!({"name": "no"})).await;
        assert!(s.is_client_error() || s.is_server_error(), "{error:?} {b}");
        assert_eq!(code(&b), want_code, "{error:?} {b}");
        assert!(message(&b).contains(want), "{error:?} {b}");
        assert!(!b.to_string().contains("SECRET-TEXT"), "{b}");
        assert!(rows(&c).await.is_empty(), "{error:?}");
    }
    // The host says the branch appeared between the look-up and the create.
    refs(&c.repo, |r| {
        r.create_fails = Some((
            GitHostError::Host("422 Reference already exists".into()),
            false,
        ))
    });
    let (s, b) = create(&c, &who, n, json!({"name": "no"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(rows(&c).await.is_empty());

    refs(&c.repo, |r| {
        r.create_fails = None;
        r.no_default = true;
    });
    let (s, b) = create(&c, &who, n, json!({"name": "no"})).await;
    assert_eq!(code(&b), "git_host_error", "{s} {b}");
    assert!(message(&b).contains("default branch"), "{b}");
    assert!(rows(&c).await.is_empty());
    assert!(events(&c, n).await.is_empty());
    assert!(audits(&c).await.is_empty());
}

#[tokio::test]
async fn an_unknown_outcome_is_settled_by_asking_once() {
    let (c, who, n) = setup("x").await;
    for error in [
        GitHostError::Unreachable,
        GitHostError::Host("502 Bad Gateway".into()),
    ] {
        // The branch stands at our commit: that is a success.
        let name = format!("stands-{}", host_calls(&c).len());
        refs(&c.repo, |r| r.create_fails = Some((error.clone(), true)));
        let (s, b) = create(&c, &who, n, json!({"name": name})).await;
        assert_eq!(s, StatusCode::CREATED, "{error:?} {b}");
        assert!(rows(&c).await.contains(&name));

        // It does not: 503, and the name is free again.
        let name = format!("absent-{}", host_calls(&c).len());
        refs(&c.repo, |r| r.create_fails = Some((error.clone(), false)));
        let (s, b) = create(&c, &who, n, json!({"name": name})).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{error:?} {b}");
        assert!(message(&b).contains("Look at GitHub"), "{b}");
        assert!(!rows(&c).await.contains(&name));
    }
    // The question itself cannot be answered: the same 503.
    refs(&c.repo, |r| {
        r.calls.clear();
        r.lookups_fail_after_create = true;
        r.create_fails = Some((GitHostError::Unreachable, true));
    });
    let (s, b) = create(&c, &who, n, json!({"name": "dark"})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert!(!rows(&c).await.contains(&"dark".to_string()));
}

#[tokio::test]
async fn a_crash_after_the_insert_does_not_block_the_name() {
    let (c, who, n) = setup("x").await;
    let old = c.issue(&who, "old").await;
    c.add_unconfirmed_branch("left-over", old).await;

    // A row this young may belong to a request that is still waiting for the host.
    let (s, b) = create(&c, &who, n, json!({"name": "left-over"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");

    sqlx::query(
        "UPDATE dbt.plan_branches SET created_at = now() - interval '6 minutes' \
         WHERE project_id = $1",
    )
    .bind(c.pid)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, b) = create(&c, &who, n, json!({"name": "left-over"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let issue: i32 = sqlx::query_scalar(
        "SELECT i.number FROM dbt.plan_branches b JOIN dbt.plan_issues i ON i.id = b.issue_id \
         WHERE b.project_id = $1",
    )
    .bind(c.pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(issue, n, "the name now belongs to the issue that made it");
}

#[tokio::test]
async fn the_first_pull_request_from_the_branch_links_once() {
    let (c, who, n) = setup("x").await;
    let (s, b) = create(&c, &who, n, json!({"name": "feat/link"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let pr = c.open_pr("feat/link", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", pr).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(n, pr, "branch".into())]);
    assert!(rows(&c).await.is_empty());
    let (_, detail) = c.issue_detail(&who, n).await;
    assert_eq!(detail["branches"], json!([]));
}

#[tokio::test]
async fn one_name_in_two_workspaces_and_the_project_choice() {
    let (a, who_a, n_a) = setup("x").await;
    let (b, who_b, n_b) = setup("x").await;
    let (s, v) = create(&a, &who_a, n_a, json!({"name": "shared"})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, v) = create(&b, &who_b, n_b, json!({"name": "shared"})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");

    // A project of another workspace, and an issue number this one does not have.
    let (s, foreign) = create(&a, &who_a, n_a, json!({"project_id": b.pid})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{foreign}");
    let (s, unknown) = create(&a, &who_a, 999, json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{unknown}");
    let (s, stranger) = create(&a, &who_b, n_a, json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "not a member: {stranger}");

    // With two connected projects the caller has to say which.
    let second = add_project(
        &a.fx,
        &a.admin,
        &format!("acme/{}", Uuid::new_v4().simple()),
    )
    .await;
    let (s, v) = create(&a, &who_a, n_a, json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = create(&a, &who_a, n_a, json!({"project_id": second.pid})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["project"]["id"], second.pid.to_string());
}

#[tokio::test]
async fn without_a_github_connection() {
    let c = ctx_in(format!("acme/{}", Uuid::new_v4().simple())).await;
    let who = c.fx.member("dbt_brancher").await;
    let n = c.issue(&who, "x").await;
    sqlx::query("DELETE FROM dbt.git_hosts WHERE project_id = $1")
        .bind(c.pid)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = create(&c, &who, n, json!({})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(code(&b), "plan_no_git_host");
    let (s, b) = create(&c, &who, n, json!({"project_id": c.pid})).await;
    assert_eq!(code(&b), "plan_no_git_host", "{s} {b}");
    let (_, detail) = c.issue_detail(&who, n).await;
    assert_eq!(detail["viewer"]["can_create_branch"], false);
    assert_eq!(detail["viewer"]["branch_projects"], json!([]));
}

#[tokio::test]
async fn closed_issues_get_branches_and_deleted_ones_do_not() {
    let (c, who, n) = setup("x").await;
    let (s, b) = c.patch_issue(&who, n, json!({"status": "done"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = create(&c, &who, n, json!({"name": "closed"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let gone = c.issue(&who, "y").await;
    let (s, _) = c.delete_issue(&c.admin, gone).await;
    assert!(s.is_success());
    let (s, b) = create(&c, &who, gone, json!({"name": "gone"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn rights() {
    let (c, who, n) = setup("x").await;
    // plan:write without develop, then each missing right of the branch role.
    for role in [
        "dbt_plan_writer",
        "dbt_brancher_nowrite",
        "dbt_brancher_nocr",
    ] {
        let u = c.fx.member(role).await;
        let (s, b) = create(&c, &u, n, json!({})).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{role} {b}");
        // The rights come first: an unknown issue says nothing more.
        let (s, _) = create(&c, &u, 999, json!({})).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{role}");
        let (s, d) = c.issue_detail(&u, n).await;
        assert_eq!(s, StatusCode::OK, "{d}");
        assert_eq!(d["viewer"]["can_create_branch"], false, "{role}");
        assert_eq!(d["viewer"]["branch_projects"], Value::Null, "{role}");
        assert_eq!(d["viewer"]["branch_name"], Value::Null, "{role}");
    }
    assert!(host_calls(&c).is_empty());

    let (s, b) = create(&c, &who, n, json!({"name": "seen"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (_, d) = c.issue_detail(&c.nocr, n).await;
    assert_eq!(
        d["branches"],
        json!([]),
        "a reader without cr:read sees none"
    );
    let (_, d) = c.issue_detail(&c.writer, n).await;
    assert_eq!(d["branches"][0]["name"], "seen");
}

#[tokio::test]
async fn branch_writes_count_against_the_writers_limit() {
    let (c, who, n) = setup("x").await;
    let mut last = StatusCode::OK;
    for _ in 0..61 {
        last = create(&c, &who, n, json!({"name": "a b"})).await.0;
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_row_left_by_a_crash_never_links_a_branch_pushed_by_hand() {
    let (c, who, n) = setup("x").await;
    c.add_unconfirmed_branch("by-hand", n).await;
    let pr = c.open_pr("by-hand", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", pr).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());
    c.merge_on_host(pr);
    assert_eq!(c.merged_delivery("d2", pr).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());
    assert_eq!(c.issue_row(n).await.status, "todo");
    assert_eq!(c.branch_row("by-hand").await, Some(n));
    let _ = who;
}

async fn remove(c: &LinkCtx, who: &User, n: i32, body: Value) -> (StatusCode, Value) {
    c.fx.send_json(
        "DELETE",
        &format!("/plan/issues/{n}/branches"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

#[tokio::test]
async fn a_pull_request_seen_before_the_branch_is_recorded_is_linked() {
    let (c, who, n) = setup("x").await;
    let hold = Arc::new(tokio::sync::Semaphore::new(0));
    refs(&c.repo, |r| r.hold = Some(hold.clone()));
    let meanwhile = async {
        while host_calls(&c).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let pr = c.open_pr("early", None, DEFAULT_BRANCH, false);
        assert_eq!(c.opened("d1", pr).await.0, StatusCode::OK);
        assert!(c.links().await.is_empty(), "not confirmed yet");
        hold.add_permits(1);
        pr
    };
    let ((s, b), pr) = tokio::join!(create(&c, &who, n, json!({"name": "early"})), meanwhile);
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(c.links().await, vec![(n, pr, "branch".into())]);
    assert!(rows(&c).await.is_empty(), "the branch has done its work");
    let linked = c
        .issue_events(n)
        .await
        .into_iter()
        .filter(|(e, _, _)| e == "pull_request_linked")
        .count();
    assert_eq!(linked, 1);
}

/// Runs `while_waiting` after the branch was sent to the host and before it is confirmed.
async fn before_the_branch_is_confirmed<T>(
    c: &LinkCtx,
    who: &User,
    n: i32,
    while_waiting: impl AsyncFnOnce() -> T,
) -> T {
    let hold = Arc::new(tokio::sync::Semaphore::new(0));
    refs(&c.repo, |r| r.hold = Some(hold.clone()));
    let meanwhile = async {
        while host_calls(c).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let out = while_waiting().await;
        hold.add_permits(1);
        out
    };
    let ((s, b), out) = tokio::join!(create(c, who, n, json!({"name": "early"})), meanwhile);
    assert_eq!(s, StatusCode::CREATED, "{b}");
    out
}

#[tokio::test]
async fn a_pull_request_that_already_names_the_issue_is_linked_once() {
    let (c, who, n) = setup("x").await;
    let text = format!("Closes EG-{n}");
    let pr = before_the_branch_is_confirmed(&c, &who, n, async || {
        let pr = c.open_pr("early", Some(&text), DEFAULT_BRANCH, false);
        assert_eq!(c.opened("d1", pr).await.0, StatusCode::OK);
        pr
    })
    .await;
    assert!(
        c.links().await.contains(&(n, pr, "description".into())),
        "{:?}",
        c.links().await
    );
    let linked = c
        .issue_events(n)
        .await
        .into_iter()
        .filter(|(e, _, _)| e == "pull_request_linked")
        .count();
    assert_eq!(linked, 1);
    let seen = c
        .cr_events(pr)
        .await
        .into_iter()
        .filter(|(e, _, _)| e == "issue_linked")
        .count();
    assert_eq!(seen, 1);
}

/// Only the first pull request of a branch links it, also when it came and went unconfirmed.
#[tokio::test]
async fn a_first_pull_request_already_merged_uses_up_the_branch() {
    let (c, who, n) = setup("x").await;
    before_the_branch_is_confirmed(&c, &who, n, async || {
        let pr = c.open_pr("early", None, DEFAULT_BRANCH, false);
        assert_eq!(c.opened("d1", pr).await.0, StatusCode::OK);
        c.merge_on_host(pr);
        assert_eq!(c.merged_delivery("d2", pr).await.0, StatusCode::OK);
    })
    .await;
    assert!(c.links().await.is_empty());
    assert!(rows(&c).await.is_empty());
    let next = c.open_pr("early", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d3", next).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty(), "{:?}", c.links().await);
}

#[tokio::test]
async fn removing_a_branch_from_the_issue_leaves_it_on_the_host() {
    let (c, who, n) = setup("x").await;
    let (s, b) = create(&c, &who, n, json!({"name": "gone"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    c.fx.drain_audit().await;
    let body = json!({"project_id": c.pid, "name": "gone"});

    let (s, b) = remove(&c, &who, n, body.clone()).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    assert!(rows(&c).await.is_empty());
    assert!(listed(&c, &who, n).await.is_empty());
    assert!(refs(&c.repo, |r| r.branches.contains_key("gone")));
    let removed: Vec<Value> = c
        .issue_events(n)
        .await
        .into_iter()
        .filter(|(e, _, _)| e == "branch_removed")
        .map(|(_, _, data)| data)
        .collect();
    assert_eq!(removed, vec![json!({"project_id": c.pid, "name": "gone"})]);
    let audit: Vec<String> =
        c.fx.drain_audit()
            .await
            .iter()
            .map(|e| format!("{e:?}"))
            .filter(|e| e.contains("dbt_plan_issue:remove_branch"))
            .collect();
    assert_eq!(audit.len(), 1);
    assert!(
        audit[0].contains("gone"),
        "the row names the branch: {audit:?}"
    );
    let (_, t) = c.issue_timeline(&who, n).await;
    let entry = t["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["event"] == "branch_removed")
        .expect("in the timeline");
    assert_eq!(entry["data"]["branch"]["name"], "gone");
    let (_, t) = c.issue_timeline(&c.nocr, n).await;
    assert!(!t.to_string().contains("gone"), "{t}");

    // A second time there is nothing to remove, and a later pull request links nothing.
    let (s, b) = remove(&c, &who, n, body).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let pr = c.open_pr("gone", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", pr).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());
}

#[tokio::test]
async fn only_a_listed_branch_of_this_issue_can_be_removed() {
    let (c, who, n) = setup("x").await;
    let other = c.issue(&who, "other").await;
    let (s, b) = create(&c, &who, n, json!({"name": "mine"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    c.add_unconfirmed_branch("half-made", n).await;
    let mine = json!({"project_id": c.pid, "name": "mine"});
    for (issue, body) in [
        (other, mine.clone()),
        (999, mine.clone()),
        (n, json!({"project_id": c.pid, "name": "nope"})),
        (n, json!({"project_id": Uuid::new_v4(), "name": "mine"})),
        (n, json!({"project_id": c.pid, "name": "half-made"})),
        (n, json!({"project_id": c.pid, "name": "a\u{0}b"})),
    ] {
        let (s, b) = remove(&c, &who, issue, body.clone()).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{issue} {body} {b}");
    }
    for role in [
        "dbt_plan_writer",
        "dbt_brancher_nowrite",
        "dbt_brancher_nocr",
    ] {
        let u = c.fx.member(role).await;
        let (s, b) = remove(&c, &u, n, mine.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{role} {b}");
    }
    assert_eq!(rows(&c).await, ["half-made", "mine"]);
}

#[tokio::test]
async fn an_outcome_nobody_can_vouch_for_is_audited_as_unknown() {
    let (c, who, n) = setup("x").await;
    refs(&c.repo, |r| {
        r.create_fails = Some((GitHostError::Unreachable, false))
    });
    let (s, b) = create(&c, &who, n, json!({"name": "maybe"})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    let audit = audits(&c).await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert!(audit[0].contains("unknown"), "{audit:?}");

    // The branch is made and the entry cannot be written.
    refs(&c.repo, |r| r.create_fails = None);
    for sql in [
        "CREATE OR REPLACE FUNCTION dbt.t_no_record() RETURNS trigger LANGUAGE plpgsql \
         AS $$ BEGIN RAISE EXCEPTION 'no record'; END $$",
        "CREATE OR REPLACE TRIGGER t_no_record BEFORE INSERT ON dbt.plan_timeline \
         FOR EACH ROW WHEN (NEW.data->>'name' = 'unrecorded-branch') \
         EXECUTE FUNCTION dbt.t_no_record()",
    ] {
        sqlx::query(sql).execute(&c.fx.db.pool).await.unwrap();
    }
    let (s, b) = create(&c, &who, n, json!({"name": "unrecorded-branch"})).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{b}");
    let audit = audits(&c).await;
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert!(audit[0].contains("unknown"), "{audit:?}");
}

#[tokio::test]
async fn a_pull_request_from_a_branch_without_commits_says_to_push_first() {
    let (c, who, n) = setup("x").await;
    let (s, b) = create(&c, &who, n, json!({"name": "empty"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    refs(&c.repo, |r| {
        r.pr_fails = Some(GitHostError::Host(
            "422 Validation Failed: No commits between main and empty".into(),
        ))
    });
    let (s, b) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{}/change-requests", c.pid),
            Some(&c.admin),
            true,
            &json!({"branch": "empty", "title": "t"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(code(&b), "branch_without_commits", "{b}");
    assert_eq!(
        message(&b),
        "Push a commit to this branch first, then create the pull request."
    );
}
