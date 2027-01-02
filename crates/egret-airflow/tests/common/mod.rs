//! A workspace, signed-in people and the router: real database, real Cedar PDP, real sessions
//! and the production CSRF layer.
#![allow(dead_code)]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_airflow::{control_router, workspace_router, AirflowState, AirflowStore};
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_config::AirflowConfig;
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone)]
pub struct Fixture {
    pub db: Db,
    pub router: axum::Router,
    pub config: AirflowConfig,
    pub slug: String,
    /// A workspace nobody of this fixture belongs to.
    pub foreign: String,
    pub ws: egret_core::WorkspaceId,
    pub owner: egret_core::UserId,
    pub audit: egret_audit::AuditSink,
    pub events: Arc<std::sync::Mutex<tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>>>,
}

pub fn sessions(db: &Db) -> SessionService {
    SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    )
}

pub fn tag() -> String {
    Uuid::new_v4().simple().to_string()
}

/// A role of `scope` holding exactly `perms`.
pub async fn role(db: &Db, scope: &str, perms: &[&str]) -> String {
    let name = format!("air_{}", tag());
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ($1, $2, 'airflow test role') \
         RETURNING id",
    )
    .bind(scope)
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .expect("role");
    for p in perms {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(id)
            .bind(p)
            .execute(&db.pool)
            .await
            .expect("permission");
    }
    name
}

impl Fixture {
    pub async fn new() -> Self {
        Self::with(AirflowConfig::default()).await
    }

    pub async fn with(config: AirflowConfig) -> Self {
        let url = egret_test_db::url()
            .await
            .expect("test database (DATABASE_URL)");
        Self::on(&url, config).await
    }

    pub async fn on(url: &str, config: AirflowConfig) -> Self {
        let db = Db::connect(url, 5).await.expect("connect");
        let owner = UserRepo::new(db.clone())
            .insert_local(&format!("air-{}@egret.test", tag()), "Owner", "x")
            .await
            .expect("owner");
        let repo = WorkspaceRepo::new(db.clone());
        let slug = format!("air{}", tag());
        let ws = repo.create(&slug, "air", owner).await.expect("ws").id;
        let foreign = format!("air{}", tag());
        repo.create(&foreign, "other", owner).await.expect("ws");
        let (audit, events) = egret_audit::AuditSink::new(1000);
        let router = Self::router_for(&db, &config, audit.clone()).await;
        let f = Self {
            audit,
            events: Arc::new(std::sync::Mutex::new(events)),
            db,
            router,
            config,
            slug,
            foreign,
            ws,
            owner,
        };
        f.dbt(true).await;
        f
    }

    /// The same fixture with a router that knows the roles made since.
    pub async fn rebuilt(mut self) -> Self {
        self.router = Self::router_for(&self.db, &self.config, self.audit.clone()).await;
        self
    }

    /// The PDP is built after the roles a test needs, so that it knows them.
    async fn router_for(
        db: &Db,
        config: &AirflowConfig,
        audit: egret_audit::AuditSink,
    ) -> axum::Router {
        let pdp = egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp");
        let state = AirflowState {
            sessions: sessions(db),
            workspaces: WorkspaceRepo::new(db.clone()),
            authz: Authorizer::new(db.clone()),
            pdp: Arc::new(pdp),
            store: AirflowStore::new(db.clone()),
            config: Arc::new(config.clone()),
            audit,
        };
        axum::Router::new()
            .nest("/api/control-plane", control_router())
            .nest("/api", workspace_router())
            .layer(axum::middleware::from_fn(egret_auth::csrf::csrf_layer))
            .with_state(state)
    }

    pub async fn dbt(&self, on: bool) {
        sqlx::query(
            "INSERT INTO workspace_features (workspace_id, feature, enabled) \
             VALUES ($1, 'dbt', $2) ON CONFLICT (workspace_id, feature) \
             DO UPDATE SET enabled = EXCLUDED.enabled",
        )
        .bind(self.ws.0)
        .bind(on)
        .execute(&self.db.pool)
        .await
        .expect("feature");
    }

    /// A signed-in member of the workspace with `ws_role`; returns the session token.
    pub async fn member(&self, ws_role: &str) -> (Uuid, String) {
        let id = UserRepo::new(self.db.clone())
            .insert_local(&format!("air-u-{}@egret.test", tag()), "U", "x")
            .await
            .expect("user");
        MemberRepo::new(self.db.clone())
            .add(self.ws, "user", id.0, ws_role, self.owner)
            .await
            .expect("member");
        let token = sessions(&self.db)
            .create(id, "test", "127.0.0.1")
            .await
            .expect("session")
            .token;
        (id.0, token)
    }

