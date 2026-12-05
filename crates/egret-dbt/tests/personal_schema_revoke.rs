//! Deleting a dbt project takes back the personal-schema grants it was the reason for.

mod common;
use axum::http::StatusCode;
use common::rig::{rig, Rig};
use common::User;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

async fn run_session(r: &Rig, project: Uuid, who: &User) {
    let path = format!("/projects/{project}/session");
    let (s, v) = r.fx.send("POST", &path, Some(who), true).await;
    assert!(s.is_success(), "{v}");
    for _ in 0..200 {
        let (_, v) = r.fx.send("GET", &path, Some(who), false).await;
        if v["state"] == "ready" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("session never became ready");
}

async fn stop_session(r: &Rig, project: Uuid, who: &User) {
    let (s, v) =
        r.fx.send(
            "DELETE",
            &format!("/projects/{project}/session"),
            Some(who),
            true,
        )
        .await;
    assert!(s.is_success(), "{v}");
}

async fn second_project(r: &Rig, admin: &User, name: &str) -> Uuid {
    let eng: Uuid = sqlx::query_scalar("SELECT engine_database_id FROM dbt.projects WHERE id = $1")
        .bind(r.project)
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap();
    let body = json!({"name": name, "repo_url": "https://git.example.test:1/acme/shop.git",
                      "engine_database_id": eng, "dev_catalog": "dbt_dev"});
    let (s, p) =
        r.fx.send_json("POST", "/projects", Some(admin), true, &body.to_string())
            .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

async fn delete(r: &Rig, admin: &User, project: Uuid) -> (StatusCode, Value) {
    r.fx.send("DELETE", &format!("/projects/{project}"), Some(admin), true)
        .await
}

async fn delete_detail(r: &Rig) -> Value {
    for ev in r.fx.drain_audit().await {
        if let egret_audit::AuditEvent::Mutation { action, detail, .. } = ev {
            if action == "dbt_project:delete" {
                return detail;
            }
        }
    }
    panic!("no dbt_project:delete audit");
}

#[tokio::test]
async fn deleting_a_project_revokes_its_developers_grants() {
    let r = rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    run_session(&r, r.project, &r.dev).await;
    stop_session(&r, r.project, &r.dev).await;
    let _ = r.fx.drain_audit().await;

    let (s, b) = delete(&r, &admin, r.project).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    let revoked = r.prov.revoked.lock().unwrap().clone();
    assert_eq!(revoked.len(), 1, "{revoked:?}");
    let granted = r.prov.seen.lock().unwrap()[0].clone();
    assert_eq!(revoked[0].user_id, granted.user_id);
    assert_eq!(revoked[0].schema, granted.schema);
    assert_eq!(revoked[0].catalog, "dbt_dev");
    assert_eq!(revoked[0].workspace_id, r.fx.ws.0);
    let d = delete_detail(&r).await;
    assert_eq!(d["grants_revoked"], 1);
    assert_eq!(d["grants_failed"], 0);
    assert!(
        d.get("volumes_removed").is_some(),
        "volume counts and grant counts share one audit line"
    );
}

#[tokio::test]
async fn a_grant_still_in_use_by_a_live_session_elsewhere_is_kept() {
    let r = rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    let other = second_project(&r, &admin, "Other").await;
    run_session(&r, r.project, &r.dev).await;
    stop_session(&r, r.project, &r.dev).await;
    run_session(&r, other, &r.dev).await;

    let (s, b) = delete(&r, &admin, r.project).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    assert!(
        r.prov.revoked.lock().unwrap().is_empty(),
        "the developer is live on another project of the same catalog"
    );

    // Once that one ends too, deleting it takes the grant back.
    stop_session(&r, other, &r.dev).await;
    let (s, _) = delete(&r, &admin, other).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(r.prov.revoked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_live_session_in_another_workspace_on_the_same_engine_and_catalog_keeps_the_grant() {
    let r = rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    let other = second_project(&r, &admin, "Other").await;
    run_session(&r, r.project, &r.dev).await;
    stop_session(&r, r.project, &r.dev).await;
    run_session(&r, other, &r.dev).await;
    // The other project belongs to a different workspace whose database points at the same engine.
    let ws2 = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
        .bind(ws2)
        .bind(format!("w{}", ws2.simple()))
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.projects SET workspace_id = $1 WHERE id = $2")
        .bind(ws2)
        .bind(other)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();

    let (s, b) = delete(&r, &admin, r.project).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    assert!(
        r.prov.revoked.lock().unwrap().is_empty(),
        "the grant is per user + catalog + engine, not per workspace"
    );
}

#[tokio::test]
async fn a_user_who_never_ran_a_session_is_not_touched() {
    let r = rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    let _bystander = r.fx.member("ws_editor").await;
    let (s, _) = delete(&r, &admin, r.project).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(r.prov.revoked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_revoke_that_fails_is_counted_and_does_not_block_the_delete() {
    let r = rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    run_session(&r, r.project, &r.dev).await;
    stop_session(&r, r.project, &r.dev).await;
    r.prov
        .revoke_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = r.fx.drain_audit().await;
    let (s, b) = delete(&r, &admin, r.project).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    let d = delete_detail(&r).await;
    assert_eq!(d["grants_revoked"], 0);
    assert_eq!(d["grants_failed"], 1);
}
