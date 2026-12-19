//! KI-134: workspace create / rename / archive / restore are audited, and a
//! refused call (not allowed, unknown id, duplicate slug) leaves no event.
//! DB-gated through `egret_test_db`; the sink's receiver is held open so the
//! events can be read back.

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use egret_auth::password::hash_password;
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_core::UserId;
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use egret_workspace::rbac::Authorizer;
use egret_workspace::routes::{admin_workspace_router, me_router, WorkspaceState};
use egret_workspace::workspaces::WorkspaceRepo;
use http_body_util::BodyExt;
use tower::ServiceExt;
use uuid::Uuid;

async fn connect() -> Option<Db> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    Some(db)
}

fn uniq(tag: &str) -> String {
    format!("{tag}-{}", uuid::Uuid::new_v4().simple())
}

async fn seed_user(db: &Db) -> UserId {
    let repo = UserRepo::new(db.clone());
    repo.insert_local(
        &format!("{}@test.local", uuid::Uuid::new_v4()),
        "U",
        &hash_password("pw").unwrap(),
    )
    .await
    .unwrap()
}

async fn build_pdp(db: &Db) -> std::sync::Arc<dyn egret_core::authz::Pdp> {
    std::sync::Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    )
}

async fn ws_state_with_audit(db: &Db, audit: egret_audit::AuditSink) -> WorkspaceState {
    WorkspaceState {
        workspaces: WorkspaceRepo::new(db.clone()),
        members: MemberRepo::new(db.clone()),
        access_views: egret_workspace::access_views::AccessViewsRepo::new(db.clone()),
        access_requests: egret_workspace::access_requests::AccessRequestRepo::new(
            db.clone(),
            MemberRepo::new(db.clone()),
        ),
        authz: Authorizer::new(db.clone()),
        pdp: build_pdp(db).await,
        users: UserRepo::new(db.clone()),
        sessions: SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        audit,
        impersonations: egret_auth::impersonation::ImpersonationRepo::new(db.clone()),
        oidc: None,
        cookie_key: None,
        session_secure: false,
    }
}

async fn login_cookie(user: UserId, sessions: &SessionService) -> String {
    let issued = sessions.create(user, "a", "").await.unwrap();
    format!("egret_session={}", issued.token)
}

/// Harness for the workspace lifecycle HTTP surface: a built app combining
/// `admin_workspace_router` and `me_router`, a logged-in caller, and a
/// workspace to exercise. Kept alongside the audit-sink receiver so emitted
/// `Mutation` events aren't dropped before a test can drain them (mirrors
/// `egret-controlplane/tests/routes_api.rs`'s `Fixture::audit_rx`).
struct Fixture {
    app: axum::Router,
    cookie: String,
    ws_id: Uuid,
    audit_rx: tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>,
}

impl Fixture {
    async fn build(actor_is_platform_admin: bool) -> Option<Self> {
        let db = connect().await?;
        let actor = seed_user(&db).await;
        let (audit, audit_rx) = egret_audit::AuditSink::new(16);
        let st = ws_state_with_audit(&db, audit).await;
        if actor_is_platform_admin {
            st.authz
                .replace_platform_roles(actor, &["platform_admin".into()])
                .await
                .unwrap();
        }
        let cookie = login_cookie(actor, &st.sessions).await;
        // Owned by a separate user so the plain-user 403 case isn't accidentally
        // passing because the actor happens to own the workspace.
        let creator = seed_user(&db).await;
        let ws = st
            .workspaces
            .create(&uniq("feat-ws"), "Feature WS", creator)
            .await
            .unwrap();
        let app = axum::Router::new()
            .nest("/admin", admin_workspace_router())
            .nest("/me", me_router())
            .with_state(st);
        Some(Fixture {
            app,
            cookie,
            ws_id: ws.id.0,
            audit_rx,
        })
    }

    /// A platform_admin actor, which is what holds `workspace:read`/`workspace:update`.
    async fn new() -> Option<Self> {
        Self::build(true).await
    }

