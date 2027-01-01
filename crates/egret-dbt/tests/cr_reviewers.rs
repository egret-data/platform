//! Asking people to review a pull request: who may ask, who may be asked, what the list says,
//! the Home inbox and the timeline. Asking changes nothing in the merge gate.

mod common;
use axum::http::StatusCode;
use common::{engine, forge_change, forge_files, Fixture, User};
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
}

const NEXT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

impl Ctx {
    async fn get(&self, who: &User, n: i64, tail: &str) -> (StatusCode, Value) {
        self.fx
            .send("GET", &self.url(n, tail), Some(who), false)
            .await
    }
    async fn ask(&self, who: &User, n: i64, ids: &[Uuid]) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "PUT",
                &self.url(n, "/reviewers"),
                Some(who),
                true,
                &json!({ "user_ids": ids }).to_string(),
            )
            .await
    }
    async fn review(&self, who: &User, n: i64, verdict: &str, head: &str) {
        let (s, b) = self
            .fx
            .send_json(
                "POST",
                &self.url(n, "/reviews"),
                Some(who),
                true,
                &json!({"verdict": verdict, "head_sha": head, "body": "because"}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    async fn head(&self, n: i64) -> String {
        let (_, d) = self.get(&self.admin, n, "").await;
        d["head_sha"].as_str().unwrap().to_string()
    }
    /// The reviewers as `(person id, state, by_rule)`.
    async fn reviewers(&self, n: i64) -> Vec<(String, String, Option<String>)> {
        let (s, b) = self.get(&self.admin, n, "/reviewers").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(!b.to_string().contains('@'), "{b}");
        b["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["person"]["id"].as_str().unwrap_or_default().to_string(),
                    r["state"].as_str().unwrap().to_string(),
                    r["by_rule"].as_str().map(str::to_string),
                )
            })
            .collect()
    }
    async fn inbox(&self, who: &User) -> Vec<String> {
        let (s, b) = self
            .fx
            .send_json("GET", "/inbox", Some(who), true, "{}")
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "change_request")
            .map(|i| i["status"].as_str().unwrap().to_string())
            .collect()
    }
    async fn timeline(&self, n: i64, kind: &str) -> Vec<Value> {
        let (_, d) = self.get(&self.admin, n, "/timeline?limit=100").await;
        d["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == kind)
            .cloned()
            .collect()
    }
    async fn close(&self, n: i64) {
        let (s, b) = self
            .fx
            .send_json(
                "POST",
                &self.url(n, "/close"),
                Some(&self.admin),
                true,
                "{}",
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
}

fn code(answer: &(StatusCode, Value), status: StatusCode, code: &str) {
    assert_eq!(answer.0, status, "{}", answer.1);
    assert_eq!(answer.1["code"], code, "{}", answer.1);
}

fn row(who: &User, state: &str) -> (String, String, Option<String>) {
    (who.id.to_string(), state.to_string(), None)
}

#[tokio::test]
async fn an_asked_person_is_listed_waiting_and_finds_the_request_in_their_inbox() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    let n = c.open(&c.author, "feat-a").await;
    let (s, b) = c.ask(&c.author, n, &[editor.id]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["items"][0]["person"]["id"], editor.id.to_string(), "{b}");
    assert_eq!(c.reviewers(n).await, [row(&editor, "waiting")]);
    assert_eq!(c.inbox(&editor).await, ["needs_review"]);
    // Asking the same person again makes no second item and no second entry.
    c.ask(&c.author, n, &[editor.id, editor.id]).await;
    assert_eq!(c.inbox(&editor).await, ["needs_review"]);
    let asked = c.timeline(n, "review_requested").await;
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0]["data"]["reviewer"]["id"], editor.id.to_string());
    assert_eq!(asked[0]["data"]["reviewer"]["display_name"], "U");
    let (s, b) = c.ask(&c.author, n, &[]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(c.reviewers(n).await.is_empty());
    assert!(c.inbox(&editor).await.is_empty());
    assert_eq!(c.timeline(n, "review_request_removed").await.len(), 1);
}

