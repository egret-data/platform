//! S5 B4: `SessionService::peek` checks a session like `validate` but never slides it, so a
//! live stream's permission re-check cannot keep an idle session alive (S5 spec §6.3, §11.4).
//! DB-gated like `session_db.rs`.

use chrono::{DateTime, Duration, Utc};
use egret_auth::password::hash_password;
use egret_auth::session::SessionService;
use egret_auth::token::hash_token;
use egret_auth::users::UserRepo;
use egret_core::UserId;
use egret_metastore::Db;

async fn connect() -> Option<Db> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    Some(db)
}

async fn seed_user(db: &Db) -> UserId {
    let email = format!("peek-{}@test.local", uuid::Uuid::new_v4());
    let hash = hash_password("pw").unwrap();
    UserRepo::new(db.clone())
        .insert_local(&email, "P", &hash)
        .await
        .unwrap()
}

type Times = (DateTime<Utc>, DateTime<Utc>, DateTime<Utc>);

async fn times(db: &Db, token: &str) -> Times {
    sqlx::query_as(
        "SELECT absolute_expires_at, idle_expires_at, last_seen_at FROM sessions \
          WHERE token_hash = $1",
    )
    .bind(hash_token(token))
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn peek_answers_like_validate_and_never_moves_the_session() {
    let Some(db) = connect().await else {
        eprintln!("SKIPPED, asserted nothing — no DATABASE_URL, EGRET_ALLOW_DB_SKIP is set");
        return;
    };
    let uid = seed_user(&db).await;
    let svc = SessionService::new(db.clone(), Duration::hours(24), Duration::minutes(60));
    let issued = svc.create(uid, "agent", "127.0.0.1").await.unwrap();
    let before = times(&db, &issued.token).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    // Valid.
    let p = svc.peek(&issued.token).await.unwrap().expect("valid");
    assert_eq!(p.user_id, uid);
    assert_eq!(
        times(&db, &issued.token).await,
        before,
        "peek wrote the session row"
    );

    // `validate` does slide it (the difference this test is about).
    svc.validate(&issued.token).await.unwrap().expect("valid");
    let slid = times(&db, &issued.token).await;
    assert!(slid.1 > before.1, "validate slides the idle window");
    assert!(slid.2 > before.2, "validate moves last_seen_at");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    svc.peek(&issued.token).await.unwrap().expect("valid");
    assert_eq!(times(&db, &issued.token).await, slid);

    // Deactivated user.
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(uid.0)
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(
        svc.peek(&issued.token).await.unwrap().is_none(),
        "deactivated"
    );
    assert_eq!(times(&db, &issued.token).await, slid);
}

#[tokio::test]
async fn peek_refuses_an_expired_or_revoked_session() {
    let Some(db) = connect().await else {
        eprintln!("SKIPPED, asserted nothing — no DATABASE_URL, EGRET_ALLOW_DB_SKIP is set");
        return;
    };
    let uid = seed_user(&db).await;
    let svc = SessionService::new(db.clone(), Duration::hours(24), Duration::minutes(60));

    // Idle window passed.
    let idle = svc.create(uid, "agent", "127.0.0.1").await.unwrap();
    sqlx::query(
        "UPDATE sessions SET idle_expires_at = now() - interval '1 second' WHERE token_hash = $1",
    )
    .bind(hash_token(&idle.token))
    .execute(&db.pool)
    .await
    .unwrap();
    let before = times(&db, &idle.token).await;
    assert!(
        svc.peek(&idle.token).await.unwrap().is_none(),
        "idle expired"
    );
    assert_eq!(
        times(&db, &idle.token).await,
        before,
        "an expired session is not revived"
    );

    // Absolute cap passed.
    let abs = svc.create(uid, "agent", "127.0.0.1").await.unwrap();
    sqlx::query(
        "UPDATE sessions SET absolute_expires_at = now() - interval '1 second' \
          WHERE token_hash = $1",
    )
    .bind(hash_token(&abs.token))
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(
        svc.peek(&abs.token).await.unwrap().is_none(),
        "absolute expired"
    );

    // Revoked (sign-out).
    let gone = svc.create(uid, "agent", "127.0.0.1").await.unwrap();
    svc.revoke(&gone.token).await.unwrap();
    assert!(svc.peek(&gone.token).await.unwrap().is_none(), "revoked");

    // Unknown token.
    assert!(svc.peek("not-a-token").await.unwrap().is_none());
}
