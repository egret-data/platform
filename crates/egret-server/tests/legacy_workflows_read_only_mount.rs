//! #1236: `build_router` wraps the legacy workflow management group with the
//! read-only guard, and the allowed writes still reach their handlers.
//!
//! `egret-workflow`'s own tests mount the guard themselves (their sibling test
//! binaries deliberately drive the engine's router without it). Only the
//! composed router can prove that the SHIPPED `/api` mount actually carries
//! the layer. The allowed-write test goes further: it uses a real Postgres, a
//! real workspace and a real session, and asserts the handler's own answer
//! (404 `not found` for an unknown id), not merely "not 403".

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_core::authz::{Decision, Pdp, Resource, Subject};
use egret_core::UserId;
use egret_metastore::Db;
use egret_server::{build_router, AppState};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

/// Every permission check succeeds: these tests are about mounting and the
/// guard, not about the Cedar policy. The workspace still has a real role so
/// `WsContext` resolves a member.
struct AllowPdp;

#[async_trait::async_trait]
impl Pdp for AllowPdp {
    async fn authorize(
        &self,
        _s: &Subject,
        _a: &str,
        _r: &Resource,
    ) -> egret_core::Result<Decision> {
        Ok(Decision {
            allow: true,
            reasons: vec![],
        })
    }
}

struct UnreachableRefs;

#[async_trait::async_trait]
impl egret_workflow::WorkflowRefPort for UnreachableRefs {
    async fn workspace_of(
        &self,
        _kind: egret_workflow::RefKind,
        _name_or_id: &str,
    ) -> Result<Option<(Uuid, Uuid)>, egret_core::Error> {
        unreachable!("this test never publishes a flow that names a reference")
    }
}

struct Fixture {
    ws: Uuid,
    token: String,
    app: axum::Router,
}

/// A real workspace, user, role and session, with the composed router.
async fn fixture() -> Option<Fixture> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 10).await.expect("connect");
    db.migrate().await.expect("migrate");

    let user = UserId(
        sqlx::query_scalar(
            "INSERT INTO users (email, name, provider, status, password_hash) \
             VALUES ($1, 't', 'local', 'active', 'x') RETURNING id",
        )
        .bind(format!("legacy_ro_{}@t.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("seed user"),
    );
    let ws = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 't', $3)")
        .bind(ws)
        .bind(ws.to_string())
        .bind(user.0)
        .execute(&db.pool)
        .await
        .expect("seed workspace");
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) \
         VALUES ('workspace', $1, 'test') RETURNING id",
    )
    .bind(format!("legacy_ro_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("insert role");
    for permission in ["workflow:read", "workflow:manage"] {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(permission)
            .execute(&db.pool)
            .await
            .expect("grant permission");
    }
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         VALUES ('user', $1, $2, 'workspace', $3)",
    )
    .bind(user.0)
    .bind(role)
    .bind(ws)
    .execute(&db.pool)
    .await
    .expect("grant role");

    let sessions = egret_auth::session::SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let token = sessions
        .create(user, "test", "127.0.0.1")
        .await
        .expect("create session")
        .token;
    let state = egret_workflow::WorkflowState {
        db: db.clone(),
        repo: egret_workflow::FlowRepo::new(db.clone()),
        executions: egret_workflow::ExecutionRepo::new(db.clone()),
        logs: egret_workflow::logs::LogRepo::new(db.pool.clone()),
        refs: Arc::new(UnreachableRefs),
        sessions,
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp: Arc::new(AllowPdp),
        audit: egret_audit::AuditSink::new(16).0,
        scripts: Default::default(),
        upload_idle_timeout: egret_workflow::routes::UPLOAD_IDLE_TIMEOUT,
        upload_total_timeout: egret_workflow::routes::UPLOAD_TOTAL_TIMEOUT,
        export_total_timeout: egret_workflow::routes::EXPORT_TOTAL_TIMEOUT,
        trigger_flags: Default::default(),
        follow_poll_interval: egret_workflow::http::follow::FOLLOW_POLL_INTERVAL,
        webhook_wait_poll_interval: egret_workflow::webhook_routes::WEBHOOK_WAIT_POLL_INTERVAL,
        webhook_wait_cap: egret_workflow::webhook_routes::WEBHOOK_WAIT_CAP,
    };
    Some(Fixture {
        ws,
        token,
        app: build_router(AppState::without_db().with_workflow(state)),
    })
}

fn write_request(method: &str, uri: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json")
        // The CSRF layer is outside the guard in `build_router`; a real
        // browser sends this pair, and a test without it would only prove
        // the CSRF layer rejects the request first.
        .header("Cookie", format!("egret_session={token}; egret_csrf=test"))
        .header("X-Egret-CSRF", "test")
        .body(Body::from("{}"))
        .unwrap()
}

