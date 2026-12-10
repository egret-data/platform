//! The git host webhook: signature, idempotency, replay, forks, the kill switch, the rate limit
//! and isolation between workspaces. Every case counts what it left in the database.

mod common;
use axum::http::StatusCode;
use common::{engine, forge_change, forge_open, forge_review, Fixture};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
    secret: String,
}

fn sign(secret: &str, body: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    m.update(body.as_bytes());
    format!("sha256={}", hex::encode(m.finalize().into_bytes()))
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let repo = format!("acme/{}", Uuid::new_v4().simple());
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (_, p) = fx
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
    assert!(s.is_success(), "{b}");
    let (s, w) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/git-host/webhook-secret"),
            Some(&admin),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    let secret = w["secret"].as_str().unwrap().to_string();
    Ctx {
        fx,
        pid,
        repo,
        secret,
    }
}

impl Ctx {
    fn payload(&self, action: &str, n: i32, head_repo: &str) -> String {
        json!({"action": action, "number": n,
            "pull_request": {"number": n,
                "base": {"repo": {"full_name": self.repo}},
                "head": {"repo": {"full_name": head_repo}}},
            "repository": {"full_name": self.repo}})
        .to_string()
    }
    async fn post(
        &self,
        event: &str,
        delivery: &str,
        body: &str,
        sig: &str,
    ) -> (StatusCode, Value) {
        self.fx
            .hook(
                &self.fx.slug,
                &self.pid,
                &[
                    ("x-github-event", event),
                    ("x-github-delivery", delivery),
                    ("x-hub-signature-256", sig),
                    ("content-type", "application/json"),
                ],
                body,
            )
            .await
    }
    async fn signed(&self, event: &str, delivery: &str, body: &str) -> (StatusCode, Value) {
        self.post(event, delivery, body, &sign(&self.secret, body))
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
    async fn deliveries(&self) -> i64 {
        self.n("SELECT count(*) FROM dbt.webhook_deliveries WHERE project_id = $1")
            .await
    }
    async fn events(&self) -> i64 {
        self.n("SELECT count(*) FROM dbt.change_request_events WHERE project_id = $1")
            .await
    }
}

#[tokio::test]
async fn a_signed_pull_request_event_adopts_the_pr_once() {
    let c = setup().await;
    let n = forge_open(&c.repo, "feat-h", false);
    let body = c.payload("opened", n, &c.repo);
    let (s, b) = c.signed("pull_request", "d-1", &body).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!((c.crs().await, c.deliveries().await), (1, 1));
    let ev = c.events().await;
    assert!(ev >= 1);

    // The same delivery again (a redelivery or a replayed capture): nothing new anywhere.
    let (s, b) = c.signed("pull_request", "d-1", &body).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("duplicate"))
    );
    assert_eq!(
        (c.crs().await, c.deliveries().await, c.events().await),
        (1, 1, ev)
    );

    // A new delivery of a change on the host updates the same row.
    forge_change(&c.repo, n, |pr| pr.head_sha = "c".repeat(40));
    let (s, _) = c
        .signed("pull_request", "d-2", &c.payload("synchronize", n, &c.repo))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((c.crs().await, c.deliveries().await), (1, 2));
    let head: String = sqlx::query_scalar(
        "SELECT head_sha FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .bind(n)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(head, "c".repeat(40));
}

#[tokio::test]
async fn a_bad_or_missing_signature_and_unknown_targets_all_answer_the_same_404() {
    let c = setup().await;
    let n = forge_open(&c.repo, "feat-i", false);
    let body = c.payload("opened", n, &c.repo);
    let good = sign(&c.secret, &body);
    let wrong = sign("not-the-secret", &body);
    let mut answers = vec![];
    for sig in [wrong.as_str(), "", "sha256=zz", "md5=abc", &good[..20]] {
        answers.push(c.post("pull_request", "d-bad", &body, sig).await);
    }
    // Tampered body under a valid signature of the original.
    answers.push(
        c.post("pull_request", "d-bad", &format!("{body} "), &good)
            .await,
    );
    // Unknown project; the right project under another workspace's slug.
    let other = setup().await;
    answers.push(
        c.fx.hook(
            &c.fx.slug,
            &Uuid::new_v4().to_string(),
            &[("x-hub-signature-256", &good)],
            &body,
        )
        .await,
    );
    answers.push(
        c.fx.hook(
            &other.fx.slug,
            &c.pid,
            &[("x-hub-signature-256", &good), ("x-github-delivery", "d-x")],
            &body,
        )
        .await,
    );
    for (s, b) in &answers {
        assert_eq!(*s, StatusCode::NOT_FOUND, "{b}");
        assert_eq!(b, &answers[0].1, "one body for every refusal");
    }
    // Nothing was written for any of them.
    assert_eq!(
        (c.crs().await, c.deliveries().await, c.events().await),
        (0, 0, 0)
    );
    assert_eq!(other.crs().await + other.deliveries().await, 0);
}

