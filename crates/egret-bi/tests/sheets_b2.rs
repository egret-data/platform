//! B2 — migration 0303, Sheet permissions and share kind `sheet` (spec §3 S1-12, §4).
//! DB-gated; self-skips only under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    folder_router, shares_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, SavedQueryRepo,
    SchemaService,
};
use egret_metastore::Db;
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

async fn connect() -> Db {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    db
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn seed_workspace(db: &Db, owner: Uuid) -> (Uuid, String) {
    let slug = format!("wb-{}", Uuid::new_v4().simple());
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets Test', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    (id, slug)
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

async fn session_for(sessions: &egret_auth::session::SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

async fn seed_workbook(db: &Db, ws: Uuid, owner: Uuid, name: &str, trashed: bool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by, deleted_at) \
         VALUES ($1, $2, $3, $4, CASE WHEN $5 THEN now() ELSE NULL END)",
    )
    .bind(id)
    .bind(ws)
    .bind(name)
    .bind(owner)
    .bind(trashed)
    .execute(&db.pool)
    .await
    .expect("insert workbook");
    id
}

async fn body_string(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

#[tokio::test]
async fn migration_0303_creates_the_sheets_schema_tables_and_defaults() {
    let db = connect().await;

    for table in [
        "sheets.workbooks",
        "sheets.workbook_versions",
        "sheets.boundary_index",
    ] {
        let oid: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)::text")
            .bind(table)
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert!(oid.is_some(), "{table} must exist after migration 0303");
    }

    let wb_cols: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'sheets' AND table_name = 'workbooks' ORDER BY ordinal_position",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        wb_cols,
        [
            "id",
            "workspace_id",
            "name",
            "folder_id",
            "created_by",
            "created_at",
            "updated_at",
            "version",
            "rev",
            "deleted_at",
            // Migration 0309 (S5 edit lease) appends these three.
            "layout_rev",
            "doc_rev",
            "last_write_id",
        ],
        "sheets.workbooks columns must match spec §4 plus the 0309 columns"
    );

    let partial_index: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_indexes \
         WHERE schemaname = 'sheets' AND tablename = 'workbooks' \
           AND indexdef ILIKE '%(workspace_id)%' AND indexdef ILIKE '%deleted_at IS NULL%'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        partial_index, 1,
        "partial index on live workbooks must exist"
    );

    // Name length check (1..=200) is enforced by the table.
    let owner = seed_user(&db).await;
    let (ws, _) = seed_workspace(&db, owner).await;
    for bad in ["", &"x".repeat(201)] {
        let err = sqlx::query(
            "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(Uuid::new_v4())
        .bind(ws)
        .bind(bad)
        .bind(owner)
        .execute(&db.pool)
        .await
        .expect_err("name outside 1..=200 must be refused");
        assert!(
            err.to_string().contains("check constraint"),
            "unexpected error for name {bad:?}: {err}"
        );
    }

    // Defaults: version = 1; versions cascade with the workbook.
    let wb = seed_workbook(&db, ws, owner, "Orders", false).await;
    let version: i64 = sqlx::query_scalar("SELECT version FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(version, 1, "version defaults to 1");
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author) \
         VALUES ($1, 1, '{}'::jsonb, $2)",
    )
    .bind(wb)
    .bind(owner)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .execute(&db.pool)
        .await
        .unwrap();
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
            .bind(wb)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(left, 0, "versions must cascade delete with the workbook");
}

#[tokio::test]
async fn sheet_role_defaults_match_spec_section_4() {
    let db = connect().await;

    let viewer: Vec<String> = sqlx::query_scalar(
        "SELECT rp.permission FROM role_permissions rp JOIN roles r ON r.id = rp.role_id \
         WHERE r.scope = 'workspace' AND r.name = 'ws_viewer' AND rp.permission LIKE 'sheet:%' \
         ORDER BY rp.permission",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        viewer,
        ["sheet:comment", "sheet:read"],
        "ws_viewer must hold sheet:read and sheet:comment only (no write/manage/export)"
    );

    let editor: Vec<String> = sqlx::query_scalar(
        "SELECT rp.permission FROM role_permissions rp JOIN roles r ON r.id = rp.role_id \
         WHERE r.scope = 'workspace' AND r.name = 'ws_editor' AND rp.permission LIKE 'sheet:%' \
         ORDER BY rp.permission",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        editor,
        ["sheet:comment", "sheet:export", "sheet:read", "sheet:write"],
        "ws_editor must hold read/write/export/comment but NOT sheet:manage"
    );

    let admin: Vec<String> = sqlx::query_scalar(
        "SELECT rp.permission FROM role_permissions rp JOIN roles r ON r.id = rp.role_id \
         WHERE r.scope = 'workspace' AND r.name = 'ws_admin' AND rp.permission LIKE 'sheet:%' \
         ORDER BY rp.permission",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        admin,
        [
            "sheet:comment",
            "sheet:export",
            "sheet:manage",
            "sheet:read",
            "sheet:write"
        ],
        "ws_admin must hold all five sheet permissions"
    );

    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM role_permissions rp JOIN roles r ON r.id = rp.role_id \
         WHERE r.scope = 'workspace' AND rp.permission LIKE 'sheet:%'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        total, 11,
        "3 read + 2 write + 1 manage + 2 export + 3 comment rows"
    );
}

