//! `SheetColumnMeta.masked` is computed only for the principal the engine
//! session runs as. A delegated connection runs as the viewer's username,
//! which is what the mask evaluation is asked about; a non-delegated one runs
//! as the viewer's email or a service credential, so the flag is `null`.
//! DB-gated on `egret_test`.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_auth::session::SessionService;
use egret_core::ids::{UserId, WorkspaceId};
use egret_core::{Principal, WorkspaceContext};
use egret_metastore::Db;
use egret_perm::PermStore;
use egret_perm_compile::{perm_router, PermState};
use egret_policy::PolicyStore;
use egret_query_api::Engine;
use egret_sheets::mask;
use egret_sheets::source::{PinTarget, ResolvedSource, SourceBody};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

fn tag() -> String {
    Uuid::new_v4().simple().to_string()[..12].to_string()
}

struct Env {
    db: Db,
    ws: Uuid,
    catalog: String,
    east: Uuid,
    west: Uuid,
}

async fn insert_user(pool: &sqlx::PgPool, username: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (provider, email, name, username) VALUES ('local', $1, $2, $2) \
         RETURNING id",
    )
    .bind(format!("{username}@x.local"))
    .bind(username)
    .fetch_one(pool)
    .await
    .expect("user")
}

/// One Ranger profile serving one catalog, and a path mask on
/// `sales.orders.email` that applies to `east` and exempts `west`.
async fn env() -> Env {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let pool = db.pool.clone();
    let t = tag();
    let policy = PolicyStore::new(db.clone());
    egret_policy::seed_starrocks(&policy).await.expect("seed");
    let service = policy
        .create_service(&format!("sr_mf_{t}"), "starrocks", &json!({}))
        .await
        .expect("service");
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("mf-ws-{t}"))
            .fetch_one(&pool)
            .await
            .expect("workspace");
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1, 'us-east-1', 'egret-mf-test', 'AKIATEST') RETURNING id",
    )
    .bind(format!("mf-sc-{t}"))
    .fetch_one(&pool)
    .await
    .expect("storage connection");
    let wh: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("mf_wh_{t}"))
    .bind(ws)
    .bind(sc)
    .fetch_one(&pool)
    .await
    .expect("warehouse");
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
         VALUES ($1, 'starrocks', 'egret', \
                 '{\"starrocksConfig\":{\"feImage\":\"ghcr.io/egret-data/egret-starrocks-fe:4.2.0-egret.2\"}}'::jsonb, $2) \
         RETURNING id",
    )
    .bind(format!("mf-eng-{t}"))
    .bind(service.id)
    .fetch_one(&pool)
    .await
    .expect("engine");
    let catalog = format!("mf_cat_{t}");
    let catalog_id: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1, 'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type', 'egret', 'warehouse_id', $2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(&catalog)
    .bind(wh)
    .fetch_one(&pool)
    .await
    .expect("catalog");
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) VALUES ($1, $2)",
    )
    .bind(engine)
    .bind(catalog_id)
    .execute(&pool)
    .await
    .expect("attach");

    let east_name = format!("east_{t}");
    let west_name = format!("west_{t}");
    let east = insert_user(&pool, &east_name).await;
    let west = insert_user(&pool, &west_name).await;

    let admin = insert_user(&pool, &format!("admin_{t}")).await;
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles \
          WHERE scope = 'platform' AND name = 'platform_admin'",
    )
    .bind(admin)
    .execute(&pool)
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
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("pdp"),
    );
    let app = perm_router().with_state(PermState {
        opa_cache: None,
        perm: PermStore::new(pool.clone()),
        policy,
        sessions,
        pdp,
    });
    let body = json!({
        "name": format!("mask-email-{t}"),
        "kind": { "type": "mask", "mask_type": "MASK_HASH", "value_expr": null },
        "selector": { "type": "path", "catalog_id": catalog_id,
                      "schema": "sales", "table": "orders", "column": "email" },
        "exempt": { "include": [{ "kind": "user", "ref": west_name }], "exclude": [] }
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/perm/rules")
                .header("Cookie", format!("egret_session={token}"))
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    Env {
        db,
        ws,
        catalog,
        east,
        west,
    }
}

async fn database(e: &Env, delegated: bool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port, delegated) \
         VALUES ($1, $2, 'trino', 'localhost', 8080, $3) RETURNING id",
    )
    .bind(e.ws)
    .bind(format!("db_{}", Uuid::new_v4().simple()))
    .bind(delegated)
    .fetch_one(&e.db.pool)
    .await
    .expect("database")
}

fn ctx(e: &Env, user: Uuid) -> WorkspaceContext {
    WorkspaceContext {
        workspace_id: WorkspaceId(e.ws),
        principal: Principal {
            user_id: UserId(user),
            email: format!("{user}@x.local"),
            platform_roles: Vec::new(),
            permissions: Vec::new(),
            group_ids: Vec::new(),
            impersonator: None,
        },
        workspace_role: "ws_viewer".into(),
    }
}

async fn flags(e: &Env, user: Uuid, database_id: Uuid) -> Vec<Option<bool>> {
    let src = ResolvedSource {
        database_id,
        engine: Engine::Trino,
        object: format!("{}.sales.orders", e.catalog),
        body: SourceBody::Table(PinTarget {
            catalog: Some(e.catalog.clone()),
            schema: "sales".into(),
            table: "orders".into(),
        }),
    };
    let cols = vec!["id".to_string(), "email".to_string()];
    mask::flags(&e.db.pool, &ctx(e, user), &src, &cols).await
}

#[tokio::test]
async fn a_delegated_connection_gets_the_viewers_real_flag() {
    let e = env().await;
    let db = database(&e, true).await;
    assert_eq!(flags(&e, e.east, db).await, vec![Some(false), Some(true)]);
    assert_eq!(flags(&e, e.west, db).await, vec![Some(false), Some(false)]);
}

/// The engine runs a non-delegated connection as the caller's email or a
/// service credential, not as the username the evaluation would ask about.
#[tokio::test]
async fn a_non_delegated_connection_is_null_whatever_the_rules_say() {
    let e = env().await;
    let db = database(&e, false).await;
    assert_eq!(flags(&e, e.east, db).await, vec![None, None]);
    assert_eq!(flags(&e, e.west, db).await, vec![None, None]);
}

/// A database outside the viewer's workspace is not one the engine reads for them.
#[tokio::test]
async fn a_database_of_another_workspace_is_null() {
    let e = env().await;
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("mf-other-{}", tag()))
            .fetch_one(&e.db.pool)
            .await
            .unwrap();
    let db: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port, delegated) \
         VALUES ($1, $2, 'trino', 'localhost', 8080, true) RETURNING id",
    )
    .bind(other)
    .bind(format!("db_{}", Uuid::new_v4().simple()))
    .fetch_one(&e.db.pool)
    .await
    .unwrap();
    assert_eq!(flags(&e, e.east, db).await, vec![None, None]);
}
