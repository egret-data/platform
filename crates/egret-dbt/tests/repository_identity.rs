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
