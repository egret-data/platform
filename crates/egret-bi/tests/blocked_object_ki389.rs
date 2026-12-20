//! KI-389 (S1): an explicit per-object **Blocked** (deny grant) must stop every path that
//! reads dataset rows or metadata, and the same gap on charts, dashboards, saved queries and
//! folders. DB-gated (real `CedarPdp` after `migrate()`); an allowed read reaches the engine
//! (200 or 502 in CI), a blocked one is 403 BEFORE anything runs.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    chart_router, dashboard_router, dataset_router, sqllab_router, BiState, ChartRepo,
    DashboardRepo, DatasetRepo, NewColumn, SavedQueryRepo, SchemaService, SourceSpec,
};
use egret_metastore::Db;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

/// Test stub: object-scope tests use non-delegated DBs, so mint is never called.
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

/// A "Blocked" grant: `effect = 'deny'`, role `ws_editor`, on `(object_type, obj)`.
async fn block(db: &Db, uid: Uuid, object_type: &str, obj: Uuid, by: Uuid) {
    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_editor'")
            .fetch_one(&db.pool)
            .await
            .expect("role id");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, granted_by, effect) \
         VALUES ('user', $1, $2, 'object', $3, $4, $5, 'deny') ON CONFLICT DO NOTHING",
    )
    .bind(uid)
    .bind(role_id)
    .bind(object_type)
    .bind(obj)
    .bind(by)
    .execute(&db.pool)
    .await
    .expect("seed deny grant");
}

/// Object guest: a plain ALLOW object grant (no workspace membership).
async fn allow_guest(db: &Db, uid: Uuid, object_type: &str, obj: Uuid, by: Uuid) {
    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_viewer'")
            .fetch_one(&db.pool)
            .await
            .expect("role id");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, granted_by) \
         VALUES ('user', $1, $2, 'object', $3, $4, $5) ON CONFLICT DO NOTHING",
    )
    .bind(uid)
    .bind(role_id)
    .bind(object_type)
    .bind(obj)
    .bind(by)
    .execute(&db.pool)
    .await
    .expect("seed allow grant");
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: String,
    tok: &str,
    body: Option<String>,
) -> (StatusCode, String) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("Cookie", format!("egret_session={tok}"))
                .header("Content-Type", "application/json")
                .body(body.map(Body::from).unwrap_or_else(Body::empty))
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

/// 403 and no data in the body.
fn assert_blocked(r: &(StatusCode, String), what: &str) {
    assert_eq!(
        r.0,
        StatusCode::FORBIDDEN,
        "{what}: must be 403; body={}",
        r.1
    );
    assert!(!r.1.contains("\"rows\""), "{what}: leaked rows: {}", r.1);
}

/// Reached execution: anything but 403/404 (200, or 502 with no live engine in CI).
fn assert_reaches(r: &(StatusCode, String), what: &str) {
    assert!(
        r.0 != StatusCode::FORBIDDEN
            && r.0 != StatusCode::NOT_FOUND
            && r.0 != StatusCode::UNAUTHORIZED,
        "{what}: must reach execution; got {} {}",
        r.0,
        r.1
    );
}

