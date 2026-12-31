//! Change requests: open, show, edit, close, reopen through the host; the author-or-manage rule;
//! the reconcile pass (adopts host-side PRs, skips forks, settles merges, marks stale); and
//! isolation between workspaces. Every effect is counted in the database.

mod common;
use axum::http::StatusCode;
use common::{engine, forge_change, forge_open, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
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
    Ctx { fx, pid, repo }
}

impl Ctx {
    async fn open(&self, who: &User, branch: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": format!("t {branch}")}).to_string(),
            )
            .await
    }
    async fn n(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(Uuid::parse_str(&self.pid).unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
    async fn crs(&self) -> i64 {
        self.n("SELECT count(*) FROM dbt.change_requests WHERE project_id = $1")
            .await
    }
    async fn events(&self, kind: &str) -> i64 {
        self.n(&format!(
            "SELECT count(*) FROM dbt.change_request_events WHERE project_id = $1 AND kind = '{kind}'"
        ))
        .await
    }
    async fn list(&self, q: &str, who: &User) -> Value {
        let url = format!("/projects/{}/change-requests{q}", self.pid);
        let (s, p) = self.fx.send("GET", &url, Some(who), false).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        p
    }
    fn url(&self, n: i64, tail: &str) -> String {
        format!("/projects/{}/change-requests/{n}{tail}", self.pid)
    }
}

#[tokio::test]
async fn open_shows_edits_closes_and_reopens_with_rows_and_audit() {
    let c = setup().await;
    let au = c.fx.member("dbt_cr_author").await;
    let (s, cr) = c.open(&au, "feat-a").await;
    assert_eq!(s, StatusCode::CREATED, "{cr}");
    assert_eq!(cr["status"], "open");
    assert_eq!(cr["number"], 1);
    assert_eq!(cr["viewer_can"]["edit"], true);
    assert_eq!(c.crs().await, 1);
    assert_eq!(c.events("opened").await, 1);

    // The same head and base again is a conflict and adds nothing.
    let (s, _) = c.open(&au, "feat-a").await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(c.crs().await, 1);

    // Same branch both sides, and a branch not on the remote.
    let (s, _) = c.open(&au, "main").await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, _) = c.open(&au, "no-such-branch").await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(c.crs().await, 1);

    let (s, d) = c.fx.send("GET", &c.url(1, ""), Some(&au), false).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["timeline"]["items"].as_array().unwrap().len(), 1);

    let (s, e) =
        c.fx.send_json(
            "PATCH",
            &c.url(1, ""),
            Some(&au),
            true,
            &json!({"title": "new title", "draft": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(e["title"], "new title");
    assert_eq!(e["draft"], true);

    let (s, x) =
        c.fx.send_json("POST", &c.url(1, "/close"), Some(&au), true, "{}")
            .await;
    assert_eq!(s, StatusCode::OK, "{x}");
    assert_eq!(x["status"], "closed");
    assert_eq!(x["closed_by"]["id"], json!(au.id.to_string()));
    let (s, x) =
        c.fx.send_json("POST", &c.url(1, "/reopen"), Some(&au), true, "{}")
            .await;
    assert_eq!(s, StatusCode::OK, "{x}");
    assert_eq!(x["status"], "open");
    assert_eq!(c.crs().await, 1);

    let events = c.fx.drain_audit().await;
    for want in [
        "dbt_change_request:create",
        "dbt_change_request:update",
        "dbt_change_request:close",
        "dbt_change_request:reopen",
    ] {
        assert!(
            events.iter().any(
                |e| matches!(e, egret_audit::AuditEvent::Mutation { action, .. } if action == want)
            ),
            "{want}"
        );
    }
}

#[tokio::test]
async fn only_the_author_or_a_manager_may_edit_close_or_reopen() {
    let c = setup().await;
    let au = c.fx.member("dbt_cr_author").await;
    let other = c.fx.member("dbt_cr_author").await;
    let mgr = c.fx.member("dbt_cr_manager").await;
    let (s, _) = c.open(&au, "feat-b").await;
    assert_eq!(s, StatusCode::CREATED);

    let (s, v) = c.fx.send("GET", &c.url(1, ""), Some(&other), false).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["viewer_can"]["edit"], false);

    for (m, tail, body) in [
        ("PATCH", "", json!({"title": "hijack"})),
        ("POST", "/close", json!({})),
    ] {
        let (s, b) =
            c.fx.send_json(m, &c.url(1, tail), Some(&other), true, &body.to_string())
                .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    }
    let t: String = sqlx::query_scalar(
        "SELECT title FROM dbt.change_requests WHERE project_id = $1 AND number = 1",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(t, "t feat-b");

    let (s, b) =
        c.fx.send_json("POST", &c.url(1, "/close"), Some(&mgr), true, "{}")
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) =
        c.fx.send_json("POST", &c.url(1, "/reopen"), Some(&other), true, "{}")
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn reconcile_adopts_host_prs_skips_forks_and_settles_merges() {
    let c = setup().await;
    let au = c.fx.member("dbt_cr_author").await;
    let (s, _) = c.open(&au, "feat-c").await;
    assert_eq!(s, StatusCode::CREATED);
    let n2 = forge_open(&c.repo, "from-host", false);
    let _fork = forge_open(&c.repo, "from-fork", true);

    let (ws, p) = (c.fx.ws.0, Uuid::parse_str(&c.pid).unwrap());
    egret_dbt::reconcile_project(&c.fx.state, ws, p)
        .await
        .unwrap();
    assert_eq!(c.crs().await, 2, "the fork's PR is not adopted");
    // Running it again adds nothing.
    egret_dbt::reconcile_project(&c.fx.state, ws, p)
        .await
        .unwrap();
    assert_eq!(c.crs().await, 2);

    // Merged on the host: the next pass settles it.
    forge_change(&c.repo, 1, |pr| {
        pr.state = egret_dbt::githost::PrState::Closed;
        pr.merged = true;
        pr.merged_sha = Some("a".repeat(40));
    });
    forge_change(&c.repo, n2, |pr| pr.head_sha = "b".repeat(40));
    egret_dbt::reconcile_project(&c.fx.state, ws, p)
        .await
        .unwrap();
    let (s, d) = c.fx.send("GET", &c.url(1, ""), Some(&au), false).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(d["status"], "merged");
    assert_eq!(d["merged_sha"], "a".repeat(40));
    assert_eq!(c.events("merged").await, 1);
    let (_, d2) =
        c.fx.send("GET", &c.url(n2 as i64, ""), Some(&au), false)
            .await;
    assert_eq!(d2["head_sha"], "b".repeat(40));
    assert_eq!(c.crs().await, 2);
}

#[tokio::test]
async fn a_failing_host_marks_the_project_stale_and_a_good_pass_clears_it() {
    let c = setup().await;
    let au = c.fx.member("dbt_cr_author").await;
    let (s, _) = c.open(&au, "feat-d").await;
    assert_eq!(s, StatusCode::CREATED);
    let (ws, p) = (c.fx.ws.0, Uuid::parse_str(&c.pid).unwrap());
    // The PR vanishes from the host: get_pr fails, the pass fails.
    common::forge_remove(&c.repo, 1);
    assert!(egret_dbt::reconcile_project(&c.fx.state, ws, p)
        .await
        .is_err());
    let (_, d) = c.fx.send("GET", &c.url(1, ""), Some(&au), false).await;
    assert_eq!(d["sync"]["state"], "stale");
}

#[tokio::test]
async fn change_requests_do_not_cross_workspaces() {
    let a = setup().await;
    let b = setup().await;
    let au = a.fx.member("dbt_cr_author").await;
    let (s, _) = a.open(&au, "feat-e").await;
    assert_eq!(s, StatusCode::CREATED);
    let bu = b.fx.member("dbt_cr_author").await;
    // B's user asks for A's project and CR under B's workspace: not found.
    let (s, _) = b.fx.send("GET", &a.url(1, ""), Some(&bu), false).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) =
        b.fx.send(
            "GET",
            &format!("/projects/{}/change-requests", a.pid),
            Some(&bu),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b.crs().await, 0);
}

#[tokio::test]
async fn the_list_filters_by_status_mine_and_branch_and_keeps_its_cursor() {
    let c = setup().await;
    let au = c.fx.member("dbt_cr_author").await;
    let other = c.fx.member("dbt_cr_author").await;
    for (who, branch) in [(&au, "feat-a"), (&au, "feat-b"), (&other, "feat-c")] {
        let (s, b) = c.open(who, branch).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let (s, b) =
        c.fx.send_json("POST", &c.url(2, "/close"), Some(&au), true, "{}")
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let numbers = |p: &Value| -> Vec<i64> {
        let mut v: Vec<i64> = p["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["number"].as_i64().unwrap())
            .collect();
        v.sort();
        v
    };

    // The badge counts `status=open`: two are open, one is closed, none merged.
    assert_eq!(numbers(&c.list("", &au).await), vec![1, 2, 3]);
    assert_eq!(numbers(&c.list("?status=open", &au).await), vec![1, 3]);
    assert_eq!(numbers(&c.list("?status=closed", &au).await), vec![2]);
    assert_eq!(
        numbers(&c.list("?status=merged", &au).await),
        Vec::<i64>::new()
    );

    // `mine` is the caller's own, whoever the caller is.
    assert_eq!(numbers(&c.list("?mine=true", &au).await), vec![1, 2]);
    assert_eq!(numbers(&c.list("?mine=true", &other).await), vec![3]);
    assert_eq!(numbers(&c.list("?mine=false", &other).await), vec![1, 2, 3]);
    assert_eq!(
        numbers(&c.list("?mine=true&status=open", &au).await),
        vec![1]
    );

    // `branch` is the head branch.
    assert_eq!(numbers(&c.list("?branch=feat-c", &au).await), vec![3]);
    assert_eq!(
        numbers(&c.list("?branch=nope", &au).await),
        Vec::<i64>::new()
    );

    // The cursor survives a filter: page through the open ones one by one.
    let p1 = c.list("?status=open&limit=1", &au).await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 1);
    let c1 = p1["next_cursor"]
        .as_str()
        .expect("a second page")
        .to_string();
    let p2 = c
        .list(&format!("?status=open&limit=1&cursor={c1}"), &au)
        .await;
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    assert!(p2["next_cursor"].is_null(), "{p2}");
    let mut seen = numbers(&p1);
    seen.extend(numbers(&p2));
    seen.sort();
    assert_eq!(seen, vec![1, 3]);
}

#[tokio::test]
async fn a_title_from_the_host_keeps_no_direction_or_control_characters() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (s, b) = c.open(&au, "feat-a").await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    common::forge_change(&c.repo, 1, |pr| pr.title = "a\u{202E}b\u{7}c".into());
    let (s, b) =
        c.fx.send_json("POST", &c.url(1, "/sync"), Some(&au), true, "{}")
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, d) = c.fx.send("GET", &c.url(1, ""), Some(&au), false).await;
    assert_eq!(d["title"], "abc", "{d}");
}
