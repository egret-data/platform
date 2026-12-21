//! `GET /secrets/{id}/used-by` lists what references a secret (kind, id, name); it needs
//! `secret:read`, answers 404 for an unknown secret, and the delete refusal counts references.
//! DB-gated; FAILS without a database.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_controlplane::{
    control_plane_router, CpState, ExposureEngine, MaterializedViewLister, MvRow, StorageScope,
    SystemPrefixes, UnwiredCatalogLister,
};
use egret_metastore::Db;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

struct NoMvLister;
#[async_trait::async_trait]
impl MaterializedViewLister for NoMvLister {
    async fn list(&self, _engine: &ExposureEngine) -> Result<Vec<MvRow>, String> {
        panic!("never lists materialized views")
    }
}

struct Fixture {
    db: Db,
    users: UserRepo,
    sessions: SessionService,
    app: axum::Router,
    secrets: egret_secrets::WorkspaceSecretStore,
}

fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", Uuid::new_v4().simple())
}

async fn setup() -> Fixture {
    let dsn = egret_test_db::url()
        .await
        .expect("a database is required (DATABASE_URL)");
    let db = Db::connect(&dsn, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let users = UserRepo::new(db.clone());
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let crypto = egret_secrets::Crypto::new(b"0123456789abcdef0123456789abcdef").unwrap();
    let secrets = egret_secrets::WorkspaceSecretStore::new(
        db.clone(),
        egret_secrets::SecretStore::new(db.clone(), Some(crypto)),
    );
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let state = CpState {
        storage: egret_catalog_engine::CatalogStore::new(db.clone()),
        storage_registry: egret_storage::StorageRegistry::new(db.clone()),
        users: users.clone(),
        groups: egret_auth::groups::GroupRepo::new(db.clone()),
        roles: egret_auth::roles::RoleRepo::new(db.clone(), egret_events::EventBus::new()),
        access_resolver: egret_auth::effective::AccessResolver::new(db.clone()),
        secrets: secrets.clone(),
        sessions: sessions.clone(),
        browser: None,
        pdp,
        audit: egret_audit::AuditSink::new(16).0,
        audit_store: egret_audit::AuditStore::new(db.clone()),
        tags: egret_bi::TagRepo::new(db.clone()),
        classification_policies: egret_bi::ClassificationPolicyRepo::new(
            db.clone(),
            egret_events::EventBus::new(),
        ),
        db: db.clone(),
        mv_lister: Arc::new(NoMvLister),
        mv_list_timeout: std::time::Duration::from_secs(15),
        lineage_sweeper: Arc::new(egret_catalog_engine::NoCatalogSweeper),
        view_catalog: Arc::new(egret_catalog_engine::NoViewCatalog),
        view_audit_timeout: std::time::Duration::from_secs(15),
        catalog_lister: Arc::new(UnwiredCatalogLister),
        browse_timeout: std::time::Duration::from_secs(15),
        audit_retention_days: Some(90),
        local_login: egret_config::LocalLoginMode::Enabled,
        storage_scope: StorageScope::s3(SystemPrefixes::default()),
    };
    Fixture {
        app: control_plane_router().with_state(state),
        db,
        users,
        sessions,
        secrets,
    }
}

async fn admin(f: &Fixture) -> String {
    let uid = f
        .users
        .insert_local(&format!("{}@egret.local", unique("f2a")), "T", "x")
        .await
        .expect("user");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles \
          WHERE scope = 'platform' AND name = 'platform_admin'",
    )
    .bind(uid.0)
    .execute(&f.db.pool)
    .await
    .expect("platform_admin");
    f.sessions
        .create(uid, "test", "127.0.0.1")
        .await
        .expect("session")
        .token
}

async fn call(
    f: &Fixture,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = HttpRequest::builder()
        .method(method)
        .uri(uri)
        .header("Cookie", format!("egret_session={token}"));
    let body = match body {
        Some(v) => {
            b = b.header("Content-Type", "application/json");
            Body::from(serde_json::to_vec(&v).unwrap())
        }
        None => Body::empty(),
    };
    let resp = f.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes) })),
    )
}

async fn plain_user(f: &Fixture) -> String {
    let uid = f
        .users
        .insert_local(&format!("{}@egret.local", unique("nobody")), "T", "x")
        .await
        .expect("user");
    f.sessions
        .create(uid, "test", "127.0.0.1")
        .await
        .expect("session")
        .token
}

