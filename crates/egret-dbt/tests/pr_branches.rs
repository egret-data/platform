//! The branches a pull request can be opened from: `GET …/dbt/projects/{id}/branches`.

mod common;

use axum::http::StatusCode;
use common::planning_links::{ctx, ctx_in, LinkCtx};
use common::{main_sha, refs, User};
use egret_dbt::githost::GitHostError;
use serde_json::{json, Value};
use uuid::Uuid;

async fn branches(c: &LinkCtx, who: &User, pid: Uuid, q: &str) -> (StatusCode, Value) {
    let q: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    c.fx.send(
        "GET",
        &format!("/projects/{pid}/branches?q={q}"),
        Some(who),
        false,
    )
    .await
}

fn add(c: &LinkCtx, names: impl IntoIterator<Item = String>) {
    refs(&c.repo, |r| {
        r.branches
            .extend(names.into_iter().map(|n| (n, main_sha())));
    });
}

fn items(b: &Value) -> Vec<String> {
    b["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items: {b}"))
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn lists_at_most_100_with_the_default_branch_first() {
    let c = ctx().await;
    add(&c, (0..250).map(|n| format!("feat-{n:03}")));
    add(&c, ["aaa".to_string()]);

    let (s, b) = branches(&c, &c.blind, c.pid, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let got = items(&b);
    assert_eq!(got.len(), 100, "{b}");
    assert_eq!(got[0], "main");
    assert_eq!(got[1], "aaa");
    assert_eq!(b["truncated"], true);
}

#[tokio::test]
async fn q_is_a_prefix() {
    let c = ctx().await;
    add(&c, (0..250).map(|n| format!("feat-{n:03}")));
    add(&c, ["mart".to_string(), "fix/feat-1".to_string()]);

    let (s, b) = branches(&c, &c.blind, c.pid, "feat-24").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let want: Vec<String> = (240..250).map(|n| format!("feat-{n}")).collect();
    assert_eq!(items(&b), want);
    assert_eq!(b["truncated"], false);

    // The default branch is listed only when it matches, and then first.
    let (_, b) = branches(&c, &c.blind, c.pid, "ma").await;
    assert_eq!(items(&b), vec!["main", "mart"]);
    let (_, b) = branches(&c, &c.blind, c.pid, "nothing").await;
    assert_eq!(b, json!({"items": [], "truncated": false}));
}

#[tokio::test]
async fn a_bad_prefix_is_refused_before_the_host_is_asked() {
    let c = ctx().await;
    for q in ["a b", "a..b", "a?b", "../x", &"a".repeat(256)] {
        let (s, b) = branches(&c, &c.blind, c.pid, q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {b}");
        assert_eq!(items(&b), Vec::<String>::new(), "{q}");
    }
    assert_eq!(refs(&c.repo, |r| r.lists), 0);
}

#[tokio::test]
async fn needs_both_pull_request_rights_and_a_project_of_the_workspace() {
    let c = ctx().await;
    // Reads pull requests but may not create them, and the other way round.
    let (s, b) = branches(&c, &c.writer, c.pid, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = branches(&c, &c.nocr, c.pid, "").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");

    let other = ctx_in(format!("acme/{}", Uuid::new_v4().simple())).await;
    let (s1, foreign) = branches(&c, &c.blind, other.pid, "").await;
    let (s2, unknown) = branches(&c, &c.blind, Uuid::new_v4(), "").await;
    assert_eq!(s1, StatusCode::NOT_FOUND, "{foreign}");
    assert_eq!(s2, StatusCode::NOT_FOUND, "{unknown}");
    assert_eq!(foreign["code"], unknown["code"]);
    assert_eq!(foreign["error"], unknown["error"]);
    assert_eq!(refs(&other.repo, |r| r.lists), 0);
}

#[tokio::test]
async fn what_the_host_refuses_is_said_in_our_words() {
    let c = ctx().await;
    for (error, status, code) in [
        (GitHostError::Unauthorized, 422, "git_host_unauthorized"),
        (GitHostError::NotFound, 422, "git_host_unauthorized"),
        (GitHostError::Unreachable, 502, "git_host_unreachable"),
        (GitHostError::Blocked, 502, "git_host_unreachable"),
        (
            GitHostError::Host("500 secret-detail".into()),
            502,
            "git_host_error",
        ),
    ] {
        refs(&c.repo, |r| r.list_fails = Some(error));
        let (s, b) = branches(&c, &c.blind, c.pid, "").await;
        assert_eq!(s.as_u16(), status, "{b}");
        assert_eq!(b["code"], code, "{b}");
        assert!(!b.to_string().contains("secret-detail"), "{b}");
    }
    refs(&c.repo, |r| {
        r.list_fails = Some(GitHostError::Host("429 API rate limit exceeded".into()))
    });
    let (_, b) = branches(&c, &c.blind, c.pid, "").await;
    assert!(b["error"].as_str().unwrap().contains("rate limit"), "{b}");
}

#[tokio::test]
async fn one_person_cannot_hammer_the_host() {
    let c = ctx().await;
    for _ in 0..60 {
        let (s, b) = branches(&c, &c.blind, c.pid, "").await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    let (s, b) = branches(&c, &c.blind, c.pid, "").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
    assert_eq!(refs(&c.repo, |r| r.lists), 60);
    let (s, b) = branches(&c, &c.admin, c.pid, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
}
