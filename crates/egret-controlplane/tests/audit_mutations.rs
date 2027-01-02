//! KI-134: platform control-plane mutations (secrets, storage, groups, roles,
//! users) land in the audit trail, with no secret value in `detail`, and a
//! refused or failed request leaves no event.
//!
//! DB-gated (`egret_test_db`); the sink's receiver is read directly, so these
//! assert what the handler emitted, not what a writer later stored.

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use axum::response::Response;
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_controlplane::{control_plane_router, CpState};
use egret_metastore::Db;
use http_body_util::BodyExt;
use tower::ServiceExt; // oneshot
use uuid::Uuid;

struct Fixture {
    audit_rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>>,
    app: axum::Router,
    users: UserRepo,
    sessions: SessionService,
    db: Db,
}

struct AllowAllPdp;
#[async_trait::async_trait]
impl egret_core::authz::Pdp for AllowAllPdp {
    async fn authorize(
        &self,
        _s: &egret_core::authz::Subject,
        _a: &str,
        _r: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        Ok(egret_core::authz::Decision {
            allow: true,
            reasons: vec![],
        })
    }
}

struct DenyAllPdp;
#[async_trait::async_trait]
impl egret_core::authz::Pdp for DenyAllPdp {
    async fn authorize(
        &self,
        _s: &egret_core::authz::Subject,
        _a: &str,
        _r: &egret_core::authz::Resource,
    ) -> egret_core::Result<egret_core::authz::Decision> {
        Ok(egret_core::authz::Decision {
            allow: false,
            reasons: vec![],
        })
    }
}

async fn setup() -> Option<Fixture> {
    setup_with(std::sync::Arc::new(AllowAllPdp)).await
}

async fn setup_with(pdp: std::sync::Arc<dyn egret_core::authz::Pdp>) -> Option<Fixture> {
    let dsn = egret_test_db::url().await?;
    let db = Db::connect(&dsn, 5).await.expect("connect");
    db.migrate().await.expect("migrate");

    let users = UserRepo::new(db.clone());
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );

    let crypto =
        egret_secrets::Crypto::new(b"0123456789abcdef0123456789abcdef").expect("build test crypto");
    let secrets = egret_secrets::SecretStore::new(db.clone(), Some(crypto));
    let workspace_secrets = egret_secrets::WorkspaceSecretStore::new(db.clone(), secrets);
    let (audit, audit_rx) = egret_audit::AuditSink::new(64);

    let app = control_plane_router().with_state(CpState {
        storage: egret_catalog_engine::CatalogStore::new(db.clone()),
        storage_registry: egret_storage::StorageRegistry::new(db.clone()),
        users: users.clone(),
        groups: egret_auth::groups::GroupRepo::new(db.clone()),
        roles: egret_auth::roles::RoleRepo::new(db.clone(), egret_events::EventBus::new()),
        access_resolver: egret_auth::effective::AccessResolver::new(db.clone()),
        secrets: workspace_secrets,
        sessions: sessions.clone(),
        browser: None,
        pdp,
        audit,
        audit_store: egret_audit::AuditStore::new(db.clone()),
        tags: egret_bi::TagRepo::new(db.clone()),
        classification_policies: egret_bi::ClassificationPolicyRepo::new(
            db.clone(),
            egret_events::EventBus::new(),
        ),
        db: db.clone(),
        mv_lister: std::sync::Arc::new(NoListing),
        mv_list_timeout: std::time::Duration::from_secs(15),
        lineage_sweeper: std::sync::Arc::new(egret_catalog_engine::NoCatalogSweeper),
        view_catalog: std::sync::Arc::new(egret_catalog_engine::NoViewCatalog),
        view_audit_timeout: std::time::Duration::from_secs(15),
        catalog_lister: std::sync::Arc::new(egret_controlplane::UnwiredCatalogLister),
        browse_timeout: std::time::Duration::from_secs(15),
        audit_retention_days: Some(90),
        local_login: egret_config::LocalLoginMode::Enabled,
        storage_scope: egret_controlplane::StorageScope::s3(
            egret_controlplane::SystemPrefixes::default(),
        ),
    });

    Some(Fixture {
        audit_rx: tokio::sync::Mutex::new(audit_rx),
        app,
        users,
        sessions,
        db,
    })
}

