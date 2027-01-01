//! The repository under the stored name is not always the one the pull requests came from (it can
//! be deleted and made again), and a true rename is not always provable. Egret compares the host's
//! repository id before it writes, and says why it refuses a move.

mod common;

use axum::http::StatusCode;
use common::planning_links::{add_project, ctx_in, send_hook, LinkCtx, DEFAULT_BRANCH};
use serde_json::{json, Value};
use uuid::Uuid;

const CHANGED: &str = "dbt_git_host:repository_changed";

fn url_of(repo: &str) -> String {
    format!("https://git.example.test/{repo}.git")
}

fn new_repo(owner: &str) -> String {
    format!("{owner}/{}", Uuid::new_v4().simple())
}

/// A project whose host names its repository `id`, with one open pull request.
async fn ctx_with_id(id: Option<i64>) -> (LinkCtx, i32) {
    let repo = new_repo("acme");
    common::refs(&repo, |r| r.repo_id = id);
    let c = ctx_in(repo).await;
    let n = c.open_pr("open-branch", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.fx.drain_audit().await;
    (c, n)
}

/// The repository is deleted and made again: another id, its own pull request under the old
/// number and one more.
fn make_again(repo: &str, n: i32) -> i32 {
    common::refs(repo, |r| r.repo_id = Some(9999));
    common::forge_change(repo, n, |pr| {
        pr.title = "from the new repository".into();
        pr.head_sha = "d".repeat(40);
    });
    common::forge_open(repo, "new-branch", false)
}

async fn title(c: &LinkCtx, pid: Uuid, n: i32) -> String {
    sqlx::query_scalar(
        "SELECT title FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
    )
    .bind(pid)
    .bind(n)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap()
}

async fn count(c: &LinkCtx, pid: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM dbt.change_requests WHERE project_id = $1")
        .bind(pid)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

async fn problem(c: &LinkCtx, pid: Uuid) -> Value {
    let (s, b) =
        c.fx.send(
            "GET",
            &format!("/projects/{pid}/git-host"),
            Some(&c.admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["problem"].clone()
}

async fn assert_marked(c: &LinkCtx, pid: Uuid) {
    let p = problem(c, pid).await;
    let p = p.as_str().unwrap_or_default();
    assert!(p.contains("Create a new dbt project"), "problem: {p:?}");
}

/// The audit entries of the mark since the last drain, as resource ids.
async fn marks(c: &LinkCtx) -> Vec<String> {
    c.fx.drain_audit()
        .await
        .into_iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation {
                action,
                resource_id,
                workspace_id,
                ..
            } if action == CHANGED => {
                assert_eq!(workspace_id, Some(c.fx.ws.0));
                resource_id
            }
            _ => None,
        })
        .collect()
}

async fn pass(c: &LinkCtx) -> Result<(), String> {
    egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, c.pid).await
}

async fn hook(c: &LinkCtx, delivery: &str, n: i32) -> (StatusCode, Value) {
    send_hook(
        &c.fx,
        c.pid,
        &c.repo,
        &c.secret,
        "pull_request",
        delivery,
        "opened",
        n,
        false,
    )
    .await
}

async fn change(c: &LinkCtx, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    c.fx.send_json(
        method,
        &format!("/projects/{}{path}", c.pid),
        Some(&c.admin),
        true,
        &body.to_string(),
    )
    .await
}

fn outcome(r: &(StatusCode, Value)) -> (StatusCode, Option<&str>) {
    (r.0, r.1["outcome"].as_str())
}

#[tokio::test]
async fn the_sync_pass_writes_nothing_from_a_repository_made_again() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    let before = title(&c, c.pid, n).await;
    assert_eq!(problem(&c, c.pid).await, Value::Null);
    make_again(&c.repo, n);

    assert!(pass(&c).await.is_err());
    assert!(pass(&c).await.is_err());

    assert_eq!(title(&c, c.pid, n).await, before);
    assert_eq!(count(&c, c.pid).await, 1);
    assert_marked(&c, c.pid).await;
    assert_eq!(marks(&c).await, vec![c.pid.to_string()]);
}

