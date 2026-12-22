//! R5 Sheets: `column_masks_for_user` answers, per column, whether a user reads
//! it masked, from the same evaluation `POST /perm/explain` gives.
//!
//! DB-gated; self-skips only under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS:
//!   export DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test
//!   env -u EGRET_ALLOW_DB_SKIP cargo test -p egret-perm-compile --test viewer_masks

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use egret_auth::session::SessionService;
use egret_metastore::Db;
use egret_perm::PermStore;
use egret_perm_compile::{column_masks_for_user, perm_router, PermState};
use egret_policy::PolicyStore;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt; // oneshot
use uuid::Uuid;

fn tag() -> String {
    Uuid::new_v4().simple().to_string()[..12].to_string()
}

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Env {
    _serial: tokio::sync::MutexGuard<'static, ()>,
    db: Db,
    app: axum::Router,
    admin: String,
    catalog_id: Uuid,
}

async fn insert_user(pool: &sqlx::PgPool, email: &str, username: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (provider, email, name, username) VALUES ('local', $1, $1, $2) \
         RETURNING id",
    )
    .bind(email)
    .bind(username)
    .fetch_one(pool)
    .await
    .expect("user")
}

async fn session(db: &Db, sessions: &SessionService, role: Option<(&str, &str)>) -> String {
    let t = tag();
    let uid = insert_user(&db.pool, &format!("xp_gate_{t}@egret.local"), None).await;
    match role {
        Some(("platform_admin", _)) => {
            sqlx::query(
                "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
                 SELECT 'user', $1, id, 'platform' FROM roles \
                  WHERE scope = 'platform' AND name = 'platform_admin'",
            )
            .bind(uid)
            .execute(&db.pool)
            .await
            .expect("platform_admin");
        }
        Some((_, permission)) => {
            let role_id: Uuid = sqlx::query_scalar(
                "INSERT INTO roles (scope, name) VALUES ('platform', $1) RETURNING id",
            )
            .bind(format!("xp_gate_role_{t}"))
            .fetch_one(&db.pool)
            .await
            .expect("role");
            sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
                .bind(role_id)
                .bind(permission)
                .execute(&db.pool)
                .await
                .expect("permission");
            sqlx::query(
                "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
                 VALUES ('user', $1, $2, 'platform')",
            )
            .bind(uid)
            .bind(role_id)
            .execute(&db.pool)
            .await
            .expect("grant");
        }
        None => {}
    }
    sessions
        .create(egret_core::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("session")
        .token
}

/// A StarRocks profile with one bound engine and one attached catalog, and an
/// admin session.
async fn env() -> Option<Env> {
    let serial = SERIAL.lock().await;
    let dsn = egret_test_db::url().await?;
    let db = Db::connect(&dsn, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let pool = db.pool.clone();
    let t = tag();
    let policy = PolicyStore::new(db.clone());
    egret_policy::seed_starrocks(&policy)
        .await
        .expect("seed starrocks");
    let service = policy
        .create_service(&format!("sr_xp_{t}"), "starrocks", &json!({}))
        .await
        .expect("service");
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("xp-ws-{t}"))
            .fetch_one(&pool)
            .await
            .expect("workspace");
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1, 'us-east-1', 'egret-xp-test', 'AKIATEST') RETURNING id",
    )
    .bind(format!("xp-sc-{t}"))
    .fetch_one(&pool)
    .await
    .expect("storage connection");
    let wh: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(format!("xp_wh_{t}"))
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
    .bind(format!("xp-eng-{t}"))
    .bind(service.id)
    .fetch_one(&pool)
    .await
    .expect("engine");
    let catalog_id: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1, 'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type', 'egret', 'warehouse_id', $2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(format!("xp_cat_{t}"))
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

    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let admin = session(&db, &sessions, Some(("platform_admin", ""))).await;
    // Built AFTER every permission above is written: the PDP loads them once.
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("pdp"),
    );
    let app = perm_router().with_state(PermState {
        opa_cache: None,
        perm: PermStore::new(pool),
        policy,
        sessions,
        pdp,
    });
    Some(Env {
        _serial: serial,
        db,
        app,
        admin,
        catalog_id,
    })
}

