//! The conversation of a pull request (slice A10, T8b): spec 9.1 operations 27 to 29 and the
//! timeline of 10.6.

mod common;

use axum::http::StatusCode;
use common::planning_links::ctx;
use common::{engine, Fixture, User};
use egret_dbt::githost::GitHostError;
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
    admin: User,
    /// `dbt:read`, `dbt:cr:read`, `dbt:cr:create`.
    author: User,
    /// The same as `author`.
    other: User,
    /// `author` plus `dbt:manage`.
    manager: User,
    /// `dbt:cr:read` without `dbt:cr:create`.
    reader: User,
    /// No `dbt:cr:read`.
    nocr: User,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let author = fx.member("dbt_cr_author").await;
    let other = fx.member("dbt_cr_author").await;
    let manager = fx.member("dbt_cr_manager").await;
    let reader = fx.member("dbt_plan_reader_cr").await;
    let nocr = fx.member("dbt_plan_writer_nocr").await;
    let repo = format!("acme/{}", Uuid::new_v4().simple());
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
        other,
        manager,
        reader,
        nocr,
    }
}

impl Ctx {
    fn url(&self, n: i64, tail: &str) -> String {
        format!("/projects/{}/change-requests/{n}{tail}", self.pid)
    }

    async fn open(&self, branch: &str) -> i64 {
        let (s, cr) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(&self.author),
                true,
                &json!({"branch": branch, "title": "t"}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{cr}");
        cr["number"].as_i64().unwrap()
    }

    async fn get(&self, who: &User, n: i64, tail: &str) -> (StatusCode, Value) {
        self.fx
            .send("GET", &self.url(n, tail), Some(who), false)
            .await
    }

    async fn comment(&self, who: &User, n: i64, text: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &self.url(n, "/comments"),
                Some(who),
                true,
                &json!({ "body_md": text }).to_string(),
            )
            .await
    }

    async fn commented(&self, who: &User, n: i64, text: &str) -> String {
        let (s, b) = self.comment(who, n, text).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["id"].as_str().unwrap().to_string()
    }

    async fn edit(&self, who: &User, n: i64, id: &str, text: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "PATCH",
                &self.url(n, &format!("/comments/{id}")),
                Some(who),
                true,
                &json!({ "body_md": text }).to_string(),
            )
            .await
    }

    async fn delete(&self, who: &User, n: i64, id: &str) -> (StatusCode, Value) {
        self.fx
            .send(
                "DELETE",
                &self.url(n, &format!("/comments/{id}")),
                Some(who),
                true,
            )
            .await
    }

    /// The newest page of the timeline as `who` sees it.
    async fn timeline(&self, who: &User, n: i64) -> Vec<Value> {
        let (s, b) = self.get(who, n, "/timeline?limit=100").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["items"].as_array().unwrap().clone()
    }

    async fn entry(&self, who: &User, n: i64, id: &str) -> Value {
        self.timeline(who, n)
            .await
            .into_iter()
            .find(|e| e["id"] == id)
            .unwrap_or_else(|| panic!("no timeline entry {id}"))
    }

    async fn gate(&self, n: i64) -> Value {
        let (s, g) = self.get(&self.admin, n, "/gate").await;
        assert_eq!(s, StatusCode::OK, "{g}");
        g
    }

    async fn stored(&self, id: &str) -> Value {
        sqlx::query_scalar("SELECT data FROM dbt.change_request_events WHERE id = $1")
            .bind(Uuid::parse_str(id).unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn rights_per_route() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    let id = c.commented(&c.author, n, "first").await;

    // Reading needs dbt:cr:read only.
    let (s, b) = c.get(&c.reader, n, "/commits").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = c.get(&c.nocr, n, "/commits").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");

    // Writing needs dbt:cr:create as well.
    for who in [&c.reader, &c.nocr] {
        let (s, b) = c.comment(who, n, "no").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        let (s, b) = c.edit(who, n, &id, "no").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        let (s, b) = c.delete(who, n, &id).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    }
    let seen = c.entry(&c.reader, n, &id).await;
    assert_eq!(seen["comment"]["body_md"], "first", "{seen}");
    assert_eq!(seen["comment"]["can_edit"], false, "{seen}");
    assert_eq!(seen["comment"]["can_delete"], false, "{seen}");
}

#[tokio::test]
async fn a_comment_is_edited_by_its_author_and_deleted_by_the_author_or_a_manager() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    let id = c.commented(&c.author, n, "first").await;
    let may = |e: Value| {
        (
            e["comment"]["can_edit"].as_bool().unwrap(),
            e["comment"]["can_delete"].as_bool().unwrap(),
        )
    };
    assert_eq!(may(c.entry(&c.author, n, &id).await), (true, true));
    assert_eq!(may(c.entry(&c.other, n, &id).await), (false, false));
    assert_eq!(may(c.entry(&c.manager, n, &id).await), (false, true));

    for who in [&c.other, &c.manager] {
        let (s, b) = c.edit(who, n, &id, "changed").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert_eq!(b["code"], "plan_not_author", "{b}");
    }
    let (s, b) = c.delete(&c.other, n, &id).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "plan_not_author", "{b}");

    let (s, b) = c.edit(&c.author, n, &id, "second").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["comment"]["body_md"], "second", "{b}");
    assert!(b["comment"]["edited_at"].is_string(), "{b}");

    let (s, b) = c.delete(&c.manager, n, &id).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    let gone = c.entry(&c.author, n, &id).await;
    assert_eq!(gone["comment"]["deleted"], true, "{gone}");
    assert!(gone["comment"]["body_md"].is_null(), "{gone}");
    assert_eq!(may(gone), (false, false));
    // The text has left the database.
    assert_eq!(c.stored(&id).await, json!({ "deleted": true }));
    let (s, b) = c.edit(&c.author, n, &id, "back").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let (s, b) = c.delete(&c.author, n, &id).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn a_comment_of_another_pull_request_or_another_kind_of_entry_is_not_found() {
    let c = setup().await;
    let a = c.open("feat-a").await;
    let b_n = c.open("feat-b").await;
    let id = c.commented(&c.author, a, "on a").await;
    let (s, b) = c.edit(&c.author, b_n, &id, "moved").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let (s, b) = c.delete(&c.manager, b_n, &id).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let opened = c
        .timeline(&c.author, a)
        .await
        .into_iter()
        .find(|e| e["kind"] != "comment")
        .expect("an event of opening");
    let (s, b) = c
        .delete(&c.manager, a, opened["id"].as_str().unwrap())
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let (s, b) = c.comment(&c.author, 999, "nowhere").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(b["code"], "change_request_not_found", "{b}");
}

