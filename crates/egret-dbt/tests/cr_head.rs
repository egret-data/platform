//! What is shown and reviewed as a commit is that commit: between a push on the git host and the
//! moment Egret hears of it, nothing is stored or accepted under the older head.

mod common;
use axum::http::StatusCode;
use common::{engine, forge_change, forge_files, forge_listed, refs, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
    admin: User,
    author: User,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let author = fx.member("dbt_cr_author").await;
    let name = Uuid::new_v4().simple().to_string();
    let repo = format!("acme/{name}");
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "P", "repo_url": format!("https://git.example.test/{repo}.git"),
                "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let tok = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "gh",
            None,
            "kubernetes.io/basic-auth",
            &[("username", "bot"), ("password", "good-token")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap();
    let (s, b) = fx
        .send_json(
            "PUT",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            true,
            &json!({"kind": "github", "token_secret_id": tok}).to_string(),
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    Ctx {
        fx,
        pid,
        repo,
        admin,
        author,
    }
}

impl Ctx {
    async fn open(&self, who: &User, branch: &str) -> i64 {
        let (s, cr) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": "t"}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{cr}");
        cr["number"].as_i64().unwrap()
    }
    fn url(&self, n: i64, tail: &str) -> String {
        format!("/projects/{}/change-requests/{n}{tail}", self.pid)
    }
    async fn head(&self, n: i64) -> String {
        let (_, d) = self
            .fx
            .send("GET", &self.url(n, ""), Some(&self.admin), false)
            .await;
        d["head_sha"].as_str().unwrap().to_string()
    }
    async fn review(&self, who: &User, n: i64, verdict: &str, head: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &self.url(n, "/reviews"),
                Some(who),
                true,
                &json!({"verdict": verdict, "head_sha": head, "body": "because"}).to_string(),
            )
            .await
    }
    async fn reviews(&self, n: i64) -> Vec<Value> {
        let (s, b) = self
            .fx
            .send("GET", &self.url(n, "/reviews"), Some(&self.admin), false)
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["items"].as_array().unwrap().clone()
    }
}

const NEXT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

impl Ctx {
    async fn get(&self, n: i64, tail: &str) -> (StatusCode, Value) {
        self.fx
            .send("GET", &self.url(n, tail), Some(&self.admin), false)
            .await
    }
    /// A push the host has and Egret has not heard of.
    fn push(&self, n: i64, sha: &str) {
        let sha = sha.to_string();
        forge_change(&self.repo, n as i32, move |pr| pr.head_sha = sha);
    }
    fn files(&self, n: i64, path: &str) {
        forge_files(&self.repo, n as i32, &[(path, "added", 1, 0)]);
    }
    fn host_reads(&self) -> (usize, usize) {
        refs(&self.repo, |r| (r.pr_reads, r.file_lists))
    }
}

fn outdated(answer: &(StatusCode, Value)) {
    assert_eq!(answer.0, StatusCode::CONFLICT, "{}", answer.1);
    assert_eq!(answer.1["code"], "review_head_changed", "{}", answer.1);
}

#[tokio::test]
async fn a_push_egret_has_not_heard_of_is_neither_shown_nor_reviewed_as_the_old_head() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let a = c.head(n).await;
    c.push(n, NEXT);
    c.files(n, "models/pushed_later.sql");
    let files = c.get(n, "/files").await;
    outdated(&files);
    // The new head is taken in as a webhook would take it.
    assert_eq!(c.head(n).await, NEXT);
    outdated(&c.review(&c.admin, n, "approve", &a).await);
    assert!(c.reviews(n).await.is_empty());
    let (s, files) = c.get(n, "/files").await;
    assert_eq!(s, StatusCode::OK, "{files}");
    assert_eq!(files["head_sha"], NEXT);
}

#[tokio::test]
async fn a_diff_of_a_newer_push_is_refused() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    c.files(n, "models/a.sql");
    c.push(n, NEXT);
    outdated(&c.get(n, "/diff?path=models/a.sql").await);
    assert_eq!(c.head(n).await, NEXT);
}

#[tokio::test]
async fn a_push_that_lands_during_the_fetch_stores_nothing() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    c.files(n, "models/a.sql");
    refs(&c.repo, |r| r.push_during_files = Some(NEXT.into()));
    outdated(&c.get(n, "/files").await);
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.cr_snapshots")
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
    assert_eq!(c.head(n).await, NEXT);
}

fn listed(path: &str, status: &str) -> egret_dbt::githost::ChangedFile {
    egret_dbt::githost::ChangedFile {
        path: path.into(),
        status: status.into(),
        previous_path: None,
        additions: 1,
        deletions: 0,
        patch: Some("@@ -1 +1 @@".into()),
        blob_url: None,
    }
}

async fn stored(c: &Ctx) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM dbt.cr_snapshots")
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_push_forced_back_during_the_fetch_is_not_stored_or_shown_as_the_old_head() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let a = c.head(n).await;
    c.files(n, "models/a.sql");
    for tail in ["/files", "/diff?path=models/b.sql"] {
        refs(&c.repo, |r| {
            r.flip_during_files = Some((NEXT.into(), vec![listed("models/b.sql", "added")]))
        });
        outdated(&c.get(n, tail).await);
    }
    assert_eq!(stored(&c).await, 0);
    assert_eq!(c.head(n).await, a);
    let (s, b) = c.get(n, "/files").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["files"][0]["path"], "models/a.sql", "{b}");
}