async fn post(e: &Env, token: &str, uri: &str, body: &Value) -> (StatusCode, Value) {
    let resp = e
        .app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .method("POST")
                .uri(uri)
                .header("Cookie", format!("egret_session={token}"))
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_vec(body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, json)
}

async fn mask_email(e: &Env, t: &str, exempt_user: &str) {
    let (status, out) = post(
        e,
        &e.admin,
        "/perm/rules",
        &json!({
            "name": format!("mask-email-{t}"),
            "kind": { "type": "mask", "mask_type": "MASK_HASH", "value_expr": null },
            "selector": { "type": "path", "catalog_id": e.catalog_id,
                          "schema": "sales", "table": "orders", "column": "email" },
            "exempt": { "include": [{ "kind": "user", "ref": exempt_user }], "exclude": [] }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
}

async fn flags(e: &Env, user: &str, columns: &[&str]) -> Vec<Option<bool>> {
    let mut conn = e.db.pool.acquire().await.expect("conn");
    let columns: Vec<String> = columns.iter().map(|c| c.to_string()).collect();
    column_masks_for_user(&mut conn, user, e.catalog_id, "sales", "orders", &columns)
        .await
        .expect("masks")
}

/// A path mask applies to the east user on `email` only; the exempt west user
/// and every other column stay false.
#[tokio::test]
async fn a_masked_column_is_true_and_an_unmasked_or_exempt_one_is_false() {
    let Some(e) = env().await else { return };
    let t = tag();
    let east = format!("east_{t}");
    let west = format!("west_{t}");
    insert_user(&e.db.pool, &format!("{east}@x.local"), Some(&east)).await;
    insert_user(&e.db.pool, &format!("{west}@x.local"), Some(&west)).await;
    mask_email(&e, &t, &west).await;
    assert_eq!(
        flags(&e, &east, &["id", "email"]).await,
        vec![Some(false), Some(true)]
    );
    assert_eq!(
        flags(&e, &west, &["id", "email"]).await,
        vec![Some(false), Some(false)]
    );
}

/// No profile serves the catalog: nothing can be said, so every flag is unknown.
#[tokio::test]
async fn a_catalog_no_profile_serves_is_unknown() {
    let Some(e) = env().await else { return };
    sqlx::query("DELETE FROM registry.engine_catalog_attachments WHERE catalog_id = $1")
        .bind(e.catalog_id)
        .execute(&e.db.pool)
        .await
        .expect("detach");
    assert_eq!(flags(&e, "anyone", &["email"]).await, vec![None]);
}

/// 200 columns in one call: every flag is right, and the wall time is printed
/// (`--nocapture`) so the per-table cost can be compared release to release.
#[tokio::test]
async fn two_hundred_columns_are_answered_in_one_call() {
    let Some(e) = env().await else { return };
    let t = tag();
    let east = format!("east_{t}");
    let west = format!("west_{t}");
    insert_user(&e.db.pool, &format!("{east}@x.local"), Some(&east)).await;
    insert_user(&e.db.pool, &format!("{west}@x.local"), Some(&west)).await;
    mask_email(&e, &t, &west).await;
    let mut cols: Vec<String> = (0..199).map(|i| format!("c{i}")).collect();
    cols.push("email".into());
    let refs: Vec<&str> = cols.iter().map(String::as_str).collect();
    let _ = flags(&e, &east, &refs).await; // warm the pool
    let started = std::time::Instant::now();
    let got = flags(&e, &east, &refs).await;
    let elapsed = started.elapsed();
    eprintln!("viewer_masks: 200 columns in {elapsed:?}");
    let mut want = vec![Some(false); 199];
    want.push(Some(true));
    assert_eq!(got, want);
}
