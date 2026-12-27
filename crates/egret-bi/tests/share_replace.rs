//! One allow role per principal and object: `grant_put` replaces a share instead of
//! adding a second one. Real routes and a real `CedarPdp`. DB-gated; self-skips only
//! under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use egret_bi::{
    dashboard_router, shares_router, BiState, ChartRepo, DashboardRepo, DatasetRepo,
    SavedQueryRepo, SchemaService,
};
use egret_metastore::Db;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

struct NoMinter;
#[async_trait::async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for NoMinter {
    async fn mint(
        &self,
        _user: uuid::Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Err(egret_analytics_api::engine_token::BrokerError::NoRefreshToken)
    }
}

fn build_state(
    db: Db,
    pdp: Arc<dyn egret_core::authz::Pdp>,
    audit: egret_audit::AuditSink,
) -> BiState {
    BiState {
        db: db.clone(),
        users: egret_auth::users::UserRepo::new(db.clone()),
        engine_minter: Arc::new(NoMinter),
        saved: SavedQueryRepo::new(db.clone()),
        schema: SchemaService::new(),
        databases: egret_query::DatabaseRepo::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
            egret_secrets::WorkspaceSecretStore::new(
                db.clone(),
                egret_secrets::SecretStore::new(db.clone(), None),
            ),
        ),
        sessions: egret_auth::session::SessionService::new(
            db.clone(),
            Duration::hours(24),
            Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        charts: ChartRepo::new(db.clone()),
        datasets: DatasetRepo::new(db.clone()),
        dashboards: DashboardRepo::new(db.clone()),
        folders: egret_bi::folder::FolderRepo::new(db),
        audit,
    }
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

/// A dashboard, a workspace editor who shares it, and a guest with no other access.
struct Fixture {
    db: Db,
    app: Router,
    slug: String,
    dashboard: Uuid,
    manager: Uuid,
    manager_tok: String,
    guest: Uuid,
    guest_tok: String,
    audit: tokio::sync::mpsc::Receiver<egret_audit::AuditEvent>,
}

async fn fixture() -> Option<Fixture> {
    let Some(url) = egret_test_db::url().await else {
        eprintln!("skip: DATABASE_URL not set");
        return None;
    };
    let db = Db::connect(&url, 8).await.expect("connect");
    db.migrate().await.expect("migrate");
    let manager = seed_user(&db).await;
    let guest = seed_user(&db).await;
    let slug = format!("replace-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Replace Test', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(manager)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(ws)
    .bind(manager)
    .execute(&db.pool)
    .await
    .expect("add member");

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let (sink, audit) = egret_audit::AuditSink::new(16);
    let st = build_state(db.clone(), pdp, sink);
    let mut tokens = Vec::new();
    for uid in [manager, guest] {
        tokens.push(
            st.sessions
                .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
                .await
                .expect("create session")
                .token,
        );
    }
    let dashboard = st
        .dashboards
        .create(ws, "D", "", Some(manager))
        .await
        .expect("create dashboard")
        .id;
    Some(Fixture {
        db,
        app: shares_router().merge(dashboard_router()).with_state(st),
        slug,
        dashboard,
        manager,
        guest_tok: tokens.pop().unwrap(),
        manager_tok: tokens.pop().unwrap(),
        guest,
        audit,
    })
}

impl Fixture {
    async fn call(&self, method: &str, path: &str, tok: &str, body: Value) -> (StatusCode, Value) {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/ws/{}/{path}", self.slug))
                    .header("Cookie", format!("egret_session={tok}"))
                    .header("Content-Type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// PUT a share for `principal`; answers the returned grant.
    async fn share_with(
        &self,
        principal: Uuid,
        role: &str,
        effect: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> Value {
        let mut body = json!({ "principal_type": "user", "principal_id": principal,
                               "role": role, "effect": effect });
        if let Some(at) = expires_at {
            body["expires_at"] = json!(at);
        }
        let path = format!("objects/dashboard/{}/grants", self.dashboard);
        let (s, v) = self.call("PUT", &path, &self.manager_tok, body).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    async fn share(&self, role: &str, effect: &str, expires_at: Option<DateTime<Utc>>) -> Value {
        self.share_with(self.guest, role, effect, expires_at).await
    }

    /// `(role, effect, expires_at)` of every row `principal` has on the dashboard.
    async fn rows(&self, principal: Uuid) -> Vec<(String, String, Option<DateTime<Utc>>)> {
        sqlx::query_as(
            "SELECT r.name, ag.effect, ag.expires_at \
             FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
             WHERE ag.scope_type = 'object' AND ag.scope_id = $1 AND ag.principal_id = $2 \
             ORDER BY ag.effect, r.name",
        )
        .bind(self.dashboard)
        .bind(principal)
        .fetch_all(&self.db.pool)
        .await
        .expect("grant rows")
    }

    /// `detail` of the one `object_grant:put` event emitted since the last call.
    fn audited(&mut self) -> Value {
        let mut puts = Vec::new();
        while let Ok(ev) = self.audit.try_recv() {
            if let egret_audit::AuditEvent::Mutation { action, detail, .. } = ev {
                if action == "object_grant:put" {
                    puts.push(detail);
                }
            }
        }
        assert_eq!(puts.len(), 1, "{puts:?}");
        puts.remove(0)
    }

    async fn guest_reads(&self) -> StatusCode {
        let path = format!("dashboards/{}", self.dashboard);
        self.call("GET", &path, &self.guest_tok, Value::Null)
            .await
            .0
    }

    /// The guest saves the dashboard: needs `dashboard:manage` on it.
    async fn guest_writes(&self) -> StatusCode {
        let path = format!("dashboards/{}", self.dashboard);
        let body = json!({ "name": "D", "description": "" });
        self.call("PUT", &path, &self.guest_tok, body).await.0
    }
}

/// Postgres keeps microseconds, so whole seconds compare exactly.
fn in_days(days: i64) -> DateTime<Utc> {
    use chrono::SubsecRound;
    (Utc::now() + Duration::days(days)).trunc_subsecs(0)
}

fn allow(role: &str, at: Option<DateTime<Utc>>) -> (String, String, Option<DateTime<Utc>>) {
    (role.into(), "allow".into(), at)
}

#[tokio::test]
async fn editor_to_viewer_removes_write_access() {
    let Some(f) = fixture().await else { return };
    // Another person's share on the same dashboard must survive.
    let bystander = seed_user(&f.db).await;
    f.share_with(bystander, "ws_editor", "allow", None).await;

    f.share("ws_editor", "allow", None).await;
    assert_eq!(f.guest_writes().await, StatusCode::OK, "an Editor writes");

    f.share("ws_viewer", "allow", None).await;
    assert_eq!(f.guest_reads().await, StatusCode::OK, "a Viewer reads");
    assert_eq!(
        f.guest_writes().await,
        StatusCode::FORBIDDEN,
        "changed to Viewer, the person must not write any more"
    );
    assert_eq!(f.rows(f.guest).await, [allow("ws_viewer", None)]);
    assert_eq!(f.rows(bystander).await, [allow("ws_editor", None)]);
}

/// The replace is per object: the person's role on another dashboard stays.
#[tokio::test]
async fn a_role_change_leaves_the_persons_other_objects_alone() {
    let Some(mut f) = fixture().await else { return };
    f.share("ws_editor", "allow", None).await;
    let first = f.dashboard;

    let body = json!({ "name": "D2", "description": "" });
    let (s, v) = f.call("POST", "dashboards", &f.manager_tok, body).await;
    assert!(s.is_success(), "{v}");
    f.dashboard = v["id"].as_str().unwrap().parse().unwrap();
    f.share("ws_viewer", "allow", None).await;
    assert_eq!(f.rows(f.guest).await, [allow("ws_viewer", None)]);

    f.dashboard = first;
    assert_eq!(f.rows(f.guest).await, [allow("ws_editor", None)]);
}

#[tokio::test]
async fn a_past_expiry_replaces_never_expires() {
    let Some(f) = fixture().await else { return };
    let first = f.share("ws_viewer", "allow", None).await;
    assert_eq!(f.guest_reads().await, StatusCode::OK);

    let past = in_days(-1);
    let second = f.share("ws_viewer", "allow", Some(past)).await;
    assert_eq!(second["id"], first["id"], "the same grant, updated");
    assert_eq!(
        second["expires_at"]
            .as_str()
            .map(|s| s.parse::<DateTime<Utc>>().unwrap()),
        Some(past),
        "the answer carries the new expiry"
    );
    assert_eq!(f.rows(f.guest).await, [allow("ws_viewer", Some(past))]);
    assert_ne!(
        f.guest_reads().await,
        StatusCode::OK,
        "an expired share must not open the dashboard"
    );
}

#[tokio::test]
async fn viewer_with_expiry_to_editor_keeps_the_expiry_that_was_sent() {
    let Some(f) = fixture().await else { return };
    let at = in_days(7);
    f.share("ws_viewer", "allow", Some(at)).await;
    f.share("ws_editor", "allow", Some(at)).await;
    assert_eq!(f.rows(f.guest).await, [allow("ws_editor", Some(at))]);
    assert_eq!(f.guest_writes().await, StatusCode::OK);
}

#[tokio::test]
async fn a_put_without_expires_at_clears_the_expiry() {
    let Some(f) = fixture().await else { return };
    f.share("ws_viewer", "allow", Some(in_days(7))).await;
    let v = f.share("ws_viewer", "allow", None).await;
    assert_eq!(v["expires_at"], Value::Null);
    assert_eq!(f.rows(f.guest).await, [allow("ws_viewer", None)]);
}

/// `granted_by` names whoever set the access the row now gives.
#[tokio::test]
async fn re_sharing_records_the_new_granter() {
    let Some(f) = fixture().await else { return };
    f.share("ws_viewer", "allow", None).await;
    sqlx::query("UPDATE access_grants SET granted_by = $1 WHERE scope_id = $2")
        .bind(f.guest)
        .bind(f.dashboard)
        .execute(&f.db.pool)
        .await
        .unwrap();
    f.share("ws_viewer", "allow", None).await;
    let by: Option<Uuid> =
        sqlx::query_scalar("SELECT granted_by FROM access_grants WHERE scope_id = $1")
            .bind(f.dashboard)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(by, Some(f.manager));
}

#[tokio::test]
async fn an_allow_never_lifts_a_block() {
    let Some(f) = fixture().await else { return };
    f.share("ws_viewer", "allow", None).await;
    f.share("ws_editor", "deny", None).await;
    assert_eq!(f.guest_reads().await, StatusCode::FORBIDDEN);
    let deny = ("ws_editor".to_string(), "deny".to_string(), None);
    assert_eq!(
        f.rows(f.guest).await,
        [allow("ws_viewer", None), deny.clone()],
        "a block does not delete the allow under it"
    );

    // Viewer first: its role differs from the block's, so a delete that forgot the
    // effect would take the block with it.
    for role in ["ws_viewer", "ws_editor"] {
        f.share(role, "allow", None).await;
        assert_eq!(f.rows(f.guest).await, [allow(role, None), deny.clone()]);
        assert_eq!(f.guest_reads().await, StatusCode::FORBIDDEN, "{role}");
        assert_eq!(f.guest_writes().await, StatusCode::FORBIDDEN, "{role}");
    }
}

#[tokio::test]
async fn concurrent_puts_leave_one_allow_row() {
    let Some(f) = fixture().await else { return };
    for round in 0..25 {
        let guest = seed_user(&f.db).await;
        let put = |role| f.share_with(guest, role, "allow", None);
        tokio::join!(
            put("ws_viewer"),
            put("ws_editor"),
            put("ws_viewer"),
            put("ws_editor"),
        );
        let rows = f.rows(guest).await;
        assert_eq!(rows.len(), 1, "round {round}: {rows:?}");
    }
}

/// The replace can take a role away and move the expiry, so the event names both.
#[tokio::test]
async fn the_audit_event_names_the_expiry_and_the_removed_roles() {
    let Some(mut f) = fixture().await else { return };
    let expiry = |v: &Value| {
        v["expires_at"]
            .as_str()
            .map(|s| s.parse::<DateTime<Utc>>().unwrap())
    };

    f.share("ws_editor", "allow", None).await;
    let first = f.audited();
    assert_eq!(first["role"], "ws_editor");
    assert_eq!(first["removed_roles"], json!([]));
    assert_eq!(first.get("expires_at"), Some(&Value::Null));

    let at = in_days(7);
    f.share("ws_viewer", "allow", Some(at)).await;
    let changed = f.audited();
    assert_eq!(changed["role"], "ws_viewer");
    assert_eq!(changed["removed_roles"], json!(["ws_editor"]));
    assert_eq!(expiry(&changed), Some(at));

    // The same role again takes nothing away; neither does a block.
    f.share("ws_viewer", "allow", None).await;
    let same = f.audited();
    assert_eq!(same["removed_roles"], json!([]));
    assert_eq!(same.get("expires_at"), Some(&Value::Null));
    f.share("ws_editor", "deny", Some(at)).await;
    let block = f.audited();
    assert_eq!(block["effect"], "deny");
    assert_eq!(block["removed_roles"], json!([]));
    assert_eq!(expiry(&block), Some(at));
}