/// Create a user (optionally a platform_admin) and return its session token.
/// Mirrors `routes_api.rs::session_for`.
async fn session_for(f: &Fixture, tag: &str, platform_admin: bool) -> String {
    let email = format!("{tag}_{}@egret.local", Uuid::new_v4().simple());
    let uid = f
        .users
        .insert_local(&email, "Test", "x")
        .await
        .expect("insert user");
    if platform_admin {
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
             SELECT 'user', $1, id, 'platform', NULL FROM roles WHERE scope='platform' AND name='platform_admin'",
        )
        .bind(uid.0)
        .execute(&f.db.pool)
        .await
        .expect("grant platform_admin");
    }
    f.sessions
        .create(uid, "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

fn req(method: &str, uri: &str, token: &str, body: Option<serde_json::Value>) -> HttpRequest<Body> {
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
    b.body(body).unwrap()
}

async fn into_json(resp: Response) -> (StatusCode, serde_json::Value) {
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(
        |_| serde_json::json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }),
    );
    (status, json)
}

/// These tests never reach the materialized-view report; a lister that is asked
/// anyway fails loudly instead of reporting an empty engine.
struct NoListing;

#[async_trait::async_trait]
impl egret_controlplane::MaterializedViewLister for NoListing {
    async fn list(
        &self,
        _engine: &egret_controlplane::ExposureEngine,
    ) -> Result<Vec<egret_controlplane::MvRow>, String> {
        Err("no StarRocks in this test".to_string())
    }
}

async fn call(
    f: &Fixture,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    into_json(
        f.app
            .clone()
            .oneshot(req(method, uri, token, body))
            .await
            .unwrap(),
    )
    .await
}

/// Every event emitted since the last call. Events are sent with `try_send`
/// before the handler returns, so no waiting is needed.
async fn drain(f: &Fixture) -> Vec<egret_audit::AuditEvent> {
    let mut rx = f.audit_rx.lock().await;
    let mut out = vec![];
    while let Ok(e) = rx.try_recv() {
        out.push(e);
    }
    out
}

type Mutation = (String, String, Option<String>, serde_json::Value);

fn mutations(evs: Vec<egret_audit::AuditEvent>) -> Vec<Mutation> {
    evs.into_iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation {
                action,
                resource_type,
                resource_id,
                detail,
                ..
            } => Some((action, resource_type, resource_id, detail)),
            _ => None,
        })
        .collect()
}

fn only(evs: Vec<egret_audit::AuditEvent>, action: &str) -> Mutation {
    let m = mutations(evs);
    let hits: Vec<_> = m.into_iter().filter(|m| m.0 == action).collect();
    assert_eq!(
        hits.len(),
        1,
        "expected exactly one {action} event: {hits:?}"
    );
    hits.into_iter().next().unwrap()
}

fn uniq(p: &str) -> String {
    format!("{p}-{}", Uuid::new_v4().simple())
}