    /// A plain authenticated user with no platform role at all.
    async fn new_as_plain_user() -> Option<Self> {
        Self::build(false).await
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> axum::response::Response {
        let b = match body {
            Some(s) => Body::from(s.to_string()),
            None => Body::empty(),
        };
        let mut builder = HttpRequest::builder()
            .method(method)
            .uri(path)
            .header("cookie", &self.cookie);
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        self.app
            .clone()
            .oneshot(builder.body(b).unwrap())
            .await
            .unwrap()
    }

    async fn get(&self, path: &str) -> axum::response::Response {
        self.request("GET", path, None).await
    }

    async fn put(&self, path: &str, body: &str) -> axum::response::Response {
        self.request("PUT", path, Some(body)).await
    }

    async fn post(&self, path: &str, body: &str) -> axum::response::Response {
        self.request("POST", path, Some(body)).await
    }

    async fn json(&self, resp: axum::response::Response) -> serde_json::Value {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }
}

fn drain(
    f: &mut Fixture,
) -> Vec<(
    String,
    String,
    Option<String>,
    Option<Uuid>,
    serde_json::Value,
)> {
    let mut out = vec![];
    while let Ok(e) = f.audit_rx.try_recv() {
        if let egret_audit::AuditEvent::Mutation {
            action,
            resource_type,
            resource_id,
            workspace_id,
            detail,
            ..
        } = e
        {
            out.push((action, resource_type, resource_id, workspace_id, detail));
        }
    }
    out
}

#[tokio::test]
async fn workspace_lifecycle_is_audited() {
    let Some(mut f) = Fixture::new().await else {
        return;
    };
    drain(&mut f);

    let slug = uniq("ki134-ws");
    let r = f
        .post(
            "/admin/workspaces",
            &format!(r#"{{"slug":"{slug}","name":"Lifecycle"}}"#),
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let id = f.json(r).await["id"].as_str().unwrap().to_string();
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    let (a, rt, rid, ws, d) = &ev[0];
    assert_eq!((a.as_str(), rt.as_str()), ("workspace:create", "workspace"));
    assert_eq!(rid.as_deref(), Some(id.as_str()));
    assert_eq!(ws.map(|u| u.to_string()), Some(id.clone()));
    assert_eq!(d["slug"], slug);

    let r = f
        .request(
            "PUT",
            &format!("/admin/workspaces/{id}"),
            Some(r#"{"name":"Renamed"}"#),
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "workspace:update");
    assert_eq!(ev[0].4["name"], "Renamed");

    let r = f
        .request("DELETE", &format!("/admin/workspaces/{id}"), None)
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "workspace:archive");

    let r = f
        .post(&format!("/admin/workspaces/{id}/restore"), "{}")
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "workspace:restore");
}

#[tokio::test]
async fn a_plain_user_changes_nothing_and_leaves_no_event() {
    let Some(mut f) = Fixture::new_as_plain_user().await else {
        return;
    };
    drain(&mut f);
    let id = f.ws_id;
    let slug = uniq("ki134-denied");
    for (m, u, b) in [
        (
            "POST",
            "/admin/workspaces".to_string(),
            Some(format!(r#"{{"slug":"{slug}","name":"X"}}"#)),
        ),
        (
            "PUT",
            format!("/admin/workspaces/{id}"),
            Some(r#"{"name":"Nope"}"#.to_string()),
        ),
        ("DELETE", format!("/admin/workspaces/{id}"), None),
        (
            "POST",
            format!("/admin/workspaces/{id}/restore"),
            Some("{}".to_string()),
        ),
    ] {
        let r = f.request(m, &u, b.as_deref()).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{m} {u}");
    }
    assert!(drain(&mut f).is_empty());
}

#[tokio::test]
async fn a_duplicate_slug_leaves_no_event() {
    let Some(mut f) = Fixture::new().await else {
        return;
    };
    let slug = uniq("ki134-dup");
    let body = format!(r#"{{"slug":"{slug}","name":"A"}}"#);
    assert_eq!(
        f.post("/admin/workspaces", &body).await.status(),
        StatusCode::OK
    );
    drain(&mut f);
    let r = f.post("/admin/workspaces", &body).await;
    assert!(!r.status().is_success(), "{}", r.status());
    assert!(drain(&mut f).is_empty());
}

/// The repo's UPDATE touches zero rows for an unknown id, and the routes still
/// answer 200. Auditing that would record a change that never happened.
#[tokio::test]
async fn an_unknown_or_unchanged_workspace_is_not_audited() {
    let Some(mut f) = Fixture::new().await else {
        return;
    };
    let ghost = Uuid::new_v4();
    drain(&mut f);
    for (m, u, b) in [
        (
            "PUT",
            format!("/admin/workspaces/{ghost}"),
            Some(r#"{"name":"x"}"#),
        ),
        ("DELETE", format!("/admin/workspaces/{ghost}"), None),
        (
            "POST",
            format!("/admin/workspaces/{ghost}/restore"),
            Some("{}"),
        ),
    ] {
        let _ = f.request(m, &u, b).await;
    }
    assert!(drain(&mut f).is_empty(), "an unknown workspace was audited");

    let id = f.ws_id;
    // already active: restore changes nothing
    let _ = f
        .post(&format!("/admin/workspaces/{id}/restore"), "{}")
        .await;
    assert!(drain(&mut f).is_empty());
    // archive twice: one event
    let _ = f
        .request("DELETE", &format!("/admin/workspaces/{id}"), None)
        .await;
    let _ = f
        .request("DELETE", &format!("/admin/workspaces/{id}"), None)
        .await;
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "workspace:archive");
}
