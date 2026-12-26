//! `grants_for_many` gives, for each requested entry, what `grants_for` gives for that user: from
//! both grant tables, with the same expiry rule, and however often a user is repeated.
use egret_auth::grants::{AccessGrantStore, Grant};
use egret_auth::pdp::grant_source_switch::GrantSource;
use egret_core::ids::{UserId, WorkspaceId};
use egret_metastore::Db;
use uuid::Uuid;

async fn db() -> Db {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    db
}

/// A workspace grant that ends `hours` from now (never when `None`). The trigger mirrors it to
/// the unified table.
async fn grant(db: &Db, ws: Uuid, user: Uuid, role: &str, hours: Option<f64>) {
    let done = sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, scope_id, effect, expires_at) \
         SELECT 'user', $1, r.id, 'workspace', $2, 'allow', now() + $4::float8 * interval '1 hour' \
           FROM roles r WHERE r.scope = 'workspace' AND r.name = $3",
    )
    .bind(user)
    .bind(ws)
    .bind(role)
    .bind(hours)
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(done.rows_affected(), 1);
}

/// The user's own grant on the object `object`.
async fn share(db: &Db, object: Uuid, user: Uuid) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id) \
         SELECT 'user', $1, r.id, 'object', 'sheet', $2 \
           FROM roles r WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(user)
    .bind(object)
    .execute(&db.pool)
    .await
    .unwrap();
}

fn roles(grants: &[Grant]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = grants.iter().map(|g| g.role_id).collect();
    ids.sort();
    ids
}

/// Asks both questions about `users`, checks they agree, and returns the grants per entry.
async fn counts(
    db: &Db,
    source: GrantSource,
    ws: Uuid,
    object: Uuid,
    users: &[Uuid],
) -> Vec<usize> {
    let store = AccessGrantStore::new(db.clone());
    let ws = Some(WorkspaceId(ws));
    let many = store
        .grants_for_many(source, users, ws, &[object])
        .await
        .unwrap();
    assert_eq!(many.len(), users.len(), "one answer per requested entry");
    for (user, got) in users.iter().zip(&many) {
        let one = store
            .grants_for(source, UserId(*user), ws, &[object])
            .await
            .unwrap();
        assert_eq!(roles(got), roles(&one), "{source:?}");
    }
    many.iter().map(Vec::len).collect()
}

#[tokio::test]
async fn an_ended_grant_is_left_out_and_one_that_ends_later_is_kept() {
    let db = db().await;
    let ws = Uuid::new_v4();
    let [ended, later, never] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    grant(&db, ws, ended, "ws_viewer", Some(-1.0)).await;
    grant(&db, ws, later, "ws_viewer", Some(1.0)).await;
    grant(&db, ws, never, "ws_viewer", None).await;
    for source in [GrantSource::Legacy, GrantSource::Unified] {
        assert_eq!(
            counts(&db, source, ws, Uuid::new_v4(), &[ended, later, never]).await,
            [0, 1, 1],
            "{source:?}"
        );
    }
}

#[tokio::test]
async fn a_repeated_user_gets_their_own_grants_once_per_entry() {
    let db = db().await;
    let ws = Uuid::new_v4();
    let [a, b, nobody] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    grant(&db, ws, a, "ws_viewer", None).await;
    let object = Uuid::new_v4();
    share(&db, object, a).await;
    grant(&db, ws, b, "ws_viewer", None).await;
    for source in [GrantSource::Legacy, GrantSource::Unified] {
        assert_eq!(
            counts(&db, source, ws, object, &[a, b, a, nobody, a, b]).await,
            [2, 1, 2, 0, 2, 1],
            "{source:?}"
        );
    }
}