#[tokio::test]
async fn another_workspace_is_not_seen() {
    let a = setup().await;
    let b = setup().await;
    let n = a.open("feat-a").await;
    let id = a.commented(&a.author, n, "ours").await;
    let refused = [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND];
    // A member of another workspace at this workspace's address.
    let (s, body) = a.get(&b.admin, n, "/commits").await;
    assert!(refused.contains(&s), "{s} {body}");
    let (s, body) = a.comment(&b.admin, n, "theirs").await;
    assert!(refused.contains(&s), "{s} {body}");
    // Their own address with our project and comment.
    let (s, body) =
        b.fx.send("GET", &a.url(n, "/commits"), Some(&b.admin), false)
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    let (s, body) =
        b.fx.send(
            "DELETE",
            &a.url(n, &format!("/comments/{id}")),
            Some(&b.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        a.entry(&a.author, n, &id).await["comment"]["body_md"],
        "ours"
    );
}

#[tokio::test]
async fn comments_change_neither_the_gate_nor_a_review_and_stay_possible_after_merging() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    let dev = c.fx.member("ws_editor").await;
    let (_, d) = c.get(&c.admin, n, "").await;
    let head = d["head_sha"].as_str().unwrap().to_string();
    let (s, r) =
        c.fx.send_json(
            "POST",
            &c.url(n, "/reviews"),
            Some(&dev),
            true,
            &json!({"verdict": "approve", "head_sha": head, "body": "fine"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let before = c.gate(n).await;
    let reviews_before = c.get(&c.admin, n, "/reviews").await.1;

    let id = c.commented(&c.author, n, "please merge").await;
    // `evaluated_at` is the time of the answer, so it moves with every read.
    let mut after = c.gate(n).await;
    after["evaluated_at"] = before["evaluated_at"].clone();
    assert_eq!(after, before);
    assert_eq!(c.get(&c.admin, n, "/reviews").await.1, reviews_before);

    // The review is an entry of the same timeline, below the newer comment.
    let items = c.timeline(&c.author, n).await;
    assert_eq!(items[0]["id"], id.as_str(), "{items:?}");
    let review = items
        .iter()
        .find(|e| e["kind"] == "review_submitted")
        .expect("the review");
    assert_eq!(review["review"]["verdict"], "approve", "{review}");
    assert_eq!(review["review"]["state"], "active", "{review}");
    assert_eq!(review["review"]["body"], "fine", "{review}");
    assert_eq!(review["review"]["head_sha"], head.as_str(), "{review}");
    assert!(items[0]["review"].is_null(), "{items:?}");

    sqlx::query(
        "UPDATE dbt.change_requests SET status = 'merged', merged_at = now(), closed_at = now() \
          WHERE project_id = $1 AND number = $2",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .bind(n as i32)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let late = c.commented(&c.author, n, "after the merge").await;
    let (s, b) = c.edit(&c.author, n, &late, "still after").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = c.delete(&c.author, n, &late).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
}

#[tokio::test]
async fn a_keyword_in_a_comment_links_nothing() {
    let c = ctx().await;
    let issue = c.issue(&c.writer, "Fix revenue").await;
    let number: i32 = sqlx::query_scalar(
        "INSERT INTO dbt.change_requests (project_id, number, title, head_branch, base_branch, \
           head_sha, host_url, author_login) \
         VALUES ($1, 7, 't', 'feat', 'main', $2, 'https://git.example.test/x', 'octo') \
         RETURNING number",
    )
    .bind(c.pid)
    .bind("a".repeat(40))
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    for text in [format!("Closes #{issue}"), format!("Fixes #{issue}")] {
        let (s, b) =
            c.fx.send_json(
                "POST",
                &format!("/projects/{}/change-requests/{number}/comments", c.pid),
                Some(&c.blind),
                true,
                &json!({ "body_md": text }).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let links: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.plan_links WHERE workspace_id = $1")
            .bind(c.fx.ws.0)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(links, 0);
}

#[tokio::test]
async fn entries_of_one_instant_keep_one_order_across_pages() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    for i in 0..5 {
        c.commented(&c.author, n, &format!("c{i}")).await;
    }
    sqlx::query(
        "UPDATE dbt.change_request_events SET at = '2026-01-01T00:00:00Z' WHERE project_id = $1",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let all: Vec<String> = c
        .timeline(&c.author, n)
        .await
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect();
    let mut by_id = all.clone();
    by_id.sort_by(|a, b| b.cmp(a));
    assert_eq!(all, by_id, "newest first, then by id");

    let mut paged = Vec::new();
    let mut tail = "/timeline?limit=2".to_string();
    loop {
        let (s, page) = c.get(&c.author, n, &tail).await;
        assert_eq!(s, StatusCode::OK, "{page}");
        paged.extend(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].as_str().unwrap().to_string()),
        );
        assert!(paged.len() <= all.len(), "a page repeats: {paged:?}");
        match page["next_cursor"].as_str() {
            Some(cursor) => tail = format!("/timeline?limit=2&cursor={cursor}"),
            None => break,
        }
    }
    assert_eq!(paged, all);
}

#[tokio::test]
async fn limits_of_a_comment() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    let (s, b) = c.comment(&c.author, n, &"é".repeat(10_001)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "plan_text_too_long", "{b}");
    let (s, b) = c.comment(&c.other, n, &"é".repeat(10_000)).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");

    // 2,000 comments, then no more.
    sqlx::query(
        "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, data) \
         SELECT project_id, id, 'comment', '{\"body_md\": \"x\"}' FROM dbt.change_requests, \
           generate_series(1, 1999) WHERE project_id = $1 AND number = $2",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .bind(n as i32)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, b) = c.comment(&c.manager, n, "one too many").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "plan_limit_reached", "{b}");

    // 30 writes a minute by one person.
    let m = c.open("feat-b").await;
    for i in 0..30 {
        c.commented(&c.admin, m, &format!("c{i}")).await;
    }
    let (s, b) = c.comment(&c.admin, m, "31st").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
}

#[tokio::test]
async fn an_empty_comment_is_refused() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    let id = c.commented(&c.author, n, "kept").await;
    for text in ["", "   ", "\n\t "] {
        let (s, b) = c.comment(&c.author, n, text).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{text:?}: {b}");
        assert_eq!(b["code"], "invalid_input", "{b}");
        let (s, b) = c.edit(&c.author, n, &id, text).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{text:?}: {b}");
    }
    assert_eq!(c.stored(&id).await["body_md"], "kept");
}

#[tokio::test]
async fn two_writers_cannot_pass_the_comment_limit_together() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    sqlx::query(
        "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, data) \
         SELECT project_id, id, 'comment', '{\"body_md\": \"x\"}' FROM dbt.change_requests, \
           generate_series(1, 1999) WHERE project_id = $1 AND number = $2",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .bind(n as i32)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        c.comment(&c.author, n, "first"),
        c.comment(&c.other, n, "second")
    );
    let mut said = [a.0, b.0];
    said.sort();
    assert_eq!(
        said,
        [StatusCode::CREATED, StatusCode::CONFLICT],
        "{a:?} {b:?}"
    );
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.change_request_events WHERE kind = 'comment' \
           AND project_id = $1",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(stored, 2000);
}