#[tokio::test]
async fn secret_create_update_delete_are_audited_without_the_value() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "sec", true).await;
    drain(&f).await;
    let name = uniq("ki134");
    let (s, j) = call(
        &f,
        "POST",
        "/secrets",
        &t,
        Some(serde_json::json!({
            "name": name, "value": "hunter2-super-secret"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap().to_string();
    let (a, rt, rid, detail) = only(drain(&f).await, "secret:create");
    assert_eq!((a.as_str(), rt.as_str()), ("secret:create", "secret"));
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["name"], name);

    let (s, _) = call(
        &f,
        "PUT",
        &format!("/secrets/{id}"),
        &t,
        Some(serde_json::json!({
            "value": "rotated-value-xyz"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, _, rid, detail) = only(drain(&f).await, "secret:update");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["rotated"], true);

    let (s, _) = call(&f, "DELETE", &format!("/secrets/{id}"), &t, None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, _, rid, detail) = only(drain(&f).await, "secret:delete");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["name"], name);
}

#[tokio::test]
async fn secret_audit_never_contains_a_value() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "secv", true).await;
    drain(&f).await;
    let (s, j) = call(
        &f,
        "POST",
        "/secrets",
        &t,
        Some(serde_json::json!({
            "name": uniq("ki134v"), "type": "kubernetes.io/basic-auth",
            "data": {"username": "AKIA-LEAK-CANARY", "password": "LEAK-CANARY-2"}
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap();
    let _ = call(
        &f,
        "PUT",
        &format!("/secrets/{id}"),
        &t,
        Some(serde_json::json!({
            "type": "kubernetes.io/basic-auth", "data": {"username": "AKIA-LEAK-CANARY", "password": "LEAK-CANARY-3"}
        })),
    )
    .await;
    let all = format!("{:?}", drain(&f).await);
    assert!(
        !all.contains("LEAK-CANARY"),
        "audit leaked a secret value: {all}"
    );
    assert!(all.contains("secret:create"));
}

#[tokio::test]
async fn refused_secret_calls_emit_nothing() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "admin", true).await;
    let name = uniq("ki134dup");
    let (s, _) = call(
        &f,
        "POST",
        "/secrets",
        &t,
        Some(serde_json::json!({"name": name, "value": "v"})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    drain(&f).await;
    // duplicate name: 409
    let (s, _) = call(
        &f,
        "POST",
        "/secrets",
        &t,
        Some(serde_json::json!({"name": name, "value": "v"})),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    // unknown id: 404
    let (s, _) = call(
        &f,
        "DELETE",
        &format!("/secrets/{}", Uuid::new_v4()),
        &t,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(
        mutations(drain(&f).await).is_empty(),
        "a refused call left an audit event"
    );
}

#[tokio::test]
async fn denied_principal_emits_nothing() {
    let Some(f) = setup_with(std::sync::Arc::new(DenyAllPdp)).await else {
        return;
    };
    let t = session_for(&f, "nobody", false).await;
    drain(&f).await;
    for (m, u, b) in [
        (
            "POST",
            "/secrets",
            Some(serde_json::json!({"name": uniq("x"), "value": "v"})),
        ),
        (
            "DELETE",
            "/secrets/00000000-0000-0000-0000-000000000001",
            None,
        ),
        (
            "POST",
            "/groups",
            Some(serde_json::json!({"name": uniq("g")})),
        ),
        (
            "POST",
            "/access/roles",
            Some(serde_json::json!({"scope": "platform", "name": uniq("r")})),
        ),
        (
            "POST",
            "/users",
            Some(
                serde_json::json!({"email": "a@b.co", "name": "A", "password": "longenough-pw-1"}),
            ),
        ),
    ] {
        let (s, _) = call(&f, m, u, &t, b).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {u}");
    }
    assert!(mutations(drain(&f).await).is_empty());
}

#[tokio::test]
async fn group_lifecycle_is_audited() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "grp", true).await;
    drain(&f).await;
    let name = uniq("ki134g");
    let (s, j) = call(
        &f,
        "POST",
        "/groups",
        &t,
        Some(serde_json::json!({"name": name})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap().to_string();
    let (_, rt, rid, detail) = only(drain(&f).await, "group:create");
    assert_eq!(rt, "group");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["name"], name);

    let new_name = uniq("ki134g2");
    let (s, _) = call(
        &f,
        "PATCH",
        &format!("/groups/{id}"),
        &t,
        Some(serde_json::json!({"name": new_name})),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, _, detail) = only(drain(&f).await, "group:update");
    assert_eq!(detail["from"], name);
    assert_eq!(detail["to"], new_name);

    let (s, _) = call(&f, "DELETE", &format!("/groups/{id}"), &t, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, rid, detail) = only(drain(&f).await, "group:delete");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["name"], new_name);
}

#[tokio::test]
async fn role_lifecycle_is_audited_and_seeded_delete_is_not() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "role", true).await;
    drain(&f).await;
    let name = uniq("ki134r");
    let (s, j) = call(
        &f,
        "POST",
        "/access/roles",
        &t,
        Some(serde_json::json!({
            "scope": "platform", "name": name, "description": "d"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap().to_string();
    let (_, rt, _, detail) = only(drain(&f).await, "role:create");
    assert_eq!(rt, "role");
    assert_eq!(detail["name"], name);
    assert_eq!(detail["scope"], "platform");

    let (s, _) = call(
        &f,
        "PUT",
        &format!("/access/roles/{id}/permissions"),
        &t,
        Some(serde_json::json!({"permissions": ["secret:read", "group:read"]})),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, rid, detail) = only(drain(&f).await, "role:set_permissions");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(
        detail["permissions"],
        serde_json::json!(["group:read", "secret:read"])
    );

    let (s, _) = call(
        &f,
        "PATCH",
        &format!("/access/roles/{id}"),
        &t,
        Some(serde_json::json!({"description": "new"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    only(drain(&f).await, "role:update");

    // bad permission key: 400, nothing emitted
    let (s, _) = call(
        &f,
        "PUT",
        &format!("/access/roles/{id}/permissions"),
        &t,
        Some(serde_json::json!({"permissions": ["not:real"]})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(mutations(drain(&f).await).is_empty());

    let (s, _) = call(&f, "DELETE", &format!("/access/roles/{id}"), &t, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, _, rid, detail) = only(drain(&f).await, "role:delete");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["name"], name);

    // a seeded role cannot be deleted: 409, nothing emitted
    let (_, list) = call(&f, "GET", "/access/roles", &t, None).await;
    let seeded = list
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "platform_admin")
        .expect("seeded role")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (s, _) = call(&f, "DELETE", &format!("/access/roles/{seeded}"), &t, None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(mutations(drain(&f).await).is_empty());
}

#[tokio::test]
async fn user_create_is_audited_without_the_password() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "usr", true).await;
    drain(&f).await;
    let email = format!("{}@egret.local", uniq("ki134u"));
    let (s, j) = call(
        &f,
        "POST",
        "/users",
        &t,
        Some(serde_json::json!({
            "email": email, "name": "New", "password": "PW-LEAK-CANARY-123"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let evs = drain(&f).await;
    let dbg = format!("{evs:?}");
    assert!(!dbg.contains("PW-LEAK-CANARY"), "{dbg}");
    let (_, rt, rid, detail) = only(evs, "user:create");
    assert_eq!(rt, "user");
    assert_eq!(rid.as_deref(), j["id"].as_str());
    assert_eq!(detail["email"], email);
    // duplicate email: refused, nothing emitted
    let (s, _) = call(
        &f,
        "POST",
        "/users",
        &t,
        Some(serde_json::json!({
            "email": email, "name": "Dup", "password": "PW-LEAK-CANARY-123"
        })),
    )
    .await;
    assert_ne!(s, StatusCode::CREATED);
    assert!(mutations(drain(&f).await).is_empty());
}

#[tokio::test]
async fn storage_lifecycle_is_audited_without_credentials() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "stor", true).await;
    drain(&f).await;
    let name = uniq("ki134s");
    let (s, j) = call(
        &f,
        "POST",
        "/storage",
        &t,
        Some(serde_json::json!({
            "name": name, "provider": "s3", "region": "us-east-1", "bucket": "b1",
            "access_key": "AKIA-STORAGE-CANARY",
            "new_secret": {"name": uniq("ki134ss"), "value": "STORAGE-SECRET-CANARY"}
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap().to_string();
    let evs = drain(&f).await;
    let dbg = format!("{evs:?}");
    assert!(!dbg.contains("CANARY"), "audit leaked a credential: {dbg}");
    let (_, rt, rid, detail) = only(evs, "storage:create");
    assert_eq!(rt, "storage");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["name"], name);
    assert_eq!(detail["bucket"], "b1");

    let (s, _) = call(&f, "DELETE", &format!("/storage/{id}"), &t, None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, _, rid, _) = only(drain(&f).await, "storage:delete");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    // gone: 404, nothing emitted
    let (s, _) = call(&f, "DELETE", &format!("/storage/{id}"), &t, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(mutations(drain(&f).await).is_empty());
}

/// Reads are not mutations: listing and fetching leave no event. Guards against
/// an audit call landing in a read handler beside its write twin.
#[tokio::test]
async fn reads_emit_nothing() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "reads", true).await;
    let (_, roles) = call(&f, "GET", "/access/roles", &t, None).await;
    let rid = roles[0]["id"].as_str().unwrap().to_string();
    drain(&f).await;
    for u in [
        "/secrets",
        "/storage",
        "/groups",
        "/users",
        "/access/roles",
        &format!("/access/roles/{rid}"),
    ] {
        let (s, _) = call(&f, "GET", u, &t, None).await;
        assert_eq!(s, StatusCode::OK, "{u}");
    }
    assert!(mutations(drain(&f).await).is_empty());
}

#[tokio::test]
async fn audit_actions_lists_the_vocabulary_for_admins_only() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "acts", true).await;
    let (s, j) = call(&f, "GET", "/audit/actions", &t, None).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let names: Vec<&str> = j
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for a in [
        "secret:create",
        "storage:delete",
        "role:set_permissions",
        "perm_grant:create",
        "role:assign",
        "group:add_member",
        "group:remove_member",
        "smtp:test",
        "slack:save",
        "slack:delete",
        "engine:create",
        "engine:update",
        "engine:delete",
        "engine:restart",
        "catalog:create",
        "catalog:update",
        "catalog:delete",
        "warehouse:create",
        "warehouse:delete",
        "user:update",
        "user:reset_password",
        "tag:create",
        "tag:update",
        "tag:delete",
        "catalog:attach",
        "catalog:detach",
        "catalog:set_workspaces",
        "engine:set_workspaces",
        "engine:assign_workspace",
        "engine:unassign_workspace",
        "engine:rotate_secrets",
        "engine:rotate_ranger_credential",
        "engine:retire_ranger_credential",
        "engine:security_upgrade",
        "engine:query_log_setup",
        "engine:kill_query",
        "catalog:reapply",
        "catalog:apply",
        "database:create",
        "database:update",
        "database:delete",
    ] {
        assert!(names.contains(&a), "{a} missing from {names:?}");
    }
    let Some(d) = setup_with(std::sync::Arc::new(DenyAllPdp)).await else {
        return;
    };
    let t = session_for(&d, "acts-no", false).await;
    let (s, _) = call(&d, "GET", "/audit/actions", &t, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn group_member_add_and_remove_are_audited() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "gm", true).await;
    let name = uniq("ki134gm");
    let (s, j) = call(
        &f,
        "POST",
        "/groups",
        &t,
        Some(serde_json::json!({"name": name})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let gid = j["id"].as_str().unwrap().to_string();
    let uid = f
        .users
        .insert_local(&format!("{}@egret.local", uniq("gmu")), "M", "x")
        .await
        .unwrap()
        .0;
    drain(&f).await;

    let (s, _) = call(
        &f,
        "POST",
        &format!("/groups/{gid}/members"),
        &t,
        Some(serde_json::json!({"userId": uid})),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let evs = drain(&f).await;
    let actor_ok = evs.iter().any(|e| {
        matches!(e, egret_audit::AuditEvent::Mutation { action, actor: Some(_), impersonator: None, .. } if action == "group:add_member")
    });
    assert!(actor_ok, "actor missing: {evs:?}");
    let (_, rt, rid, detail) = only(evs, "group:add_member");
    assert_eq!(rt, "group");
    assert_eq!(rid.as_deref(), Some(gid.as_str()));
    assert_eq!(detail["group_name"], name);
    assert_eq!(detail["user_id"], uid.to_string());

    let (s, _) = call(
        &f,
        "DELETE",
        &format!("/groups/{gid}/members/{uid}"),
        &t,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, rt, rid, detail) = only(drain(&f).await, "group:remove_member");
    assert_eq!(rt, "group");
    assert_eq!(rid.as_deref(), Some(gid.as_str()));
    assert_eq!(detail["user_id"], uid.to_string());
}

#[tokio::test]
async fn refused_group_member_calls_emit_nothing() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "gmn", true).await;
    let (s, j) = call(
        &f,
        "POST",
        "/groups",
        &t,
        Some(serde_json::json!({"name": uniq("ki134gn")})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let gid = j["id"].as_str().unwrap().to_string();
    drain(&f).await;
    // unknown user, unknown group: the write fails, so no row
    let (s, _) = call(
        &f,
        "POST",
        &format!("/groups/{gid}/members"),
        &t,
        Some(serde_json::json!({"userId": Uuid::new_v4()})),
    )
    .await;
    assert!(!s.is_success(), "{s}");
    let (s, _) = call(
        &f,
        "POST",
        &format!("/groups/{}/members", Uuid::new_v4()),
        &t,
        Some(serde_json::json!({"userId": Uuid::new_v4()})),
    )
    .await;
    assert!(!s.is_success(), "{s}");
    assert!(mutations(drain(&f).await).is_empty());

    // a principal without group:manage_members is forbidden
    let Some(d) = setup_with(std::sync::Arc::new(DenyAllPdp)).await else {
        return;
    };
    let t = session_for(&d, "gmd", false).await;
    let (s, _) = call(
        &d,
        "POST",
        &format!("/groups/{gid}/members"),
        &t,
        Some(serde_json::json!({"userId": Uuid::new_v4()})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = call(
        &d,
        "DELETE",
        &format!("/groups/{gid}/members/{}", Uuid::new_v4()),
        &t,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(mutations(drain(&d).await).is_empty());
}

#[tokio::test]
async fn user_update_and_password_reset_are_audited_without_the_password() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "ki401useradmin", true).await;
    let email = format!("{}@egret.local", uniq("ki401u"));
    let (s, j) = call(
        &f,
        "POST",
        "/users",
        &t,
        Some(serde_json::json!({
            "email": email, "name": "Before", "password": "PW-CREATE-CANARY-401"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let uid = j["id"].as_str().unwrap().to_string();
    drain(&f).await;

    let (s, j) = call(
        &f,
        "PATCH",
        &format!("/users/{uid}"),
        &t,
        Some(serde_json::json!({ "name": "After", "status": "active" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let evs = drain(&f).await;
    let actor_ok = evs.iter().any(|e| {
        matches!(e, egret_audit::AuditEvent::Mutation { action, actor: Some(_), impersonator: None, .. } if action == "user:update")
    });
    assert!(actor_ok, "actor missing: {evs:?}");
    let (_, rt, rid, detail) = only(evs, "user:update");
    assert_eq!(rt, "user");
    assert_eq!(rid.as_deref(), Some(uid.as_str()));
    assert_eq!(detail["email"], email);
    assert_eq!(detail["name"], "After");
    assert_eq!(detail["status"], "active");
    let fields: Vec<&str> = detail["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(fields, vec!["name", "status"]);

    // password reset: exactly one entry, target user id only, never the password
    let canary = "PW-RESET-CANARY-401";
    let (s, j) = call(
        &f,
        "POST",
        &format!("/users/{uid}/password"),
        &t,
        Some(serde_json::json!({ "password": canary })),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{j}");
    let evs = drain(&f).await;
    let dbg = format!("{evs:?}");
    assert!(!dbg.contains(canary), "password leaked into audit: {dbg}");
    let actor_ok = evs.iter().any(|e| {
        matches!(e, egret_audit::AuditEvent::Mutation { action, actor: Some(_), impersonator: None, .. } if action == "user:reset_password")
    });
    assert!(actor_ok, "actor missing: {evs:?}");
    let (_, rt, rid, detail) = only(evs, "user:reset_password");
    assert_eq!(rt, "user");
    assert_eq!(rid.as_deref(), Some(uid.as_str()));
    assert_eq!(detail, serde_json::json!({ "user_id": uid }));
}

#[tokio::test]
async fn tag_crud_is_audited() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "ki401tag", true).await;
    let key = format!("ki401{}", &Uuid::new_v4().simple().to_string()[..8]);
    let (s, j) = call(
        &f,
        "POST",
        "/tags",
        &t,
        Some(serde_json::json!({
            "key": key, "name": "KI401 Tag", "description": "d", "color": "#fff"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap().to_string();
    let evs = drain(&f).await;
    let actor_ok = evs.iter().any(|e| {
        matches!(e, egret_audit::AuditEvent::Mutation { action, actor: Some(_), impersonator: None, .. } if action == "tag:create")
    });
    assert!(actor_ok, "actor missing: {evs:?}");
    let (_, rt, rid, detail) = only(evs, "tag:create");
    assert_eq!(rt, "tag");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["key"], key);
    assert_eq!(detail["name"], "KI401 Tag");

    let (s, j) = call(
        &f,
        "PATCH",
        &format!("/tags/{id}"),
        &t,
        Some(serde_json::json!({ "name": "KI401 Tag Renamed" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let (_, rt, rid, detail) = only(drain(&f).await, "tag:update");
    assert_eq!(rt, "tag");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["key"], key);
    assert_eq!(detail["name"], "KI401 Tag Renamed");

    let (s, _) = call(&f, "DELETE", &format!("/tags/{id}"), &t, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, rt, rid, detail) = only(drain(&f).await, "tag:delete");
    assert_eq!(rt, "tag");
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(detail["key"], key);
    assert_eq!(detail["name"], "KI401 Tag Renamed");

    // a delete that matched no tag changed nothing: no row
    let (s, _) = call(&f, "DELETE", &format!("/tags/{}", Uuid::new_v4()), &t, None).await;
    assert!(s.is_success(), "{s}");
    assert!(mutations(drain(&f).await).is_empty());
}

#[tokio::test]
async fn tag_access_policy_is_recorded_as_a_clearance_change() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "ki401taclear", true).await;
    let key = format!("ki401ap{}", &Uuid::new_v4().simple().to_string()[..8]);
    let (s, j) = call(
        &f,
        "POST",
        "/tags",
        &t,
        Some(serde_json::json!({ "key": key, "name": "KI401 Access Policy" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap().to_string();
    drain(&f).await;

    let (s, j) = call(
        &f,
        "PUT",
        &format!("/tags/{id}/access-policy"),
        &t,
        Some(serde_json::json!({
            "required_roles": ["data_steward"], "required_groups": []
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let rows: Vec<(String, String, Option<String>, Option<Uuid>)> = sqlx::query_as(
        "SELECT kind, resource_type, resource_id, actor_user_id FROM audit.audit_log \
          WHERE action = 'tag_clearance:set' AND resource_id = $1",
    )
    .bind(&id)
    .fetch_all(&f.db.pool)
    .await
    .expect("query clearance set rows");
    assert_eq!(rows.len(), 1, "one tag_clearance:set row: {rows:?}");
    assert_eq!(rows[0].0, "mutation");
    assert_eq!(rows[0].1, "tag");
    assert_eq!(rows[0].2.as_deref(), Some(id.as_str()));
    assert!(rows[0].3.is_some(), "actor recorded");
    assert!(mutations(drain(&f).await).is_empty());

    let (s, j) = call(&f, "DELETE", &format!("/tags/{id}/access-policy"), &t, None).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let rows: Vec<(String, String, Option<String>, Option<Uuid>)> = sqlx::query_as(
        "SELECT kind, resource_type, resource_id, actor_user_id FROM audit.audit_log \
          WHERE action = 'tag_clearance:clear' AND resource_id = $1",
    )
    .bind(&id)
    .fetch_all(&f.db.pool)
    .await
    .expect("query clearance clear rows");
    assert_eq!(rows.len(), 1, "one tag_clearance:clear row: {rows:?}");
    assert_eq!(rows[0].0, "mutation");
    assert_eq!(rows[0].1, "tag");
    assert_eq!(rows[0].2.as_deref(), Some(id.as_str()));
    assert!(rows[0].3.is_some(), "actor recorded");
    assert!(mutations(drain(&f).await).is_empty());
}

#[tokio::test]
async fn refused_user_and_tag_mutations_emit_nothing() {
    let Some(d) = setup_with(std::sync::Arc::new(DenyAllPdp)).await else {
        return;
    };
    let t = session_for(&d, "ki401deny", false).await;
    let uid = Uuid::new_v4();
    let tid = Uuid::new_v4();
    let calls: [(&str, String, Option<serde_json::Value>); 7] = [
        (
            "PATCH",
            format!("/users/{uid}"),
            Some(serde_json::json!({ "name": "Denied" })),
        ),
        (
            "POST",
            format!("/users/{uid}/password"),
            Some(serde_json::json!({ "password": "PW-DENIED-401" })),
        ),
        (
            "POST",
            "/tags".to_string(),
            Some(serde_json::json!({ "key": "denied401", "name": "Denied" })),
        ),
        (
            "PATCH",
            format!("/tags/{tid}"),
            Some(serde_json::json!({ "name": "Denied" })),
        ),
        ("DELETE", format!("/tags/{tid}"), None),
        (
            "PUT",
            format!("/tags/{tid}/access-policy"),
            Some(serde_json::json!({ "required_roles": ["data_steward"] })),
        ),
        ("DELETE", format!("/tags/{tid}/access-policy"), None),
    ];
    for (method, uri, body) in calls {
        let (s, j) = call(&d, method, &uri, &t, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri}: {j}");
    }
    assert!(mutations(drain(&d).await).is_empty());
}

#[tokio::test]
async fn signing_key_rotation_is_admin_only_and_audited() {
    let Some(denied) = setup_with(std::sync::Arc::new(DenyAllPdp)).await else {
        return;
    };
    let t = session_for(&denied, "sk-denied", false).await;
    drain(&denied).await;
    let (s, _) = call(&denied, "GET", "/signing-keys", &t, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let body = Some(serde_json::json!({}));
    let (s, _) = call(&denied, "POST", "/signing-keys/rotate", &t, body).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(mutations(drain(&denied).await).is_empty());

    let Some(f) = setup().await else { return };
    let t = session_for(&f, "sk", true).await;
    let (s, j) = call(&f, "GET", "/signing-keys", &t, None).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert_eq!(j["keys"].as_array().unwrap().len(), 1);
    assert_eq!(j["keys"][0]["state"], "signing");
    drain(&f).await;

    let body = Some(serde_json::json!({}));
    let (s, j) = call(&f, "POST", "/signing-keys/rotate", &t, body.clone()).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert_eq!(j["keys"][0]["state"], "pending");
    assert_eq!(j["keys"][1]["state"], "signing");
    assert!(
        !j.to_string().contains("PRIVATE") && j["keys"][0].get("private_pem").is_none(),
        "{j}"
    );
    let (a, rt, rid, detail) = only(drain(&f).await, "signing_key:rotate");
    assert_eq!(
        (a.as_str(), rt.as_str()),
        ("signing_key:rotate", "signing_key")
    );
    assert_eq!(rid.as_deref(), j["keys"][0]["kid"].as_str());
    assert_eq!(detail["immediate"], false);

    let (s, j) = call(&f, "POST", "/signing-keys/rotate", &t, body).await;
    assert_eq!(s, StatusCode::CONFLICT, "{j}");
    assert!(mutations(drain(&f).await).is_empty());

    let body = Some(serde_json::json!({ "immediate": true }));
    let (s, j) = call(&f, "POST", "/signing-keys/rotate", &t, body).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert_eq!(j["keys"][0]["state"], "signing");
    assert_eq!(j["keys"][1]["state"], "retired");
    let (_, _, _, detail) = only(drain(&f).await, "signing_key:rotate");
    assert_eq!(detail["immediate"], true);
}

/// A signing key sealed with a master key this server does not have.
async fn key_under_another_master_key(f: &Fixture) {
    use egret_machine_idp::SigningKeyStore as _;
    let crypto = egret_secrets::Crypto::new(b"another-master-key-of-32-bytes!!").expect("crypto");
    let secrets = egret_secrets::SecretStore::new(f.db.clone(), Some(crypto));
    egret_machine_idp::PgSigningKeyStore::new(f.db.clone(), secrets)
        .active()
        .await
        .expect("first key");
}

#[tokio::test]
async fn signing_keys_are_listed_and_replaced_after_the_master_key_changed() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "sk-lost", true).await;
    key_under_another_master_key(&f).await;
    drain(&f).await;

    let (s, j) = call(&f, "GET", "/signing-keys", &t, None).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let body = Some(serde_json::json!({ "immediate": true }));
    let (s, j) = call(&f, "POST", "/signing-keys/rotate", &t, body).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert_eq!(j["keys"][0]["state"], "signing");
    assert_eq!(j["keys"][1]["state"], "retired");
    only(drain(&f).await, "signing_key:rotate");
}

#[tokio::test]
async fn a_rotation_is_audited_when_a_later_step_fails() {
    let Some(f) = setup().await else { return };
    let t = session_for(&f, "sk-late", true).await;
    let (s, j) = call(&f, "GET", "/signing-keys", &t, None).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    // Refuse the clean-up of retired keys, which runs after the rotation commits.
    for sql in [
        "CREATE FUNCTION catalog.test_refuse() RETURNS trigger LANGUAGE plpgsql \
         AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
        "CREATE TRIGGER test_refuse BEFORE UPDATE OF private_pem ON catalog.oidc_signing_keys \
         FOR EACH ROW EXECUTE FUNCTION catalog.test_refuse()",
    ] {
        sqlx::query(sql).execute(&f.db.pool).await.expect("trigger");
    }
    drain(&f).await;

    let body = Some(serde_json::json!({ "immediate": true }));
    let (s, j) = call(&f, "POST", "/signing-keys/rotate", &t, body).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let (_, _, rid, _) = only(drain(&f).await, "signing_key:rotate");
    assert_eq!(rid.as_deref(), j["keys"][0]["kid"].as_str());
}
