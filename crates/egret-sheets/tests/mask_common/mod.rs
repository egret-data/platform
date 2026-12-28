//! A column mask as a platform admin sets one, for the tests of what a viewer is told is masked.
#![allow(dead_code)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::UserId;
use egret_metastore::Db;
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

/// [`rule_on`] with a mask of `column`. Returns the catalog name.
///
/// A Ranger-backed catalog with a mask on `sales.orders.<column>` that applies to everyone but
/// `exempt`; both users get a username and `database` becomes delegated. Returns the catalog name.
pub async fn mask_column(
    db: &Db,
    slug: &str,
    database: Uuid,
    column: &str,
    masked: Uuid,
    exempt: Uuid,
) -> String {
    let mask = json!({ "type": "mask", "mask_type": "MASK_HASH", "value_expr": null });
    rule_on(db, slug, database, mask, Some(column), masked, exempt)
        .await
        .0
}

/// A Ranger-backed catalog whose `sales.orders` both users may read, with the rule `kind` on it
/// (on one of its columns) for everyone but `exempt`; both users get a username and `database`
/// becomes delegated. Returns the catalog's name and its warehouse.
pub async fn rule_on(
    db: &Db,
    slug: &str,
    database: Uuid,
    kind: serde_json::Value,
    column: Option<&str>,
    masked: Uuid,
    exempt: Uuid,
) -> (String, Uuid) {
    let pool = &db.pool;
    let t = Uuid::new_v4().simple().to_string()[..12].to_string();
    let policy = egret_policy::PolicyStore::new(db.clone());
    egret_policy::seed_starrocks(&policy).await.expect("seed");
    let service = policy
        .create_service(&format!("sr_vm_{t}"), "starrocks", &json!({}))
        .await
        .expect("service");
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .expect("workspace");
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1, 'us-east-1', 'egret-vm-test', 'AKIATEST') RETURNING id",
    )
    .bind(format!("vm-sc-{t}"))
    .fetch_one(pool)
    .await
    .expect("storage connection");
    let wh: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("vm_wh_{t}"))
    .bind(ws)
    .bind(sc)
    .fetch_one(pool)
    .await
    .expect("warehouse");
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1, 'starrocks', 'egret', \
                 '{\"starrocksConfig\":{\"feImage\":\"ghcr.io/egret-data/egret-starrocks-fe:4.2.0-egret.2\"}}'::jsonb, $2) \
         RETURNING id",
    )
    .bind(format!("vm-eng-{t}"))
    .bind(service.id)
    .fetch_one(pool)
    .await
    .expect("engine");
    let catalog = format!("vm_cat_{t}");
    let catalog_id: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1, 'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type', 'egret', 'warehouse_id', $2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(&catalog)
    .bind(wh)
    .fetch_one(pool)
    .await
    .expect("catalog");
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) VALUES ($1, $2)",
    )
    .bind(engine)
    .bind(catalog_id)
    .execute(pool)
    .await
    .expect("attach");
    let (a_name, b_name) = (format!("vma_{t}"), format!("vmb_{t}"));
    for (id, name) in [(masked, &a_name), (exempt, &b_name)] {
        sqlx::query("UPDATE users SET username = $2 WHERE id = $1")
            .bind(id)
            .bind(name)
            .execute(pool)
            .await
            .expect("username");
    }
    // The masked column is a delegated connection's: the viewer's flag is only known there.
    sqlx::query("UPDATE query.databases SET delegated = true WHERE id = $1")
        .bind(database)
        .execute(pool)
        .await
        .expect("delegated");

    let admin = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id",
    )
    .bind(format!("admin_{t}@egret.local"))
    .fetch_one(pool)
    .await
    .expect("admin");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles \
          WHERE scope = 'platform' AND name = 'platform_admin'",
    )
    .bind(admin)
    .execute(pool)
    .await
    .expect("platform_admin");
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let token = sessions
        .create(UserId(admin), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("pdp"),
    );
    let app = egret_perm_compile::perm_router().with_state(egret_perm_compile::PermState {
        opa_cache: None,
        perm: egret_perm::PermStore::new(pool.clone()),
        policy,
        sessions,
        pdp,
    });
    let users = json!([{ "kind": "user", "ref": a_name }, { "kind": "user", "ref": b_name }]);
    let grant = json!({
        "effect": "allow", "actions": ["read"],
        "scope": { "catalog_id": catalog_id, "schema": "sales", "table": "orders", "column": null },
        "principals": { "include": users, "exclude": [] }
    });
    let rule = json!({
        "name": format!("mask-column-{t}"),
        "kind": kind,
        "selector": { "type": "path", "catalog_id": catalog_id,
                      "schema": "sales", "table": "orders", "column": column },
        "exempt": { "include": [{ "kind": "user", "ref": b_name }], "exclude": [] }
    });
    for (path, body) in [("/perm/grants", grant), ("/perm/rules", rule)] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("Cookie", format!("egret_session={token}"))
                    .header("Content-Type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED, "{path}");
    }
    (catalog, wh)
}
