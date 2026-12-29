//! Folder write access and folder delete safety.
//!
//! A folder operation is gated on the write action of the kind it holds, checked
//! through the PDP on the folder itself, so a Blocked or demoted editor cannot
//! rename or delete the folder and lift the block on what is inside. Deleting a
//! folder that still carries an active Blocked grant is refused: its removal
//! would give the blocked principals access they do not have.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    chart_router, dashboard_router, dataset_router, folder_router, sqllab_router, BiState,
    ChartRepo, DashboardRepo, DatasetRepo, NewColumn, SavedQueryRepo, SchemaService, SourceSpec,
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
        _user: Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Err(egret_analytics_api::engine_token::BrokerError::NoRefreshToken)
    }
}

fn build_state(db: Db, pdp: Arc<dyn egret_core::authz::Pdp>) -> BiState {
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
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        charts: ChartRepo::new(db.clone()),
        datasets: DatasetRepo::new(db.clone()),
        dashboards: DashboardRepo::new(db.clone()),
        folders: egret_bi::folder::FolderRepo::new(db),
        audit: egret_audit::AuditSink::new(16).0,
    }
}

struct Fx {
    db: Db,
    st: BiState,
    app: axum::Router,
    ws: Uuid,
    slug: String,
    owner: Uuid,
    editor: Uuid,
    admin: Uuid,
    editor_tok: String,
    admin_tok: String,
    database: Uuid,
}

fn bi_app(st: &BiState) -> axum::Router {
    dataset_router()
        .merge(chart_router())
        .merge(dashboard_router())
        .merge(sqllab_router())
        .merge(folder_router())
        .with_state(st.clone())
}

impl Fx {
    async fn rebuild(&mut self) {
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(self.db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let mut st = self.st.clone();
        st.pdp = pdp;
        self.st = st;
        self.app = bi_app(&self.st);
    }
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn add_member(db: &Db, ws: Uuid, uid: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3 ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(uid)
    .bind(role)
    .execute(&db.pool)
    .await
    .expect("add member");
}

async fn insert_folder(db: &Db, ws: Uuid, kind: &str, name: &str, by: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name, created_by) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(ws)
    .bind(kind)
    .bind(name)
    .bind(by)
    .fetch_one(&db.pool)
    .await
    .expect("insert folder")
}

async fn seed_deny(db: &Db, uid: Uuid, folder: Uuid, by: Uuid) {
    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_editor'")
            .fetch_one(&db.pool)
            .await
            .expect("role id");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, granted_by, effect) \
         VALUES ('user', $1, $2, 'object', 'folder', $3, $4, 'deny')",
    )
    .bind(uid)
    .bind(role_id)
    .bind(folder)
    .bind(by)
    .execute(&db.pool)
    .await
    .expect("seed deny grant");
}

async fn seed_allow(db: &Db, uid: Uuid, folder: Uuid, by: Uuid, role: &str) {
    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = $1")
            .bind(role)
            .fetch_one(&db.pool)
            .await
            .expect("role id");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, granted_by, effect) \
         VALUES ('user', $1, $2, 'object', 'folder', $3, $4, 'allow')",
    )
    .bind(uid)
    .bind(role_id)
    .bind(folder)
    .bind(by)
    .execute(&db.pool)
    .await
    .expect("seed allow grant");
}

async fn fixture() -> Option<Fx> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 8).await.expect("connect");
    let owner = seed_user(&db).await;
    let editor = seed_user(&db).await;
    let admin = seed_user(&db).await;
    let slug = format!("folder-block-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Folder Block', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    add_member(&db, ws, editor, "ws_editor").await;
    add_member(&db, ws, admin, "ws_admin").await;
    let database: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1,'trino','localhost',8080,$2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("insert database");
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let sessions = st.sessions.clone();
    let tok = |u: Uuid| {
        let sessions = sessions.clone();
        async move {
            sessions
                .create(egret_core::ids::UserId(u), "test", "127.0.0.1")
                .await
                .expect("session")
                .token
        }
    };
    let editor_tok = tok(editor).await;
    let admin_tok = tok(admin).await;
    let app = bi_app(&st);
    Some(Fx {
        db,
        st,
        app,
        ws,
        slug,
        owner,
        editor,
        admin,
        editor_tok,
        admin_tok,
        database,
    })
}