    /// A user with a platform role (`platform_admin`, or one made by [`role`]).
    pub async fn platform_user(&self, platform_role: &str) -> String {
        let (id, token) = self.member("ws_admin").await;
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, \
             scope_id) SELECT 'user', $1, id, 'platform', NULL FROM roles \
             WHERE scope = 'platform' AND name = $2",
        )
        .bind(id)
        .bind(platform_role)
        .execute(&self.db.pool)
        .await
        .expect("platform grant");
        token
    }

    /// The audit events since the last call: action, workspace, resource id and detail.
    pub fn audited(&self) -> Vec<(String, Option<Uuid>, Option<String>, Value)> {
        let mut events = self.events.lock().expect("events");
        std::iter::from_fn(|| events.try_recv().ok())
            .map(|e| match e {
                egret_audit::AuditEvent::Mutation {
                    action,
                    workspace_id,
                    resource_id,
                    detail,
                    ..
                } => (action, workspace_id, resource_id, detail),
                _ => panic!("not a mutation"),
            })
            .collect()
    }

    pub async fn call(&self, token: Option<&str>, method: &str, uri: &str) -> (StatusCode, Value) {
        self.send(token, method, uri, json!({})).await
    }

    pub async fn send(
        &self,
        token: Option<&str>,
        method: &str,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let session = token.map_or(String::new(), |t| format!("egret_session={t}; "));
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("Cookie", format!("{session}egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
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

// ── rows the reconciler and the writes of later tasks will make ─────────────

/// A row of `airflow.instances`.
pub struct Row {
    pub name: String,
    pub namespace: String,
    pub tier: &'static str,
    pub phase: &'static str,
    pub reason: Option<&'static str>,
}

impl Default for Row {
    fn default() -> Self {
        Self {
            name: format!("a{}", tag()),
            namespace: format!("ns{}", tag()),
            tier: "production",
            phase: "waiting",
            reason: None,
        }
    }
}

impl Fixture {
    pub async fn exec(&self, sql: &'static str, id: Uuid) {
        sqlx::query(sql)
            .bind(id)
            .execute(&self.db.pool)
            .await
            .expect(sql);
    }

    pub async fn instance(&self, ws: Uuid, row: Row) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
             phase, reason, max_task_pods) VALUES ($1, $2, $3, 'air', $4, $5, $6, 5) RETURNING id",
        )
        .bind(row.name)
        .bind(row.namespace)
        .bind(ws)
        .bind(row.tier)
        .bind(row.phase)
        .bind(row.reason)
        .fetch_one(&self.db.pool)
        .await
        .expect("instance")
    }

    /// A dbt project of `ws` with one environment of `kind`.
    pub async fn environment(&self, ws: Uuid, kind: &str) -> (Uuid, Uuid) {
        let database: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
             VALUES ($1, 'trino', 'localhost', 8080, $2) RETURNING id",
        )
        .bind(format!("e{}", tag()))
        .bind(ws)
        .fetch_one(&self.db.pool)
        .await
        .expect("engine");
        let project: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, \
             dev_catalog) VALUES ($1, $2, 'https://git.example.test/a.git', $3, 'c') RETURNING id",
        )
        .bind(ws)
        .bind(format!("p{}", tag()))
        .bind(database)
        .fetch_one(&self.db.pool)
        .await
        .expect("project");
        let env: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
             target_schema, dbt_version, run_as_principal) \
             VALUES ($1, $2, $3, 'c', 's', '1.10', 'svc') RETURNING id",
        )
        .bind(project)
        .bind(format!("env{}", tag()))
        .bind(kind)
        .fetch_one(&self.db.pool)
        .await
        .expect("environment");
        (project, env)
    }

    pub async fn map(&self, env: Uuid, instance: Uuid, project: Uuid) {
        sqlx::query(
            "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
             VALUES ($1, $2, $3)",
        )
        .bind(env)
        .bind(instance)
        .bind(project)
        .execute(&self.db.pool)
        .await
        .expect("mapping");
    }

    pub async fn get(&self, token: &str, uri: &str) -> Value {
        let (status, body) = self.call(Some(token), "GET", uri).await;
        assert_eq!(status, StatusCode::OK, "{uri} {body}");
        body
    }
}

/// Another active workspace.
pub async fn workspace(f: &Fixture) -> Uuid {
    WorkspaceRepo::new(f.db.clone())
        .create(&format!("air{}", tag()), "more", f.owner)
        .await
        .expect("ws")
        .id
        .0
}

/// Waits until `n` statements of this database wait for a lock.
async fn waiting_for_a_lock(db: &Db, n: i64) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&db.pool)
        .await
        .expect("activity");
        if waiting >= n {
            return;
        }
        assert!(std::time::Instant::now() < until, "{waiting} of {n} wait");
        tokio::task::yield_now().await;
    }
}

/// Runs two requests that both need the instance's row, so that `first` is ahead: the row is
/// held until both wait for it. Only on a database of the test's own.
pub async fn in_turn<A, B>(
    f: &Fixture,
    instance: Uuid,
    first: A,
    second: B,
) -> (A::Output, B::Output)
where
    A: std::future::Future,
    B: std::future::Future,
{
    let mut hold = f.db.pool.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM airflow.instances WHERE id = $1 FOR UPDATE")
        .bind(instance)
        .execute(&mut *hold)
        .await
        .expect("hold");
    let db = f.db.clone();
    let release = async move {
        waiting_for_a_lock(&db, 2).await;
        hold.commit().await.expect("release");
    };
    let second = async {
        waiting_for_a_lock(&f.db, 1).await;
        second.await
    };
    let (a, b, ()) = tokio::join!(first, second, release);
    (a, b)
}
