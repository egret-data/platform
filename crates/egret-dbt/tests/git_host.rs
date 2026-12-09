//! `/git-host`: connect (probe, bind right, secret checks), show, rotate the webhook secret
//! (counted in the database), disconnect, and isolation between workspaces.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture};
use serde_json::{json, Value};
use uuid::Uuid;

async fn pat(fx: &Fixture, name: &str, token: &str) -> Uuid {
    fx.secrets
        .create_typed(
            Some(fx.ws.0),
            name,
            None,
            "kubernetes.io/basic-auth",
            &[("username", "bot"), ("password", token)]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap()
}

async fn project(fx: &Fixture, who: &common::User) -> String {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(who),
            true,
            &json!({
                "name": "P", "repo_url": "https://git.example.test/acme/shop.git",
                "engine_database_id": eng, "dev_catalog": "dbt_dev",
            })
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    p["id"].as_str().unwrap().to_string()
}

async fn put(fx: &Fixture, who: &common::User, pid: &str, body: Value) -> (StatusCode, Value) {
    fx.send_json(
        "PUT",
        &format!("/projects/{pid}/git-host"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn count(fx: &Fixture, sql: &str, pid: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(Uuid::parse_str(pid).unwrap())
        .fetch_one(&fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn connect_probes_the_host_and_never_returns_the_token_or_the_secret() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin).await;
    let ok = pat(&fx, "gh", "good-token").await;

    let (s, g) = fx
        .send(
            "GET",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{g}");

    let (s, g) = put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": ok}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(g["repo"], "acme/shop");
    assert_eq!(g["token_check"]["ok"], true);
    assert_eq!(g["token_check"]["scopes"][0], "repo");
    assert_eq!(g["webhook"]["configured"], false);
    assert_eq!(g["status_publish"], "unknown");
    assert!(g["webhook"]["url"]
        .as_str()
        .unwrap()
        .ends_with(&format!("/{pid}/github")));
    assert!(!g.to_string().contains("good-token"));
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.git_hosts WHERE project_id = $1",
            &pid
        )
        .await,
        1
    );

    let (s, got) = fx
        .send(
            "GET",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            false,
        )
        .await;
    assert_eq!(
        (s, got["repo"].as_str()),
        (StatusCode::OK, Some("acme/shop"))
    );

    // a second PUT replaces, never duplicates.
    let ok2 = pat(&fx, "gh2", "other-good").await;
    let (s, g) = put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": ok2}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(g["token_secret_id"], ok2.to_string());
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.git_hosts WHERE project_id = $1",
            &pid
        )
        .await,
        1
    );
}

#[tokio::test]
async fn connect_maps_host_failures_and_rejects_bad_input_without_storing_anything() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin).await;
    for (token, status, code) in [
        (
            "bad-token",
            StatusCode::UNPROCESSABLE_ENTITY,
            "git_host_unauthorized",
        ),
        (
            "down-token",
            StatusCode::BAD_GATEWAY,
            "git_host_unreachable",
        ),
        ("err-token", StatusCode::BAD_GATEWAY, "git_host_error"),
    ] {
        let id = pat(&fx, token, token).await;
        let (s, b) = put(
            &fx,
            &admin,
            &pid,
            json!({"kind": "github", "token_secret_id": id}),
        )
        .await;
        assert_eq!((s, b["code"].as_str()), (status, Some(code)), "{b}");
        assert!(!b.to_string().contains(token), "{b}");
    }
    let ssh = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "k",
            None,
            "kubernetes.io/ssh-auth",
            &[("ssh-privatekey".to_string(), "KEY".to_string())].into(),
        )
        .await
        .unwrap();
    for body in [
        json!({"kind": "github", "token_secret_id": Uuid::new_v4()}),
        json!({"kind": "github", "token_secret_id": ssh}),
        json!({"kind": "github", "token_secret_id": pat(&fx, "x", "t").await, "api_base_url": "http://ghe.example.test/api/v3"}),
    ] {
        let (s, b) = put(&fx, &admin, &pid, body).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    }
    // an api host in internal address space is refused by the egress guard
    let id = pat(&fx, "y", "t").await;
    let (s, b) = put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": id, "api_base_url": "https://169.254.169.254/api/v3"}),
    )
    .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("repo_host_blocked")),
        "{b}"
    );
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.git_hosts WHERE project_id = $1",
            &pid
        )
        .await,
        0
    );
}

#[tokio::test]
async fn connecting_needs_manage_and_the_bind_right() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin).await;
    let id = pat(&fx, "gh", "good-token").await;
    let body = json!({"kind": "github", "token_secret_id": id});
    // dbt:manage without secret:use
    let mgr = fx.member("dbt_manager_only").await;
    let (s, b) = put(&fx, &mgr, &pid, body.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "git_host_change_requires_bind", "{b}");
    // no dbt:manage at all
    let viewer = fx.member("ws_viewer").await;
    let (s, _) = put(&fx, &viewer, &pid, body).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.git_hosts WHERE project_id = $1",
            &pid
        )
        .await,
        0
    );
}

