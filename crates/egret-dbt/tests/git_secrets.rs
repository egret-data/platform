//! Create / delete a git credential from the dbt screen: the value goes in, never comes back,
//! the bind right gates it, scope and in-use are enforced, and every change is audited.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture};
use egret_audit::AuditEvent;
use serde_json::{json, Value};

const PAT: &str = "S3cretPAT-1234-zzz";
const KEY: &str =
    "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAKEYMATERIAL\n-----END OPENSSH PRIVATE KEY-----";

fn acted(e: &AuditEvent, name: &str) -> bool {
    matches!(e, AuditEvent::Mutation { action, .. } if action == name)
}

async fn post(fx: &Fixture, who: &common::User, v: &Value) -> (StatusCode, Value) {
    fx.send_json("POST", "/git-secrets", Some(who), true, &v.to_string())
        .await
}

#[tokio::test]
async fn create_token_and_deploy_key_never_echo_the_value_and_can_be_attached() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let user = fx.member("dbt_secret_user").await;
    let lister = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;

    let (s, t) = post(
        &fx,
        &user,
        &json!({"name": "gh-pat", "kind": "token", "username": "bot", "value": PAT}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    assert_eq!(
        (t["name"].as_str(), t["kind"].as_str()),
        (Some("gh-pat"), Some("token"))
    );
    let (s, k) = post(
        &fx,
        &user,
        &json!({"name": "gh-key", "kind": "deploy_key", "value": KEY}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{k}");
    assert_eq!(k["kind"], "deploy_key");
    for r in [&t, &k] {
        let text = r.to_string();
        assert!(
            !text.contains(PAT) && !text.contains("KEYMATERIAL"),
            "{text}"
        );
    }

    let (s, list) = fx.send("GET", "/git-secrets", Some(&lister), false).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}");
    assert!(!list.to_string().contains(PAT));

    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&user),
            true,
            &json!({
                "name": "P", "repo_url": "https://git.example.test:1/a/b.git",
                "engine_database_id": eng, "dev_catalog": "dbt_dev",
                "git_secret_id": t["id"],
            })
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");

    let events = fx.drain_audit().await;
    let created: Vec<_> = events
        .iter()
        .filter(|e| acted(e, "dbt_git_secret:create"))
        .collect();
    assert_eq!(created.len(), 2, "{events:?}");
    assert!(!format!("{events:?}").contains(PAT));
}

#[tokio::test]
async fn invalid_input_is_400_and_a_duplicate_name_is_409() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let user = fx.member("dbt_secret_user").await;
    for bad in [
        json!({"name": "a", "kind": "token", "value": PAT}), // token needs username
        json!({"name": "a", "kind": "token", "username": "bot", "value": ""}),
        json!({"name": "a", "kind": "password", "value": PAT}),
        json!({"name": " ", "kind": "deploy_key", "value": KEY}),
    ] {
        let (s, r) = post(&fx, &user, &bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad} -> {r}");
    }
    let ok = json!({"name": "dup", "kind": "deploy_key", "value": KEY});
    assert_eq!(post(&fx, &user, &ok).await.0, StatusCode::CREATED);
    let (s, r) = post(&fx, &user, &ok).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "secret_name_taken", "{r}");
}

#[tokio::test]
async fn without_the_bind_right_or_dbt_manage_it_is_403_and_nothing_is_written() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let weak = fx.member("dbt_manager_only").await; // dbt:manage, no secret:use/read
    let editor = fx.member("ws_editor").await;
    let bind_only = fx.member("dbt_bind_only").await; // bind right, no dbt:manage
    let admin = fx.member("ws_admin").await;
    let v = json!({"name": "x", "kind": "deploy_key", "value": KEY});
    for who in [&weak, &editor, &bind_only] {
        let (s, r) = post(&fx, who, &v).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{r}");
    }
    let (_, list) = fx.send("GET", "/git-secrets", Some(&admin), false).await;
    assert!(list.as_array().unwrap().is_empty());
    // Not even a delete.
    let (s, _) = fx
        .send_json(
            "DELETE",
            &format!("/git-secrets/{}", uuid::Uuid::new_v4()),
            Some(&weak),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = fx
        .send_json(
            "DELETE",
            &format!("/git-secrets/{}", uuid::Uuid::new_v4()),
            Some(&bind_only),
            true,
            "{}",
        )
        .await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "dbt:manage is needed to delete too"
    );
    assert_eq!(
        post(&fx, &admin, &v).await.0,
        StatusCode::CREATED,
        "ws_admin may"
    );
}

#[tokio::test]
async fn delete_is_scoped_blocked_while_in_use_and_audited() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let user = fx.member("dbt_secret_user").await;
    let lister = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (_, t) = post(
        &fx,
        &user,
        &json!({"name": "pat", "kind": "token", "username": "bot", "value": PAT}),
    )
    .await;
    let id = t["id"].as_str().unwrap().to_string();
    let del = |id: String| {
        let (fx, user) = (&fx, &user);
        async move {
            fx.send_json(
                "DELETE",
                &format!("/git-secrets/{id}"),
                Some(user),
                true,
                "{}",
            )
            .await
        }
    };

    // another workspace's, a non-git and a system-managed secret look like "not found".
    let other = Fixture::new().await;
    let foreign = other
        .secrets
        .create_typed(
            Some(other.ws.0),
            "pat",
            None,
            "kubernetes.io/basic-auth",
            &[("username", "b"), ("password", "p")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap();
    let opaque = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "o",
            None,
            "Opaque",
            &[("k".to_string(), "v".to_string())].into(),
        )
        .await
        .unwrap();
    for bad in [foreign, opaque, uuid::Uuid::new_v4()] {
        assert_eq!(del(bad.to_string()).await.0, StatusCode::NOT_FOUND);
    }

    // in use by a project: 409 secret_in_use, and the secret survives.
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&user),
            true,
            &json!({
                "name": "P", "repo_url": "https://git.example.test:1/a/b.git",
                "engine_database_id": eng, "dev_catalog": "dbt_dev", "git_secret_id": id,
            })
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let (s, r) = del(id.clone()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "secret_in_use", "{r}");
    let (_, list) = fx.send("GET", "/git-secrets", Some(&lister), false).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // detach, then delete works once and is audited.
    let pid = p["id"].as_str().unwrap();
    let (s, _) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{pid}"),
            Some(&user),
            true,
            &json!({"clear_git_secret": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(del(id.clone()).await.0, StatusCode::NO_CONTENT);
    assert_eq!(del(id).await.0, StatusCode::NOT_FOUND);
    let events = fx.drain_audit().await;
    assert!(
        events.iter().any(|e| acted(e, "dbt_git_secret:delete")),
        "{events:?}"
    );
}