#[tokio::test]
async fn a_webhook_of_a_repository_made_again_writes_nothing_and_audits_once() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    let before = title(&c, c.pid, n).await;
    let second = make_again(&c.repo, n);
    let reads = common::refs(&c.repo, |r| r.pr_reads);

    for (delivery, number) in [("a", n), ("b", second), ("c", n)] {
        let r = hook(&c, delivery, number).await;
        assert_eq!(outcome(&r), (StatusCode::OK, Some("ignored")), "{}", r.1);
    }

    assert_eq!(
        common::refs(&c.repo, |r| r.pr_reads),
        reads,
        "the signed body is enough"
    );
    assert_eq!(title(&c, c.pid, n).await, before);
    assert_eq!(count(&c, c.pid).await, 1);
    assert_marked(&c, c.pid).await;
    assert_eq!(marks(&c).await, vec![c.pid.to_string()]);
}

#[tokio::test]
async fn nothing_is_written_to_a_repository_made_again_from_egret() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    let before = title(&c, c.pid, n).await;
    make_again(&c.repo, n);

    let (s, b) = change(&c, "POST", &format!("/change-requests/{n}/sync"), json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(
        b["error"]
            .as_str()
            .unwrap_or_default()
            .contains("Create a new dbt project"),
        "{b}"
    );
    assert_eq!(title(&c, c.pid, n).await, before);
    assert_marked(&c, c.pid).await;

    // Marked: the host is not asked to change the new repository's pull requests.
    let path = format!("/change-requests/{n}");
    let (s, b) = change(&c, "PATCH", &path, json!({"title": "renamed in Egret"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    let (s, b) = change(&c, "POST", &format!("{path}/close"), json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    let (s, b) = change(
        &c,
        "POST",
        "/change-requests",
        json!({"branch": "another", "title": "t"}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    let host: Vec<(String, egret_dbt::githost::PrState)> = common::forge_list(&c.repo)
        .into_iter()
        .map(|p| (p.title, p.state))
        .collect();
    assert_eq!(host.len(), 2, "no pull request opened: {host:?}");
    assert_eq!(host[0].0, "from the new repository");
    assert_eq!(host[0].1, egret_dbt::githost::PrState::Open);
    assert_eq!(marks(&c).await, vec![c.pid.to_string()]);
}

#[tokio::test]
async fn an_id_that_is_missing_or_not_learned_yet_changes_nothing() {
    // Not learned: the webhook and the pass write as before.
    let (c, n) = ctx_with_id(None).await;
    common::refs(&c.repo, |r| r.repo_id = Some(5));
    let r = hook(&c, "a", n).await;
    assert_eq!(outcome(&r), (StatusCode::OK, Some("accepted")), "{}", r.1);
    pass(&c).await.unwrap();
    assert_eq!(problem(&c, c.pid).await, Value::Null);

    // An answer and a body without an id.
    let (c, n) = ctx_with_id(Some(4242)).await;
    common::refs(&c.repo, |r| r.repo_id = None);
    common::forge_change(&c.repo, n, |pr| pr.title = "edited".into());
    let r = hook(&c, "a", n).await;
    assert_eq!(outcome(&r), (StatusCode::OK, Some("accepted")), "{}", r.1);
    pass(&c).await.unwrap();
    assert_eq!(title(&c, c.pid, n).await, "edited");
    assert_eq!(problem(&c, c.pid).await, Value::Null);
    assert!(marks(&c).await.is_empty());
}

#[tokio::test]
async fn the_mark_goes_when_the_original_repository_answers_again() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    make_again(&c.repo, n);
    let r = hook(&c, "a", n).await;
    assert_eq!(outcome(&r), (StatusCode::OK, Some("ignored")), "{}", r.1);
    assert_marked(&c, c.pid).await;

    common::refs(&c.repo, |r| r.repo_id = Some(4242));
    let r = hook(&c, "b", n).await;
    assert_eq!(outcome(&r), (StatusCode::OK, Some("accepted")), "{}", r.1);
    assert_eq!(problem(&c, c.pid).await, Value::Null);
}

#[tokio::test]
async fn reconnecting_does_not_clear_the_mark_of_a_project_with_pull_requests() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    make_again(&c.repo, n);
    assert!(pass(&c).await.is_err());
    connect(&c).await;
    assert_marked(&c, c.pid).await;

    // Nor does a new connection in place of a removed one: it is known wrong when it is made.
    let (s, b) = change(&c, "DELETE", "/git-host", json!({})).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    connect(&c).await;
    assert_marked(&c, c.pid).await;
}

#[tokio::test]
async fn a_rename_to_where_the_original_now_lives_clears_the_mark() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    make_again(&c.repo, n);
    assert!(pass(&c).await.is_err());
    let moved = new_repo("acme");
    common::refs(&moved, |r| r.repo_id = Some(4242));
    let (s, b) = change(&c, "PATCH", "", json!({"repo_url": url_of(&moved)})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(problem(&c, c.pid).await, Value::Null);
}

async fn connect(c: &LinkCtx) {
    let token =
        c.fx.secrets
            .create_typed(
                Some(c.fx.ws.0),
                &format!("gh-{}", Uuid::new_v4().simple()),
                None,
                "kubernetes.io/basic-auth",
                &[("username", "bot"), ("password", "good-token")]
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .into(),
            )
            .await
            .unwrap();
    let (s, b) = change(
        c,
        "PUT",
        "/git-host",
        json!({"kind": "github", "token_secret_id": token}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn two_projects_of_one_repository_are_marked_and_audited_each() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    let other = add_project(&c.fx, &c.admin, &c.repo).await;
    egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, other.pid)
        .await
        .unwrap();
    let before = title(&c, other.pid, n).await;
    c.fx.drain_audit().await;
    make_again(&c.repo, n);

    let r = hook(&c, "a", n).await;
    assert_eq!(outcome(&r), (StatusCode::OK, Some("ignored")), "{}", r.1);
    assert_eq!(problem(&c, other.pid).await, Value::Null, "not heard yet");
    assert!(
        egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, other.pid)
            .await
            .is_err()
    );

    assert_eq!(title(&c, other.pid, n).await, before);
    assert_eq!(count(&c, other.pid).await, 1);
    assert_marked(&c, c.pid).await;
    assert_marked(&c, other.pid).await;
    assert_eq!(
        marks(&c).await,
        vec![c.pid.to_string(), other.pid.to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sync_webhooks_and_a_move_at_the_same_time_write_nothing() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    let before = title(&c, c.pid, n).await;
    let second = make_again(&c.repo, n);
    let elsewhere = new_repo("acme");
    common::refs(&elsewhere, |r| r.repo_id = Some(9999));

    let (a, h1, h2, h3, moved) = tokio::join!(
        pass(&c),
        hook(&c, "a", n),
        hook(&c, "b", second),
        hook(&c, "c", n),
        change(&c, "PATCH", "", json!({"repo_url": url_of(&elsewhere)})),
    );
    assert!(a.is_err());
    for r in [h1, h2, h3] {
        assert_eq!(outcome(&r), (StatusCode::OK, Some("ignored")), "{}", r.1);
    }
    assert_eq!(moved.0, StatusCode::CONFLICT, "{}", moved.1);
    assert_eq!(title(&c, c.pid, n).await, before);
    assert_eq!(count(&c, c.pid).await, 1);
    assert_eq!(marks(&c).await, vec![c.pid.to_string()]);
}

// ---------------------------------------------------------------------------------------------
// A refused move says why.

/// The 409 of a move to `repo`; the code stays, the sentence names the reason.
async fn refused_move(c: &LinkCtx, url: &str) -> String {
    let (s, b) = change(c, "PATCH", "", json!({"repo_url": url})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "project_repository_in_use", "{b}");
    let said = b["error"].as_str().unwrap().to_string();
    assert!(said.contains("pull request"), "{said}");
    said
}

fn renamed_with(id: Option<i64>) -> String {
    let repo = new_repo("newowner");
    common::refs(&repo, |r| r.repo_id = id);
    repo
}

#[tokio::test]
async fn a_rename_before_the_id_is_learned_says_so() {
    let (c, _) = ctx_with_id(None).await;
    let said = refused_move(&c, &url_of(&renamed_with(Some(4242)))).await;
    assert!(said.contains("has not learned"), "{said}");
    assert!(said.contains("save again"), "{said}");
}

#[tokio::test]
async fn a_rename_without_a_connection_says_so() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    let (s, b) = change(&c, "DELETE", "/git-host", json!({})).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    let said = refused_move(&c, &url_of(&renamed_with(Some(4242)))).await;
    assert!(said.contains("Connect the Git host"), "{said}");
}

#[tokio::test]
async fn a_rename_the_token_cannot_read_says_so() {
    use egret_dbt::githost::GitHostError as E;
    let (c, _) = ctx_with_id(Some(4242)).await;
    for error in [E::NotFound, E::Unauthorized] {
        let renamed = renamed_with(Some(4242));
        common::refs(&renamed, |r| r.check_fails = Some(error));
        let said = refused_move(&c, &url_of(&renamed)).await;
        assert!(said.contains("token cannot read"), "{said}");
    }
}

#[tokio::test]
async fn a_rename_the_host_does_not_answer_for_says_so() {
    use egret_dbt::githost::GitHostError as E;
    let (c, _) = ctx_with_id(Some(4242)).await;
    for error in [E::Unreachable, E::Host("500 boom".into())] {
        let renamed = renamed_with(Some(4242));
        common::refs(&renamed, |r| r.check_fails = Some(error));
        let said = refused_move(&c, &url_of(&renamed)).await;
        assert!(said.contains("did not answer"), "{said}");
        assert!(!said.contains("boom"), "{said}");
    }
}

#[tokio::test]
async fn a_rename_to_a_forwarded_name_says_to_use_the_current_one() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    let old = renamed_with(Some(4242));
    common::refs(&old, |r| r.forwarded_to = Some(new_repo("newowner")));
    let said = refused_move(&c, &url_of(&old)).await;
    assert!(said.contains("current name"), "{said}");
}

#[tokio::test]
async fn another_repository_keeps_the_sentence_it_had() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    let sentence =
        "This project already has pull requests. Create a new dbt project for another repository.";
    let another = renamed_with(Some(1));
    assert_eq!(refused_move(&c, &url_of(&another)).await, sentence);
    let no_id = renamed_with(None);
    assert_eq!(refused_move(&c, &url_of(&no_id)).await, sentence);
    let elsewhere = format!(
        "https://other.example.test/{}.git",
        renamed_with(Some(4242))
    );
    assert_eq!(refused_move(&c, &elsewhere).await, sentence);
}

/// The repository is made again and nothing has told Egret yet.
fn remade(repo: &str) {
    common::refs(repo, |r| r.repo_id = Some(9999));
}

async fn issue(c: &LinkCtx) -> i64 {
    let (s, b) =
        c.fx.send_json(
            "POST",
            "/plan/issues",
            Some(&c.admin),
            true,
            r#"{"title":"t"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b["number"].as_i64().unwrap()
}

async fn branch(c: &LinkCtx, n: i64) -> (StatusCode, Value) {
    c.fx.send_json(
        "POST",
        &format!("/plan/issues/{n}/branches"),
        Some(&c.admin),
        true,
        r#"{"name":"from-egret"}"#,
    )
    .await
}

fn branch_calls(c: &LinkCtx) -> usize {
    common::refs(&c.repo, |r| r.calls.len())
}

#[tokio::test]
async fn no_branch_is_created_in_a_repository_made_again() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    let n = issue(&c).await;
    remade(&c.repo);

    let (s, b) = branch(&c, n).await;

    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(branch_calls(&c), 0);
    assert_marked(&c, c.pid).await;
    assert_eq!(marks(&c).await, vec![c.pid.to_string()]);
}

fn outbox(c: &LinkCtx) -> egret_dbt::StatusOutbox {
    egret_dbt::StatusOutbox::new(
        c.fx.db.clone(),
        c.fx.secrets.clone(),
        c.fx.state.githosts.clone(),
        c.fx.state.audit.clone(),
    )
}

async fn queued(c: &LinkCtx) -> Vec<(i32, bool)> {
    sqlx::query_as(
        "SELECT attempts, sent_at IS NOT NULL FROM dbt.git_status_outbox WHERE project_id = $1",
    )
    .bind(c.pid)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_status_waits_for_the_original_repository() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    let ob = outbox(&c);
    let sha = "a".repeat(40);
    ob.enqueue(c.pid, None, &sha, "egret/ci", "success", "ok")
        .await;
    remade(&c.repo);

    for _ in 0..8 {
        assert_eq!(ob.tick_for(Some(c.pid)).await.unwrap(), 0);
        sqlx::query("UPDATE dbt.git_status_outbox SET next_at = now() WHERE project_id = $1")
            .bind(c.pid)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
    }
    assert_eq!(common::statuses(&c.repo), vec![]);
    let waiting = queued(&c).await;
    assert!(!waiting.is_empty(), "queued");
    assert!(
        waiting.iter().all(|w| *w == (0, false)),
        "no attempt is used up: {waiting:?}"
    );
    assert_marked(&c, c.pid).await;
    assert_eq!(marks(&c).await, vec![c.pid.to_string()]);

    common::refs(&c.repo, |r| r.repo_id = Some(4242));
    let sent = ob.tick_for(Some(c.pid)).await.unwrap();
    assert!(sent >= 1);
    assert_eq!(common::statuses(&c.repo).len(), sent);
    assert_eq!(problem(&c, c.pid).await, Value::Null);
}

#[tokio::test]
async fn nothing_is_created_in_a_repository_made_again_before_the_first_detection() {
    // No pull request: a pass has nothing in its list to tell from.
    let repo = new_repo("acme");
    common::refs(&repo, |r| r.repo_id = Some(4242));
    let c = ctx_in(repo).await;
    remade(&c.repo);

    let (s, b) = change(
        &c,
        "POST",
        "/change-requests",
        json!({"branch": "another", "title": "t"}),
    )
    .await;

    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(common::forge_list(&c.repo).is_empty());
    let p = problem(&c, c.pid).await;
    assert_eq!(
        b["error"],
        format!("conflict: {}", p.as_str().unwrap_or_default()),
        "the refusal and the problem say the same"
    );
    let p = p.as_str().unwrap_or_default();
    assert!(
        p.starts_with("The repository under this name is not the one"),
        "{p}"
    );
    assert!(p.contains("Connect the Git host again"), "{p}");
    assert!(!p.contains("new dbt project"), "{p}");

    // And what it says works.
    connect(&c).await;
    assert_eq!(problem(&c, c.pid).await, Value::Null);
    let (s, b) = change(
        &c,
        "POST",
        "/change-requests",
        json!({"branch": "another", "title": "t"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

#[tokio::test]
async fn the_pass_finds_a_repository_made_again_without_pull_requests_and_its_return() {
    let repo = new_repo("acme");
    common::refs(&repo, |r| r.repo_id = Some(4242));
    let c = ctx_in(repo).await;
    remade(&c.repo);

    assert!(pass(&c).await.is_err());
    assert_ne!(problem(&c, c.pid).await, Value::Null);
    assert_eq!(marks(&c).await, vec![c.pid.to_string()]);

    // No open pull request either way: the id alone clears it.
    common::refs(&c.repo, |r| r.repo_id = Some(4242));
    pass(&c).await.unwrap();
    assert_eq!(problem(&c, c.pid).await, Value::Null);
}

#[tokio::test]
async fn every_write_from_egret_asks_the_host_first() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    remade(&c.repo);
    let path = format!("/change-requests/{n}");

    let (s, b) = change(&c, "PATCH", &path, json!({"title": "renamed in Egret"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_ne!(common::forge_list(&c.repo)[0].title, "renamed in Egret");

    let (c, n) = ctx_with_id(Some(4242)).await;
    remade(&c.repo);
    let (s, b) = change(
        &c,
        "POST",
        &format!("/change-requests/{n}/close"),
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(
        common::forge_list(&c.repo)[0].state,
        egret_dbt::githost::PrState::Open
    );
}

#[tokio::test]
async fn a_host_that_cannot_answer_the_check_refuses_the_write_and_keeps_the_mark() {
    use egret_dbt::githost::GitHostError;
    let (c, _) = ctx_with_id(Some(4242)).await;
    let n = issue(&c).await;
    let body = json!({"branch": "another", "title": "t"});

    common::refs(&c.repo, |r| r.check_fails = Some(GitHostError::Unreachable));
    for (s, b) in [
        branch(&c, n).await,
        change(&c, "POST", "/change-requests", body.clone()).await,
    ] {
        assert_eq!(s, StatusCode::BAD_GATEWAY, "{b}");
    }
    assert_eq!(branch_calls(&c), 0);
    assert_eq!(problem(&c, c.pid).await, Value::Null, "not set");

    remade(&c.repo);
    common::refs(&c.repo, |r| r.check_fails = None);
    assert!(pass(&c).await.is_err());
    common::refs(&c.repo, |r| r.check_fails = Some(GitHostError::Unreachable));
    let (s, b) = change(&c, "POST", "/change-requests", body).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{b}");
    assert_marked(&c, c.pid).await;
}

#[tokio::test]
async fn the_policy_is_not_reloaded_from_a_repository_made_again() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    remade(&c.repo);

    let (s, b) = change(&c, "POST", "/policy/reload", json!({})).await;

    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_marked(&c, c.pid).await;
}

#[tokio::test]
async fn a_studio_session_does_not_push_into_a_repository_made_again() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    // No Studio in these tests: an allowed push gets as far as saying so.
    let (s, b) = change(&c, "POST", "/session/git/push", json!({})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");

    remade(&c.repo);
    let (s, b) = change(&c, "POST", "/session/git/push", json!({})).await;

    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_marked(&c, c.pid).await;
}

async fn sync_states(c: &LinkCtx) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT sync_state FROM dbt.change_requests WHERE project_id = $1 AND status = 'open'",
    )
    .bind(c.pid)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn open_pull_requests_of_a_marked_project_are_stale_until_the_original_returns() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    assert_eq!(sync_states(&c).await, ["ok"]);
    remade(&c.repo);

    assert!(pass(&c).await.is_err());
    assert_eq!(sync_states(&c).await, ["stale"]);

    common::refs(&c.repo, |r| r.repo_id = Some(4242));
    pass(&c).await.unwrap();
    assert_eq!(sync_states(&c).await, ["ok"]);
}

#[tokio::test]
async fn a_held_status_is_dropped_after_seven_days() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    let ob = outbox(&c);
    let (old, young) = ("a".repeat(40), "b".repeat(40));
    ob.enqueue(c.pid, None, &old, "egret/ci", "success", "ok")
        .await;
    ob.enqueue(c.pid, None, &young, "egret/ci", "success", "ok")
        .await;
    for (sha, age) in [(&old, "7 days 1 minute"), (&young, "6 days 23 hours")] {
        sqlx::query(
            "UPDATE dbt.git_status_outbox SET created_at = now() - $3::interval \
             WHERE project_id = $1 AND sha = $2",
        )
        .bind(c.pid)
        .bind(sha)
        .bind(age)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    remade(&c.repo);

    assert_eq!(ob.tick_for(Some(c.pid)).await.unwrap(), 0);

    let held: Vec<(String, bool, i32)> = sqlx::query_as(
        "SELECT sha, sent_at IS NOT NULL, attempts FROM dbt.git_status_outbox \
         WHERE project_id = $1 AND sha IN ($2, $3) ORDER BY sha",
    )
    .bind(c.pid)
    .bind(&old)
    .bind(&young)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(held, [(old.clone(), true, 0), (young.clone(), false, 0)]);
    assert_eq!(common::statuses(&c.repo), vec![]);
}
