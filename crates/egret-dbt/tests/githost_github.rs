//! `GitHubHost` against a local fake of the GitHub REST API: the wire shape, the token header,
//! and that no error text ever carries the token.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_dbt::githost::{
    GitHost, GitHostError, GitHubHost, HostReviewState, NewPr, PrState, StatusState,
};
use egret_egress::{SsrfPolicy, SystemResolver};
use serde_json::{json, Value};

const TOKEN: &str = "ghp_supersecret_token_123";

#[derive(Default)]
struct Seen {
    auth: Vec<String>,
    bodies: Vec<Value>,
}
type Shared = Arc<Mutex<Seen>>;

fn pr_json(number: i64, head_repo: &str) -> Value {
    json!({
        "number": number, "title": "t", "body": "b", "state": "open", "draft": false,
        "html_url": "https://github.com/acme/shop/pull/7", "node_id": "PR_x",
        "mergeable": true, "merged": false,
        "user": {"login": "alice"},
        "head": {"ref": "feat", "sha": "a".repeat(40), "repo": {"full_name": head_repo}},
        "base": {"ref": "main", "sha": "b".repeat(40), "repo": {"full_name": "acme/shop"}},
    })
}

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

fn host(api: &str) -> GitHubHost {
    GitHubHost::new(
        Some(api),
        TOKEN,
        SsrfPolicy {
            allow_hosts: vec!["127.0.0.1".into()],
        },
        Arc::new(SystemResolver),
    )
}

fn note(seen: &Shared, h: &HeaderMap, b: Option<Value>) {
    let mut s = seen.lock().unwrap();
    s.auth.push(
        h.get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
    );
    if let Some(b) = b {
        s.bodies.push(b);
    }
}

#[tokio::test]
async fn create_get_list_and_status_speak_githubs_wire_format() {
    let seen: Shared = Default::default();
    let app = Router::new()
        .route(
            "/repos/acme/shop",
            get(|State(s): State<Shared>, h: HeaderMap| async move {
                note(&s, &h, None);
                (
                    [("x-oauth-scopes", "repo, read:org")],
                    Json(json!({"id": 4242, "full_name": "acme/shop"})),
                )
            }),
        )
        .route(
            "/repos/acme/shop/pulls",
            post(
                |State(s): State<Shared>, h: HeaderMap, Json(b): Json<Value>| async move {
                    note(&s, &h, Some(b));
                    (StatusCode::CREATED, Json(pr_json(7, "acme/shop")))
                },
            )
            .get(|State(s): State<Shared>, h: HeaderMap| async move {
                note(&s, &h, None);
                Json(json!([pr_json(7, "acme/shop"), pr_json(8, "evil/shop")]))
            }),
        )
        .route(
            "/repos/acme/shop/statuses/{sha}",
            post(
                |State(s): State<Shared>, h: HeaderMap, Json(b): Json<Value>| async move {
                    note(&s, &h, Some(b));
                    (StatusCode::CREATED, Json(json!({})))
                },
            ),
        )
        .with_state(seen.clone());
    let api = serve(app).await;
    let h = host(&api);

    let info = h.check("acme/shop").await.unwrap();
    assert_eq!(info.scopes, ["repo", "read:org"]);
    assert_eq!(info.repository_id, Some(4242));
    assert_eq!(info.full_name.as_deref(), Some("acme/shop"));

    let pr = h
        .create_pr(
            "acme/shop",
            &NewPr {
                head: "feat".into(),
                base: "main".into(),
                title: "t".into(),
                body: None,
                draft: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (pr.number, pr.state, pr.from_fork()),
        (7, PrState::Open, false)
    );

    let open = h.list_open_prs("acme/shop", 100).await.unwrap();
    assert_eq!(open.len(), 2);
    assert!(
        open[1].from_fork(),
        "a PR from another repository is a fork"
    );

    h.set_status(
        "acme/shop",
        &"a".repeat(40),
        "egret/ci",
        StatusState::Pending,
        "running",
        None,
    )
    .await
    .unwrap();

    let s = seen.lock().unwrap();
    assert!(s.auth.iter().all(|a| a == &format!("Bearer {TOKEN}")));
    assert_eq!(s.bodies[0]["draft"], true);
    assert_eq!(s.bodies[0]["head"], "feat");
    assert_eq!(s.bodies[1]["state"], "pending");
    assert_eq!(s.bodies[1]["context"], "egret/ci");
}

#[tokio::test]
async fn errors_are_classified_and_never_carry_the_token() {
    let app = Router::new()
        .route(
            "/repos/acme/shop",
            get(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"message": "Bad credentials"})),
                )
            }),
        )
        .route(
            "/repos/acme/gone",
            get(|| async { (StatusCode::NOT_FOUND, Json(json!({}))) }),
        )
        .route(
            "/repos/acme/odd",
            get(|| async {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"message": format!("token {TOKEN} is not allowed")})),
                )
            }),
        );
    let api = serve(app).await;
    let h = host(&api);
    assert_eq!(
        h.check("acme/shop").await.unwrap_err(),
        GitHostError::Unauthorized
    );
    assert_eq!(
        h.check("acme/gone").await.unwrap_err(),
        GitHostError::NotFound
    );
    let e = h.check("acme/odd").await.unwrap_err();
    assert!(matches!(&e, GitHostError::Host(m) if m.starts_with("422")));
    assert!(!format!("{e:?}").contains(TOKEN), "{e:?}");

    // Internal address space is refused when the operator did not allow it.
    let blocked = GitHubHost::new(
        Some(&api),
        TOKEN,
        SsrfPolicy::default(),
        Arc::new(SystemResolver),
    );
    let e = blocked.check("acme/shop").await.unwrap_err();
    assert_eq!(e, GitHostError::Blocked);
    assert!(!format!("{e:?}").contains(TOKEN));

    // Nothing listens: unreachable, still no token.
    let dead = host("http://127.0.0.1:9");
    let e = dead.check("acme/shop").await.unwrap_err();
    assert_eq!(e, GitHostError::Unreachable);
}