#[tokio::test]
async fn share_routes_accept_kind_sheet_and_reject_cross_workspace_and_trashed() {
    let db = connect().await;
    let owner = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    let (ws2, slug2) = seed_workspace(&db, owner).await;

    let admin = seed_user(&db).await;
    add_member(&db, ws, admin, "ws_admin").await;
    let admin2 = seed_user(&db).await;
    add_member(&db, ws2, admin2, "ws_admin").await;
    let editor = seed_user(&db).await;
    add_member(&db, ws, editor, "ws_editor").await;
    let viewer = seed_user(&db).await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let outsider = seed_user(&db).await;

    let wb = seed_workbook(&db, ws, owner, "Orders workbook", false).await;
    let wb_other = seed_workbook(&db, ws2, owner, "Other workbook", false).await;
    let wb_trashed = seed_workbook(&db, ws, owner, "Trashed workbook", true).await;

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let admin_tok = session_for(&st.sessions, admin).await;
    let admin2_tok = session_for(&st.sessions, admin2).await;
    let editor_tok = session_for(&st.sessions, editor).await;
    let viewer_tok = session_for(&st.sessions, viewer).await;
    let outsider_tok = session_for(&st.sessions, outsider).await;

    let app = shares_router().merge(folder_router()).with_state(st);

    let grant = |token: &str, ws_slug: &str, kind: &str, id: Uuid, principal: Uuid| {
        let app = app.clone();
        let uri = format!("/ws/{ws_slug}/objects/{kind}/{id}/grants");
        let body = format!(
            r#"{{"principal_type":"user","principal_id":"{principal}","role":"ws_viewer"}}"#
        );
        let token = token.to_string();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri(uri)
                        .header("Cookie", format!("egret_session={token}"))
                        .header("Content-Type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            (status, body_string(resp).await)
        }
    };

    // Admin (ws_admin holds sheet:manage) can share a live workbook.
    let (status, body) = grant(&admin_tok, &slug, "sheet", wb, outsider).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "ws_admin must grant on kind sheet; body={body}"
    );
    let object_type: String = sqlx::query_scalar(
        "SELECT object_type FROM access_grants \
         WHERE scope_type = 'object' AND scope_id = $1 AND principal_id = $2",
    )
    .bind(wb)
    .bind(outsider)
    .fetch_one(&db.pool)
    .await
    .expect("grant row");
    assert_eq!(object_type, "sheet");

    // A ws_editor lacks sheet:manage -> 403; a ws_viewer -> 403.
    let (status, _) = grant(&editor_tok, &slug, "sheet", wb, owner).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "ws_editor does NOT hold sheet:manage"
    );
    let (status, _) = grant(&viewer_tok, &slug, "sheet", wb, owner).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Viewer reads tags on the live workbook (sheet:read on the object).
    let get_tags = |token: &str, ws_slug: &str, id: Uuid| {
        let app = app.clone();
        let uri = format!("/ws/{ws_slug}/objects/sheet/{id}/tags");
        let token = token.to_string();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header("Cookie", format!("egret_session={token}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            resp.status()
        }
    };
    assert_eq!(
        get_tags(&viewer_tok, &slug, wb).await,
        StatusCode::OK,
        "ws_viewer holds sheet:read"
    );
    assert_eq!(
        get_tags(&outsider_tok, &slug, wb).await,
        StatusCode::OK,
        "object-guest with ws_viewer grant on the sheet reads its tags"
    );

    // Outsider sees the sheet in effective access (kind + name + workspace slug).
    let eff = egret_auth::effective::AccessResolver::new(db.clone())
        .resolve("user", outsider)
        .await
        .expect("resolve effective access");
    let obj = eff
        .objects
        .iter()
        .find(|o| o.kind == "sheet" && o.id == wb.to_string())
        .unwrap_or_else(|| {
            panic!(
                "sheet grant must appear in effective access: {:?}",
                eff.objects
            )
        });
    assert_eq!(obj.name.as_deref(), Some("Orders workbook"));
    assert_eq!(obj.workspace_slug.as_deref(), Some(slug.as_str()));

    // Cross-workspace id -> 404 (in both directions).
    let (status, _) = grant(&admin_tok, &slug, "sheet", wb_other, outsider).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a workbook in another workspace must 404"
    );
    assert_eq!(
        get_tags(&admin2_tok, &slug2, wb).await,
        StatusCode::NOT_FOUND,
        "a workbook from ws1 addressed under ws2 must 404"
    );

    // Trashed workbook: share routes 404; tags hidden from a non-manager (KI-394).
    let (status, body) = grant(&admin_tok, &slug, "sheet", wb_trashed, outsider).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "sharing a trashed workbook must 404; body={body}"
    );
    assert_eq!(
        get_tags(&viewer_tok, &slug, wb_trashed).await,
        StatusCode::NOT_FOUND,
        "a non-manager sees a trashed workbook's tags as 404"
    );
    assert_eq!(
        get_tags(&admin_tok, &slug, wb_trashed).await,
        StatusCode::OK,
        "a manager keeps access to a trashed workbook's tags"
    );

    // Folder kind `sheets`: ws_editor (sheet:write) creates a folders row of entity_type sheet.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/ws/{slug}/folders/sheets"))
                .header("Cookie", format!("egret_session={editor_tok}"))
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"name":"Orders folder"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "ws_editor creates a sheets folder"
    );
    let folder_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM analytics.folders WHERE workspace_id = $1 AND name = 'Orders folder' \
           AND entity_type = 'sheet'",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("folder row with entity_type sheet");

    // Sharing a sheets folder follows sheet:manage (admin yes, editor no).
    let (status, _) = grant(&admin_tok, &slug, "folder", folder_id, outsider).await;
    assert_eq!(status, StatusCode::OK, "ws_admin shares a sheets folder");
    let (status, _) = grant(&editor_tok, &slug, "folder", folder_id, owner).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "ws_editor lacks sheet:manage on a sheets folder"
    );
}

