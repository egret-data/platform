//! #1205 S3: a grant whose role has no compiled template (the PDP's template
//! snapshot is older than the grant row) must fail CLOSED through the real PDP
//! request path (`decide_with_for_test` = `authorize` minus the live snapshot):
//! a deny cannot be dropped (decision refused), an allow grants nothing.
//! Requires DATABASE_URL (see `egret_test_db`).
use egret_auth::pdp::CedarPdp;
use egret_core::authz::{Resource, Subject};
use egret_core::ids::{UserId, WorkspaceId};
use egret_events::EventBus;
use egret_metastore::Db;
use uuid::Uuid;

async fn db() -> Db {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    db
}

async fn role(db: &Db, name: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM roles WHERE scope='workspace' AND name=$1")
        .bind(name)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

async fn grant(db: &Db, user: UserId, role: Uuid, ws: WorkspaceId, effect: &str) {
    sqlx::query("INSERT INTO access_grants (principal_type,principal_id,role_id,scope_type,scope_id,effect) VALUES ('user',$1,$2,'workspace',$3,$4)")
        .bind(user.0).bind(role).bind(ws.0).bind(effect)
        .execute(&db.pool).await.unwrap();
}

fn subject(user: UserId) -> Subject {
    Subject {
        impersonator: None,
        user_id: user,
        group_ids: vec![],
    }
}

#[tokio::test]
async fn deny_grant_with_missing_role_refuses_the_decision() {
    let db = db().await;
    let pdp = CedarPdp::build(db.clone(), &EventBus::new()).await.unwrap();
    let (user, ws) = (UserId::new(), WorkspaceId::new());
    let viewer = role(&db, "ws_viewer").await;
    let editor = role(&db, "ws_editor").await;
    grant(&db, user, viewer, ws, "allow").await;
    grant(&db, user, editor, ws, "deny").await;
    let (set, names) = CedarPdp::compiled_policy_set_for_test(&db).await.unwrap();
    let res = Resource::Workspace(ws);
    let s = subject(user);

    // Regression: with a consistent snapshot the deny is enforced (deny-wins).
    let d = pdp
        .decide_with_for_test(&set, &names, &s, "dashboard:read", &res)
        .await
        .unwrap();
    assert!(!d.allow, "consistent snapshot: deny must win");

    // Stale snapshot: the denied role has no template. The deny must NOT be
    // silently dropped (which would let the viewer allow through).
    let mut stale = names.clone();
    stale.remove(&editor);
    let r = pdp
        .decide_with_for_test(&set, &stale, &s, "dashboard:read", &res)
        .await;
    assert!(
        r.is_err(),
        "deny with a missing role must refuse the decision, got {r:?}"
    );
}

#[tokio::test]
async fn allow_grant_with_missing_role_grants_nothing() {
    let db = db().await;
    let pdp = CedarPdp::build(db.clone(), &EventBus::new()).await.unwrap();
    let (user, ws) = (UserId::new(), WorkspaceId::new());
    let editor = role(&db, "ws_editor").await;
    grant(&db, user, editor, ws, "allow").await;
    let (set, names) = CedarPdp::compiled_policy_set_for_test(&db).await.unwrap();
    let res = Resource::Workspace(ws);
    let s = subject(user);

    // Regression: normal path allows.
    let d = pdp
        .decide_with_for_test(&set, &names, &s, "dashboard:read", &res)
        .await
        .unwrap();
    assert!(d.allow, "consistent snapshot: allow must apply");

    // Missing role: no permission is granted (and the call does not error).
    let mut stale = names.clone();
    stale.remove(&editor);
    let d = pdp
        .decide_with_for_test(&set, &stale, &s, "dashboard:read", &res)
        .await
        .unwrap();
    assert!(!d.allow, "allow with a missing role must grant nothing");
}