#[tokio::test]
async fn reviews_are_read_with_their_state_commit_and_reviewer() {
    let seen: Shared = Default::default();
    let app = Router::new()
        .route(
            "/repos/acme/shop/pulls/7/reviews",
            get(|State(s): State<Shared>, h: HeaderMap| async move {
                note(&s, &h, None);
                Json(json!([
                    {"id": 11, "state": "APPROVED", "commit_id": "a".repeat(40),
                     "submitted_at": "2026-01-02T03:04:05Z", "body": "",
                     "user": {"login": "octo"}},
                    {"id": 12, "state": "CHANGES_REQUESTED", "commit_id": "b".repeat(40),
                     "body": "no", "user": {"login": "hubot"}},
                    {"id": 13, "state": "PENDING", "commit_id": "b".repeat(40),
                     "user": {"login": "octo"}},
                    {"id": 14, "state": "COMMENTED", "commit_id": "b".repeat(40), "user": null}
                ]))
            }),
        )
        .with_state(seen.clone());
    let api = serve(app).await;
    let r = host(&api).list_reviews("acme/shop", 7).await.unwrap();
    // A review by a deleted account has no login and is dropped.
    assert_eq!(r.len(), 3);
    assert_eq!(r[0].id, "11");
    assert_eq!(r[0].login, "octo");
    assert_eq!(r[0].state, HostReviewState::Approved);
    assert_eq!(r[0].commit_id, "a".repeat(40));
    assert!(r[0].submitted_at.is_some());
    assert_eq!(r[0].body, None, "an empty body is no body");
    assert_eq!(r[1].state, HostReviewState::ChangesRequested);
    assert_eq!(r[1].body.as_deref(), Some("no"));
    assert_eq!(r[2].state, HostReviewState::Pending);
    assert_eq!(seen.lock().unwrap().auth, vec![format!("Bearer {TOKEN}")]);
}