#[tokio::test]
async fn another_workspaces_secret_does_not_sign_for_this_project() {
    let a = setup().await;
    let b = setup().await;
    let n = forge_open(&a.repo, "feat-j", false);
    let body = a.payload("opened", n, &a.repo);
    // B's secret, correctly formed, aimed at A's project.
    let (s, _) = a
        .post("pull_request", "d-x", &body, &sign(&b.secret, &body))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!((a.crs().await, a.deliveries().await), (0, 0));
    assert_eq!((b.crs().await, b.deliveries().await), (0, 0));
}

#[tokio::test]
async fn forks_other_repositories_and_other_events_are_ignored_without_rows() {
    let c = setup().await;
    let fork = forge_open(&c.repo, "from-fork", true);
    let (s, b) = c
        .signed(
            "pull_request",
            "d-f",
            &c.payload("opened", fork, "evil/fork"),
        )
        .await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("ignored"))
    );
    // A fork that claims to be the base repository in the payload is caught by the host's answer.
    let (s, b) = c
        .signed("pull_request", "d-f2", &c.payload("opened", fork, &c.repo))
        .await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("ignored"))
    );
    // Another repository's delivery.
    let n = forge_open(&c.repo, "feat-k", false);
    let body = json!({"action": "opened", "pull_request": {"number": n,
        "base": {"repo": {"full_name": "other/repo"}},
        "head": {"repo": {"full_name": "other/repo"}}}})
    .to_string();
    let (_, b) = c.signed("pull_request", "d-o", &body).await;
    assert_eq!(b["outcome"], "ignored");
    // ping and push.
    let (_, b) = c.signed("ping", "d-p", "{}").await;
    assert_eq!(b["outcome"], "ignored");
    let (_, b) = c.signed("push", "d-q", "{}").await;
    assert_eq!(b["outcome"], "ignored");
    assert_eq!(c.crs().await, 0, "none of them made a change request");
    assert_eq!(c.deliveries().await, 5, "each is remembered as handled");
}

#[tokio::test]
async fn a_failed_host_read_gives_the_claim_back_so_the_retry_is_handled() {
    let c = setup().await;
    let body = c.payload("opened", 99, &c.repo); // no such PR on the host
    let (s, _) = c.signed("pull_request", "d-r", &body).await;
    assert!(s.is_server_error() || s == StatusCode::BAD_GATEWAY, "{s}");
    assert_eq!(c.deliveries().await, 0);
    let n = forge_open(&c.repo, "feat-l", false);
    assert_eq!(n, 1);
    let (s, _) = c
        .signed("pull_request", "d-r", &c.payload("opened", 1, &c.repo))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((c.crs().await, c.deliveries().await), (1, 1));
}

#[tokio::test]
async fn the_kill_switch_answers_404_to_everything_and_writes_nothing() {
    let c = setup().await;
    let n = forge_open(&c.repo, "feat-m", false);
    let body = c.payload("opened", n, &c.repo);
    c.fx.state.hooks.set_enabled(false);
    let (s, _) = c.signed("pull_request", "d-k", &body).await;
    c.fx.state.hooks.set_enabled(true);
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!((c.crs().await, c.deliveries().await), (0, 0));
    let (s, _) = c.signed("pull_request", "d-k", &body).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn the_rate_limit_stops_a_flood_before_any_database_work() {
    let c = setup().await;
    let mut limited = 0;
    for i in 0..320 {
        let (s, _) = c.post("ping", &format!("d-{i}"), "{}", "").await;
        if s == StatusCode::TOO_MANY_REQUESTS {
            limited += 1;
        }
    }
    assert_eq!(limited, 20);
    assert_eq!(c.deliveries().await, 0, "unsigned requests never write");
}

#[tokio::test]
async fn the_previous_secret_works_during_the_overlap_and_not_after() {
    let c = setup().await;
    let admin = c.fx.member("ws_admin").await;
    let (_, w) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{}/git-host/webhook-secret", c.pid),
            Some(&admin),
            true,
            "{}",
        )
        .await;
    let new = w["secret"].as_str().unwrap().to_string();
    let n = forge_open(&c.repo, "feat-n", false);
    let body = c.payload("opened", n, &c.repo);
    let (s, _) = c.signed("pull_request", "d-1", &body).await; // the old one, inside the window
    assert_eq!(s, StatusCode::OK);
    let (s, _) = c
        .post("pull_request", "d-2", &body, &sign(&new, &body))
        .await;
    assert_eq!(s, StatusCode::OK);
    sqlx::query("UPDATE dbt.git_hosts SET prev_expires_at = now() - interval '1 second' WHERE project_id = $1")
        .bind(Uuid::parse_str(&c.pid).unwrap())
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, _) = c.signed("pull_request", "d-3", &body).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(c.deliveries().await, 2);
}