async fn make_object(fx: &Fx, kind: &str, folder: Option<Uuid>) -> Uuid {
    let owner = Some(egret_core::UserId(fx.owner));
    let id = match kind {
        "chart" => {
            let ds = fx
                .st
                .datasets
                .create(
                    fx.ws,
                    fx.database,
                    &format!("ds-{}", Uuid::new_v4().simple()),
                    "",
                    &SourceSpec::Virtual {
                        sql: "SELECT 1 AS x".into(),
                    },
                    &[NewColumn {
                        column_name: "x".into(),
                        data_type: "integer".into(),
                        type_generic: "numeric".into(),
                        is_temporal: false,
                    }],
                    owner,
                )
                .await
                .expect("dataset")
                .id;
            fx.st
                .charts
                .create(
                    fx.ws,
                    ds,
                    &format!("ch-{}", Uuid::new_v4().simple()),
                    "",
                    "table",
                    &json!({ "spec": { "columns": ["x"], "row_limit": 5 } }),
                    Some(fx.owner),
                )
                .await
                .expect("chart")
                .id
        }
        "dashboard" => {
            fx.st
                .dashboards
                .create(
                    fx.ws,
                    &format!("d-{}", Uuid::new_v4().simple()),
                    "",
                    Some(fx.owner),
                )
                .await
                .expect("dashboard")
                .id
        }
        "dataset" => {
            fx.st
                .datasets
                .create(
                    fx.ws,
                    fx.database,
                    &format!("ds-{}", Uuid::new_v4().simple()),
                    "",
                    &SourceSpec::Virtual {
                        sql: "SELECT 1 AS x".into(),
                    },
                    &[NewColumn {
                        column_name: "x".into(),
                        data_type: "integer".into(),
                        type_generic: "numeric".into(),
                        is_temporal: false,
                    }],
                    owner,
                )
                .await
                .expect("dataset")
                .id
        }
        "saved_query" => {
            fx.st
                .saved
                .create(
                    fx.ws,
                    Some(fx.database),
                    &format!("q-{}", Uuid::new_v4().simple()),
                    "select 1",
                    "",
                    owner,
                )
                .await
                .expect("saved query")
                .id
        }
        other => panic!("unknown kind {other}"),
    };
    if let Some(folder) = folder {
        match kind {
            "chart" => fx
                .st
                .charts
                .set_folder(id, Some(folder))
                .await
                .expect("set folder"),
            "dashboard" => fx
                .st
                .dashboards
                .set_folder(id, Some(folder))
                .await
                .expect("set folder"),
            "dataset" => fx
                .st
                .datasets
                .set_folder(id, Some(folder))
                .await
                .expect("set folder"),
            "saved_query" => fx
                .st
                .saved
                .set_folder(id, Some(folder))
                .await
                .expect("set folder"),
            _ => unreachable!(),
        }
    }
    id
}

fn object_path(fx: &Fx, kind: &str, id: Uuid) -> String {
    match kind {
        "chart" => format!("/ws/{}/charts/{id}", fx.slug),
        "dashboard" => format!("/ws/{}/dashboards/{id}", fx.slug),
        "dataset" => format!("/ws/{}/datasets/{id}", fx.slug),
        "saved_query" => format!("/ws/{}/sqllab/queries/{id}", fx.slug),
        _ => unreachable!(),
    }
}

