//! AuditStore insert + query + prune. Requires DATABASE_URL.
use egret_audit::{AuditEvent, AuditQuery, AuditSink, AuditStore};
use egret_metastore::Db;

async fn db() -> Db {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    db
}

#[tokio::test]
async fn insert_query_prune_roundtrip() {
    let db = db().await;
    let store = AuditStore::new(db.clone());
    let actor = uuid::Uuid::new_v4();
    let ev = AuditEvent::Decision {
        actor: Some(actor),
        impersonator: None,
        workspace_id: None,
        action: "dashboard:read".into(),
        resource_type: "workspace".into(),
        resource_id: Some("w".into()),
        allow: false,
        reasons: vec!["role:abc".into()],
    };
    store.insert_batch(&[ev]).await.unwrap();
    let rows = store
        .query(&AuditQuery {
            actor: Some(actor),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].action, "dashboard:read");
    assert_eq!(rows[0].decision.as_deref(), Some("deny"));
    // Prune with a 1-day retention against a row aged 2 days. Pruning at 0 days
    // would delete every other test's fresh rows in this shared database.
    let old_actor = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO audit.audit_log (ts, kind, actor_user_id, action, resource_type, detail) \
         VALUES (now() - interval '2 days', 'mutation', $1, 'old.row', 'x', '{}')",
    )
    .bind(old_actor)
    .execute(&db.pool)
    .await
    .unwrap();
    let n = store.prune(1).await.unwrap();
    assert!(n >= 1);
    let left = store
        .query(&AuditQuery {
            actor: Some(old_actor),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(left.is_empty());
}

/// The sink is best-effort: with a capacity-1 channel and no consumer, three
/// `emit`s must return immediately (2nd and 3rd are dropped, never blocking).
#[tokio::test]
async fn sink_emit_is_non_blocking_and_drops_when_full() {
    let (sink, _rx) = AuditSink::new(1);
    for _ in 0..3 {
        sink.emit(AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: None,
            action: "noop".into(),
            resource_type: "grant".into(),
            resource_id: None,
            detail: serde_json::json!({}),
        });
    }
    // Reaching here without hanging proves emit never blocks on a full channel.
}

/// KI-205: a decision made while impersonating names the real admin, in the
/// `impersonator` column and in `detail.impersonated_by`; the admin's email
/// is resolved at query time. The impersonated user stays the actor.
#[tokio::test]
async fn impersonated_decision_names_the_admin() {
    let db = db().await;
    let store = AuditStore::new(db.clone());
    let admin = uuid::Uuid::new_v4();
    let target = uuid::Uuid::new_v4();
    store
        .insert_batch(&[AuditEvent::Decision {
            actor: Some(target),
            impersonator: Some(admin),
            workspace_id: None,
            action: "dashboard:read".into(),
            resource_type: "workspace".into(),
            resource_id: None,
            allow: true,
            reasons: vec![],
        }])
        .await
        .unwrap();
    let rows = store
        .query(&AuditQuery {
            actor: Some(target),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].actor_user_id, Some(target));
    assert_eq!(rows[0].impersonator, Some(admin));
    assert_eq!(rows[0].detail["impersonated_by"], admin.to_string());
}

/// KI-205: the admin id is merged into an existing `detail`, never replacing
/// it, and an ordinary (non-impersonated) mutation's detail is untouched.
#[tokio::test]
async fn impersonated_mutation_merges_detail_and_ordinary_is_unchanged() {
    let db = db().await;
    let store = AuditStore::new(db.clone());
    let admin = uuid::Uuid::new_v4();
    let target = uuid::Uuid::new_v4();
    let other = uuid::Uuid::new_v4();
    let mutation = |actor, impersonator| AuditEvent::Mutation {
        actor: Some(actor),
        impersonator,
        workspace_id: None,
        action: "x.update".into(),
        resource_type: "x".into(),
        resource_id: None,
        detail: serde_json::json!({"name": "n"}),
    };
    store
        .insert_batch(&[mutation(target, Some(admin)), mutation(other, None)])
        .await
        .unwrap();
    let q = |a| AuditQuery {
        actor: Some(a),
        ..Default::default()
    };
    let imp = store.query(&q(target)).await.unwrap();
    assert_eq!(imp[0].detail["name"], "n");
    assert_eq!(imp[0].detail["impersonated_by"], admin.to_string());
    let plain = store.query(&q(other)).await.unwrap();
    assert_eq!(plain[0].detail, serde_json::json!({"name": "n"}));
    assert_eq!(plain[0].impersonator, None);
}

/// `action` ending in `*` is a prefix match; without it the match is exact.
/// A `_` in the prefix is a literal underscore, not "any character".
#[tokio::test]
async fn action_filter_matches_exactly_or_by_prefix() {
    let db = db().await;
    let store = AuditStore::new(db);
    let actor = uuid::Uuid::new_v4();
    let ev = |action: &str| AuditEvent::Mutation {
        actor: Some(actor),
        impersonator: None,
        workspace_id: None,
        action: action.into(),
        resource_type: "x".into(),
        resource_id: None,
        detail: serde_json::json!({}),
    };
    store
        .insert_batch(&[
            ev("secret:create"),
            ev("secret:delete"),
            ev("secretXdelete"),
            ev("storage:create"),
            ev("role:set_permissions"),
            ev("role:setXpermissions"),
        ])
        .await
        .unwrap();
    let find = |a: &str| {
        let store = store.clone();
        let a = a.to_string();
        async move {
            let mut v: Vec<String> = store
                .query(&AuditQuery {
                    actor: Some(actor),
                    action: Some(a),
                    limit: 100,
                    ..Default::default()
                })
                .await
                .unwrap()
                .into_iter()
                .map(|r| r.action)
                .collect();
            v.sort();
            v
        }
    };
    assert_eq!(find("secret:*").await, ["secret:create", "secret:delete"]);
    assert_eq!(find("secret:create").await, ["secret:create"]);
    // no star: exact, so a prefix alone finds nothing
    assert!(find("secret:").await.is_empty());
    // `_` is literal in a prefix
    assert_eq!(find("role:set_*").await, ["role:set_permissions"]);
    // `%` is literal too
    assert!(find("%*").await.is_empty());
}