#[tokio::test]
async fn any_review_of_the_head_clears_the_request_and_a_push_brings_it_back() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    for (branch, verdict, state) in [
        ("feat-a", "approve", "approved"),
        ("feat-b", "request_changes", "changes_requested"),
        ("feat-c", "comment", "commented"),
    ] {
        let n = c.open(&c.author, branch).await;
        c.ask(&c.author, n, &[editor.id]).await;
        let head = c.head(n).await;
        c.review(&editor, n, verdict, &head).await;
        assert_eq!(c.reviewers(n).await, [row(&editor, state)]);
        assert!(c.inbox(&editor).await.is_empty(), "{verdict}");
        forge_change(&c.repo, n as i32, |pr| pr.head_sha = NEXT.into());
        c.fx.send_json("POST", &c.url(n, "/sync"), Some(&c.admin), true, "{}")
            .await;
        assert_eq!(c.head(n).await, NEXT);
        assert_eq!(c.reviewers(n).await, [row(&editor, "waiting")]);
        assert_eq!(c.inbox(&editor).await, ["needs_review"], "{verdict}");
        assert_eq!(c.timeline(n, "review_requested").await.len(), 1);
        c.close(n).await;
        assert!(c.inbox(&editor).await.is_empty());
    }
}

#[tokio::test]
async fn only_people_who_may_open_and_review_can_be_asked_and_refusals_read_alike() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    let other = setup().await;
    let elsewhere = &other.admin;
    let no_review = c.fx.member("dbt_cr_author").await;
    let no_open = c.fx.member("dbt_d_reviewer").await;
    let unknown = Uuid::new_v4();
    let mut answers = Vec::new();
    for id in [elsewhere.id, no_review.id, no_open.id, c.author.id, unknown] {
        let got = c.ask(&c.admin, n, &[id]).await;
        code(
            &got,
            StatusCode::UNPROCESSABLE_ENTITY,
            "plan_person_not_allowed",
        );
        answers.push(got.1);
    }
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");
    let many: Vec<Uuid> = (0..11).map(|_| Uuid::new_v4()).collect();
    code(
        &c.ask(&c.admin, n, &many).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "plan_too_many",
    );
    assert!(c.reviewers(n).await.is_empty());
}

#[tokio::test]
async fn asking_needs_the_permission_an_open_pull_request_and_this_workspace() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    let reader = c.fx.member("dbt_plan_reader_cr").await;
    let other = setup().await;
    let outsider = &other.admin;
    let n = c.open(&c.author, "feat-a").await;
    let (s, b) = c.ask(&reader, n, &[editor.id]).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = c.get(&reader, n, "/reviewers").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["can_edit"], false, "{b}");
    let (s, _) = c.get(&reader, n, "/reviewers/candidates").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for tail in ["/reviewers", "/reviewers/candidates"] {
        let (s, b) = c.get(outsider, n, tail).await;
        assert!(
            s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
            "{s} {b}"
        );
    }
    let (s, b) = c.ask(outsider, n, &[editor.id]).await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s} {b}"
    );
    // A project id that is not this workspace's.
    let other = format!("/projects/{}/change-requests/{n}/reviewers", Uuid::new_v4());
    let (s, _) = c.fx.send("GET", &other, Some(&c.admin), false).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    c.close(n).await;
    code(
        &c.ask(&c.admin, n, &[editor.id]).await,
        StatusCode::CONFLICT,
        "change_request_not_open",
    );
}