#[tokio::test]
async fn a_branch_name_goes_as_a_value_in_the_body_and_encoded_in_the_path() {
    let seen: Shared = Default::default();
    let app = Router::new()
        .route(
            "/repos/acme/shop/git/ref/{*name}",
            get(
                |State(s): State<Shared>, h: HeaderMap, uri: axum::http::Uri| async move {
                    note(&s, &h, Some(json!(uri.to_string())));
                    if uri.path().ends_with("missing") {
                        return (StatusCode::NOT_FOUND, Json(json!({"message": "Not Found"})));
                    }
                    (StatusCode::OK, Json(json!({"object": {"sha": "abc"}})))
                },
            ),
        )
        .route(
            "/repos/acme/shop/git/refs",
            post(
                |State(s): State<Shared>, h: HeaderMap, Json(b): Json<Value>| async move {
                    note(&s, &h, Some(b.clone()));
                    (
                        StatusCode::CREATED,
                        Json(json!({"ref": b["ref"], "object": {"sha": b["sha"]}})),
                    )
                },
            ),
        )
        .with_state(seen.clone());
    let h = host(&serve(app).await);
    let name = "fix/100%#a&b";

    assert_eq!(
        h.branch_sha("acme/shop", name).await.unwrap(),
        Some("abc".into())
    );
    assert_eq!(h.branch_sha("acme/shop", "missing").await.unwrap(), None);
    h.create_branch("acme/shop", name, "abc").await.unwrap();

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.bodies,
        vec![
            json!("/repos/acme/shop/git/ref/heads/fix/100%25%23a%26b"),
            json!("/repos/acme/shop/git/ref/heads/missing"),
            json!({"ref": format!("refs/heads/{name}"), "sha": "abc"}),
        ]
    );
    assert!(seen.auth.iter().all(|a| a == &format!("Bearer {TOKEN}")));
}

#[tokio::test]
async fn a_secondary_rate_limit_is_not_a_bad_token() {
    let app = Router::new().route(
        "/repos/acme/shop/git/refs",
        post(|| async {
            (
                StatusCode::FORBIDDEN,
                [("retry-after", "60"), ("x-ratelimit-remaining", "4000")],
                Json(json!({"message": "You have exceeded a secondary rate limit"})),
            )
        }),
    );
    let h = host(&serve(app).await);
    let e = h.create_branch("acme/shop", "x", "abc").await.unwrap_err();
    assert!(
        matches!(&e, GitHostError::Host(m) if m.starts_with("403 ") && m.contains("rate limit")),
        "{e:?}"
    );
}

#[tokio::test]
async fn only_a_201_with_the_ref_and_sha_we_asked_for_is_a_created_branch() {
    let good = json!({"ref": "refs/heads/x", "object": {"sha": "abc"}});
    for (status, body) in [
        (StatusCode::OK, good.clone()),
        (StatusCode::CREATED, json!({})),
        (
            StatusCode::CREATED,
            json!({"ref": "refs/heads/y", "object": {"sha": "abc"}}),
        ),
        (
            StatusCode::CREATED,
            json!({"ref": "refs/heads/x", "object": {"sha": "def"}}),
        ),
    ] {
        let answer = (status, Json(body.clone()));
        let app = Router::new().route(
            "/repos/acme/shop/git/refs",
            post(move || async move { answer }),
        );
        let h = host(&serve(app).await);
        let got = h.create_branch("acme/shop", "x", "abc").await;
        assert!(
            matches!(got, Err(GitHostError::Host(_))),
            "{status} {body} {got:?}"
        );
    }
}

#[tokio::test]
async fn a_redirected_write_is_never_followed_into_a_get() {
    for status in [301u16, 302, 303] {
        let seen: Shared = Default::default();
        let moved = move || async move {
            (
                StatusCode::from_u16(status).unwrap(),
                [("location", "/elsewhere")],
            )
        };
        let app = Router::new()
            .route("/repos/acme/shop/git/refs", post(moved))
            .route("/repos/acme/shop/statuses/abc", post(moved))
            .route(
                "/elsewhere",
                get(|State(s): State<Shared>, h: HeaderMap| async move {
                    note(&s, &h, None);
                    Json(json!({"ref": "refs/heads/x", "object": {"sha": "abc"}}))
                }),
            )
            .with_state(seen.clone());
        let h = host(&serve(app).await);
        let branch = h.create_branch("acme/shop", "x", "abc").await;
        assert!(
            matches!(&branch, Err(GitHostError::Host(m)) if m.starts_with(&status.to_string())),
            "{branch:?}"
        );
        let said = h
            .set_status("acme/shop", "abc", "ci", StatusState::Success, "ok", None)
            .await;
        assert!(said.is_err(), "{status} {said:?}");
        assert!(seen.lock().unwrap().auth.is_empty(), "{status}");
    }
}