#[tokio::test]
async fn webhook_secret_rotates_with_an_overlap_and_the_value_is_never_stored_in_clear() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin).await;
    let path = format!("/projects/{pid}/git-host/webhook-secret");

    // not connected: 409
    let (s, b) = fx.send_json("POST", &path, Some(&admin), true, "{}").await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("git_host_not_connected")),
        "{b}"
    );

    let id = pat(&fx, "gh", "good-token").await;
    let (s, _) = put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": id}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let (s, first) = fx.send_json("POST", &path, Some(&admin), true, "{}").await;
    assert_eq!(s, StatusCode::OK, "{first}");
    let s1 = first["secret"].as_str().unwrap().to_string();
    assert!(s1.len() >= 64);
    assert!(first["webhook_url"]
        .as_str()
        .unwrap()
        .contains("/hooks/dbt/"));
    let row = |fx: &Fixture| {
        let pid = pid.clone();
        let db = fx.db.clone();
        async move {
            sqlx::query_as::<_, (Option<Uuid>, Option<Uuid>, bool)>(
                "SELECT webhook_secret_id, webhook_secret_prev_id, prev_expires_at IS NOT NULL \
                 FROM dbt.git_hosts WHERE project_id = $1",
            )
            .bind(Uuid::parse_str(&pid).unwrap())
            .fetch_one(&db.pool)
            .await
            .unwrap()
        }
    };
    let (cur1, prev1, exp1) = row(&fx).await;
    assert!(cur1.is_some() && prev1.is_none() && !exp1);
    // the value is sealed in the vault, readable only through the secret store
    assert_eq!(
        fx.secrets
            .resolve_plaintext(Some(fx.ws.0), cur1.unwrap())
            .await
            .unwrap(),
        s1
    );

    let (_, second) = fx.send_json("POST", &path, Some(&admin), true, "{}").await;
    let s2 = second["secret"].as_str().unwrap().to_string();
    assert_ne!(s1, s2);
    let (cur2, prev2, exp2) = row(&fx).await;
    assert_eq!(
        (prev2, exp2),
        (cur1, true),
        "the old one is kept for the overlap"
    );
    assert_eq!(
        fx.secrets
            .resolve_plaintext(Some(fx.ws.0), cur2.unwrap())
            .await
            .unwrap(),
        s2
    );

    // a third rotation drops the first for good.
    fx.send_json("POST", &path, Some(&admin), true, "{}").await;
    assert!(fx
        .secrets
        .get_meta(Some(fx.ws.0), cur1.unwrap())
        .await
        .is_err());

    let (_, g) = fx
        .send(
            "GET",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            false,
        )
        .await;
    assert_eq!(g["webhook"]["configured"], true);
    assert!(!g.to_string().contains(&s2));
    // the token secret cannot be deleted while connected
    let (s, b) = fx
        .send_json(
            "DELETE",
            &format!("/git-secrets/{id}"),
            Some(&admin),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
}

#[tokio::test]
async fn disconnect_removes_the_row_and_the_webhook_secrets_and_marks_open_crs() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin).await;
    let id = pat(&fx, "gh", "good-token").await;
    put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": id}),
    )
    .await;
    fx.send_json(
        "POST",
        &format!("/projects/{pid}/git-host/webhook-secret"),
        Some(&admin),
        true,
        "{}",
    )
    .await;
    sqlx::query(
        "INSERT INTO dbt.change_requests (project_id, number, title, head_branch, base_branch, \
         head_sha, host_url, author_login) VALUES ($1, 7, 't', 'f', 'main', $2, 'u', 'a')",
    )
    .bind(Uuid::parse_str(&pid).unwrap())
    .bind("a".repeat(40))
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let secrets_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workspace_secrets WHERE workspace_id = $1 AND name LIKE 'dbt-webhook-%'",
    )
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(secrets_before, 1);

    let path = format!("/projects/{pid}/git-host");
    let (s, _) = fx
        .send_json("DELETE", &path, Some(&admin), true, "{}")
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.git_hosts WHERE project_id = $1",
            &pid
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.change_requests WHERE project_id = $1 AND sync_state = 'disconnected'",
            &pid
        )
        .await,
        1
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workspace_secrets WHERE workspace_id = $1 AND name LIKE 'dbt-webhook-%'",
    )
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
    let (s, _) = fx
        .send_json("DELETE", &path, Some(&admin), true, "{}")
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let events = fx.drain_audit().await;
    for want in [
        "dbt_git_host:connect",
        "dbt_git_host:rotate_webhook_secret",
        "dbt_git_host:disconnect",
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
async fn another_workspaces_project_and_secret_are_invisible() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin).await;
    let other = Fixture::new().await;
    other.set_feature(true).await;
    let foreign = pat(&other, "gh", "good-token").await;
    // a secret of another workspace is "no such secret"
    let (s, b) = put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": foreign}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.git_hosts WHERE project_id = $1",
            &pid
        )
        .await,
        0
    );
    // another workspace's admin cannot reach this project's connection
    let id = pat(&fx, "gh", "good-token").await;
    put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": id}),
    )
    .await;
    let intruder = other.member("ws_admin").await;
    for (m, p) in [("GET", ""), ("DELETE", ""), ("POST", "/webhook-secret")] {
        let (s, _) = other
            .send_json(
                m,
                &format!("/projects/{pid}/git-host{p}"),
                Some(&intruder),
                m != "GET",
                "{}",
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{m} {p}");
    }
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM dbt.git_hosts WHERE project_id = $1",
            &pid
        )
        .await,
        1
    );
}

#[tokio::test]
async fn reading_the_connection_needs_dbt_manage_like_the_ui_tab() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let editor = fx.member("ws_editor").await;
    let pid = project(&fx, &admin).await;
    let id = pat(&fx, "gh", "good-token").await;
    let (s, b) = put(
        &fx,
        &admin,
        &pid,
        json!({"kind": "github", "token_secret_id": id}),
    )
    .await;
    assert!(s.is_success(), "{b}");
    let url = format!("/projects/{pid}/git-host");

    let (s, b) = fx.send("GET", &url, Some(&editor), false).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(b.to_string().contains("dbt:manage"), "{b}");
    assert!(!b.to_string().contains("secret_id"), "{b}");

    let (s, b) = fx.send("GET", &url, Some(&admin), false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}
