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
use egret_workspace::routes::{
    admin_workspace_router, me_router, ws_member_router, WorkspaceState,
};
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
        notifier: None,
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
    db: Db,
    cookie: String,
    ws_id: Uuid,
    ws_slug: String,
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
            .nest("/api/ws", ws_member_router())
            .with_state(st);
        Some(Fixture {
            app,
            db,
            cookie,
            ws_id: ws.id.0,
            ws_slug: ws.slug,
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

    async fn post(&self, path: &str, body: &str) -> axum::response::Response {
        self.request("POST", path, Some(body)).await
    }

    async fn json(&self, resp: axum::response::Response) -> serde_json::Value {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }
}

type Seen = (
    String,
    String,
    Option<String>,
    Option<Uuid>,
    serde_json::Value,
);

fn drain(f: &mut Fixture) -> Vec<Seen> {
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

/// KI-404: the repo's UPDATE touches zero rows for an unknown id, and the
/// archive/restore routes now answer 404 (not 200) and record nothing. PUT
/// stays 200-unchanged (not in KI scope) and still records nothing.
#[tokio::test]
async fn an_unknown_or_unchanged_workspace_is_not_audited() {
    let Some(mut f) = Fixture::new().await else {
        return;
    };
    let ghost = Uuid::new_v4();
    drain(&mut f);
    let r = f
        .request(
            "PUT",
            &format!("/admin/workspaces/{ghost}"),
            Some(r#"{"name":"x"}"#),
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK, "PUT unknown stays unchanged");
    let r = f
        .request("DELETE", &format!("/admin/workspaces/{ghost}"), None)
        .await;
    assert_eq!(
        r.status(),
        StatusCode::NOT_FOUND,
        "archiving an unknown id is 404"
    );
    let r = f
        .post(&format!("/admin/workspaces/{ghost}/restore"), "{}")
        .await;
    assert_eq!(
        r.status(),
        StatusCode::NOT_FOUND,
        "restoring an unknown id is 404"
    );
    assert!(drain(&mut f).is_empty(), "an unknown workspace was audited");

    let id = f.ws_id;
    // already active: restore changes nothing
    let r = f
        .post(&format!("/admin/workspaces/{id}/restore"), "{}")
        .await;
    assert_eq!(
        r.status(),
        StatusCode::OK,
        "restoring an active workspace stays 200"
    );
    assert!(drain(&mut f).is_empty());
    // archive twice: one event
    let r = f
        .request("DELETE", &format!("/admin/workspaces/{id}"), None)
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let r = f
        .request("DELETE", &format!("/admin/workspaces/{id}"), None)
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "workspace:archive");
}

/// KI-403: the `default` workspace cannot be archived (409, unchanged, no
/// mutation audit). A non-default workspace still archives with 200 and its
/// event.
#[tokio::test]
async fn ki403_default_workspace_cannot_be_archived() {
    let Some(mut f) = Fixture::new().await else {
        return;
    };
    sqlx::query(
        "INSERT INTO workspaces (slug, name) VALUES ('default', 'Default') \
         ON CONFLICT (slug) DO NOTHING",
    )
    .execute(&f.db.pool)
    .await
    .unwrap();
    let default_id: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = 'default'")
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE workspaces SET status = 'active' WHERE id = $1")
        .bind(default_id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    drain(&mut f);

    let r = f
        .request("DELETE", &format!("/admin/workspaces/{default_id}"), None)
        .await;
    let status = r.status();
    let body = f.json(r).await;
    assert_eq!(status, StatusCode::CONFLICT, "body={body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("the default workspace cannot be archived"),
        "the 409 names the refusal; body={body}"
    );
    let current: String = sqlx::query_scalar("SELECT status FROM workspaces WHERE id = $1")
        .bind(default_id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(current, "active", "the default workspace must stay active");
    assert!(
        drain(&mut f).is_empty(),
        "a refused default archive records no mutation"
    );

    // Control: a non-default workspace still archives and is audited.
    let r = f
        .request("DELETE", &format!("/admin/workspaces/{}", f.ws_id), None)
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "workspace:archive");
}

/// KI-404: removing a principal who is not a member is 404 with no mutation
/// audit; removing a real member is still 200 with its audit entry.
#[tokio::test]
async fn ki404_unknown_member_remove_is_404_without_audit() {
    let Some(mut f) = Fixture::new().await else {
        return;
    };
    let ghost = Uuid::new_v4();
    drain(&mut f);
    let r = f
        .request(
            "DELETE",
            &format!("/api/ws/{}/members/user/{ghost}", f.ws_slug),
            None,
        )
        .await;
    assert_eq!(
        r.status(),
        StatusCode::NOT_FOUND,
        "removing a non-member is 404"
    );
    assert!(
        drain(&mut f).is_empty(),
        "a no-op member remove records no mutation"
    );

    // Control: a real member removes with 200 and one member:remove event.
    let member = seed_user(&f.db).await;
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_viewer'",
    )
    .bind(f.ws_id)
    .bind(member.0)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let r = f
        .request(
            "DELETE",
            &format!("/api/ws/{}/members/user/{}", f.ws_slug, member.0),
            None,
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK, "removing a real member is 200");
    let ev = drain(&mut f);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].0, "member:remove");
}

#[tokio::test]
async fn a_workspace_with_an_airflow_instance_is_not_archived() {
    let Some(mut f) = Fixture::new().await else {
        return;
    };
    let name = format!("a{}", &Uuid::new_v4().simple().to_string()[..12]);
    sqlx::query(
        "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
         max_task_pods) VALUES ($1, $1, $2, 'w', 'production', 5)",
    )
    .bind(name)
    .bind(f.ws_id)
    .execute(&f.db.pool)
    .await
    .unwrap();
    drain(&mut f);
    let path = format!("/admin/workspaces/{}", f.ws_id);

    let r = f.request("DELETE", &path, None).await;
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let body = f.json(r).await;
    assert_eq!(body["code"], "airflow_instance_exists", "{body}");
    assert!(drain(&mut f).is_empty(), "nothing changed");
    let status: String = sqlx::query_scalar("SELECT status FROM workspaces WHERE id = $1")
        .bind(f.ws_id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(status, "active");

    sqlx::query("UPDATE airflow.instances SET phase = 'deleted' WHERE workspace_id = $1")
        .bind(f.ws_id)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let r = f.request("DELETE", &path, None).await;
    assert_eq!(r.status(), StatusCode::OK);
}
