//! KI-210: mail on access-request create / approve / deny. DB-gated like the
//! sibling `access_requests_routes.rs`. A recording notifier stands in for SMTP.

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use egret_auth::password::hash_password;
use egret_auth::session::SessionService;
use egret_auth::users::UserRepo;
use egret_core::UserId;
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use egret_workspace::notify::{AccessRequestMail, AccessRequestNotifier};
use egret_workspace::rbac::Authorizer;
use egret_workspace::routes::{access_request_router, ws_member_router, WorkspaceState};
use egret_workspace::workspaces::WorkspaceRepo;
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

async fn seed_user_email(db: &Db, email: &str) -> UserId {
    UserRepo::new(db.clone())
        .insert_local(email, "U", &hash_password("pw").unwrap())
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

async fn ws_state(db: &Db, notifier: std::sync::Arc<dyn AccessRequestNotifier>) -> WorkspaceState {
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
        audit: egret_audit::AuditSink::new(16).0,
        impersonations: egret_auth::impersonation::ImpersonationRepo::new(db.clone()),
        oidc: None,
        cookie_key: None,
        session_secure: false,
        notifier: Some(notifier),
    }
}

async fn login_cookie(user: UserId, sessions: &SessionService) -> String {
    let issued = sessions.create(user, "a", "").await.unwrap();
    format!("egret_session={}", issued.token)
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
}

#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<AccessRequestMail>>);

#[async_trait::async_trait]
impl AccessRequestNotifier for Recorder {
    async fn notify(&self, mail: AccessRequestMail) {
        self.0.lock().unwrap().push(mail);
    }
}

impl Recorder {
    /// Wait (briefly) until `n` mails arrived, then return them. Delivery runs
    /// off the request path, so the test polls.
    async fn wait_for(&self, n: usize) -> Vec<AccessRequestMail> {
        for _ in 0..100 {
            if self.0.lock().unwrap().len() >= n {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        self.0.lock().unwrap().clone()
    }
    /// Give a wrongly-sent mail time to show up, then return everything seen.
    async fn settle(&self) -> Vec<AccessRequestMail> {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        self.0.lock().unwrap().clone()
    }
}

struct Fixture {
    st: WorkspaceState,
    rec: std::sync::Arc<Recorder>,
    app: axum::Router,
    ws: egret_workspace::model::Workspace,
    admin_email: String,
    admin2_email: String,
    viewer_email: String,
    admin_cookie: String,
    viewer_cookie: String,
    req_email: String,
    req_cookie: String,
}

async fn fixture(db: &Db) -> Fixture {
    let rec = std::sync::Arc::new(Recorder::default());
    let st = ws_state(db, rec.clone()).await;
    let app = axum::Router::new()
        .nest("/api", access_request_router())
        .nest("/api/ws", ws_member_router())
        .with_state(st.clone());
    let tag = Uuid::new_v4().simple();
    let admin_email = format!("adm-{tag}@t.local");
    let admin2_email = format!("adm2-{tag}@t.local");
    let viewer_email = format!("viw-{tag}@t.local");
    let req_email = format!("rqr-{tag}@t.local");
    let admin = seed_user_email(db, &admin_email).await;
    let admin2 = seed_user_email(db, &admin2_email).await;
    let viewer = seed_user_email(db, &viewer_email).await;
    let requester = seed_user_email(db, &req_email).await;
    let ws = st
        .workspaces
        .create(&uniq("ws"), "Mail WS", admin)
        .await
        .unwrap();
    for (u, role) in [
        (admin, "ws_admin"),
        (admin2, "ws_admin"),
        (viewer, "ws_viewer"),
    ] {
        st.members
            .add(ws.id, "user", u.0, role, admin)
            .await
            .unwrap();
    }
    Fixture {
        admin_cookie: login_cookie(admin, &st.sessions).await,
        viewer_cookie: login_cookie(viewer, &st.sessions).await,
        req_cookie: login_cookie(requester, &st.sessions).await,
        st,
        rec,
        app,
        ws,
        admin_email,
        admin2_email,
        viewer_email,
        req_email,
    }
}

async fn post(
    app: &axum::Router,
    uri: &str,
    cookie: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let resp = app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .method("POST")
                .uri(uri)
                .header("cookie", cookie)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    (status, body_json(resp).await)
}

async fn file_request(f: &Fixture, reason: &str) -> (StatusCode, serde_json::Value) {
    post(
        &f.app,
        "/api/access-requests",
        &f.req_cookie,
        serde_json::json!({"workspace_id": f.ws.id.0, "role": "ws_editor", "reason": reason}),
    )
    .await
}

#[tokio::test]
async fn create_mails_only_the_workspace_admins() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let (status, _) = file_request(&f, "need the sales dashboards").await;
    assert_eq!(status, StatusCode::CREATED);

    let mails = f.rec.wait_for(1).await;
    assert_eq!(mails.len(), 1, "one mail per request, not one per admin");
    let m = &mails[0];
    assert_eq!(
        m.workspace_id, f.ws.id.0,
        "sent through the target workspace's SMTP"
    );
    let mut to = m.to.clone();
    to.sort();
    let mut want = vec![f.admin_email.clone(), f.admin2_email.clone()];
    want.sort();
    assert_eq!(to, want, "admins only: no viewer, no requester");
    assert!(!m.to.contains(&f.viewer_email) && !m.to.contains(&f.req_email));
    assert!(m.body.contains("need the sales dashboards"));
    assert!(m.body.contains(&f.req_email) && m.body.contains("ws_editor"));
    assert!(m.subject.contains("Mail WS"));
    assert!(!m.subject.contains('\n'));
}

#[tokio::test]
async fn rejected_create_sends_nothing() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    assert_eq!(file_request(&f, "first").await.0, StatusCode::CREATED);
    f.rec.wait_for(1).await;
    // Duplicate pending request → 409 → no second mail.
    assert_eq!(file_request(&f, "again").await.0, StatusCode::CONFLICT);
    // data_api_invoker is refused → no mail.
    let (status, _) = post(
        &f.app,
        "/api/access-requests",
        &f.admin_cookie,
        serde_json::json!({"workspace_id": f.ws.id.0, "role": "data_api_invoker"}),
    )
    .await;
    assert!(status.is_client_error());
    assert_eq!(
        f.rec.settle().await.len(),
        1,
        "only the first request mailed"
    );
}