#[tokio::test]
async fn the_documented_secondary_limit_needs_no_retry_after() {
    let app = Router::new().route(
        "/repos/acme/shop/git/refs",
        post(|| async {
            (
                StatusCode::FORBIDDEN,
                [("x-ratelimit-remaining", "4000")],
                Json(json!({
                    "message": "You have exceeded a secondary rate limit. Please wait a few minutes."
                })),
            )
        }),
    );
    let h = host(&serve(app).await);
    let e = h.create_branch("acme/shop", "x", "abc").await.unwrap_err();
    assert!(
        matches!(&e, GitHostError::Host(m) if m.starts_with("403 ") && m.contains("rate limit")),
        "{e:?}"
    );
}

#[tokio::test]
async fn the_reasons_of_a_validation_failure_are_kept() {
    let app = Router::new().route(
        "/repos/acme/shop/pulls",
        post(|| async {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "message": "Validation Failed",
                    "errors": [{"resource": "PullRequest", "code": "custom",
                                "message": "No commits between main and x"}]
                })),
            )
        }),
    );
    let h = host(&serve(app).await);
    let new = NewPr {
        head: "x".into(),
        base: "main".into(),
        title: "t".into(),
        body: None,
        draft: false,
    };
    let e = h.create_pr("acme/shop", &new).await.unwrap_err();
    assert!(
        matches!(&e, GitHostError::Host(m) if m.starts_with("422 ") && m.contains("No commits between")),
        "{e:?}"
    );
}

/// A fake pull request with `total` commits, of which GitHub lists at most 250.
fn commits_app(total: usize, seen: Arc<Mutex<Vec<String>>>) -> Router {
    Router::new()
        .route(
            "/repos/acme/shop/pulls/7/commits",
            get(
                move |axum::extract::RawQuery(q): axum::extract::RawQuery| async move {
                    let q = q.unwrap_or_default();
                    seen.lock().unwrap().push(q.clone());
                    let page: usize = q.rsplit("page=").next().unwrap().parse().unwrap();
                    let list: Vec<Value> = (0..total.min(250))
                        .skip((page - 1) * 100)
                        .take(100)
                        .map(|i| {
                            json!({
                                "sha": format!("{i:040x}"),
                                "commit": {
                                    "message": format!("subject {i}\n\nbody"),
                                    "author": {"name": "Some One", "date": "2026-01-01T00:00:00Z"},
                                    "committer": {"date": "2026-01-02T03:04:05Z"},
                                },
                                "author": if i == 0 { json!({"login": "alice"}) } else { Value::Null },
                            })
                        })
                        .collect();
                    Json(json!(list))
                },
            ),
        )
        .route(
            "/repos/acme/shop/pulls/7",
            get(move || async move {
                let mut pr = pr_json(7, "acme/shop");
                pr["commits"] = json!(total);
                Json(pr)
            }),
        )
}

#[tokio::test]
async fn commits_are_read_in_pages_and_say_when_github_cut_them() {
    for (total, pages, truncated) in [
        (0, 1, false),
        (101, 2, false),
        (250, 3, false),
        (251, 3, true),
    ] {
        let seen: Arc<Mutex<Vec<String>>> = Default::default();
        let h = host(&serve(commits_app(total, seen.clone())).await);
        let (commits, more) = h.list_commits("acme/shop", 7).await.unwrap();
        assert_eq!(commits.len(), total.min(250), "{total}");
        assert_eq!(more, truncated, "{total}");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), pages, "{total}: {seen:?}");
        assert_eq!(seen[0], "per_page=100&page=1");
        if let Some(first) = commits.first() {
            assert_eq!(first.message_first_line, "subject 0");
            assert_eq!(first.author_name, "Some One");
            assert_eq!(first.author_login.as_deref(), Some("alice"));
            assert_eq!(first.committed_at.to_rfc3339(), "2026-01-02T03:04:05+00:00");
        }
        if let Some(second) = commits.get(1) {
            assert_eq!(second.author_login, None);
        }
    }
}

