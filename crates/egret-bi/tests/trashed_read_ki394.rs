//! KI-394 (S4): a trashed dataset, chart or dashboard is readable only by a caller who may
//! manage it (the `:manage` permission that trash/restore requires). A Viewer gets 404 on every
//! by-id read and data/run path, indistinguishable from an object that is gone; a manager keeps
//! reading through the trash endpoints so restore still works. DB-gated; builds a real `CedarPdp`
//! after `migrate()`.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    chart_router, dashboard_router, dataset_router, BiState, ChartRepo, DashboardRepo, DatasetRepo,
    NewColumn, SavedQueryRepo, SchemaService, SourceSpec,
};
use egret_metastore::Db;
use serde_json::json;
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

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn session_for(sessions: &egret_auth::session::SessionService, uid: Uuid) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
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

async fn seed_card(db: &Db, dashboard_id: Uuid, chart_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.dashboard_cards \
           (dashboard_id, chart_id, card_type, grid_col, grid_row, size_x, size_y, options, ordinal) \
         VALUES ($1, $2, 'chart', 0, 0, 4, 4, '{}'::jsonb, 0) RETURNING id",
    )
    .bind(dashboard_id)
    .bind(chart_id)
    .fetch_one(&db.pool)
    .await
    .expect("card")
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: String,
    tok: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, String) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("Cookie", format!("egret_session={tok}"));
    if body.is_some() {
        b = b.header("Content-Type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(
            b.body(
                body.map(|v| Body::from(v.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

fn spec_json() -> serde_json::Value {
    json!({"dataset_id": Uuid::nil(), "query_spec": {"columns": ["a"], "row_limit": 5}})
}

#[tokio::test]
async fn trashed_objects_read_only_by_managers() {
    let Some(url) = egret_test_db::url().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");

    let owner = seed_user(&db).await;
    let slug = format!("ki394-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'KI-394', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("workspace");

    // Trino coordinator stub that answers every statement with one row.
    let stub = axum::Router::new().route(
        "/v1/statement",
        axum::routing::post(|| async {
            axum::Json(json!({
                "columns": [{"name": "a", "type": "bigint"}],
                "data": [[1]]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port() as i32;
    let stub = tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });

    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1, 'trino', '127.0.0.1', $2, $3) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(port)
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("database");

    let viewer = seed_user(&db).await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let manager = seed_user(&db).await;
    add_member(&db, ws, manager, "ws_editor").await;

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let sessions = st.sessions.clone();
    let v = session_for(&sessions, viewer).await;
    let m = session_for(&sessions, manager).await;

    let col = || NewColumn {
        column_name: "a".into(),
        data_type: "bigint".into(),
        type_generic: "numeric".into(),
        is_temporal: false,
    };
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
                    &[col()],
                    Some(egret_core::UserId(owner)),
                )
                .await
                .unwrap()
                .id
        }
    };
    let ds_live = mk_ds("live_ds").await;
    let ds_trashed = mk_ds("trashed_ds").await;
    let mk_chart = |ds: Uuid, name: &'static str| {
        let st = st.clone();
        async move {
            st.charts
                .create(
                    ws,
                    ds,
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
    let ch_live = mk_chart(ds_live, "live_chart").await;
    let ch_trashed = mk_chart(ds_live, "trashed_chart").await;
    let ch_on_trashed_ds = mk_chart(ds_trashed, "chart_on_trashed_ds").await;

    let dash_live = st
        .dashboards
        .create(ws, "live_dash", "", Some(owner))
        .await
        .unwrap()
        .id;
    let dash_trashed = st
        .dashboards
        .create(ws, "trashed_dash", "", Some(owner))
        .await
        .unwrap()
        .id;
    let card_live = seed_card(&db, dash_live, ch_live).await;
    let card_trashed_chart = seed_card(&db, dash_live, ch_trashed).await;
    let card_trashed_ds_chart = seed_card(&db, dash_live, ch_on_trashed_ds).await;
    let card_on_trashed_dash = seed_card(&db, dash_trashed, ch_live).await;

    // Admin trashes a dataset, a chart and a dashboard.
    st.datasets.set_trashed(ds_trashed, true).await.unwrap();
    st.charts.set_trashed(ch_trashed, true).await.unwrap();
    st.dashboards.set_trashed(dash_trashed, true).await.unwrap();

    let app = dataset_router()
        .merge(chart_router())
        .merge(dashboard_router())
        .merge(egret_bi::shares_router())
        .with_state(st);
    let u = |p: &str| format!("/ws/{slug}{p}");
    let run_body = |ds: Uuid| {
        let mut b = spec_json();
        b["dataset_id"] = json!(ds);
        b
    };
    let chart_body = |ds: Uuid| run_body(ds);

    // ── Viewer cannot read anything trashed (404, like a missing object) ─────────
    for (what, method, uri, body) in [
        (
            "dataset GET",
            "GET",
            u(&format!("/datasets/{ds_trashed}")),
            None,
        ),
        (
            "dataset preview",
            "POST",
            u(&format!("/datasets/{ds_trashed}/data")),
            None,
        ),
        (
            "dataset usage",
            "GET",
            u(&format!("/datasets/{ds_trashed}/usage")),
            None,
        ),
        (
            "dataset tags",
            "GET",
            u(&format!("/objects/dataset/{ds_trashed}/tags")),
            None,
        ),
        (
            "chart tags",
            "GET",
            u(&format!("/objects/chart/{ch_trashed}/tags")),
            None,
        ),
        (
            "dashboard tags",
            "GET",
            u(&format!("/objects/dashboard/{dash_trashed}/tags")),
            None,
        ),
        (
            "charts/run trashed dataset",
            "POST",
            u("/charts/run"),
            Some(chart_body(ds_trashed)),
        ),
        (
            "charts/data trashed dataset",
            "POST",
            u("/charts/data"),
            Some(chart_body(ds_trashed)),
        ),
        (
            "chart GET",
            "GET",
            u(&format!("/charts/{ch_trashed}")),
            None,
        ),
        (
            "chart data on trashed chart",
            "POST",
            u(&format!("/charts/{ch_trashed}/data")),
            None,
        ),
        (
            "chart data on live chart with trashed dataset",
            "POST",
            u(&format!("/charts/{ch_on_trashed_ds}/data")),
            None,
        ),
        (
            "dashboard GET",
            "GET",
            u(&format!("/dashboards/{dash_trashed}")),
            None,
        ),
        (
            "dashboard revisions",
            "GET",
            u(&format!("/dashboards/{dash_trashed}/revisions")),
            None,
        ),
        (
            "card data on trashed dashboard",
            "POST",
            u(&format!(
                "/dashboards/{dash_trashed}/cards/{card_on_trashed_dash}/data"
            )),
            None,
        ),
        (
            "card data on a trashed chart",
            "POST",
            u(&format!(
                "/dashboards/{dash_live}/cards/{card_trashed_chart}/data"
            )),
            None,
        ),
        (
            "card data on a chart with a trashed dataset",
            "POST",
            u(&format!(
                "/dashboards/{dash_live}/cards/{card_trashed_ds_chart}/data"
            )),
            None,
        ),
    ] {
        let (status, body) = call(&app, method, uri, &v, body).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{what}: a Viewer must get 404; body={body}"
        );
        assert!(
            !body.contains("\"rows\"") && !body.contains("\"columns\""),
            "{what}: leaked data: {body}"
        );
    }

    // ── Control: live objects stay readable for the Viewer ───────────────────────
    for (what, method, uri, body) in [
        (
            "live dataset GET",
            "GET",
            u(&format!("/datasets/{ds_live}")),
            None,
        ),
        (
            "live dataset preview",
            "POST",
            u(&format!("/datasets/{ds_live}/data")),
            None,
        ),
        (
            "live dataset usage",
            "GET",
            u(&format!("/datasets/{ds_live}/usage")),
            None,
        ),
        (
            "live dataset tags",
            "GET",
            u(&format!("/objects/dataset/{ds_live}/tags")),
            None,
        ),
        (
            "charts/run live dataset",
            "POST",
            u("/charts/run"),
            Some(chart_body(ds_live)),
        ),
        (
            "charts/data live dataset",
            "POST",
            u("/charts/data"),
            Some(chart_body(ds_live)),
        ),
        (
            "live chart GET",
            "GET",
            u(&format!("/charts/{ch_live}")),
            None,
        ),
        (
            "live chart data",
            "POST",
            u(&format!("/charts/{ch_live}/data")),
            None,
        ),
        (
            "live dashboard GET",
            "GET",
            u(&format!("/dashboards/{dash_live}")),
            None,
        ),
        (
            "live dashboard revisions",
            "GET",
            u(&format!("/dashboards/{dash_live}/revisions")),
            None,
        ),
        (
            "live card data",
            "POST",
            u(&format!("/dashboards/{dash_live}/cards/{card_live}/data")),
            None,
        ),
    ] {
        let (status, body) = call(&app, method, uri, &v, body).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{what}: live object must stay readable; body={body}"
        );
    }

    // ── Control: a manager (ws_editor) keeps access to trashed objects ───────────
    for (what, method, uri, body) in [
        (
            "manager dataset GET",
            "GET",
            u(&format!("/datasets/{ds_trashed}")),
            None,
        ),
        (
            "manager dataset preview",
            "POST",
            u(&format!("/datasets/{ds_trashed}/data")),
            None,
        ),
        (
            "manager charts/run trashed dataset",
            "POST",
            u("/charts/run"),
            Some(chart_body(ds_trashed)),
        ),
        (
            "manager chart GET",
            "GET",
            u(&format!("/charts/{ch_trashed}")),
            None,
        ),
        (
            "manager chart data",
            "POST",
            u(&format!("/charts/{ch_trashed}/data")),
            None,
        ),
        (
            "manager dashboard GET",
            "GET",
            u(&format!("/dashboards/{dash_trashed}")),
            None,
        ),
        (
            "manager card data on a trashed chart",
            "POST",
            u(&format!(
                "/dashboards/{dash_live}/cards/{card_trashed_chart}/data"
            )),
            None,
        ),
    ] {
        let (status, body) = call(&app, method, uri, &m, body).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{what}: a manager must keep reading trashed objects; body={body}"
        );
    }

    // ── Control: restore brings the Viewer's access back ─────────────────────────
    for (what, uri) in [
        (
            "restore dataset",
            u(&format!("/datasets/{ds_trashed}/restore")),
        ),
        ("restore chart", u(&format!("/charts/{ch_trashed}/restore"))),
        (
            "restore dashboard",
            u(&format!("/dashboards/{dash_trashed}/restore")),
        ),
    ] {
        let (status, body) = call(&app, "POST", uri, &m, None).await;
        assert_eq!(status, StatusCode::OK, "{what}: body={body}");
    }
    for (what, uri) in [
        (
            "dataset GET after restore",
            u(&format!("/datasets/{ds_trashed}")),
        ),
        (
            "chart GET after restore",
            u(&format!("/charts/{ch_trashed}")),
        ),
        (
            "dashboard GET after restore",
            u(&format!("/dashboards/{dash_trashed}")),
        ),
    ] {
        let (status, body) = call(&app, "GET", uri, &v, None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{what}: after restore the Viewer reads it again; body={body}"
        );
    }

    stub.abort();
}

struct TrashListFx {
    db: Db,
    ws: Uuid,
    slug: String,
    app: axum::Router,
    viewer: String,
    editor: String,
    admin: String,
    ds_live: Uuid,
    ds_trashed: Uuid,
    ch_live: Uuid,
    ch_trashed: Uuid,
    ch_on_trashed_ds: Uuid,
    dash_live: Uuid,
    dash_trashed: Uuid,
}

async fn trash_list_fx() -> Option<TrashListFx> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");

    let owner = seed_user(&db).await;
    let slug = format!("ki394fu-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'KI-394 follow-ups', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("workspace");
    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1, 'trino', '127.0.0.1', 8080, $2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("database");

    let viewer = seed_user(&db).await;
    add_member(&db, ws, viewer, "ws_viewer").await;
    let editor = seed_user(&db).await;
    add_member(&db, ws, editor, "ws_editor").await;
    let admin = seed_user(&db).await;
    add_member(&db, ws, admin, "ws_admin").await;

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let sessions = st.sessions.clone();
    let v = session_for(&sessions, viewer).await;
    let e = session_for(&sessions, editor).await;
    let a = session_for(&sessions, admin).await;

    let col = NewColumn {
        column_name: "a".into(),
        data_type: "bigint".into(),
        type_generic: "numeric".into(),
        is_temporal: false,
    };
    let mk_ds = |name: &str| {
        let st = st.clone();
        let name = name.to_string();
        let col = col.clone();
        async move {
            st.datasets
                .create(
                    ws,
                    db_id,
                    &name,
                    "",
                    &SourceSpec::Virtual {
                        sql: "SELECT 1 AS a".into(),
                    },
                    &[col],
                    Some(egret_core::UserId(owner)),
                )
                .await
                .unwrap()
                .id
        }
    };
    let ds_live = mk_ds("live_ds").await;
    let ds_trashed = mk_ds("trashed_ds").await;
    let mk_chart = |ds: Uuid, name: &str| {
        let st = st.clone();
        let name = name.to_string();
        async move {
            st.charts
                .create(
                    ws,
                    ds,
                    &name,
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
    let ch_live = mk_chart(ds_live, "live_chart").await;
    let ch_trashed = mk_chart(ds_live, "trashed_chart").await;
    let ch_on_trashed_ds = mk_chart(ds_trashed, "chart_on_trashed_ds").await;
    let dash_live = st
        .dashboards
        .create(ws, "live_dash", "", Some(owner))
        .await
        .unwrap()
        .id;
    let dash_trashed = st
        .dashboards
        .create(ws, "trashed_dash", "", Some(owner))
        .await
        .unwrap()
        .id;

    st.datasets.set_trashed(ds_trashed, true).await.unwrap();
    st.charts.set_trashed(ch_trashed, true).await.unwrap();
    st.dashboards.set_trashed(dash_trashed, true).await.unwrap();

    let app = dataset_router()
        .merge(chart_router())
        .merge(dashboard_router())
        .with_state(st);

    Some(TrashListFx {
        db,
        ws,
        slug,
        app,
        viewer: v,
        editor: e,
        admin: a,
        ds_live,
        ds_trashed,
        ch_live,
        ch_trashed,
        ch_on_trashed_ds,
        dash_live,
        dash_trashed,
    })
}

fn ids_of(body: &str) -> Vec<String> {
    serde_json::from_str::<Vec<serde_json::Value>>(body)
        .expect("list json")
        .into_iter()
        .filter_map(|r| r["id"].as_str().map(str::to_string))
        .collect()
}

/// KI-394 (S3): the trash bin (`?trashed=true`) is for managers only; a read-only Viewer gets
/// 403, while Editors and Admins still list the trash. Normal listing is unchanged.
#[tokio::test]
async fn ki394_trashed_list_requires_manage() {
    let Some(fx) = trash_list_fx().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let u = |p: &str| format!("/ws/{}{}", fx.slug, p);

    for endpoint in ["/datasets", "/charts", "/dashboards"] {
        let (status, body) = call(
            &fx.app,
            "GET",
            u(&format!("{endpoint}?trashed=true")),
            &fx.viewer,
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "a Viewer must get 403 on {endpoint}?trashed=true; body={body}"
        );
    }

    // Normal listing is unchanged: the Viewer still reads the live list, and trashed rows are
    // absent from it.
    for (endpoint, live, trashed) in [
        ("/datasets", fx.ds_live, fx.ds_trashed),
        ("/charts", fx.ch_live, fx.ch_trashed),
        ("/dashboards", fx.dash_live, fx.dash_trashed),
    ] {
        let (status, body) = call(&fx.app, "GET", u(endpoint), &fx.viewer, None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "Viewer live list {endpoint}: {body}"
        );
        let ids = ids_of(&body);
        assert!(
            ids.contains(&live.to_string()),
            "{endpoint}: live row must stay listed: {body}"
        );
        assert!(
            !ids.contains(&trashed.to_string()),
            "{endpoint}: trashed row must not be in the live list: {body}"
        );
    }

    // Controls: both Editor and Admin may read the trash bin.
    for (role, tok) in [("editor", &fx.editor), ("admin", &fx.admin)] {
        for (endpoint, trashed, live) in [
            ("/datasets", fx.ds_trashed, fx.ds_live),
            ("/charts", fx.ch_trashed, fx.ch_live),
            ("/dashboards", fx.dash_trashed, fx.dash_live),
        ] {
            let (status, body) = call(
                &fx.app,
                "GET",
                u(&format!("{endpoint}?trashed=true")),
                tok,
                None,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{role} must read {endpoint}?trashed=true; body={body}"
            );
            let ids = ids_of(&body);
            assert!(
                ids.contains(&trashed.to_string()),
                "{role} {endpoint} trash list must show the trashed row: {body}"
            );
            assert!(
                !ids.contains(&live.to_string()),
                "{role} {endpoint} trash list must not show live rows: {body}"
            );
        }
    }

    let _ = (&fx.db, fx.ws);
}

/// KI-394 (S4): duplicating a trashed dataset is refused with the same 404 `NotFound` used
/// elsewhere for trashed items, and no copy is written.
#[tokio::test]
async fn ki394_duplicate_refuses_trashed_dataset() {
    let Some(fx) = trash_list_fx().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let count = || {
        let db = fx.db.clone();
        let ws = fx.ws;
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM analytics.datasets WHERE workspace_id = $1",
            )
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap()
        }
    };
    let before = count().await;

    let (status, body) = call(
        &fx.app,
        "POST",
        format!("/ws/{}/datasets/{}/duplicate", fx.slug, fx.ds_trashed),
        &fx.editor,
        Some(json!({"name": "copy of trashed"})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "duplicating a trashed dataset must be refused with 404; body={body}"
    );
    assert_eq!(
        count().await,
        before,
        "a refused duplicate must write no dataset"
    );

    // Control: a live dataset still duplicates for the same Editor.
    let (status, body) = call(
        &fx.app,
        "POST",
        format!("/ws/{}/datasets/{}/duplicate", fx.slug, fx.ds_live),
        &fx.editor,
        Some(json!({"name": "copy of live"})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "duplicating a live dataset must still work; body={body}"
    );
    assert_eq!(count().await, before + 1, "the live copy was written");
}

/// KI-394 (S4): duplicating a trashed chart or dashboard is refused with the same 404 used
/// elsewhere for trashed items, and so is duplicating a live chart whose dataset is trashed.
/// No copy is written; live sources still duplicate for the same Editor.
#[tokio::test]
async fn ki394_duplicate_refuses_trashed_chart_and_dashboard() {
    let Some(fx) = trash_list_fx().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let count_charts = || {
        let db = fx.db.clone();
        let ws = fx.ws;
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM analytics.charts WHERE workspace_id = $1",
            )
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap()
        }
    };
    let count_dashboards = || {
        let db = fx.db.clone();
        let ws = fx.ws;
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM analytics.dashboards WHERE workspace_id = $1",
            )
            .bind(ws)
            .fetch_one(&db.pool)
            .await
            .unwrap()
        }
    };
    let charts_before = count_charts().await;
    let dashes_before = count_dashboards().await;

    for (what, uri) in [
        (
            "trashed chart",
            format!("/ws/{}/charts/{}/duplicate", fx.slug, fx.ch_trashed),
        ),
        (
            "chart on a trashed dataset",
            format!("/ws/{}/charts/{}/duplicate", fx.slug, fx.ch_on_trashed_ds),
        ),
        (
            "trashed dashboard",
            format!("/ws/{}/dashboards/{}/duplicate", fx.slug, fx.dash_trashed),
        ),
    ] {
        let (status, body) = call(&fx.app, "POST", uri, &fx.editor, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "duplicating a {what} must be refused with 404; body={body}"
        );
    }
    assert_eq!(
        count_charts().await,
        charts_before,
        "a refused duplicate must write no chart"
    );
    assert_eq!(
        count_dashboards().await,
        dashes_before,
        "a refused duplicate must write no dashboard"
    );

    // Controls: live sources still duplicate for the same Editor.
    let (status, body) = call(
        &fx.app,
        "POST",
        format!("/ws/{}/charts/{}/duplicate", fx.slug, fx.ch_live),
        &fx.editor,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "duplicating a live chart must still work; body={body}"
    );
    assert_eq!(
        count_charts().await,
        charts_before + 1,
        "the live chart copy was written"
    );

    let (status, body) = call(
        &fx.app,
        "POST",
        format!("/ws/{}/dashboards/{}/duplicate", fx.slug, fx.dash_live),
        &fx.editor,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "duplicating a live dashboard must still work; body={body}"
    );
    assert_eq!(
        count_dashboards().await,
        dashes_before + 1,
        "the live dashboard copy was written"
    );
}
