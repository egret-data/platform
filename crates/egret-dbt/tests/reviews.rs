//! P4.3-A: reviews (submit, replace, dismiss, stale on a new head), the identity map for host
//! logins, the `egret/review` commit status in the outbox, and the sync from the host. Every
//! effect is read back from the database or the API.

mod common;
use axum::http::StatusCode;
use common::{engine, forge_change, forge_review, Fixture, User};
use egret_dbt::githost::HostReviewState;
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
    admin: User,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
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
    /// State and description of the newest `egret/review` status queued for `sha`.
    async fn status(&self, sha: &str) -> Option<(String, String)> {
        sqlx::query_as(
            "SELECT state, description FROM dbt.git_status_outbox \
             WHERE project_id = $1 AND sha = $2 AND context = 'egret/review' \
             ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(Uuid::parse_str(&self.pid).unwrap())
        .bind(sha)
        .fetch_optional(&self.fx.db.pool)
        .await
        .unwrap()
    }
    async fn events(&self, kind: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM dbt.change_request_events WHERE project_id = $1 AND kind = '{kind}'"
        )))
        .bind(Uuid::parse_str(&self.pid).unwrap())
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap()
    }
    async fn put(&self, who: &User, login: &str, user: Uuid) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "PUT",
                "/host-identities",
                Some(who),
                true,
                &json!({"host_kind": "github", "login": login, "user_id": user}).to_string(),
            )
            .await
    }
    async fn reconcile(&self) {
        egret_dbt::reconcile_project(
            &self.fx.state,
            self.fx.ws.0,
            Uuid::parse_str(&self.pid).unwrap(),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn submit_counts_replaces_and_posts_the_status() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let rv = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let head = c.head(n).await;
    // A new change request waits for a review.
    assert_eq!(c.status(&head).await.unwrap().0, "pending");

    let (s, r) = c.review(&rv, n, "approve", &head).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["verdict"], "approve");
    assert_eq!(r["state"], "active");
    assert_eq!(r["source"], "egret");
    assert_eq!(r["counts_toward_gate"], true);
    assert_eq!(r["reviewer"]["user"]["id"], rv.id.to_string());
    assert_eq!(c.status(&head).await.unwrap().0, "success");
    assert_eq!(c.events("review_submitted").await, 1);

    // Asking for changes on the same head replaces the approval, and blocks.
    let (s, r2) = c.review(&rv, n, "request_changes", &head).await;
    assert_eq!(s, StatusCode::OK, "{r2}");
    assert_eq!(c.status(&head).await.unwrap().0, "failure");
    let list = c.reviews(n).await;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["id"], r2["id"], "newest first");
    assert_eq!(list[1]["state"], "dismissed");
    assert_eq!(list[1]["not_counted_reason"], "dismissed");
    assert_eq!(list[1]["dismiss_reason"], "superseded");

    // A comment never counts and does not replace the verdict.
    let (s, cm) = c.review(&rv, n, "comment", &head).await;
    assert_eq!(s, StatusCode::OK, "{cm}");
    assert_eq!(cm["counts_toward_gate"], false);
    assert!(cm["not_counted_reason"].is_null());
    assert_eq!(c.status(&head).await.unwrap().0, "failure");

    // The audit trail has the action, not the review text.
    let events = c.fx.drain_audit().await;
    let hit = events
        .iter()
        .filter(|e| format!("{e:?}").contains("dbt_review:submit"))
        .count();
    assert_eq!(hit, 3);
    assert!(events.iter().all(|e| !format!("{e:?}").contains("because")));
}