/// F3: bad signatures are counted apart from valid deliveries, so a flood of forged requests
/// cannot lock a project's real deliveries out.
#[tokio::test]
async fn forged_requests_do_not_use_up_the_budget_of_signed_deliveries() {
    let c = setup().await;
    for i in 0..300 {
        let (s, _) = c.post("ping", &format!("f-{i}"), "{}", "sha256=00").await;
        assert_eq!(s, StatusCode::NOT_FOUND, "forged request {i}");
    }
    // The forger is now limited on its own bucket ...
    let (s, _) = c.post("ping", "f-x", "{}", "sha256=00").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    // ... and the real host still gets through.
    let (s, b) = c.signed("ping", "real-1", "{}").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(c.deliveries().await, 1);
}

/// The valid bucket still caps signed deliveries (300 a minute per project).
#[tokio::test]
async fn signed_deliveries_are_still_capped_per_project() {
    let c = setup().await;
    let mut limited = 0;
    for i in 0..305 {
        let (s, _) = c.signed("ping", &format!("v-{i}"), "{}").await;
        if s == StatusCode::TOO_MANY_REQUESTS {
            limited += 1;
        }
    }
    assert_eq!(limited, 5);
}

#[tokio::test]
async fn a_body_over_one_mebibyte_is_413_and_a_missing_delivery_header_is_404() {
    let c = setup().await;
    let big = format!("{{\"x\":\"{}\"}}", "a".repeat(1 << 20));
    let (s, _) = c.signed("ping", "big-1", &big).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(c.deliveries().await, 0);

    // Signed and well-formed, but no X-GitHub-Delivery: answered like every other refusal.
    let body = "{}";
    let (s, b) =
        c.fx.hook(
            &c.fx.slug,
            &c.pid,
            &[
                ("x-github-event", "ping"),
                ("x-hub-signature-256", &sign(&c.secret, body)),
            ],
            body,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(c.deliveries().await, 0);
}

/// A review left on the host arrives as `pull_request_review`; what is stored is read back from
/// the host, so a payload that lies about the review changes nothing.
#[tokio::test]
async fn a_signed_review_event_syncs_the_hosts_reviews() {
    let c = setup().await;
    let n = forge_open(&c.repo, "feat-r", false);
    let head = format!("{:040x}", n as u128 * 104729);
    let (s, _) = c
        .signed("pull_request", "r-0", &c.payload("opened", n, &c.repo))
        .await;
    assert_eq!(s, StatusCode::OK);
    let reviews = || c.n("SELECT count(*) FROM dbt.cr_reviews WHERE project_id = $1");
    assert_eq!(reviews().await, 0);

    forge_review(
        &c.repo,
        n,
        "w1",
        "octo",
        egret_dbt::githost::HostReviewState::Approved,
        &head,
    );
    // Other actions of the event are not ours.
    let (s, b) = c
        .signed(
            "pull_request_review",
            "r-1",
            &c.payload("edited_by_nobody", n, &c.repo),
        )
        .await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("ignored"))
    );
    assert_eq!(reviews().await, 0);
    let (s, b) = c
        .signed(
            "pull_request_review",
            "r-2",
            &c.payload("submitted", n, &c.repo),
        )
        .await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!(reviews().await, 1);
    // A fork's review event is not adopted, and a bad signature is the usual 404.
    let (s, _) = c
        .signed(
            "pull_request_review",
            "r-3",
            &c.payload("submitted", n, "evil/fork"),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = c
        .post(
            "pull_request_review",
            "r-4",
            &c.payload("submitted", n, &c.repo),
            "sha256=00",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(reviews().await, 1);
}