#[tokio::test]
async fn a_file_list_names_its_commit_and_two_commits_can_be_compared() {
    let head = "c".repeat(40);
    let base = "d".repeat(40);
    let url = |sha: &str| format!("https://api.example.test/contents/x?ref={sha}");
    let files = json!([
        {"filename": "a.sql", "status": "modified", "contents_url": url(&head)},
        {"filename": "b.sql", "status": "renamed", "previous_filename": "old.sql",
            "contents_url": url(&head)},
        {"filename": "c.sql", "status": "removed", "contents_url": url(&base)},
    ]);
    let compared = json!({"files": [{"filename": "a.sql", "status": "added"}]});
    let app = Router::new()
        .route(
            "/repos/acme/shop/pulls/7/files",
            get(move || {
                let body = files.clone();
                async move { Json(body) }
            }),
        )
        .route(
            "/repos/acme/shop/compare/{range}",
            get(move || {
                let body = compared.clone();
                async move { Json(body) }
            }),
        );
    let api = serve(app).await;
    let h = host(&api);

    let listed = h.list_pr_files("acme/shop", 7, 3000).await.unwrap();
    assert_eq!(listed.files.len(), 3);
    assert_eq!(listed.named_heads, std::slice::from_ref(&head));

    let exact = h.compare_files("acme/shop", &base, &head).await.unwrap();
    assert_eq!(exact.files[0].path, "a.sql");
    assert!(!exact.truncated);
}

#[tokio::test]
async fn the_difference_of_two_commits_is_read_from_their_trees() {
    let trees = |sha: &str| match sha {
        "fork" => json!([
            {"path": "models", "type": "tree", "mode": "040000", "sha": "m1"},
            {"path": "gone", "type": "tree", "mode": "040000", "sha": "g1"},
            {"path": "same", "type": "tree", "mode": "040000", "sha": "s1"},
            {"path": "run.sh", "type": "blob", "mode": "100644", "sha": "r1"},
        ]),
        "head" => json!([
            {"path": "models", "type": "tree", "mode": "040000", "sha": "m2"},
            {"path": "same", "type": "tree", "mode": "040000", "sha": "s1"},
            {"path": "run.sh", "type": "blob", "mode": "100755", "sha": "r1"},
        ]),
        "m1" => json!([{"path": "a.sql", "type": "blob", "mode": "100644", "sha": "a1"}]),
        "m2" => json!([{"path": "b.sql", "type": "blob", "mode": "100644", "sha": "b1"}]),
        "g1" => json!([{"path": "c.sql", "type": "blob", "mode": "100644", "sha": "c1"}]),
        _ => panic!("tree {sha} is the same on both sides"),
    };
    let app = Router::new()
        .route(
            "/repos/acme/shop/compare/{range}",
            get(|| async { Json(json!({"merge_base_commit": {"sha": "fork"}})) }),
        )
        .route(
            "/repos/acme/shop/git/trees/{sha}",
            get(
                move |axum::extract::Path(sha): axum::extract::Path<String>| {
                    let body = json!({"tree": trees(&sha), "truncated": false});
                    async move { Json(body) }
                },
            ),
        );
    let api = serve(app).await;

    let all = host(&api)
        .tree_changes("acme/shop", "base", "head")
        .await
        .unwrap();
    let mut got: Vec<_> = all
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.status.as_str()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("gone/c.sql", "removed"),
            ("models/a.sql", "removed"),
            ("models/b.sql", "added"),
            ("run.sh", "modified"),
        ]
    );
    assert!(!all.truncated);
}