#[tokio::test]
async fn refusals_leave_nothing_behind() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let rv = c.fx.member("ws_editor").await;
    let viewer = c.fx.member("ws_viewer").await;
    let n = c.open(&au, "feat-b").await;
    let head = c.head(n).await;

    // The author reviews others' work, not their own (a comment is fine).
    let (s, b) = c.review(&au, n, "approve", &head).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "self_review");
    let (s, _) = c.review(&au, n, "request_changes", &head).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = c.review(&au, n, "comment", &head).await;
    assert_eq!(s, StatusCode::OK);

    // A stale head: the reviewer was looking at an old diff.
    let (s, b) = c.review(&rv, n, "approve", &"a".repeat(40)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "review_head_changed");

    // Request changes needs words.
    let (s, _) =
        c.fx.send_json(
            "POST",
            &c.url(n, "/reviews"),
            Some(&rv),
            true,
            &json!({"verdict": "request_changes", "head_sha": head}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // No permission, no change request.
    let (s, _) = c.review(&viewer, n, "approve", &head).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, b) = c.review(&rv, 99, "approve", &head).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");

    // Closed: no more reviews.
    let (s, _) =
        c.fx.send_json("POST", &c.url(n, "/close"), Some(&au), true, "{}")
            .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = c.review(&rv, n, "approve", &head).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "change_request_not_open");
    // Only the author's comment was written.
    assert_eq!(c.reviews(n).await.len(), 1);
}

#[tokio::test]
async fn a_new_head_makes_reviews_stale_and_the_status_pending() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let rv = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-c").await;
    let head = c.head(n).await;
    let (s, _) = c.review(&rv, n, "approve", &head).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(c.status(&head).await.unwrap().0, "success");

    let new_head = "c".repeat(40);
    forge_change(&c.repo, n as i32, |pr| pr.head_sha = new_head.clone());
    c.reconcile().await;

    let list = c.reviews(n).await;
    assert_eq!(list[0]["state"], "stale");
    assert_eq!(list[0]["counts_toward_gate"], false);
    assert_eq!(list[0]["not_counted_reason"], "stale");
    assert_eq!(c.events("review_stale").await, 1);
    // The new commit is waiting for a review; the old one keeps what it had.
    assert_eq!(c.status(&new_head).await.unwrap().0, "pending");
    assert_eq!(c.status(&head).await.unwrap().0, "success");
    // The old head is refused now.
    let (s, b) = c.review(&rv, n, "approve", &head).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "review_head_changed");
}