#[tokio::test]
async fn candidates_are_named_without_email_and_search_does_not_match_one() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    sqlx::query("UPDATE users SET name = 'Editor Person' WHERE id = $1")
        .bind(editor.id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let other = setup().await;
    let elsewhere = &other.admin;
    let n = c.open(&c.author, "feat-a").await;
    let (s, b) = c.get(&c.author, n, "/reviewers/candidates").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let ids: Vec<&str> = b["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&editor.id.to_string().as_str()), "{b}");
    assert!(ids.contains(&c.admin.id.to_string().as_str()), "{b}");
    assert!(!ids.contains(&c.author.id.to_string().as_str()), "{b}");
    assert!(!ids.contains(&elsewhere.id.to_string().as_str()), "{b}");
    assert!(!b.to_string().contains('@'), "{b}");
    let (_, b) = c
        .get(&c.author, n, "/reviewers/candidates?q=editor%20p")
        .await;
    assert_eq!(b["people"].as_array().unwrap().len(), 1, "{b}");
    let (_, b) = c
        .get(&c.author, n, "/reviewers/candidates?q=egret.test")
        .await;
    assert!(b["people"].as_array().unwrap().is_empty(), "{b}");
}

#[tokio::test]
async fn a_person_who_lost_access_stays_listed_and_cannot_be_asked_anew() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    let n = c.open(&c.author, "feat-a").await;
    c.ask(&c.author, n, &[editor.id]).await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(editor.id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(c.reviewers(n).await, [row(&editor, "waiting")]);
    // Kept in the set while others change.
    let (s, b) = c.ask(&c.author, n, &[editor.id, c.admin.id]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    c.ask(&c.author, n, &[]).await;
    code(
        &c.ask(&c.author, n, &[editor.id]).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "plan_person_not_allowed",
    );
}

#[tokio::test]
async fn asking_changes_nothing_in_the_merge_gate() {
    let c = setup().await;
    let editor = c.fx.member("ws_editor").await;
    let n = c.open(&c.author, "feat-a").await;
    forge_files(&c.repo, n as i32, &[("models/a.sql", "added", 1, 0)]);
    let read = |g: Value| json!([g["can_merge"], g["requirements"], g["next_step"]]).to_string();
    let before = read(c.get(&c.admin, n, "/gate").await.1);
    let (s, b) = c.ask(&c.author, n, &[editor.id]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(read(c.get(&c.admin, n, "/gate").await.1), before);
}

#[tokio::test]
async fn an_owner_the_policy_requires_is_listed_and_stays() {
    let c = setup().await;
    let owner = c.fx.member("ws_editor").await;
    let n = c.open(&c.author, "feat-a").await;
    forge_files(&c.repo, n as i32, &[("models/a.sql", "added", 1, 0)]);
    common::forge_file(
        &c.repo,
        "egret.yml",
        &json!({
        "version": 1,
        "review": {"required_approvals": 1, "dismiss_stale": true, "allow_self_approval": false,
                   "model_extending": {"required_approvals": 1, "require": []}},
        "merge": {"methods": ["squash"], "require_mergeable": true},
        "checks": {"required": [], "custom": []},
        "owners": [{"paths": ["models/**"], "owners": [format!("user:{}", owner.id)],
                    "approvals": 1}],
        "project_owners": [], "protected_paths": [],
        "design_gate": {"enabled": false, "path": "designs/", "status": "approved", "require": "changed"},
    })
        .to_string(),
    );
    let (s, b) = c.get(&c.admin, n, "/files").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let by_rule = |state: &str| {
        (
            owner.id.to_string(),
            state.to_string(),
            Some("Owners of models/**".to_string()),
        )
    };
    assert_eq!(c.reviewers(n).await, [by_rule("waiting")]);
    let (s, b) = c.ask(&c.author, n, &[]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(c.reviewers(n).await, [by_rule("waiting")]);
    // Asked and required: one inbox item.
    let (_, b) = c.get(&c.admin, n, "/reviewers").await;
    assert_eq!(b["items"][0]["asked"], false, "required, not asked: {b}");
    let (_, b) = c.ask(&c.author, n, &[owner.id]).await;
    assert_eq!(b["items"][0]["asked"], true, "{b}");
    assert_eq!(c.inbox(&owner).await, ["needs_review"]);
}

#[tokio::test]
async fn an_owner_from_outside_the_workspace_is_not_named() {
    let c = setup().await;
    // A user with no grant in this workspace.
    let owner = c.fx.member("ws_editor").await;
    for sql in [
        "UPDATE users SET name = 'Outside Person' WHERE id = $1",
        "DELETE FROM access_grants WHERE principal_id = $1",
    ] {
        sqlx::query(sql)
            .bind(owner.id)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
    }
    let n = c.open(&c.author, "feat-a").await;
    forge_files(&c.repo, n as i32, &[("models/a.sql", "added", 1, 0)]);
    common::forge_file(
        &c.repo,
        "egret.yml",
        &json!({
        "version": 1,
        "review": {"required_approvals": 1, "dismiss_stale": true, "allow_self_approval": false,
                   "model_extending": {"required_approvals": 1, "require": []}},
        "merge": {"methods": ["squash"], "require_mergeable": true},
        "checks": {"required": [], "custom": []},
        "owners": [{"paths": ["models/**"], "owners": [format!("user:{}", owner.id)],
                    "approvals": 1}],
        "project_owners": [], "protected_paths": [],
        "design_gate": {"enabled": false, "path": "designs/", "status": "approved", "require": "changed"},
    })
        .to_string(),
    );
    for tail in ["/files", "/reviewers", "/gate", ""] {
        let (s, b) = c.get(&c.admin, n, tail).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(!b.to_string().contains("Outside Person"), "{tail}: {b}");
    }
    let (_, b) = c.get(&c.admin, n, "/reviewers").await;
    assert_eq!(
        b["items"][0]["person"]["display_name"], "Unknown user",
        "{b}"
    );
}

#[tokio::test]
async fn two_saves_at_once_leave_one_of_the_two_sets() {
    let c = setup().await;
    let one = c.fx.member("ws_editor").await;
    let two = c.fx.member("ws_editor").await;
    let n = c.open(&c.author, "feat-a").await;
    for _ in 0..5 {
        c.ask(&c.author, n, &[]).await;
        let (first, second) = ([one.id], [two.id]);
        let (a, b) = tokio::join!(c.ask(&c.author, n, &first), c.ask(&c.admin, n, &second));
        assert_eq!(a.0, StatusCode::OK, "{}", a.1);
        assert_eq!(b.0, StatusCode::OK, "{}", b.1);
        let left = c.reviewers(n).await;
        assert!(
            left == [row(&one, "waiting")] || left == [row(&two, "waiting")],
            "{left:?}"
        );
    }
}

#[tokio::test]
async fn an_edit_over_a_text_that_changed_meanwhile_is_refused_with_the_current_text() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    forge_change(&c.repo, n as i32, |pr| {
        pr.title = "theirs".into();
        pr.body = Some("line one\r\nline two".into());
    });
    let patch = |body: Value| {
        let c = &c;
        async move {
            c.fx.send_json(
                "PATCH",
                &c.url(n, ""),
                Some(&c.author),
                true,
                &body.to_string(),
            )
            .await
        }
    };
    let got = patch(json!({"title": "mine", "expected_title": "t"})).await;
    code(&got, StatusCode::CONFLICT, "change_request_text_stale");
    assert_eq!(got.1["details"]["title"], "theirs", "{}", got.1);
    assert_eq!(
        got.1["details"]["description"], "line one\nline two",
        "{}",
        got.1
    );
    let (s, b) = patch(json!({
        "title": "mine", "expected_title": "theirs",
        "description": "new", "expected_description": "line one\nline two",
    }))
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["title"], "mine");
    assert_eq!(b["description"], "new");
}

#[tokio::test]
async fn the_inbox_of_another_workspace_does_not_show_the_request() {
    let c = setup().await;
    let other = setup().await;
    let editor = c.fx.member("ws_editor").await;
    egret_workspace::members::MemberRepo::new(c.fx.db.clone())
        .add(other.fx.ws, "user", editor.id, "ws_editor", other.fx.owner)
        .await
        .unwrap();
    let n = c.open(&c.author, "feat-a").await;
    let (s, b) = c.ask(&c.author, n, &[editor.id]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(c.inbox(&editor).await, ["needs_review"]);
    assert!(other.inbox(&editor).await.is_empty());
}

#[tokio::test]
async fn asking_is_limited_like_the_other_pull_request_writes() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    for _ in 0..30 {
        let (s, b) = c.ask(&c.admin, n, &[]).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    let (s, b) = c.ask(&c.admin, n, &[]).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
}

#[tokio::test]
async fn searching_for_a_reviewer_is_limited_per_person() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    for i in 1..=60 {
        let (s, b) = c.get(&c.author, n, "/reviewers/candidates?q=a").await;
        assert_eq!(s, StatusCode::OK, "search {i}: {b}");
    }
    let (s, b) = c.get(&c.author, n, "/reviewers/candidates?q=a").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
    // A caller without the right is refused for that; another person is not limited.
    let reader = c.fx.member("dbt_only_read").await;
    let (s, b) = c.get(&reader, n, "/reviewers/candidates?q=a").await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = c.get(&c.admin, n, "/reviewers/candidates?q=a").await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn a_search_text_that_cannot_be_stored_is_refused() {
    let c = setup().await;
    let n = c.open(&c.author, "feat-a").await;
    for q in ["%00".to_string(), "a".repeat(101)] {
        let (s, b) = c
            .get(&c.author, n, &format!("/reviewers/candidates?q={q}"))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    }
}
