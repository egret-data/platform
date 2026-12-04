#![allow(dead_code)]
//! Shared fixture: real database, REAL Cedar PDP, real `WsContext`, production CSRF layer.
//!
//! (original authz header follows)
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

/// DNS stand-in: every known name resolves to loopback (so a probe of an operator-allowed name
/// reaches nothing real); the policy decides which of them may be dialled.
pub struct FakeResolver;

#[async_trait::async_trait]
impl egret_egress::Resolver for FakeResolver {
    async fn resolve(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Vec<std::net::SocketAddr>, std::io::Error> {
        let ip: std::net::IpAddr = match host {
            "git.example.test" | "other.example.test" => [127, 0, 0, 1].into(),
            "internal.example.test" => [10, 0, 0, 5].into(),
            _ => return Err(std::io::Error::other("no such host")),
        };
        Ok(vec![std::net::SocketAddr::new(ip, port)])
    }
}

/// Test-only roles: `dbt_manager_only` has `dbt:manage` but not `secret:read`;
/// `dbt_secret_manager` has both.
async fn seed_roles(db: &Db) {
    for (name, perms) in [
        ("dbt_manager_only", &["dbt:read", "dbt:manage"][..]),
        (
            "dbt_secret_manager",
            &["dbt:read", "dbt:manage", "secret:read"][..],
        ),
    ] {
        sqlx::query(
            "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 'dbt test role') \
             ON CONFLICT DO NOTHING",
        )
        .bind(name)
        .execute(&db.pool)
        .await
        .expect("role");
        for p in perms {
            sqlx::query(
                "INSERT INTO role_permissions (role_id, permission) \
                 SELECT id, $2 FROM roles WHERE scope = 'workspace' AND name = $1 \
                 ON CONFLICT DO NOTHING",
            )
            .bind(name)
            .bind(*p)
            .execute(&db.pool)
            .await
            .expect("role perm");
        }
    }
}

pub struct User {
    pub token: String,
}

pub struct Fixture {
    pub db: Db,
    pub router: axum::Router,
    pub owner: UserId,
    pub ws: WorkspaceId,
    pub slug: String,
    pub audit: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>>,
    pub secrets: egret_secrets::WorkspaceSecretStore,
}

pub fn sessions(db: &Db) -> SessionService {
    SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    )
}

impl Fixture {
    pub async fn new() -> Self {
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
        seed_roles(&db).await;
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let (audit_tx, audit_rx) = egret_audit::AuditSink::new(256);
        let vault = egret_secrets::SecretStore::new(
            db.clone(),
            Some(egret_secrets::Crypto::new(&[7u8; 32]).expect("test key")),
        );
        let secrets = egret_secrets::WorkspaceSecretStore::new(db.clone(), vault);
        let st = DbtState {
            sessions: sessions(&db),
            workspaces: WorkspaceRepo::new(db.clone()),
            authz: Authorizer::new(db.clone()),
            pdp,
            projects: egret_dbt::ProjectRepo::new(db.clone()),
            secrets: secrets.clone(),
            audit: audit_tx,
            egress_policy: egret_egress::SsrfPolicy {
                allow_hosts: vec!["git.example.test".into(), "other.example.test".into()],
            },
            resolver: Arc::new(FakeResolver),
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
            audit: tokio::sync::Mutex::new(audit_rx),
            secrets,
        }
    }

    pub async fn member(&self, role: &str) -> User {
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

    pub async fn set_feature(&self, enabled: bool) {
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

    pub async fn send(
        &self,
        method: &str,
        rest: &str,
        who: Option<&User>,
        csrf: bool,
    ) -> (StatusCode, Value) {
        self.send_json(method, rest, who, csrf, "{}").await
    }

    pub async fn send_json(
        &self,
        method: &str,
        rest: &str,
        who: Option<&User>,
        csrf: bool,
        body: &str,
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
            .body(Body::from(body.to_string()))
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

impl Fixture {
    /// Audit events emitted since the last call (non-blocking).
    pub async fn drain_audit(&self) -> Vec<egret_audit::AuditEvent> {
        let mut rx = self.audit.lock().await;
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }
}