#[tokio::test]
async fn a_list_of_nothing_but_removals_is_read_by_comparing_the_commits() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    forge_files(&c.repo, n as i32, &[("models/a.sql", "removed", 0, 1)]);
    // It names no commit, so a list of another one cannot be told apart by itself.
    refs(&c.repo, |r| {
        r.flip_during_files = Some((NEXT.into(), vec![listed("models/b.sql", "removed")]))
    });
    let (s, b) = c.get(n, "/files").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["files"].as_array().unwrap().len(), 1, "{b}");
    assert_eq!(b["files"][0]["path"], "models/a.sql", "{b}");
    assert_eq!(refs(&c.repo, |r| r.compares), 1);
}

#[tokio::test]
async fn a_long_list_of_removals_must_be_exactly_what_the_commits_differ_by() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let path = |i: usize| format!("models/f{i:04}.sql");
    let changed: Vec<_> = (0..301).map(|i| listed(&path(i), "modified")).collect();
    let removed: Vec<_> = (0..300).map(|i| listed(&path(i), "removed")).collect();
    forge_listed(&c.repo, n as i32, changed);
    refs(&c.repo, |r| {
        r.flip_during_files = Some((NEXT.into(), removed))
    });
    outdated(&c.get(n, "/files").await);
    assert_eq!(stored(&c).await, 0);
}

#[tokio::test]
async fn a_long_list_of_removals_that_matches_the_commits_is_kept_whole() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let removed = (0..450)
        .map(|i| listed(&format!("models/f{i:04}.sql"), "removed"))
        .collect();
    forge_listed(&c.repo, n as i32, removed);
    let (s, b) = c.get(n, "/files").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["files"].as_array().unwrap().len(),
        450,
        "{}",
        b["truncated"]
    );
}

#[tokio::test]
async fn a_review_of_a_head_the_host_has_left_takes_the_new_head_in() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let a = c.head(n).await;
    c.push(n, NEXT);
    for verdict in ["approve", "request_changes", "comment"] {
        outdated(&c.review(&c.admin, n, verdict, &a).await);
    }
    assert_eq!(c.head(n).await, NEXT);
    assert!(c.reviews(n).await.is_empty());
    let (s, b) = c.review(&c.admin, n, "approve", NEXT).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn an_unreachable_host_refuses_an_approval_but_not_the_other_verdicts() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let a = c.head(n).await;
    refs(&c.repo, |r| {
        r.read_fails = Some(egret_dbt::githost::GitHostError::Unreachable)
    });
    let (s, b) = c.review(&c.admin, n, "approve", &a).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{b}");
    assert!(c.reviews(n).await.is_empty());
    for verdict in ["request_changes", "comment"] {
        let (s, b) = c.review(&c.admin, n, verdict, &a).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
}

#[tokio::test]
async fn a_head_that_goes_back_is_read_again_from_what_was_stored_for_it() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let a = c.head(n).await;
    c.files(n, "models/first.sql");
    assert_eq!(c.get(n, "/files").await.0, StatusCode::OK);
    c.push(n, NEXT);
    c.files(n, "models/second.sql");
    outdated(&c.review(&c.admin, n, "approve", &a).await);
    let (_, b) = c.get(n, "/files").await;
    assert_eq!(b["files"][0]["path"], "models/second.sql", "{b}");
    c.push(n, &a);
    c.files(n, "models/first.sql");
    outdated(&c.review(&c.admin, n, "approve", NEXT).await);
    let (_, back) = c.get(n, "/files").await;
    assert_eq!(back["head_sha"], a.as_str());
    assert_eq!(back["files"][0]["path"], "models/first.sql", "{back}");
}

#[tokio::test]
async fn the_host_is_asked_twice_more_once_per_head() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    c.files(n, "models/a.sql");
    let before = c.host_reads();
    assert_eq!(c.get(n, "/files").await.0, StatusCode::OK);
    let first = c.host_reads();
    assert_eq!((first.0 - before.0, first.1 - before.1), (2, 1));
    assert_eq!(c.get(n, "/files").await.0, StatusCode::OK);
    assert_eq!(c.get(n, "/gate").await.0, StatusCode::OK);
    assert_eq!(c.host_reads(), first);
}

#[tokio::test]
async fn the_gate_answers_for_the_new_head_without_the_old_heads_files() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    c.files(n, "models/a.sql");
    c.push(n, NEXT);
    let (s, gate) = c.get(n, "/gate").await;
    assert_eq!(s, StatusCode::OK, "{gate}");
    assert_eq!(gate["head_sha"], NEXT, "{gate}");
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.cr_snapshots")
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn a_merge_of_a_head_the_host_has_left_says_the_head_changed() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let a = c.head(n).await;
    c.push(n, NEXT);
    let (s, b) =
        c.fx.send_json(
            "POST",
            &c.url(n, "/merge"),
            Some(&c.admin),
            true,
            &json!({"head_sha": a}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "merge_head_changed", "{b}");
}