#[tokio::test]
async fn the_audit_names_the_comment_and_never_holds_its_text() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    c.fx.drain_audit().await;
    let id = c.commented(&c.author, n, "SECRET-ONE").await;
    c.edit(&c.author, n, &id, "SECRET-TWO").await;
    c.delete(&c.author, n, &id).await;
    let events: Vec<String> =
        c.fx.drain_audit()
            .await
            .iter()
            .map(|e| format!("{e:?}"))
            .filter(|e| e.contains("dbt_change_request:comment"))
            .collect();
    assert_eq!(events.len(), 3, "{events:?}");
    assert!(
        events
            .iter()
            .all(|e| e.contains(&id) && !e.contains("SECRET")),
        "{events:?}"
    );
}

#[tokio::test]
async fn commits_come_from_the_host_capped_at_250() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    common::refs(&c.repo, |r| r.commits = 250);
    let (s, b) = c.get(&c.author, n, "/commits").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["items"].as_array().unwrap().len(), 250);
    assert_eq!(b["truncated"], false);
    assert_eq!(b["items"][0]["sha"], format!("{:040x}", 1));
    assert_eq!(b["items"][0]["message_first_line"], "commit 1");
    assert_eq!(b["items"][0]["author_name"], "Some One");
    assert_eq!(b["items"][0]["author_login"], "someone");
    assert!(b["items"][1]["author_login"].is_null());
    assert!(b["items"][0]["committed_at"].is_string());

    common::refs(&c.repo, |r| r.commits = 251);
    let (s, b) = c.get(&c.author, n, "/commits").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["items"].as_array().unwrap().len(), 250);
    assert_eq!(b["truncated"], true);

    // A name that is an email address is not shown: the login, else what stands before the `@`.
    for (name, first, second) in [
        ("jo@example.test", "someone", "jo"),
        ("@example.test", "someone", "Unknown user"),
    ] {
        common::refs(&c.repo, |r| {
            r.commits = 2;
            r.author_name = Some(name.into());
        });
        let (s, b) = c.get(&c.author, n, "/commits").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["items"][0]["author_name"], first, "{b}");
        assert_eq!(b["items"][1]["author_name"], second, "{b}");
        assert!(!b.to_string().contains('@'), "{b}");
    }

    let (s, b) = c.get(&c.author, 999, "/commits").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");

    for (error, status, code) in [
        (
            GitHostError::Unauthorized,
            StatusCode::UNPROCESSABLE_ENTITY,
            "git_host_unauthorized",
        ),
        (
            GitHostError::Unreachable,
            StatusCode::BAD_GATEWAY,
            "git_host_unreachable",
        ),
        (
            GitHostError::Host("500 HOST-TEXT".into()),
            StatusCode::BAD_GATEWAY,
            "git_host_error",
        ),
    ] {
        common::refs(&c.repo, |r| r.commits_fail = Some(error));
        let (s, b) = c.get(&c.author, n, "/commits").await;
        assert_eq!(s, status, "{b}");
        assert_eq!(b["code"], code, "{b}");
        assert!(!b.to_string().contains("HOST-TEXT"), "{b}");
    }
}