#[tokio::test]
async fn dismiss_is_own_or_policy_manage_and_needs_a_reason() {
    refused_reason_with_nul().await;
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let rv = c.fx.member("ws_editor").await;
    let other = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-d").await;
    let head = c.head(n).await;
    let (_, r) = c.review(&rv, n, "request_changes", &head).await;
    let id = r["id"].as_str().unwrap();
    let url = c.url(n, &format!("/reviews/{id}/dismiss"));
    assert_eq!(c.status(&head).await.unwrap().0, "failure");

    let (s, _) =
        c.fx.send_json("POST", &url, Some(&rv), true, r#"{"reason": " "}"#)
            .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Someone else's review needs dbt:policy:manage.
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&other), true, r#"{"reason": "no"}"#)
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(c.reviews(n).await[0]["state"], "active");
    // An unknown review, and one of another change request, is not found.
    let (s, b) =
        c.fx.send_json(
            "POST",
            &c.url(n, &format!("/reviews/{}/dismiss", Uuid::new_v4())),
            Some(&rv),
            true,
            r#"{"reason": "x"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(b["code"], "review_not_found");

    // An admin may, and the review stays in the history with who and why.
    let (s, d) =
        c.fx.send_json(
            "POST",
            &url,
            Some(&c.admin),
            true,
            r#"{"reason": "obsolete"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["state"], "dismissed");
    assert_eq!(d["dismiss_reason"], "obsolete");
    assert_eq!(d["not_counted_reason"], "dismissed");
    assert_eq!(c.status(&head).await.unwrap().0, "pending");
    assert_eq!(c.events("review_dismissed").await, 1);
    // Again: nothing more happens.
    let (s, _) =
        c.fx.send_json(
            "POST",
            &url,
            Some(&c.admin),
            true,
            r#"{"reason": "obsolete"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(c.events("review_dismissed").await, 1);

    // The reviewer withdraws their own.
    let (_, r2) = c.review(&rv, n, "approve", &head).await;
    let u2 = c.url(
        n,
        &format!("/reviews/{}/dismiss", r2["id"].as_str().unwrap()),
    );
    let (s, _) =
        c.fx.send_json("POST", &u2, Some(&rv), true, r#"{"reason": "oops"}"#)
            .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn host_reviews_count_only_for_a_mapped_login_with_the_permission() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let rv = c.fx.member("ws_editor").await;
    let viewer = c.fx.member("ws_viewer").await;
    let n = c.open(&au, "feat-e").await;
    let head = c.head(n).await;
    forge_review(
        &c.repo,
        n as i32,
        "r1",
        "octo",
        HostReviewState::Approved,
        &head,
    );
    forge_review(
        &c.repo,
        n as i32,
        "r2",
        "old",
        HostReviewState::Approved,
        &"d".repeat(40),
    );
    forge_review(
        &c.repo,
        n as i32,
        "r3",
        "pending",
        HostReviewState::Pending,
        &head,
    );
    c.reconcile().await;
    c.reconcile().await; // idempotent
    let list = c.reviews(n).await;
    assert_eq!(list.len(), 2, "pending is not a review: {list:?}");
    let octo = list
        .iter()
        .find(|r| r["reviewer"]["host_login"] == "octo")
        .unwrap();
    assert_eq!(octo["source"], "github");
    assert_eq!(octo["counts_toward_gate"], false);
    assert_eq!(octo["not_counted_reason"], "unmapped_login");
    let old = list
        .iter()
        .find(|r| r["reviewer"]["host_login"] == "old")
        .unwrap();
    assert_eq!(old["state"], "stale");
    assert_eq!(c.status(&head).await.unwrap().0, "pending");
    assert_eq!(c.events("review_synced").await, 2);

    // Mapping needs dbt:policy:manage, a user of this workspace, and a plausible login.
    let (s, _) = c.put(&rv, "octo", rv.id).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "an editor cannot map themselves");
    let (s, b) = c.put(&c.admin, "octo", Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let (s, _) = c.put(&c.admin, "bad login!", rv.id).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, id) = c.put(&c.admin, "Octo", rv.id).await;
    assert_eq!(s, StatusCode::OK, "{id}");
    assert_eq!(id["login"], "Octo");
    assert_eq!(id["user"]["id"], rv.id.to_string());

    // The review now counts and the status follows.
    let list = c.reviews(n).await;
    let octo = list
        .iter()
        .find(|r| r["reviewer"]["host_login"] == "octo")
        .unwrap();
    assert_eq!(octo["counts_toward_gate"], true);
    assert_eq!(octo["reviewer"]["user"]["id"], rv.id.to_string());
    assert_eq!(c.status(&head).await.unwrap().0, "success");

    // A login mapped to the author does not count (no reviewing your own work).
    let (s, _) = c.put(&c.admin, "octo", au.id).await;
    assert_eq!(s, StatusCode::OK);
    let list = c.reviews(n).await;
    let octo = list
        .iter()
        .find(|r| r["reviewer"]["host_login"] == "octo")
        .unwrap();
    assert_eq!(octo["not_counted_reason"], "author");
    assert_eq!(c.status(&head).await.unwrap().0, "pending");
    // Mapped to someone without dbt:review: does not count either.
    let (s, _) = c.put(&c.admin, "octo", viewer.id).await;
    assert_eq!(s, StatusCode::OK);
    let list = c.reviews(n).await;
    let octo = list
        .iter()
        .find(|r| r["reviewer"]["host_login"] == "octo")
        .unwrap();
    assert_eq!(octo["not_counted_reason"], "missing_permission");

    // Listing, and removing.
    let (s, l) = c.fx.send("GET", "/host-identities", Some(&au), false).await;
    assert_eq!(s, StatusCode::OK, "{l}");
    assert_eq!(l["items"].as_array().unwrap().len(), 1);
    let (s, _) =
        c.fx.send("DELETE", "/host-identities/OCTO", Some(&rv), true)
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) =
        c.fx.send("DELETE", "/host-identities/OCTO", Some(&c.admin), true)
            .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) =
        c.fx.send("DELETE", "/host-identities/OCTO", Some(&c.admin), true)
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let list = c.reviews(n).await;
    let octo = list
        .iter()
        .find(|r| r["reviewer"]["host_login"] == "octo")
        .unwrap();
    assert_eq!(octo["not_counted_reason"], "unmapped_login");
    let events = c.fx.drain_audit().await;
    for want in ["dbt_host_identity:set", "dbt_host_identity:delete"] {
        assert!(
            events.iter().any(|e| format!("{e:?}").contains(want)),
            "{want}"
        );
    }
}

#[tokio::test]
async fn a_host_review_dismissed_on_the_host_is_dismissed_here() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-f").await;
    let head = c.head(n).await;
    forge_review(
        &c.repo,
        n as i32,
        "h1",
        "octo",
        HostReviewState::ChangesRequested,
        &head,
    );
    c.reconcile().await;
    assert_eq!(c.reviews(n).await[0]["verdict"], "request_changes");
    forge_review(
        &c.repo,
        n as i32,
        "h1",
        "octo",
        HostReviewState::Dismissed,
        &head,
    );
    // The fake returns both rows (oldest first); the host's last word wins.
    c.reconcile().await;
    let list = c.reviews(n).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["state"], "dismissed");
}

