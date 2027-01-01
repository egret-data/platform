//! The commit-status outbox: statuses reach the host, a down host is retried with backoff and
//! never loses or breaks anything, and a newer status for a context replaces an unsent older one.

mod common;
use axum::http::StatusCode;
use common::{engine, statuses, statuses_down, Fixture};
use egret_dbt::StatusOutbox;
use serde_json::json;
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

fn outbox(c: &Ctx) -> StatusOutbox {
    StatusOutbox::new(
        c.fx.db.clone(),
        c.fx.secrets.clone(),
        std::sync::Arc::new(common::FakeGitHosts),
        c.fx.state.audit.clone(),
    )
}

async fn due_now(c: &Ctx) {
    sqlx::query("UPDATE dbt.git_status_outbox SET next_at = now() WHERE project_id = $1")
        .bind(Uuid::parse_str(&c.pid).unwrap())
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

#[tokio::test]
async fn status_is_sent_and_a_down_host_is_retried_with_backoff() {
    let c = setup().await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    let ob = outbox(&c);

    ob.enqueue(pid, None, SHA, "egret/ci/parse", "pending", "running")
        .await;
    assert_eq!(ob.tick_for(Some(pid)).await.unwrap(), 1);
    assert_eq!(
        statuses(&c.repo),
        vec![(
            c.repo.clone(),
            SHA.into(),
            "egret/ci/parse".into(),
            "pending".into()
        )]
    );
    assert_eq!(ob.pending(pid).await.unwrap(), 0);

    // Host down: nothing is lost, nothing fails, the attempt is counted and the next one is later.
    statuses_down(&c.repo, true);
    ob.enqueue(pid, None, SHA, "egret/ci/lint", "success", "ok")
        .await;
    assert_eq!(ob.tick_for(Some(pid)).await.unwrap(), 0);
    let (attempts, in_future): (i32, bool) = sqlx::query_as(
        "SELECT attempts, next_at > now() FROM dbt.git_status_outbox WHERE project_id = $1 AND sent_at IS NULL",
    )
    .bind(pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!((attempts, in_future), (1, true));
    // Not due yet: a tick does not try again.
    assert_eq!(ob.tick_for(Some(pid)).await.unwrap(), 0);
    let again: i32 = sqlx::query_scalar(
        "SELECT attempts FROM dbt.git_status_outbox WHERE project_id = $1 AND sent_at IS NULL",
    )
    .bind(pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(again, 1);

    // The host comes back: the same status goes out.
    statuses_down(&c.repo, false);
    due_now(&c).await;
    assert_eq!(ob.tick_for(Some(pid)).await.unwrap(), 1);
    assert_eq!(statuses(&c.repo).len(), 2);
    assert_eq!(ob.pending(pid).await.unwrap(), 0);
}

#[tokio::test]
async fn spent_retries_mark_the_run_publish_failed_and_a_newer_status_replaces_an_older() {
    let c = setup().await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    let ob = outbox(&c);

    // Two unsent statuses for one context: only the newest is sent.
    ob.enqueue(pid, None, SHA, "egret/ci/tests", "pending", "a")
        .await;
    ob.enqueue(pid, None, SHA, "egret/ci/tests", "failure", "b")
        .await;
    assert_eq!(ob.tick_for(Some(pid)).await.unwrap(), 1);
    let sent = statuses(&c.repo);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].3, "failure");

    // A host that never answers: after MAX_ATTEMPTS the git host reads `failed`, the row stays.
    statuses_down(&c.repo, true);
    ob.enqueue(pid, None, SHA, "egret/ci/impact", "success", "x")
        .await;
    for _ in 0..egret_dbt::ci_status_max_attempts() {
        due_now(&c).await;
        let _ = ob.tick_for(Some(pid)).await.unwrap();
    }
    let st: String =
        sqlx::query_scalar("SELECT status_publish FROM dbt.git_hosts WHERE project_id = $1")
            .bind(pid)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(st, "failing");
    due_now(&c).await;
    assert_eq!(
        ob.tick_for(Some(pid)).await.unwrap(),
        0,
        "a spent row is not retried forever"
    );
    statuses_down(&c.repo, false);
}