fn set_folder_path(fx: &Fx, kind: &str, id: Uuid) -> String {
    match kind {
        "chart" => format!("/ws/{}/charts/{id}/folder", fx.slug),
        "dashboard" => format!("/ws/{}/dashboards/{id}/folder", fx.slug),
        "dataset" => format!("/ws/{}/datasets/{id}/folder", fx.slug),
        "saved_query" => format!("/ws/{}/sqllab/queries/{id}/folder", fx.slug),
        _ => unreachable!(),
    }
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    tok: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("Cookie", format!("egret_session={tok}"));
    let body = match body {
        Some(v) => {
            b = b.header("Content-Type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, json)
}

async fn folder_row(db: &Db, id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT name FROM analytics.folders WHERE id = $1")
        .bind(id)
        .fetch_optional(&db.pool)
        .await
        .expect("read folder")
}

async fn object_folder(db: &Db, kind: &str, id: Uuid) -> Option<Uuid> {
    let table = match kind {
        "chart" => "analytics.charts",
        "dashboard" => "analytics.dashboards",
        "dataset" => "analytics.datasets",
        "saved_query" => "analytics.saved_queries",
        _ => unreachable!(),
    };
    let sql = format!("SELECT folder_id FROM {table} WHERE id = $1");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .expect("read object folder")
}

fn folder_uri(fx: &Fx, kind: &str, folder: Uuid) -> String {
    format!("/ws/{}/folders/{kind}/{folder}", fx.slug)
}

async fn blocked_editor_cannot_lift_the_block(kind: &str, list_kind: &str) {
    let mut fx = fixture().await.expect("DATABASE_URL");
    let folder = insert_folder(&fx.db, fx.ws, kind, "Locked", fx.admin).await;
    let object = make_object(&fx, kind, Some(folder)).await;
    seed_deny(&fx.db, fx.editor, folder, fx.admin).await;
    fx.rebuild().await;

    let path = object_path(&fx, kind, object);
    let (s, body) = call(&fx.app, "GET", &path, &fx.editor_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{kind} blocked before: {body}");

    let uri = folder_uri(&fx, list_kind, folder);
    let (s, body) = call(&fx.app, "DELETE", &uri, &fx.editor_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{kind} delete folder: {body}");
    assert_eq!(body["code"], "folder_write_required", "{kind}: {body}");
    assert_eq!(
        body["error"], "You need write access to this folder.",
        "{kind}"
    );
    assert_eq!(
        folder_row(&fx.db, folder).await.as_deref(),
        Some("Locked"),
        "{kind} folder must still exist"
    );

    let (s, body) = call(
        &fx.app,
        "PATCH",
        &uri,
        &fx.editor_tok,
        Some(json!({ "name": "Renamed" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{kind} rename folder: {body}");
    assert_eq!(body["code"], "folder_write_required", "{kind}: {body}");
    assert_eq!(
        folder_row(&fx.db, folder).await.as_deref(),
        Some("Locked"),
        "{kind} folder name must stay"
    );

    let (s, body) = call(&fx.app, "GET", &path, &fx.editor_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{kind} still blocked: {body}");
    assert_eq!(object_folder(&fx.db, kind, object).await, Some(folder));
}

#[tokio::test]
async fn blocked_editor_cannot_delete_or_rename_a_chart_folder() {
    blocked_editor_cannot_lift_the_block("chart", "charts").await;
}

#[tokio::test]
async fn blocked_editor_cannot_delete_or_rename_a_dashboard_folder() {
    blocked_editor_cannot_lift_the_block("dashboard", "dashboards").await;
}

#[tokio::test]
async fn blocked_editor_cannot_delete_or_rename_a_dataset_folder() {
    blocked_editor_cannot_lift_the_block("dataset", "datasets").await;
}

#[tokio::test]
async fn blocked_editor_cannot_delete_or_rename_a_saved_query_folder() {
    blocked_editor_cannot_lift_the_block("saved_query", "saved_queries").await;
}

async fn blocked_user_cannot_move_into_folder(kind: &str, list_kind: &str) {
    let mut fx = fixture().await.expect("DATABASE_URL");
    let folder = insert_folder(&fx.db, fx.ws, kind, "Locked", fx.admin).await;
    let object = make_object(&fx, kind, None).await;
    seed_deny(&fx.db, fx.editor, folder, fx.admin).await;
    fx.rebuild().await;

    let uri = set_folder_path(&fx, kind, object);
    let (s, body) = call(
        &fx.app,
        "PATCH",
        &uri,
        &fx.editor_tok,
        Some(json!({ "folder_id": folder })),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "{kind} ({list_kind}) move into blocked folder: {body}"
    );
    assert_eq!(
        object_folder(&fx.db, kind, object).await,
        None,
        "{kind} object must stay where it was"
    );
}

#[tokio::test]
async fn blocked_editor_cannot_move_a_chart_into_the_blocked_folder() {
    blocked_user_cannot_move_into_folder("chart", "charts").await;
}

#[tokio::test]
async fn blocked_editor_cannot_move_a_dashboard_into_the_blocked_folder() {
    blocked_user_cannot_move_into_folder("dashboard", "dashboards").await;
}

#[tokio::test]
async fn blocked_editor_cannot_move_a_dataset_into_the_blocked_folder() {
    blocked_user_cannot_move_into_folder("dataset", "datasets").await;
}

#[tokio::test]
async fn blocked_editor_cannot_move_a_saved_query_into_the_blocked_folder() {
    blocked_user_cannot_move_into_folder("saved_query", "saved_queries").await;
}

#[tokio::test]
async fn admin_can_rename_and_delete_an_unblocked_folder() {
    let fx = fixture().await.expect("DATABASE_URL");
    let folder = insert_folder(&fx.db, fx.ws, "chart", "Admin folder", fx.admin).await;
    let uri = folder_uri(&fx, "charts", folder);
    let (s, body) = call(
        &fx.app,
        "PATCH",
        &uri,
        &fx.admin_tok,
        Some(json!({ "name": "Admin renamed" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "admin rename: {body}");
    assert_eq!(
        folder_row(&fx.db, folder).await.as_deref(),
        Some("Admin renamed")
    );
    let (s, body) = call(&fx.app, "DELETE", &uri, &fx.admin_tok, None).await;
    assert_eq!(s, StatusCode::OK, "admin delete: {body}");
    assert_eq!(folder_row(&fx.db, folder).await, None);
}

#[tokio::test]
async fn deleting_a_folder_with_an_active_block_is_refused_until_the_block_is_removed() {
    let mut fx = fixture().await.expect("DATABASE_URL");
    let folder = insert_folder(&fx.db, fx.ws, "chart", "Blocked folder", fx.admin).await;
    let chart = make_object(&fx, "chart", Some(folder)).await;
    seed_deny(&fx.db, fx.editor, folder, fx.admin).await;
    fx.rebuild().await;

    let uri = folder_uri(&fx, "charts", folder);
    let (s, body) = call(&fx.app, "DELETE", &uri, &fx.admin_tok, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "delete with active deny: {body}");
    assert_eq!(body["code"], "folder_has_blocks", "{body}");
    let sentence = body["error"].as_str().unwrap_or("").to_lowercase();
    assert!(
        sentence.contains("blocked") && sentence.contains("remove"),
        "the refusal names what to do: {body}"
    );
    assert_eq!(
        folder_row(&fx.db, folder).await.as_deref(),
        Some("Blocked folder"),
        "folder must survive the refused delete"
    );
    let path = object_path(&fx, "chart", chart);
    let (s, body) = call(&fx.app, "GET", &path, &fx.editor_tok, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "still blocked: {body}");

    sqlx::query(
        "DELETE FROM access_grants \
         WHERE scope_type = 'object' AND object_type = 'folder' AND scope_id = $1 AND effect = 'deny'",
    )
    .bind(folder)
    .execute(&fx.db.pool)
    .await
    .expect("remove block");
    fx.rebuild().await;
    let (s, body) = call(&fx.app, "DELETE", &uri, &fx.admin_tok, None).await;
    assert_eq!(s, StatusCode::OK, "delete after removing block: {body}");
    assert_eq!(folder_row(&fx.db, folder).await, None);
    let (s, body) = call(&fx.app, "GET", &path, &fx.editor_tok, None).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "after the block is deliberately removed, the chart is readable: {body}"
    );
    assert_eq!(object_folder(&fx.db, "chart", chart).await, None);
}

#[tokio::test]
async fn an_expired_or_allow_grant_does_not_block_folder_delete() {
    let fx = fixture().await.expect("DATABASE_URL");
    let expired = insert_folder(&fx.db, fx.ws, "chart", "Expired", fx.admin).await;
    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_editor'")
            .fetch_one(&fx.db.pool)
            .await
            .expect("role");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, \
            granted_by, effect, expires_at) \
         VALUES ('user', $1, $2, 'object', 'folder', $3, $4, 'deny', now() - interval '1 hour')",
    )
    .bind(fx.editor)
    .bind(role_id)
    .bind(expired)
    .bind(fx.admin)
    .execute(&fx.db.pool)
    .await
    .expect("expired deny");
    let allowed = insert_folder(&fx.db, fx.ws, "chart", "Shared", fx.admin).await;
    seed_allow(&fx.db, fx.editor, allowed, fx.admin, "ws_viewer").await;

    for (folder, label) in [(expired, "expired deny"), (allowed, "allow share")] {
        let uri = folder_uri(&fx, "charts", folder);
        let (s, body) = call(&fx.app, "DELETE", &uri, &fx.admin_tok, None).await;
        assert_eq!(s, StatusCode::OK, "{label} does not block delete: {body}");
        assert_eq!(folder_row(&fx.db, folder).await, None, "{label}");
    }
}

// ── races ────────────────────────────────────────────────────────────────────
// Connection A holds what the other request would hold, uncommitted. The request
// under test runs on a second connection; the test goes on only when Postgres
// says that request waits for A, or when the request has already answered.

async fn hold(db: &Db) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    let mut tx = db.pool.begin().await.expect("begin");
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .expect("pid");
    (tx, pid)
}

async fn waits_or_answers(
    db: &Db,
    holder: i32,
    request: &tokio::task::JoinHandle<(StatusCode, Value)>,
) {
    for _ in 0..3000 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(holder)
        .fetch_one(&db.pool)
        .await
        .expect("pg_stat_activity");
        if waiting || request.is_finished() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the request neither waited for the held row nor answered");
}

fn send(
    app: &axum::Router,
    method: &'static str,
    uri: String,
    tok: &str,
    body: Option<Value>,
) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    let (app, tok) = (app.clone(), tok.to_string());
    tokio::spawn(async move { call(&app, method, &uri, &tok, body).await })
}

async fn folder_delete_holds(tx: &mut sqlx::Transaction<'static, sqlx::Postgres>, folder: Uuid) {
    sqlx::query("SELECT 1 FROM analytics.folders WHERE id = $1 FOR UPDATE")
        .bind(folder)
        .execute(&mut **tx)
        .await
        .expect("lock folder");
    sqlx::query("DELETE FROM analytics.folders WHERE id = $1")
        .bind(folder)
        .execute(&mut **tx)
        .await
        .expect("delete folder");
}

#[tokio::test]
async fn a_delete_waits_for_a_block_being_added_and_is_refused() {
    let fx = fixture().await.expect("DATABASE_URL");
    let folder = insert_folder(&fx.db, fx.ws, "chart", "Racing", fx.admin).await;
    let (mut tx, pid) = hold(&fx.db).await;
    sqlx::query("SELECT 1 FROM analytics.folders WHERE id = $1 FOR SHARE")
        .bind(folder)
        .execute(&mut *tx)
        .await
        .expect("share lock");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, granted_by, effect) \
         SELECT 'user', $1, r.id, 'object', 'folder', $2, $3, 'deny' FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(fx.editor)
    .bind(folder)
    .bind(fx.admin)
    .execute(&mut *tx)
    .await
    .expect("insert deny");

    let delete = send(
        &fx.app,
        "DELETE",
        folder_uri(&fx, "charts", folder),
        &fx.admin_tok,
        None,
    );
    waits_or_answers(&fx.db, pid, &delete).await;
    tx.commit().await.expect("commit");
    let (s, body) = delete.await.expect("join");
    assert_eq!(s, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "folder_has_blocks", "{body}");
    assert!(folder_row(&fx.db, folder).await.is_some());
}

#[tokio::test]
async fn a_block_added_while_the_folder_is_deleted_is_404_and_leaves_no_grant() {
    let fx = fixture().await.expect("DATABASE_URL");
    let folder = insert_folder(&fx.db, fx.ws, "chart", "Racing", fx.admin).await;
    let app = egret_bi::shares_router().with_state(fx.st.clone());
    let (mut tx, pid) = hold(&fx.db).await;
    folder_delete_holds(&mut tx, folder).await;

    let put = send(
        &app,
        "PUT",
        format!("/ws/{}/objects/folder/{folder}/grants", fx.slug),
        &fx.admin_tok,
        Some(json!({
            "principal_type": "user",
            "principal_id": fx.editor.to_string(),
            "role": "ws_editor",
            "effect": "deny",
        })),
    );
    waits_or_answers(&fx.db, pid, &put).await;
    tx.commit().await.expect("commit");
    let (s, body) = put.await.expect("join");
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM access_grants WHERE scope_id = $1")
        .bind(folder)
        .fetch_one(&fx.db.pool)
        .await
        .expect("count grants");
    assert_eq!(left, 0, "a grant was left on a folder that is gone");
}

#[tokio::test]
async fn a_move_into_a_folder_being_deleted_is_404_and_moves_nothing() {
    let fx = fixture().await.expect("DATABASE_URL");
    for kind in ["chart", "dashboard", "dataset", "saved_query"] {
        let folder = insert_folder(&fx.db, fx.ws, kind, "Going", fx.admin).await;
        let object = make_object(&fx, kind, None).await;
        let (mut tx, pid) = hold(&fx.db).await;
        folder_delete_holds(&mut tx, folder).await;

        let moving = send(
            &fx.app,
            "PATCH",
            set_folder_path(&fx, kind, object),
            &fx.admin_tok,
            Some(json!({ "folder_id": folder })),
        );
        waits_or_answers(&fx.db, pid, &moving).await;
        tx.commit().await.expect("commit");
        let (s, body) = moving.await.expect("join");
        assert_eq!(s, StatusCode::NOT_FOUND, "{kind}: {body}");
        assert_eq!(object_folder(&fx.db, kind, object).await, None, "{kind}");
    }
}

/// `egret_metastore::folder_gone` knows a folder deleted under a write by the
/// name of the constraint, so every foreign key into folders must carry it.
#[tokio::test]
async fn every_foreign_key_into_folders_is_named_for_folder_gone() {
    let fx = fixture().await.expect("DATABASE_URL");
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT conname::text FROM pg_constraint \
          WHERE contype = 'f' AND confrelid = 'analytics.folders'::regclass",
    )
    .fetch_all(&fx.db.pool)
    .await
    .expect("pg_constraint");
    assert!(names.len() >= 9, "{names:?}");
    assert!(
        names
            .iter()
            .all(|n| n.ends_with("_folder_id_fkey") || n == "apps_folder_fk"),
        "{names:?}"
    );
}