fn spec(col: &str) -> String {
    format!(r#"{{"columns":["{col}"],"row_limit":5}}"#)
}

fn col(name: &str) -> NewColumn {
    NewColumn {
        column_name: name.into(),
        data_type: "integer".into(),
        type_generic: "numeric".into(),
        is_temporal: false,
    }
}

#[tokio::test]
async fn blocked_objects_are_refused_on_every_read_path() {
    let Some(url) = egret_test_db::url().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");

    let owner = seed_user(&db).await;
    let slug = format!("ki389-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'KI-389', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");
    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1,'trino','localhost',8080,$2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let viewer = seed_user(&db).await; // ws_viewer, Blocked on BLK dataset
    add_member(&db, ws, viewer, "ws_viewer").await;
    let editor = seed_user(&db).await; // ws_editor, Blocked on BLK dataset
    add_member(&db, ws, editor, "ws_editor").await;
    let guest = seed_user(&db).await; // outside user: chart + dashboard grants only
    let admin = seed_user(&db).await;
    add_member(&db, ws, admin, "ws_editor").await;

    // A clearance-gated classification (no role clears it): a Cedar `forbid` with NO deny row.
    let tag_id: Uuid =
        sqlx::query_scalar("INSERT INTO tags (key, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("ki389-{}", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("tag");
    sqlx::query("INSERT INTO classification_policies (tag_id, required_roles, required_groups) VALUES ($1, $2, '{}')")
        .bind(tag_id)
        .bind(vec![format!("nobody-{}", Uuid::new_v4().simple())])
        .execute(&db.pool)
        .await
        .expect("classification policy");

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let sessions = st.sessions.clone();
    let v = session_for(&sessions, viewer).await;
    let e = session_for(&sessions, editor).await;
    let g = session_for(&sessions, guest).await;
    let a = session_for(&sessions, admin).await;

    let mk_ds = |name: &'static str, sql: &'static str, c: &'static str| {
        let st = st.clone();
        async move {
            st.datasets
                .create(
                    ws,
                    db_id,
                    name,
                    "",
                    &SourceSpec::Virtual { sql: sql.into() },
                    &[col(c)],
                    Some(egret_core::UserId(owner)),
                )
                .await
                .unwrap()
                .id
        }
    };
    let blk = mk_ds("BLK", "SELECT 123456 AS b", "b").await;
    let okd = mk_ds("OKD", "SELECT 2 AS o", "o").await;
    let in_folder = mk_ds("INFOLDER", "SELECT 3 AS f", "f").await;

    let mk_chart = |ds: Uuid, name: &'static str, c: &'static str| {
        let st = st.clone();
        async move {
            st.charts
                .create(
                    ws,
                    ds,
                    name,
                    "",
                    "table",
                    &serde_json::json!({"spec": {"columns":[c], "row_limit": 5}}),
                    Some(owner),
                )
                .await
                .unwrap()
                .id
        }
    };
    let cls = mk_ds("CLS", "SELECT 9 AS c", "c").await;
    sqlx::query(
        "INSERT INTO tag_assignments (tag_id, object_type, object_id) VALUES ($1, 'dataset', $2)",
    )
    .bind(tag_id)
    .bind(cls)
    .execute(&db.pool)
    .await
    .expect("tag dataset");
    let ch_cls = mk_chart(cls, "CH_CLS", "c").await;
    let ch_blk = mk_chart(blk, "CH_BLK", "b").await;
    let ch_ok = mk_chart(okd, "CH_OK", "o").await;

    let dash = st
        .dashboards
        .create(ws, "D_MIXED", "", Some(owner))
        .await
        .unwrap()
        .id;
    let seed_card = |chart: Uuid| {
        let db = db.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO analytics.dashboard_cards \
                   (dashboard_id, chart_id, card_type, grid_col, grid_row, size_x, size_y, options, ordinal) \
                 VALUES ($1, $2, 'chart', 0, 0, 4, 4, '{}'::jsonb, 0) RETURNING id",
            )
            .bind(dash)
            .bind(chart)
            .fetch_one(&db.pool)
            .await
            .expect("card")
        }
    };
    let card_blk = seed_card(ch_blk).await;
    let card_ok = seed_card(ch_ok).await;
    let card_cls = seed_card(ch_cls).await;

    // Folder case: INFOLDER lives in a folder that is Blocked for the viewer.
    let folder: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name) \
         VALUES ($1, 'dataset', 'locked') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("folder");
    sqlx::query("UPDATE analytics.datasets SET folder_id = $1 WHERE id = $2")
        .bind(folder)
        .bind(in_folder)
        .execute(&db.pool)
        .await
        .unwrap();

    // Blocked chart / dashboard / saved query for the viewer.
    let ch_denied = mk_chart(okd, "CH_DENIED", "o").await;
    let dash_denied = st
        .dashboards
        .create(ws, "D_DENIED", "", Some(owner))
        .await
        .unwrap()
        .id;
    let sq_denied = st
        .saved
        .create(
            ws,
            Some(db_id),
            "SQ_DENIED",
            "select 1",
            "",
            Some(egret_core::UserId(owner)),
        )
        .await
        .unwrap()
        .id;
    let sq_ok = st
        .saved
        .create(
            ws,
            Some(db_id),
            "SQ_OK",
            "select 1",
            "",
            Some(egret_core::UserId(owner)),
        )
        .await
        .unwrap()
        .id;

    for u in [viewer, editor] {
        block(&db, u, "dataset", blk, owner).await;
    }
    block(&db, viewer, "folder", folder, owner).await;
    block(&db, viewer, "chart", ch_denied, owner).await;
    block(&db, viewer, "dashboard", dash_denied, owner).await;
    block(&db, viewer, "saved_query", sq_denied, owner).await;

    // Guest: object grants on CH_BLK and the dashboard only (transitive authority).
    allow_guest(&db, guest, "chart", ch_blk, owner).await;
    allow_guest(&db, guest, "dashboard", dash, owner).await;

    let app = dataset_router()
        .merge(chart_router())
        .merge(dashboard_router())
        .merge(sqllab_router())
        .with_state(st);
    let u = |p: &str| format!("/ws/{slug}{p}");

    // ── viewer: dataset metadata / rows ──────────────────────────────────────────────
    assert_blocked(
        &call(&app, "GET", u(&format!("/datasets/{blk}")), &v, None).await,
        "GET dataset",
    );
    assert_blocked(
        &call(&app, "POST", u(&format!("/datasets/{blk}/data")), &v, None).await,
        "dataset preview",
    );
    assert_blocked(
        &call(&app, "GET", u(&format!("/datasets/{blk}/usage")), &v, None).await,
        "dataset usage",
    );
    assert_blocked(
        &call(&app, "GET", u(&format!("/datasets/{in_folder}")), &v, None).await,
        "dataset in Blocked folder",
    );
    assert_reaches(
        &call(&app, "POST", u(&format!("/datasets/{okd}/data")), &v, None).await,
        "preview of another dataset",
    );

    // list: BLK and the dataset in the Blocked folder are hidden, OKD stays.
    let (st_l, body) = call(&app, "GET", u("/datasets"), &v, None).await;
    assert_eq!(st_l, StatusCode::OK);
    let ids: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(&body)
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !ids.contains(&blk.to_string()),
        "GET /datasets lists the Blocked dataset"
    );
    assert!(
        !ids.contains(&in_folder.to_string()),
        "GET /datasets lists a dataset in a Blocked folder"
    );
    assert!(
        ids.contains(&okd.to_string()),
        "GET /datasets must still list the allowed dataset"
    );
    // an unaffected user still sees all three
    let (_, body) = call(&app, "GET", u("/datasets"), &a, None).await;
    assert!(
        body.contains(&blk.to_string()),
        "unblocked user must still see BLK"
    );

    // ── viewer: chart paths ──────────────────────────────────────────────────────────
    let run = |ds: Uuid, c: &str| format!(r#"{{"dataset_id":"{ds}","query_spec":{}}}"#, spec(c));
    assert_blocked(
        &call(&app, "POST", u("/charts/run"), &v, Some(run(blk, "b"))).await,
        "charts/run on Blocked dataset",
    );
    assert_blocked(
        &call(&app, "POST", u("/charts/data"), &v, Some(run(blk, "b"))).await,
        "charts/data on Blocked dataset",
    );
    assert_blocked(
        &call(&app, "POST", u(&format!("/charts/{ch_blk}/data")), &v, None).await,
        "charts/{id}/data, chart on Blocked dataset",
    );
    assert_reaches(
        &call(&app, "POST", u("/charts/run"), &v, Some(run(okd, "o"))).await,
        "charts/run on another dataset",
    );
    assert_reaches(
        &call(&app, "POST", u("/charts/data"), &v, Some(run(okd, "o"))).await,
        "charts/data on another dataset",
    );
    assert_reaches(
        &call(&app, "POST", u(&format!("/charts/{ch_ok}/data")), &v, None).await,
        "chart on another dataset",
    );

    // ── viewer: dashboard cards ──────────────────────────────────────────────────────
    assert_blocked(
        &call(
            &app,
            "POST",
            u(&format!("/dashboards/{dash}/cards/{card_blk}/data")),
            &v,
            None,
        )
        .await,
        "card on Blocked dataset",
    );
    assert_reaches(
        &call(
            &app,
            "POST",
            u(&format!("/dashboards/{dash}/cards/{card_ok}/data")),
            &v,
            None,
        )
        .await,
        "card on another dataset",
    );

    // ── viewer: a clearance-gated dataset (Cedar forbid, no deny row) is refused too ──
    assert_blocked(
        &call(&app, "POST", u(&format!("/charts/{ch_cls}/data")), &v, None).await,
        "chart on clearance-gated dataset",
    );
    assert_blocked(
        &call(
            &app,
            "POST",
            u(&format!("/dashboards/{dash}/cards/{card_cls}/data")),
            &v,
            None,
        )
        .await,
        "card on clearance-gated dataset",
    );

    // ── guest (chart/dashboard grant only): transitive authority is unchanged ────────
    assert_reaches(
        &call(&app, "POST", u(&format!("/charts/{ch_blk}/data")), &g, None).await,
        "guest chart read",
    );
    assert_reaches(
        &call(
            &app,
            "POST",
            u(&format!("/dashboards/{dash}/cards/{card_blk}/data")),
            &g,
            None,
        )
        .await,
        "guest card read",
    );
    // …unless the guest is explicitly Blocked on the dataset.
    block(&db, guest, "dataset", blk, owner).await;
    assert_blocked(
        &call(&app, "POST", u(&format!("/charts/{ch_blk}/data")), &g, None).await,
        "Blocked guest chart read",
    );
    assert_blocked(
        &call(
            &app,
            "POST",
            u(&format!("/dashboards/{dash}/cards/{card_blk}/data")),
            &g,
            None,
        )
        .await,
        "Blocked guest card read",
    );

    // ── editor: cannot author a chart on a Blocked dataset ───────────────────────────
    let create = |ds: Uuid, n: &str| {
        format!(
            r#"{{"dataset_id":"{ds}","name":"{n}","viz_type":"table","params":{{"version":2,"spec":{{"metrics":[],"dimensions":[],"columns":["b"],"filters":[],"orderby":[],"row_limit":5,"rollup_groups":[]}},"settings":{{}}}}}}"#
        )
    };
    assert_blocked(
        &call(&app, "POST", u("/charts"), &e, Some(create(blk, "mine1"))).await,
        "create chart on Blocked dataset",
    );
    let (s_ok, b_ok) = call(&app, "POST", u("/charts"), &e, Some(create(okd, "mine2"))).await;
    assert_eq!(
        s_ok,
        StatusCode::OK,
        "create chart on allowed dataset: {b_ok}"
    );
    let mine: serde_json::Value = serde_json::from_str(&b_ok).unwrap();
    let mine_id = mine["id"].as_str().unwrap();
    assert_blocked(
        &call(&app, "PUT", u(&format!("/charts/{mine_id}")), &e, Some(format!(r#"{{"dataset_id":"{blk}","name":"mine2","viz_type":"table","params":{{"version":2,"spec":{{"metrics":[],"dimensions":[],"columns":["b"],"filters":[],"orderby":[],"row_limit":5,"rollup_groups":[]}},"settings":{{}}}}}}"#))).await,
        "re-point a chart at a Blocked dataset",
    );

    // ── Blocked chart / dashboard / saved query ──────────────────────────────────────
    assert_blocked(
        &call(&app, "GET", u(&format!("/charts/{ch_denied}")), &v, None).await,
        "GET Blocked chart",
    );
    assert_blocked(
        &call(
            &app,
            "POST",
            u(&format!("/charts/{ch_denied}/data")),
            &v,
            None,
        )
        .await,
        "run Blocked chart",
    );
    assert_blocked(
        &call(
            &app,
            "GET",
            u(&format!("/dashboards/{dash_denied}")),
            &v,
            None,
        )
        .await,
        "GET Blocked dashboard",
    );
    assert_blocked(
        &call(
            &app,
            "GET",
            u(&format!("/sqllab/queries/{sq_denied}")),
            &v,
            None,
        )
        .await,
        "GET Blocked saved query",
    );
    let listed = |body: &str, id: Uuid| body.contains(&id.to_string());
    let (_, b) = call(&app, "GET", u("/charts"), &v, None).await;
    assert!(!listed(&b, ch_denied), "GET /charts lists a Blocked chart");
    assert!(listed(&b, ch_ok), "GET /charts hides an allowed chart");
    let (_, b) = call(&app, "GET", u("/dashboards"), &v, None).await;
    assert!(
        !listed(&b, dash_denied),
        "GET /dashboards lists a Blocked dashboard"
    );
    assert!(
        listed(&b, dash),
        "GET /dashboards hides an allowed dashboard"
    );
    let (_, b) = call(&app, "GET", u("/sqllab/queries"), &v, None).await;
    assert!(
        !listed(&b, sq_denied),
        "GET /sqllab/queries lists a Blocked saved query"
    );
    assert!(
        listed(&b, sq_ok),
        "GET /sqllab/queries hides an allowed saved query"
    );
}

/// A deny grant for any principal type, optionally already expired.
async fn block_for(
    db: &Db,
    principal_type: &str,
    principal: Uuid,
    object_type: &str,
    obj: Uuid,
    expired: bool,
) {
    let role_id: Uuid =
        sqlx::query_scalar("SELECT id FROM roles WHERE scope = 'workspace' AND name = 'ws_editor'")
            .fetch_one(&db.pool)
            .await
            .expect("role id");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect, expires_at) \
         VALUES ($1, $2, $3, 'object', $4, $5, 'deny', \
                 CASE WHEN $6 THEN now() - interval '1 hour' ELSE NULL END)",
    )
    .bind(principal_type)
    .bind(principal)
    .bind(role_id)
    .bind(object_type)
    .bind(obj)
    .bind(expired)
    .execute(&db.pool)
    .await
    .expect("seed deny grant");
}

/// KI-389 (S3): duplicating a chart on a Blocked dataset is refused, `GET /charts[/{id}]`
/// redact `params` (the column names in `params.spec`) of such a chart, and the same holds
/// when the block comes through a GROUP; an EXPIRED deny blocks nothing.
#[tokio::test]
async fn blocked_dataset_charts_are_not_duplicated_and_do_not_leak_columns() {
    let Some(url) = egret_test_db::url().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner = seed_user(&db).await;
    let slug = format!("ki389s3-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'KI-389 S3', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1,'trino','localhost',8080,$2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let by_user = seed_user(&db).await;
    let by_group = seed_user(&db).await;
    let expired = seed_user(&db).await;
    for u in [by_user, by_group, expired] {
        add_member(&db, ws, u, "ws_editor").await;
    }
    let group: Uuid = sqlx::query_scalar("INSERT INTO groups (name) VALUES ($1) RETURNING id")
        .bind(format!("g-{}", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_groups (user_id, group_id) VALUES ($1, $2)")
        .bind(by_group)
        .bind(group)
        .execute(&db.pool)
        .await
        .unwrap();

    // An object guest (no workspace membership) reaches the deny only through `deny_scopes`
    // (the PDP is not asked), so this is the case where a group or an expiry is decided there.
    let guest = seed_user(&db).await;
    sqlx::query("INSERT INTO user_groups (user_id, group_id) VALUES ($1, $2)")
        .bind(guest)
        .bind(group)
        .execute(&db.pool)
        .await
        .unwrap();

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let sessions = st.sessions.clone();
    let mk = |name: &'static str, c: &'static str| {
        let st = st.clone();
        async move {
            let ds = st
                .datasets
                .create(
                    ws,
                    db_id,
                    name,
                    "",
                    &SourceSpec::Virtual {
                        sql: "SELECT 1 AS x".into(),
                    },
                    &[col(c)],
                    Some(egret_core::UserId(owner)),
                )
                .await
                .unwrap()
                .id;
            let ch = st
                .charts
                .create(
                    ws,
                    ds,
                    name,
                    "",
                    "table",
                    &serde_json::json!({"spec": {"columns":[c], "row_limit": 5}}),
                    Some(owner),
                )
                .await
                .unwrap()
                .id;
            (ds, ch)
        }
    };
    let (ds_u, ch_u) = mk("DS_U", "secret_user_col").await;
    let (ds_g, ch_g) = mk("DS_G", "secret_group_col").await;
    let (ds_x, ch_x) = mk("DS_X", "visible_col").await;
    block_for(&db, "user", by_user, "dataset", ds_u, false).await;
    block_for(&db, "group", group, "dataset", ds_g, false).await;
    block_for(&db, "user", expired, "dataset", ds_x, true).await;
    allow_guest(&db, guest, "chart", ch_g, owner).await;
    allow_guest(&db, guest, "chart", ch_x, owner).await;
    block_for(&db, "user", guest, "dataset", ds_x, true).await;

    let app = chart_router().merge(dataset_router()).with_state(st);
    let u = |p: &str| format!("/ws/{slug}{p}");
    let tu = session_for(&sessions, by_user).await;
    let tg = session_for(&sessions, by_group).await;
    let tx = session_for(&sessions, expired).await;

    // user deny
    assert_blocked(
        &call(
            &app,
            "POST",
            u(&format!("/charts/{ch_u}/duplicate")),
            &tu,
            None,
        )
        .await,
        "duplicate (user deny)",
    );
    let got = call(&app, "GET", u(&format!("/charts/{ch_u}")), &tu, None).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert!(!got.1.contains("secret_user_col"), "get leaked: {}", got.1);
    let list = call(&app, "GET", u("/charts"), &tu, None).await;
    assert_eq!(list.0, StatusCode::OK);
    assert!(
        !list.1.contains("secret_user_col"),
        "list leaked: {}",
        list.1
    );
    assert!(
        list.1.contains("secret_group_col"),
        "an unblocked dataset's chart keeps its spec: {}",
        list.1
    );

    // group deny
    assert_blocked(
        &call(
            &app,
            "POST",
            u(&format!("/charts/{ch_g}/duplicate")),
            &tg,
            None,
        )
        .await,
        "duplicate (group deny)",
    );
    let got = call(&app, "GET", u(&format!("/charts/{ch_g}")), &tg, None).await;
    assert!(
        !got.1.contains("secret_group_col"),
        "group get leaked: {}",
        got.1
    );
    let list = call(&app, "GET", u("/charts"), &tg, None).await;
    assert!(
        !list.1.contains("secret_group_col"),
        "group list leaked: {}",
        list.1
    );

    // The dataset LIST honours group deny and ignores an expired one (`deny_scopes`).
    let dl = call(&app, "GET", u("/datasets"), &tg, None).await;
    assert!(
        !dl.1.contains(&ds_g.to_string()),
        "group-blocked dataset listed: {}",
        dl.1
    );
    assert!(
        dl.1.contains(&ds_x.to_string()),
        "unblocked dataset missing: {}",
        dl.1
    );
    let dl = call(&app, "GET", u("/datasets"), &tx, None).await;
    assert!(
        dl.1.contains(&ds_x.to_string()),
        "expired deny hid a dataset: {}",
        dl.1
    );

    // object guest: the group deny still redacts, the expired deny does not.
    let tguest = session_for(&sessions, guest).await;
    let got = call(&app, "GET", u(&format!("/charts/{ch_g}")), &tguest, None).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert!(
        !got.1.contains("secret_group_col"),
        "guest group leak: {}",
        got.1
    );
    let got = call(&app, "GET", u(&format!("/charts/{ch_x}")), &tguest, None).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert!(
        got.1.contains("visible_col"),
        "guest expired deny redacted: {}",
        got.1
    );

    // expired deny: no block at all
    let dup = call(
        &app,
        "POST",
        u(&format!("/charts/{ch_x}/duplicate")),
        &tx,
        None,
    )
    .await;
    assert_eq!(
        dup.0,
        StatusCode::OK,
        "an expired deny must not block: {}",
        dup.1
    );
    let got = call(&app, "GET", u(&format!("/charts/{ch_x}")), &tx, None).await;
    assert!(
        got.1.contains("visible_col"),
        "expired deny redacted: {}",
        got.1
    );
}