async fn text(res: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn a_blocked_legacy_write_is_refused_with_the_read_only_code() {
    let Some(f) = fixture().await else { return };
    let res = f
        .app
        .clone()
        .oneshot(write_request(
            "POST",
            &format!("/api/ws/{}/workflows/flows", f.ws),
            &f.token,
        ))
        .await
        .unwrap();
    let status = res.status();
    let body = text(res).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body.contains("legacy_workflows_read_only"),
        "the composed router did not carry the read-only guard: {body}"
    );
}

#[tokio::test]
async fn an_allowed_legacy_write_reaches_its_handler() {
    let Some(f) = fixture().await else { return };
    let missing = Uuid::new_v4();
    for (method, path) in [
        (
            "POST",
            format!("/api/ws/{}/workflows/executions/{missing}/kill", f.ws),
        ),
        (
            "POST",
            format!("/api/ws/{}/workflows/executions/{missing}/unqueue", f.ws),
        ),
        (
            "PUT",
            format!(
                "/api/ws/{}/workflows/flows/{missing}/triggers/t1/disabled",
                f.ws
            ),
        ),
    ] {
        let res = f
            .app
            .clone()
            .oneshot(write_request(method, &path, &f.token))
            .await
            .unwrap();
        let status = res.status();
        let body = text(res).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{method} {path} did not reach the handler: {body}"
        );
        assert!(
            body.contains("not found"),
            "{method} {path} answered without the handler's not-found body: {body}"
        );
    }
}

/// A `WorkflowState` against a lazy, unreachable pool: enough to build the
/// composed router and reach the read-only guard, which refuses before any
/// route handler touches the database.
fn lazy_workflow_state() -> egret_workflow::WorkflowState {
    let db = Db::connect_lazy("postgres://nobody:nobody@localhost:5432/egret_read_only_mount_none")
        .expect("lazy db");
    egret_workflow::WorkflowState {
        db: db.clone(),
        repo: egret_workflow::FlowRepo::new(db.clone()),
        executions: egret_workflow::ExecutionRepo::new(db.clone()),
        logs: egret_workflow::logs::LogRepo::new(db.pool.clone()),
        refs: Arc::new(UnreachableRefs),
        sessions: egret_auth::session::SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp: Arc::new(AllowPdp),
        audit: egret_audit::AuditSink::new(16).0,
        scripts: Default::default(),
        upload_idle_timeout: egret_workflow::routes::UPLOAD_IDLE_TIMEOUT,
        upload_total_timeout: egret_workflow::routes::UPLOAD_TOTAL_TIMEOUT,
        export_total_timeout: egret_workflow::routes::EXPORT_TOTAL_TIMEOUT,
        trigger_flags: Default::default(),
        follow_poll_interval: egret_workflow::http::follow::FOLLOW_POLL_INTERVAL,
        webhook_wait_poll_interval: egret_workflow::webhook_routes::WEBHOOK_WAIT_POLL_INTERVAL,
        webhook_wait_cap: egret_workflow::webhook_routes::WEBHOOK_WAIT_CAP,
    }
}

/// #1240: the shipped `build_router` mount carries the read-only guard on
/// every refused write family. Runs with no database: if the guard were
/// unmounted, the request would reach the handler (and not answer the read-only
/// 403), so the test fails without needing Postgres.
#[tokio::test]
async fn the_shipped_mount_refuses_blocked_legacy_writes_without_a_database() {
    let app = build_router(AppState::without_db().with_workflow(lazy_workflow_state()));
    for (method, path) in [
        ("POST", "/api/ws/ws/workflows/flows"),
        ("PUT", "/api/ws/ws/workflows/flows/f1"),
        ("DELETE", "/api/ws/ws/workflows/flows/f1"),
        ("DELETE", "/api/ws/ws/workflows/flows/f1/permanent"),
        ("POST", "/api/ws/ws/workflows/flows/f1/publish"),
        ("POST", "/api/ws/ws/workflows/flows/f1/executions"),
        ("POST", "/api/ws/ws/workflows/flows/f1/triggers/t1/backfill"),
        ("POST", "/api/ws/ws/workflows/executions/e1/pause"),
        ("POST", "/api/ws/ws/workflows/executions/e1/force-run"),
        (
            "POST",
            "/api/ws/ws/workflows/executions/change-status/by-ids",
        ),
        ("DELETE", "/api/ws/ws/workflows/executions/by-ids"),
        ("POST", "/api/ws/ws/workflows/namespaces/ns/files"),
        ("PUT", "/api/ws/ws/workflows/namespaces/ns/files"),
        ("DELETE", "/api/ws/ws/workflows/namespaces/ns/files"),
        ("PUT", "/api/ws/ws/workflows/namespaces/ns/kv/inheritance"),
        ("DELETE", "/api/ws/ws/workflows/namespaces/ns/kv/key"),
    ] {
        let res = app
            .clone()
            .oneshot(write_request(method, path, "no-session"))
            .await
            .unwrap();
        let status = res.status();
        let body = text(res).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
        assert!(
            body.contains("legacy_workflows_read_only"),
            "the shipped /api mount did not carry the read-only guard: {method} {path}: {body}"
        );
    }
}