async fn project_using(f: &Fixture, secret: Uuid) -> (Uuid, String) {
    let ws = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
        .bind(ws)
        .bind(format!("ws-{}", ws.simple()))
        .execute(&f.db.pool)
        .await
        .unwrap();
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         VALUES ($1, $2, 'trino', 'localhost', 8080) RETURNING id",
    )
    .bind(ws)
    .bind(unique("db"))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let name = unique("shop");
    let id = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, git_secret_id, \
         engine_database_id, dev_catalog) \
         VALUES ($1, $2, 'https://example.com/r.git', $3, $4, 'dev') RETURNING id",
    )
    .bind(ws)
    .bind(&name)
    .bind(secret)
    .bind(engine)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    (id, name)
}

#[tokio::test]
async fn used_by_lists_the_consumers_and_the_delete_refusal_counts_them() {
    let f = setup().await;
    let token = admin(&f).await;
    let sid = f
        .secrets
        .create(None, &unique("used"), None, "v")
        .await
        .unwrap();
    let uri = format!("/secrets/{sid}/used-by");

    let (status, body) = call(&f, "GET", &uri, &token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!([]));

    let (pid, pname) = project_using(&f, sid).await;
    let (status, body) = call(&f, "GET", &uri, &token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!([{ "kind": "dbt_project", "id": pid, "name": pname }])
    );

    let (status, err) = call(&f, "DELETE", &format!("/secrets/{sid}"), &token, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"], "secret is in use by 1 reference(s)");
    assert_eq!(err["code"], "secret_in_use");
}

#[tokio::test]
async fn used_by_needs_secret_read_and_an_existing_secret() {
    let f = setup().await;
    let admin = admin(&f).await;
    let nobody = plain_user(&f).await;
    let sid = f
        .secrets
        .create(None, &unique("guard"), None, "v")
        .await
        .unwrap();
    let uri = format!("/secrets/{sid}/used-by");

    let (status, _) = call(&f, "GET", &uri, &nobody, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&f, "GET", &uri, "not-a-session", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        &f,
        "GET",
        &format!("/secrets/{}/used-by", Uuid::new_v4()),
        &admin,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A workspace's own secret is not reachable through the global (control-plane) route.
    let ws = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
        .bind(ws)
        .bind(format!("ws-{}", ws.simple()))
        .execute(&f.db.pool)
        .await
        .unwrap();
    let wsid = f
        .secrets
        .create(Some(ws), &unique("wsonly"), None, "v")
        .await
        .unwrap();
    let (status, _) = call(&f, "GET", &format!("/secrets/{wsid}/used-by"), &admin, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The count behind `used_by` only knows the tables listed in `workspace_secrets.rs`. A table
/// it does not know, but that holds a foreign key to `workspace_secrets(id)` (like the
/// registry tables of migration 0256), must still refuse the delete as "in use", not as a 500.
#[tokio::test]
async fn a_foreign_key_the_count_does_not_know_still_refuses_the_delete_as_in_use() {
    let f = setup().await;
    let token = admin(&f).await;
    let sid = f
        .secrets
        .create(None, &unique("fk"), None, "v")
        .await
        .unwrap();
    let probe = format!("qa_fk_probe_{}", Uuid::new_v4().simple());
    // AssertSqlSafe: audited. `probe` is built from a fixed prefix and a UUID in this test.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE {probe} (secret_id uuid NOT NULL REFERENCES workspace_secrets(id) ON DELETE RESTRICT)"
    )))
    .execute(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {probe} (secret_id) VALUES ($1)"
    )))
    .bind(sid)
    .execute(&f.db.pool)
    .await
    .unwrap();

    let (status, err) = call(&f, "DELETE", &format!("/secrets/{sid}"), &token, None).await;
    // Drop the probe first so a failed assertion does not leave a table behind.
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {probe}")))
        .execute(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"], "secret is in use by 1 reference(s)");
    // Machine-readable: the UI keys on this, not on the message.
    assert_eq!(err["code"], "secret_in_use", "{err}");
    // The secret is still there.
    assert!(f.secrets.get_meta(None, sid).await.is_ok());
}
