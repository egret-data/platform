//! `/api/ws/{workspace}/dbt…` from the caller's side while every handler is a 501 stub:
//! real database, REAL Cedar PDP, real `WsContext` (sessions, membership, feature switch) and
//! the production CSRF layer. What is proved here is the contract that outlives the stubs:
//! who may call a route (`dbt:read` / `dbt:develop` / `dbt:manage`), that the `dbt` feature is
//! off by default, and that the router and the OpenAPI document declare the same routes.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_core::{UserId, WorkspaceId};
use egret_dbt::{dbt_router, DbtState};
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

struct User {
    token: String,
}

struct Fixture {
    db: Db,
    router: axum::Router,
    owner: UserId,
    ws: WorkspaceId,
    slug: String,
}

fn sessions(db: &Db) -> SessionService {
    SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    )
}

impl Fixture {
    async fn new() -> Self {
        let url = egret_test_db::url()
            .await
            .expect("test database (DATABASE_URL)");
        let db = Db::connect(&url, 5).await.expect("connect");
        let tag = Uuid::new_v4().simple().to_string();
        let owner = UserRepo::new(db.clone())
            .insert_local(&format!("dbt-owner-{tag}@egret.test"), "Owner", "x")
            .await
            .expect("owner");
        let slug = format!("dbt{tag}");
        let ws = WorkspaceRepo::new(db.clone())
            .create(&slug, "dbt", owner)
            .await
            .expect("ws")
            .id;
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let st = DbtState {
            sessions: sessions(&db),
            workspaces: WorkspaceRepo::new(db.clone()),
            authz: Authorizer::new(db.clone()),
            pdp,
        };
        // Mounted as production mounts it: under `/api`, behind the CSRF layer.
        let router = axum::Router::new()
            .nest("/api", dbt_router())
            .layer(axum::middleware::from_fn(egret_auth::csrf::csrf_layer))
            .with_state(st);
        Self {
            db,
            router,
            owner,
            ws,
            slug,
        }
    }

    async fn member(&self, role: &str) -> User {
        let id = UserRepo::new(self.db.clone())
            .insert_local(
                &format!("dbt-u-{}@egret.test", Uuid::new_v4().simple()),
                "U",
                "x",
            )
            .await
            .expect("user");
        let token = sessions(&self.db)
            .create(id, "test", "127.0.0.1")
            .await
            .expect("session")
            .token;
        MemberRepo::new(self.db.clone())
            .add(self.ws, "user", id.0, role, self.owner)
            .await
            .expect("member");
        User { token }
    }

    async fn set_feature(&self, enabled: bool) {
        sqlx::query(
            "INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1, 'dbt', $2) \
             ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = EXCLUDED.enabled",
        )
        .bind(self.ws.0)
        .bind(enabled)
        .execute(&self.db.pool)
        .await
        .expect("set feature");
    }

    async fn send(
        &self,
        method: &str,
        rest: &str,
        who: Option<&User>,
        csrf: bool,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(format!("/api/ws/{}/dbt{rest}", self.slug));
        if let Some(u) = who {
            b = if csrf {
                b.header(
                    "Cookie",
                    format!("egret_session={}; egret_csrf=c1", u.token),
                )
                .header("x-egret-csrf", "c1")
            } else {
                b.header("Cookie", format!("egret_session={}", u.token))
            };
        }
        let req = b
            .header("Content-Type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

#[tokio::test]
async fn feature_is_off_by_default_even_for_an_admin() {
    let fx = Fixture::new().await;
    let admin = fx.member("ws_admin").await;
    let (status, body) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "feature_disabled");
}

#[tokio::test]
async fn explicitly_disabling_the_feature_blocks_every_route() {
    let fx = Fixture::new().await;
    let admin = fx.member("ws_admin").await;
    fx.set_feature(true).await;
    fx.set_feature(false).await;
    let id = Uuid::new_v4();
    for (m, rest) in [
        ("GET", "/projects".to_string()),
        ("POST", "/projects".to_string()),
        ("POST", format!("/projects/{id}/session")),
        ("GET", format!("/projects/{id}/session/files")),
    ] {
        let (status, body) = fx.send(m, &rest, Some(&admin), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{m} {rest}: {body}");
        assert_eq!(body["code"], "feature_disabled");
    }
}

#[tokio::test]
async fn anonymous_is_401() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let (status, _) = fx.send("GET", "/projects", None, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_dbt_read_the_project_list_is_403() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    // `ws_viewer` is seeded none of the `dbt:*` permissions (migration 0249).
    let viewer = fx.member("ws_viewer").await;
    let (status, body) = fx.send("GET", "/projects", Some(&viewer), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_ne!(
        body["code"], "feature_disabled",
        "refused for the permission, not the module"
    );
}

#[tokio::test]
async fn permissions_split_read_develop_manage() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let editor = fx.member("ws_editor").await;
    let admin = fx.member("ws_admin").await;
    let id = Uuid::new_v4();

    // Editor: dbt:read and dbt:develop pass authorisation (then the stub's 501) ...
    let (s, b) = fx.send("GET", "/projects", Some(&editor), false).await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED, "{b}");
    assert_eq!(b["code"], "not_implemented");
    let (s, b) = fx
        .send(
            "POST",
            &format!("/projects/{id}/session"),
            Some(&editor),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_IMPLEMENTED, "{b}");
    // ... but dbt:manage (project writes, test-connection) is admin only.
    for (m, rest) in [
        ("POST", "/projects".to_string()),
        ("PATCH", format!("/projects/{id}")),
        ("DELETE", format!("/projects/{id}")),
        ("POST", format!("/projects/{id}/test-connection")),
    ] {
        let (s, b) = fx.send(m, &rest, Some(&editor), true).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "editor {m} {rest}: {b}");
        let (s, b) = fx.send(m, &rest, Some(&admin), true).await;
        assert_eq!(s, StatusCode::NOT_IMPLEMENTED, "admin {m} {rest}: {b}");
    }
}

#[tokio::test]
async fn mutating_routes_require_the_csrf_header() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let (status, _) = fx.send("POST", "/projects", Some(&admin), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// The router and the OpenAPI fragment declare the same routes: every documented operation
/// is mounted (answers 501 for an admin, never 404/405), so a route cannot be added to one
/// and forgotten in the other.
#[tokio::test]
async fn every_documented_operation_is_mounted() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let mut checked = 0;
    for (path, item) in doc["paths"].as_object().unwrap() {
        let rest = path
            .strip_prefix("/api/ws/{workspace}/dbt")
            .unwrap_or_else(|| panic!("{path} is not under /dbt"));
        let rest = rest
            .replace("{id}", &Uuid::new_v4().to_string())
            .replace("{invocation_id}", &Uuid::new_v4().to_string());
        for method in item.as_object().unwrap().keys() {
            let (status, body) = fx
                .send(&method.to_uppercase(), &rest, Some(&admin), true)
                .await;
            assert_eq!(
                status,
                StatusCode::NOT_IMPLEMENTED,
                "{method} {path}: {body}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 35, "the contract declares 35 operations");
}
