//! Who may call the routes, and what they answer while no instance can be created yet.
//! Real database, real Cedar PDP, real sessions and the production CSRF layer.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_airflow::{control_router, workspace_router, AirflowState};
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use egret_workspace::rbac::Authorizer;
use egret_workspace::workspaces::WorkspaceRepo;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const ID: &str = "00000000-0000-0000-0000-000000000001";

struct Fixture {
    db: Db,
    router: axum::Router,
    slug: String,
    /// A workspace nobody of this fixture belongs to.
    foreign: String,
    ws: egret_core::WorkspaceId,
    owner: egret_core::UserId,
}

fn sessions(db: &Db) -> SessionService {
    SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    )
}

fn tag() -> String {
    Uuid::new_v4().simple().to_string()
}

/// A role of `scope` holding exactly `perms`.
async fn role(db: &Db, scope: &str, perms: &[&str]) -> String {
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
    async fn new() -> Self {
        let url = egret_test_db::url()
            .await
            .expect("test database (DATABASE_URL)");
        let db = Db::connect(&url, 5).await.expect("connect");
        let owner = UserRepo::new(db.clone())
            .insert_local(&format!("air-{}@egret.test", tag()), "Owner", "x")
            .await
            .expect("owner");
        let repo = WorkspaceRepo::new(db.clone());
        let slug = format!("air{}", tag());
        let ws = repo.create(&slug, "air", owner).await.expect("ws").id;
        let foreign = format!("air{}", tag());
        repo.create(&foreign, "other", owner).await.expect("ws");
        let router = Self::router_for(&db).await;
        let f = Self {
            db,
            router,
            slug,
            foreign,
            ws,
            owner,
        };
        f.dbt(true).await;
        f
    }

    /// The PDP is built after the roles a test needs, so that it knows them.
    async fn router_for(db: &Db) -> axum::Router {
        let pdp = egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp");
        let state = AirflowState {
            sessions: sessions(db),
            workspaces: WorkspaceRepo::new(db.clone()),
            authz: Authorizer::new(db.clone()),
            pdp: Arc::new(pdp),
        };
        axum::Router::new()
            .nest("/api/control-plane", control_router())
            .nest("/api", workspace_router())
            .layer(axum::middleware::from_fn(egret_auth::csrf::csrf_layer))
            .with_state(state)
    }

    async fn dbt(&self, on: bool) {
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
    async fn member(&self, ws_role: &str) -> (Uuid, String) {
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
    async fn platform_user(&self, platform_role: &str) -> String {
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

    async fn call(&self, token: Option<&str>, method: &str, uri: &str) -> (StatusCode, Value) {
        let session = token.map_or(String::new(), |t| format!("egret_session={t}; "));
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("Cookie", format!("{session}egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
            .header("Content-Type", "application/json")
            .body(Body::from(json!({}).to_string()))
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

fn reads() -> [String; 3] {
    let cp = "/api/control-plane/airflow";
    [
        format!("{cp}/instances"),
        format!("{cp}/options"),
        format!("{cp}/instances/{ID}"),
    ]
}

/// Every control-plane write, with the permission it needs.
fn writes() -> Vec<(&'static str, String, &'static str)> {
    let cp = "/api/control-plane/airflow";
    let mut v = vec![
        ("POST", format!("{cp}/instances"), "airflow:manage"),
        ("POST", format!("{cp}/keys/rotate"), "airflow:manage"),
        ("DELETE", format!("{cp}/instances/{ID}"), "airflow:delete"),
    ];
    for a in ["stop", "start", "check"] {
        v.push(("POST", format!("{cp}/instances/{ID}/{a}"), "airflow:manage"));
    }
    v
}

fn ws_routes(slug: &str) -> [(&'static str, String); 2] {
    [
        ("GET", format!("/api/ws/{slug}/airflow")),
        ("PUT", format!("/api/ws/{slug}/airflow/environments/{ID}")),
    ]
}

#[tokio::test]
async fn not_signed_in_is_401_on_every_route() {
    let f = Fixture::new().await;
    let mut all: Vec<(&str, String)> = reads().into_iter().map(|u| ("GET", u)).collect();
    all.extend(writes().into_iter().map(|(m, u, _)| (m, u)));
    all.extend(ws_routes(&f.slug));
    for (method, uri) in all {
        let (status, _) = f.call(None, method, &uri).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn a_role_without_the_permissions_gets_403_on_every_route() {
    let f = Fixture::new().await;
    let (_, admin_of_ws) = f.member("ws_admin").await;
    let mut all: Vec<(&str, String)> = reads().into_iter().map(|u| ("GET", u)).collect();
    all.extend(writes().into_iter().map(|(m, u, _)| (m, u)));
    for (method, uri) in all {
        let (status, body) = f.call(Some(&admin_of_ws), method, &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} {body}");
    }
    let nothing = role(&f.db, "workspace", &["query:run"]).await;
    let f = Fixture {
        router: Fixture::router_for(&f.db).await,
        ..f
    };
    let (_, token) = f.member(&nothing).await;
    for (method, uri) in ws_routes(&f.slug) {
        let (status, body) = f.call(Some(&token), method, &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} {body}");
    }
}

#[tokio::test]
async fn a_platform_admin_reads_an_empty_list_and_what_is_missing() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let [list, options, one] = reads();
    let (status, body) = f.call(Some(&admin), "GET", &list).await;
    assert_eq!((status, body), (StatusCode::OK, json!({ "instances": [] })));
    let (status, body) = f.call(Some(&admin), "GET", &options).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "configured": false,
            "missing": ["enabled", "namespaces", "image", "database_egress", "logs_egress"],
            "namespaces": [],
            "max_task_pods": 20,
            "database_mode": null,
            "version": null,
        })
    );
    let (status, _) = f.call(Some(&admin), "GET", &one).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_write_answers_not_configured_after_the_permission_check() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    for (method, uri, _) in writes() {
        let (status, body) = f.call(Some(&admin), method, &uri).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{method} {uri}");
        assert_eq!(body["code"], "airflow_not_configured", "{method} {uri}");
    }
}

#[tokio::test]
async fn each_platform_permission_opens_only_its_routes() {
    let f = Fixture::new().await;
    for perm in ["airflow:read", "airflow:manage", "airflow:delete"] {
        let name = role(&f.db, "platform", &[perm]).await;
        let f2 = Fixture {
            router: Fixture::router_for(&f.db).await,
            db: f.db.clone(),
            slug: f.slug.clone(),
            foreign: f.foreign.clone(),
            ws: f.ws,
            owner: f.owner,
        };
        let token = f2.platform_user(&name).await;
        for uri in reads() {
            let (status, _) = f2.call(Some(&token), "GET", &uri).await;
            assert_eq!(
                status != StatusCode::FORBIDDEN,
                perm == "airflow:read",
                "{perm} GET {uri}"
            );
        }
        for (method, uri, needs) in writes() {
            let (status, _) = f2.call(Some(&token), method, &uri).await;
            let want = if perm == needs {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(status, want, "{perm} {method} {uri}");
        }
    }
}

#[tokio::test]
async fn the_workspace_routes_follow_the_environment_permissions() {
    let f = Fixture::new().await;
    let reader = role(&f.db, "workspace", &["dbt:environment:read"]).await;
    let manager = role(
        &f.db,
        "workspace",
        &["dbt:environment:read", "dbt:environment:manage"],
    )
    .await;
    let f = Fixture {
        router: Fixture::router_for(&f.db).await,
        ..f
    };
    let [(_, list), (_, map)] = ws_routes(&f.slug);
    let (_, reader) = f.member(&reader).await;
    let (status, body) = f.call(Some(&reader), "GET", &list).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "enabled": false, "instances": [], "environments": [] })
        )
    );
    let (status, _) = f.call(Some(&reader), "PUT", &map).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, manager) = f.member(&manager).await;
    let (status, body) = f.call(Some(&manager), "PUT", &map).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "airflow_not_configured");
}

#[tokio::test]
async fn a_foreign_workspace_answers_like_an_unknown_one() {
    let f = Fixture::new().await;
    let (_, token) = f.member("ws_admin").await;
    for ((method, foreign), (_, unknown)) in ws_routes(&f.foreign)
        .into_iter()
        .zip(ws_routes("no-such-workspace"))
    {
        let (a, mut foreign_body) = f.call(Some(&token), method, &foreign).await;
        let (b, unknown_body) = f.call(Some(&token), method, &unknown).await;
        assert_eq!((a, b), (StatusCode::NOT_FOUND, StatusCode::NOT_FOUND));
        let text = foreign_body["error"]
            .as_str()
            .expect("error")
            .replace(&f.foreign, "no-such-workspace");
        foreign_body["error"] = Value::String(text);
        assert_eq!(foreign_body, unknown_body, "{method}");
    }
}

#[tokio::test]
async fn an_archived_workspace_is_unknown() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    sqlx::query("UPDATE workspaces SET status = 'archived' WHERE id = $1")
        .bind(f.ws.0)
        .execute(&f.db.pool)
        .await
        .expect("archive");
    for (method, uri) in ws_routes(&f.slug) {
        let (status, _) = f.call(Some(&admin), method, &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn without_dbt_a_member_is_told_so_and_a_stranger_learns_nothing() {
    let f = Fixture::new().await;
    f.dbt(false).await;
    let (_, token) = f.member("ws_admin").await;
    for (method, uri) in ws_routes(&f.slug) {
        let (status, body) = f.call(Some(&token), method, &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(body["code"], "feature_disabled", "{method} {uri}");
    }
    for (method, uri) in ws_routes(&f.foreign) {
        let (status, _) = f.call(Some(&token), method, &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
}