#[tokio::test]
async fn reviews_do_not_cross_workspaces() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-g").await;
    // The other workspace's admin cannot see this project's change request or its reviews.
    let other = Fixture::new().await;
    other.set_feature(true).await;
    let intruder = other.member("ws_admin").await;
    let (s, _) = other
        .send("GET", &c.url(n, "/reviews"), Some(&intruder), false)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, l) = other
        .send("GET", "/host-identities", Some(&intruder), false)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(l["items"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn the_identity_list_uses_the_workspace_display_names() {
    let c = setup().await;
    let outsider = c.fx.platform_admin().await;
    let reader = c.fx.member("ws_admin").await;
    let blank = c.fx.member("ws_viewer").await;
    let address = c.fx.member("ws_viewer").await;
    let named = c.fx.member("ws_viewer").await;
    let left = c.fx.member("ws_viewer").await;
    for (user, name) in [
        (&blank, "  "),
        (&address, "someone@corp.example"),
        (&named, "Nam Named"),
        (&left, "Lee Left"),
        (&outsider, "Olga Outsider"),
    ] {
        sqlx::query("UPDATE users SET name = $2 WHERE id = $1")
            .bind(user.id)
            .bind(name)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
    }
    let drop_grants = async |user: Uuid| {
        sqlx::query(
            "DELETE FROM access_grants WHERE principal_id = $1 AND scope_type = 'workspace'",
        )
        .bind(user)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    };
    for (login, user) in [
        ("blank-login", &blank),
        ("address-login", &address),
        ("named-login", &named),
        ("left-login", &left),
    ] {
        let (s, b) = c.put(&outsider, login, user.id).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    drop_grants(outsider.id).await;
    drop_grants(left.id).await;
    // The answer to a write follows the same rule.
    let (s, put) = c.put(&outsider, "blank-login", blank.id).await;
    assert_eq!(s, StatusCode::OK, "{put}");
    assert_eq!(put["user"]["display_name"], "blank-login", "{put}");
    assert_eq!(put["confirmed_by"]["display_name"], "Unknown user", "{put}");

    let (s, list) =
        c.fx.send("GET", "/host-identities", Some(&reader), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let names: Vec<(&str, &str, &str)> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["login"].as_str().unwrap(),
                i["user"]["display_name"].as_str().unwrap(),
                i["confirmed_by"]["display_name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("address-login", "address-login", "Unknown user"),
            ("blank-login", "blank-login", "Unknown user"),
            ("left-login", "Unknown user", "Unknown user"),
            ("named-login", "Nam Named", "Unknown user"),
        ]
    );
}

async fn refused_reason_with_nul() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let rv = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-nul").await;
    let head = c.head(n).await;
    let (_, r) = c.review(&rv, n, "request_changes", &head).await;
    let url = c.url(
        n,
        &format!("/reviews/{}/dismiss", r["id"].as_str().unwrap()),
    );
    let body = json!({"reason": "a\u{0}"}).to_string();
    let (s, b) = c.fx.send_json("POST", &url, Some(&rv), true, &body).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
}