/// Trash guard on the share/tag routes, for every kind that can be trashed.
/// Policy: a trashed object cannot gain access (grant PUT, tag assign -> 404), but a
/// manager can still see and REMOVE access (grant list/delete, tag unassign work),
/// so a share leaked onto an object that was then trashed is revocable without a
/// restore. A non-manager still gets 403 on those routes.
#[tokio::test]
async fn trash_guard_blocks_adding_access_but_not_revoking_it_for_every_kind() {
    use egret_bi::{NewColumn, SourceSpec};
    use serde_json::json;

    let db = connect().await;
    let owner = seed_user(&db).await;
    let (ws, slug) = seed_workspace(&db, owner).await;
    let admin = seed_user(&db).await;
    add_member(&db, ws, admin, "ws_admin").await;
    let viewer = seed_user(&db).await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let guest = seed_user(&db).await;

    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1, 'trino', '127.0.0.1', 1, $2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("database");

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let admin_tok = session_for(&st.sessions, admin).await;
    let viewer_tok = session_for(&st.sessions, viewer).await;

    let mk_ds = |name: &'static str| {
        let st = st.clone();
        async move {
            st.datasets
                .create(
                    ws,
                    db_id,
                    name,
                    "",
                    &SourceSpec::Virtual {
                        sql: "SELECT 1 AS a".into(),
                    },
                    &[NewColumn {
                        column_name: "a".into(),
                        data_type: "bigint".into(),
                        type_generic: "numeric".into(),
                        is_temporal: false,
                    }],
                    Some(egret_core::UserId(owner)),
                )
                .await
                .unwrap()
                .id
        }
    };
    let ds_live = mk_ds("live_ds").await;
    let ds_trashed = mk_ds("trashed_ds").await;
    let mk_chart = |name: &'static str| {
        let st = st.clone();
        async move {
            st.charts
                .create(
                    ws,
                    ds_live,
                    name,
                    "",
                    "table",
                    &json!({"spec": {"columns": ["a"], "row_limit": 5}}),
                    Some(owner),
                )
                .await
                .unwrap()
                .id
        }
    };
    let ch_live = mk_chart("live_chart").await;
    let ch_trashed = mk_chart("trashed_chart").await;
    let mk_dash = |name: &'static str| {
        let st = st.clone();
        async move {
            st.dashboards
                .create(ws, name, "", Some(owner))
                .await
                .unwrap()
                .id
        }
    };
    let dash_live = mk_dash("live_dash").await;
    let dash_trashed = mk_dash("trashed_dash").await;
    let sh_live = seed_workbook(&db, ws, owner, "live wb", false).await;
    let sh_trashed = seed_workbook(&db, ws, owner, "trashed wb", true).await;
    st.datasets.set_trashed(ds_trashed, true).await.unwrap();
    st.charts.set_trashed(ch_trashed, true).await.unwrap();
    st.dashboards.set_trashed(dash_trashed, true).await.unwrap();

    let tag: Uuid =
        sqlx::query_scalar("INSERT INTO tags (key, name) VALUES ($1, 't') RETURNING id")
            .bind(format!("k-{}", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("tag");
    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_viewer'")
            .fetch_one(&db.pool)
            .await
            .unwrap();

    let app = shares_router().with_state(st);
    let call = |token: &str, method: &str, path: String, body: Option<String>| {
        let app = app.clone();
        let token = token.to_string();
        let method = method.to_string();
        let uri = format!("/ws/{slug}{path}");
        async move {
            let mut b = Request::builder()
                .method(method.as_str())
                .uri(uri)
                .header("Cookie", format!("egret_session={token}"));
            let body = match body {
                Some(s) => {
                    b = b.header("Content-Type", "application/json");
                    Body::from(s)
                }
                None => Body::empty(),
            };
            let resp = app.oneshot(b.body(body).unwrap()).await.unwrap();
            let status = resp.status();
            (status, body_string(resp).await)
        }
    };
    let put_body =
        format!(r#"{{"principal_type":"user","principal_id":"{guest}","role":"ws_viewer"}}"#);

    for (kind, live, trashed) in [
        ("dataset", ds_live, ds_trashed),
        ("chart", ch_live, ch_trashed),
        ("dashboard", dash_live, dash_trashed),
        ("sheet", sh_live, sh_trashed),
    ] {
        let base = |id: Uuid| format!("/objects/{kind}/{id}");

        // Control: the same routes work on the live object (so a 404 below is the trash guard).
        let (s, b) = call(
            &admin_tok,
            "PUT",
            format!("{}/grants", base(live)),
            Some(put_body.clone()),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{kind}: grant PUT on live; {b}");
        let (s, b) = call(
            &admin_tok,
            "PUT",
            format!("{}/tags/{tag}", base(live)),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{kind}: tag assign on live; {b}");

        // Adding access to a trashed object is refused and writes nothing.
        let (s, _) = call(
            &admin_tok,
            "PUT",
            format!("{}/grants", base(trashed)),
            Some(put_body.clone()),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::NOT_FOUND,
            "{kind}: grant PUT on trashed must 404"
        );
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM access_grants WHERE scope_type = 'object' AND scope_id = $1",
        )
        .bind(trashed)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(n, 0, "{kind}: refused grant PUT must not insert");
        let (s, _) = call(
            &admin_tok,
            "PUT",
            format!("{}/tags/{tag}", base(trashed)),
            None,
        )
        .await;
        assert_eq!(
            s,
            StatusCode::NOT_FOUND,
            "{kind}: tag assign on trashed must 404"
        );
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM tag_assignments WHERE object_type = $1 AND object_id = $2",
        )
        .bind(kind)
        .bind(trashed)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(n, 0, "{kind}: refused tag assign must not insert");

        // A share/tag that existed before the object was trashed (seeded directly).
        let grant_id: Uuid = sqlx::query_scalar(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, object_type, scope_id) \
             VALUES ('user', $1, $2, 'object', $3, $4) RETURNING id",
        )
        .bind(guest)
        .bind(role_id)
        .bind(kind)
        .bind(trashed)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tag_assignments (tag_id, object_type, object_id) VALUES ($1, $2, $3)",
        )
        .bind(tag)
        .bind(kind)
        .bind(trashed)
        .execute(&db.pool)
        .await
        .unwrap();

        // Non-manager: still 403 (not a 404 oracle, not allowed).
        let (s, _) = call(
            &viewer_tok,
            "GET",
            format!("{}/grants", base(trashed)),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{kind}: viewer list on trashed");
        let (s, _) = call(
            &viewer_tok,
            "DELETE",
            format!("{}/grants/{grant_id}", base(trashed)),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{kind}: viewer revoke on trashed");
        let (s, _) = call(
            &viewer_tok,
            "DELETE",
            format!("{}/tags/{tag}", base(trashed)),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{kind}: viewer untag on trashed");

        // Manager: list sees the leaked share, delete revokes it, untag removes the tag.
        let (s, b) = call(&admin_tok, "GET", format!("{}/grants", base(trashed)), None).await;
        assert_eq!(s, StatusCode::OK, "{kind}: manager list on trashed; {b}");
        assert!(
            b.contains(&grant_id.to_string()),
            "{kind}: list shows the share; {b}"
        );
        let (s, b) = call(
            &admin_tok,
            "DELETE",
            format!("{}/grants/{grant_id}", base(trashed)),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{kind}: manager revoke on trashed; {b}");
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM access_grants WHERE id = $1")
            .bind(grant_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(n, 0, "{kind}: grant must be gone after revoke");
        let (s, b) = call(
            &admin_tok,
            "DELETE",
            format!("{}/tags/{tag}", base(trashed)),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{kind}: manager untag on trashed; {b}");
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM tag_assignments WHERE object_type = $1 AND object_id = $2",
        )
        .bind(kind)
        .bind(trashed)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(n, 0, "{kind}: tag must be gone after untag");
    }
}