#[tokio::test]
async fn deleting_a_comment_counts_toward_the_write_limit() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    let mut last = String::new();
    for i in 0..30 {
        last = c.commented(&c.admin, n, &format!("c{i}")).await;
    }
    let (s, b) = c.delete(&c.admin, n, &last).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
    assert_eq!(c.stored(&last).await["body_md"], "c29");
}

#[tokio::test]
async fn managing_without_the_right_to_write_does_not_delete_a_comment() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    let id = c.commented(&c.author, n, "kept").await;
    let manage_only = c.fx.member("dbt_cr_manage_only").await;
    let (s, b) = c.delete(&manage_only, n, &id).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(c.stored(&id).await["body_md"], "kept");
}

#[tokio::test]
async fn a_merge_made_on_the_host_is_not_credited_to_the_one_who_edits_next() {
    let c = setup().await;
    let n = c.open("feat-a").await;
    common::forge_change(&c.repo, n as i32, |pr| {
        pr.merged = true;
        pr.state = egret_dbt::githost::PrState::Closed;
        pr.merged_sha = Some("f".repeat(40));
    });
    let (s, b) =
        c.fx.send_json(
            "PATCH",
            &c.url(n, ""),
            Some(&c.author),
            true,
            &json!({"title": "later"}).to_string(),
        )
        .await;
    let merged = c
        .timeline(&c.author, n)
        .await
        .into_iter()
        .find(|e| e["kind"] == "merged")
        .unwrap_or_else(|| panic!("no merged entry after {s} {b}"));
    assert!(merged["actor"].is_null(), "{merged}");
}