#[tokio::test]
async fn approve_and_deny_mail_only_the_requester() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let (_, created) = file_request(&f, "please").await;
    let id = created["id"].as_str().unwrap().to_string();
    f.rec.wait_for(1).await;

    let (status, _) = post(
        &f.app,
        &format!("/api/ws/{}/access-requests/{id}/approve", f.ws.slug),
        &f.admin_cookie,
        serde_json::json!({"role": "ws_viewer"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mails = f.rec.wait_for(2).await;
    assert_eq!(mails.len(), 2);
    let m = &mails[1];
    assert_eq!(m.to, vec![f.req_email.clone()]);
    assert!(m.subject.contains("approved"));
    assert!(
        m.body.contains("ws_viewer"),
        "names the granted role, not the requested one"
    );
    assert!(
        !m.body.contains(&f.admin_email),
        "the approving admin's address stays out"
    );

    // Second decision on the same request → 409 → no further mail.
    let (status, _) = post(
        &f.app,
        &format!("/api/ws/{}/access-requests/{id}/deny", f.ws.slug),
        &f.admin_cookie,
        serde_json::json!({"note": "late"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(f.rec.settle().await.len(), 2);
}

#[tokio::test]
async fn deny_mail_carries_the_note() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let (_, created) = file_request(&f, "please").await;
    let id = created["id"].as_str().unwrap().to_string();
    f.rec.wait_for(1).await;
    let (status, _) = post(
        &f.app,
        &format!("/api/ws/{}/access-requests/{id}/deny", f.ws.slug),
        &f.admin_cookie,
        serde_json::json!({"note": "ask your manager first"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mails = f.rec.wait_for(2).await;
    let m = &mails[1];
    assert_eq!(m.to, vec![f.req_email.clone()]);
    assert!(m.subject.contains("denied"));
    assert!(m.body.contains("ask your manager first"));
}

#[tokio::test]
async fn forbidden_decision_sends_nothing() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let (_, created) = file_request(&f, "please").await;
    let id = created["id"].as_str().unwrap().to_string();
    f.rec.wait_for(1).await;
    for verb in ["approve", "deny"] {
        let (status, _) = post(
            &f.app,
            &format!("/api/ws/{}/access-requests/{id}/{verb}", f.ws.slug),
            &f.viewer_cookie,
            serde_json::json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    // The request is still pending and nobody was told otherwise.
    assert_eq!(f.rec.settle().await.len(), 1);
    let row =
        f.st.access_requests
            .get(id.parse().unwrap())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(row.status, "pending");
}

/// A notifier that never finishes must not hold the HTTP response.
struct Hung;
#[async_trait::async_trait]
impl AccessRequestNotifier for Hung {
    async fn notify(&self, _mail: AccessRequestMail) {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}

#[tokio::test]
async fn a_hung_mail_server_does_not_block_the_request() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let mut f = fixture(&db).await;
    f.st.notifier = Some(std::sync::Arc::new(Hung));
    f.app = axum::Router::new()
        .nest("/api", access_request_router())
        .with_state(f.st.clone());
    let res = tokio::time::timeout(std::time::Duration::from_secs(5), file_request(&f, "x")).await;
    assert_eq!(
        res.expect("request must not wait for mail").0,
        StatusCode::CREATED
    );
}

// ── Reason cap and mail cooldown (KI-210 rework) ─────────────────────────────

fn is_created(m: &AccessRequestMail) -> bool {
    m.subject.contains("Access request for")
}

#[tokio::test]
async fn a_reason_of_1001_characters_is_refused_and_1000_is_accepted() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let (status, body) = file_request(&f, &"x".repeat(1001)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "reason_too_long");
    assert_eq!(body["details"]["max"], 1000);
    assert!(
        f.rec.settle().await.is_empty(),
        "a refused request sends no mail"
    );
    // Nothing was stored, so the same user can file again right away.
    // 1000 multi-byte characters: the cap counts characters, not bytes.
    let ok = "é".repeat(1000);
    let (status, _) = file_request(&f, &ok).await;
    assert_eq!(status, StatusCode::CREATED);
    let mails = f.rec.wait_for(1).await;
    assert!(
        mails[0].body.contains(&ok),
        "the full 1000 characters go out"
    );
}

/// File, deny, and return the request id of the denial's request.
async fn file_and_deny(f: &Fixture, reason: &str) -> String {
    let (status, created) = file_request(f, reason).await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().unwrap().to_string();
    let (status, _) = post(
        &f.app,
        &format!("/api/ws/{}/access-requests/{id}/deny", f.ws.slug),
        &f.admin_cookie,
        serde_json::json!({"note": "no"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    id
}

/// Move a stored request back in time: the test clock for the cooldown (the
/// route stamps `created_at` itself, so tests age the rows instead of sleeping).
async fn age(db: &Db, id: &str, minutes: i64) {
    sqlx::query("UPDATE access_requests SET created_at = now() - make_interval(mins => $2::int) WHERE id = $1")
        .bind(Uuid::parse_str(id).unwrap())
        .bind(minutes as i32)
        .execute(&db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_second_request_inside_the_cooldown_stores_but_does_not_mail_admins() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let first = file_and_deny(&f, "one").await;
    age(&db, &first, 59).await; // still inside the 60-minute window
    let (status, _) = file_request(&f, "two").await;
    assert_eq!(status, StatusCode::CREATED, "the request is still created");
    let mails = f.rec.settle().await;
    let created = mails.iter().filter(|m| is_created(m)).count();
    assert_eq!(created, 1, "only the first request mailed the admins");
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM access_requests WHERE requester_id = (SELECT requester_id FROM access_requests WHERE id = $1)",
    )
    .bind(Uuid::parse_str(&first).unwrap())
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(stored, 2);
}

#[tokio::test]
async fn a_request_after_the_cooldown_mails_the_admins_again() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let first = file_and_deny(&f, "one").await;
    age(&db, &first, 61).await; // outside the window
    let (status, _) = file_request(&f, "two").await;
    assert_eq!(status, StatusCode::CREATED);
    let mails = f.rec.wait_for(3).await; // created, denied, created
    assert_eq!(mails.iter().filter(|m| is_created(m)).count(), 2);
}

#[tokio::test]
async fn the_cooldown_is_per_workspace() {
    let Some(db) = connect().await else {
        eprintln!("skip");
        return;
    };
    let f = fixture(&db).await;
    let first = file_and_deny(&f, "one").await;
    age(&db, &first, 5).await;
    // A different workspace: a recent request elsewhere must not mute it.
    let admin = UserId(
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE email = $1")
            .bind(&f.admin_email)
            .fetch_one(&db.pool)
            .await
            .unwrap(),
    );
    let other =
        f.st.workspaces
            .create(&uniq("ws"), "Other WS", admin)
            .await
            .unwrap();
    f.st.members
        .add(other.id, "user", admin.0, "ws_admin", admin)
        .await
        .unwrap();
    let (status, _) = post(
        &f.app,
        "/api/access-requests",
        &f.req_cookie,
        serde_json::json!({"workspace_id": other.id.0, "role": "ws_viewer"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let mails = f.rec.wait_for(3).await;
    assert_eq!(mails.iter().filter(|m| is_created(m)).count(), 2);
}
