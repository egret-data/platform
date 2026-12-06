//! #1010: deactivating or deleting a user stops their live dbt sessions on the next sweep, so
//! the personal-schema grant is taken back then, not after the idle timeout. The sweep is global,
//! so this lives in its own test binary.

mod common;
use common::rig::{rig, Rig};
use std::time::Duration;
use uuid::Uuid;

async fn start(r: &Rig) -> String {
    let path = format!("/projects/{}/session", r.project);
    let (s, v) = r.fx.send("POST", &path, Some(&r.dev), true).await;
    assert!(s.is_success(), "{v}");
    for _ in 0..200 {
        let (_, v) = r.fx.send("GET", &path, Some(&r.dev), false).await;
        if v["state"] == "ready" {
            return path;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("session never became ready");
}

async fn user_of(r: &Rig) -> Uuid {
    sqlx::query_scalar("SELECT user_id FROM dbt.personal_schemas ORDER BY created_at DESC LIMIT 1")
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap()
}

async fn state_of(r: &Rig, user: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT state FROM dbt.sessions WHERE user_id = $1 ORDER BY started_at DESC LIMIT 1",
    )
    .bind(user)
    .fetch_one(&r.fx.db.pool)
    .await
    .unwrap()
}

async fn marked(r: &Rig, user: Uuid) -> bool {
    sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM dbt.personal_schemas WHERE user_id = $1")
        .bind(user)
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_deactivated_user_loses_the_live_session_and_the_grant_on_the_next_sweep() {
    let r = rig().await;
    let mgr = r.fx.studio.clone().expect("studio");
    start(&r).await;
    let user = user_of(&r).await;

    // An active user's live session is left alone.
    mgr.reap_removed_users().await.unwrap();
    assert_eq!(state_of(&r, user).await, "ready");

    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(user)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    let (done, failed) = mgr.reap_removed_users().await.unwrap();
    assert_eq!(failed, 0);
    assert_eq!(done, 1, "the grant is revoked in the same sweep");
    assert_eq!(
        state_of(&r, user).await,
        "stopped",
        "the live session was stopped"
    );
    assert!(marked(&r, user).await);
}
