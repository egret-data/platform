//! The sweeper takes back personal-schema grants of users who were deleted or deactivated.
//! `reap_removed_users` is global (it acts on every such user in the database), so everything
//! that depends on its effect lives in ONE test, in its own binary.

mod common;
use common::rig::{rig, Rig};
use std::sync::atomic::Ordering;
use std::time::Duration;
use uuid::Uuid;

async fn start_and_stop(r: &Rig) {
    let path = format!("/projects/{}/session", r.project);
    let (s, v) = r.fx.send("POST", &path, Some(&r.dev), true).await;
    assert!(s.is_success(), "{v}");
    for _ in 0..200 {
        let (_, v) = r.fx.send("GET", &path, Some(&r.dev), false).await;
        if v["state"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (s, v) = r.fx.send("DELETE", &path, Some(&r.dev), true).await;
    assert!(s.is_success(), "{v}");
}

async fn set_status(r: &Rig, user: Uuid, status: &str) {
    sqlx::query("UPDATE users SET status = $2 WHERE id = $1")
        .bind(user)
        .bind(status)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
}

async fn marked(r: &Rig, user: Uuid) -> bool {
    sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM dbt.personal_schemas WHERE user_id = $1")
        .bind(user)
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap()
}

fn calls(r: &Rig, user: Uuid) -> usize {
    r.prov
        .removed
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.0 == user)
        .count()
}

async fn user_of(r: &Rig) -> Uuid {
    sqlx::query_scalar("SELECT user_id FROM dbt.personal_schemas ORDER BY created_at DESC LIMIT 1")
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_sweeper_revokes_removed_users_once_and_never_touches_active_ones() {
    let r = rig().await;
    let mgr = r.fx.studio.clone().expect("studio");
    start_and_stop(&r).await;
    let user = user_of(&r).await;

    // An active user is left alone.
    mgr.reap_removed_users().await.unwrap();
    assert_eq!(calls(&r, user), 0, "active users are not touched");
    assert!(!marked(&r, user).await);

    // Deactivated: the grant is taken back, with the catalog and schema it was made for.
    set_status(&r, user, "disabled").await;
    r.prov.revoke_fails.store(true, Ordering::SeqCst);
    let (done, failed) = mgr.reap_removed_users().await.unwrap();
    assert_eq!(
        (done, failed),
        (0, 1),
        "a failing revoke is counted, not raised"
    );
    assert!(!marked(&r, user).await, "a failure is retried, not marked");

    r.prov.revoke_fails.store(false, Ordering::SeqCst);
    let (done, failed) = mgr.reap_removed_users().await.unwrap();
    assert_eq!((done, failed), (1, 0));
    assert!(marked(&r, user).await);
    let c = r.prov.removed.lock().unwrap().last().cloned().unwrap();
    assert_eq!((c.0, c.1.as_str()), (user, "dbt_dev"));
    assert!(c.2.starts_with("dbt_"), "{c:?}");

    // Twice is fine: the row is skipped.
    let before = calls(&r, user);
    assert_eq!(mgr.reap_removed_users().await.unwrap(), (0, 0));
    assert_eq!(calls(&r, user), before);

    // The name is never issued again: the row stays, only marked.
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.personal_schemas WHERE user_id = $1")
        .bind(user)
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);

    // Reactivated and back to work: the next start grants again and clears the mark, so a later
    // deactivation is swept again.
    set_status(&r, user, "active").await;
    start_and_stop(&r).await;
    assert!(!marked(&r, user).await);
    // A mark that lands after the account came back (the revoke committed, the user was
    // re-enabled and started, then the sweeper marks) is refused: the grant is in use again.
    egret_dbt::SessionRepo::new(r.fx.db.clone())
        .mark_schema_revoked(user, "dbt_dev")
        .await
        .unwrap();
    assert!(
        !marked(&r, user).await,
        "an active user's schema is never marked"
    );
    set_status(&r, user, "disabled").await;
    assert_eq!(mgr.reap_removed_users().await.unwrap(), (1, 0));

    // A deleted user: the session rows are gone with the user (cascade); the schema row is not.
    let before = calls(&r, user);
    sqlx::query("UPDATE dbt.personal_schemas SET revoked_at = NULL WHERE user_id = $1")
        .bind(user)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(mgr.reap_removed_users().await.unwrap(), (1, 0));
    assert_eq!(calls(&r, user), before + 1);
}
