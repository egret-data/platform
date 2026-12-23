//! S3 B7 item 5 (QA): a dashboard `sheet_chart` tile reaches the sheets module through the
//! COMPOSED router. `build_router` layers `SheetsChartPort` onto the BI group whenever the state
//! carries both `bi` and `sheets_api` — which is what `egret-bin`'s `main` builds (it sets both
//! fields directly, not through `with_sheets_api`). Without the port every tile route answers
//! `503 sheets_not_enabled`; with it, the port itself answers (here `404`, the workbook does not
//! exist), so the 503 is pinned as the "not wired" signal.
//!
//! DB-gated: self-skips without `DATABASE_URL` only under `EGRET_ALLOW_DB_SKIP`, else fails.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{BiState, ChartRepo, DashboardRepo, DatasetRepo, SavedQueryRepo, SchemaService};
use egret_metastore::Db;
use egret_server::{build_router, AppState};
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

struct Fx {
    bi: BiState,
    sheets: egret_sheets::SheetsApiState,
    slug: String,
    dash: Uuid,
    tok: String,
}

async fn fx() -> Option<Fx> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("insert user");
    let slug = format!("scw-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) VALUES ($1, 'Wired', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(ws)
    .bind(owner)
    .execute(&db.pool)
    .await
    .unwrap();
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let (audit, _rx) = egret_audit::AuditSink::new(256);
    let sessions = egret_auth::session::SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let bi = BiState {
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
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp: pdp.clone(),
        charts: ChartRepo::new(db.clone()),
        datasets: DatasetRepo::new(db.clone()),
        dashboards: DashboardRepo::new(db.clone()),
        folders: egret_bi::folder::FolderRepo::new(db.clone()),
        audit: audit.clone(),
    };
    let sheets = egret_sheets::SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit,
        ..Default::default()
    };
    let dash = bi
        .dashboards
        .create(ws, "Board", "", Some(owner))
        .await
        .unwrap()
        .id;
    let tok = sessions
        .create(egret_core::ids::UserId(owner), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    Some(Fx {
        bi,
        sheets,
        slug,
        dash,
        tok,
    })
}

impl Fx {
    async fn add_tile(&self, state: AppState) -> (StatusCode, Value) {
        let req = Request::builder()
            .method("POST")
            .uri(format!(
                "/api/ws/{}/dashboards/{}/cards/sheet-chart",
                self.slug, self.dash
            ))
            .header(
                "cookie",
                format!("egret_session={}; egret_csrf=c1", self.tok),
            )
            .header("x-egret-csrf", "c1")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "workbook_id": Uuid::new_v4(), "tab_key": "c1" }).to_string(),
            ))
            .unwrap();
        let res = build_router(state).oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

#[tokio::test]
async fn the_composed_router_hands_sheet_chart_tiles_to_the_sheets_module() {
    let Some(f) = fx().await else { return };

    // Control: BI without the sheets module answers the "not wired" 503.
    let mut bi_only = AppState::without_db();
    bi_only.bi = Some(f.bi.clone());
    let (status, body) = f.add_tile(bi_only).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["code"], "sheets_not_enabled", "{body}");

    // Both modules configured, as `main` builds them: the port answers (unknown workbook → 404).
    let mut both = AppState::without_db().with_sheets_api(f.sheets.clone());
    both.bi = Some(f.bi.clone());
    let (status, body) = f.add_tile(both).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_ne!(body["code"], "sheets_not_enabled", "{body}");
}
