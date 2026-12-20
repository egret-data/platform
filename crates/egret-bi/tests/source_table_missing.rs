//! B11 (KI-386, KI-392): a missing/dropped source table is a stable 422
//! `source_table_missing` naming the table, never a 502 with the raw engine
//! text and never `calculated_column_invalid` on a dataset with no calculated
//! column.
//!
//! Handler/router-level tests against a Trino coordinator stub that answers
//! with `errorName: "TABLE_NOT_FOUND"` plus the engine's message.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    chart_router, dataset_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, NewColumn,
    SavedQueryRepo, SchemaService, SourceSpec,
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

struct Fx {
    app: axum::Router,
    db: Db,
    slug: String,
    ws: Uuid,
    db_id: Uuid,
    owner: Uuid,
    ds: Uuid,
    chart: Uuid,
    tok: String,
    stub: tokio::task::JoinHandle<()>,
}

const MISSING_TABLE: &str = "memory.default.qa_drop";

async fn seed_user(db: &Db, ws: Uuid, role: &str) -> Uuid {
    let id: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("miss_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("insert user");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3",
    )
    .bind(ws)
    .bind(id)
    .bind(role)
    .execute(&db.pool)
    .await
    .expect("grant");
    id
}

impl Fx {
    async fn new() -> Option<Self> {
        let url = egret_test_db::url().await?;
        let db = Db::connect(&url, 5).await.expect("connect");
        db.migrate().await.expect("migrate");

        let creator: Uuid = sqlx::query_scalar(
            "INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id",
        )
        .bind(format!("creator_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("creator");
        let slug = format!("miss-{}", Uuid::new_v4().simple());
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'Missing Table Test', $2, 'active') RETURNING id",
        )
        .bind(&slug)
        .bind(creator)
        .fetch_one(&db.pool)
        .await
        .expect("workspace");
        let owner = seed_user(&db, ws, "ws_editor").await;

        // A Trino coordinator stub that rejects every statement with the real
        // engine's TABLE_NOT_FOUND error shape (name + message + errorLocation).
        let stub = axum::Router::new().route(
            "/v1/statement",
            axum::routing::post(|| async {
                axum::Json(json!({
                    "error": {
                        "message": format!("Table '{MISSING_TABLE}' does not exist"),
                        "errorName": "TABLE_NOT_FOUND",
                        "errorCode": 8326,
                        "errorType": "USER_ERROR",
                        "errorLocation": { "lineNumber": 1, "columnNumber": 15 }
                    }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port() as i32;
        let stub = tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });

        let db_id: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (workspace_id, name, engine, host, port, options) \
             VALUES ($1, $2, 'trino', '127.0.0.1', $3, '{}'::jsonb) RETURNING id",
        )
        .bind(ws)
        .bind(format!("db-{}", Uuid::new_v4().simple()))
        .bind(port)
        .fetch_one(&db.pool)
        .await
        .expect("database");

        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let st = build_state(db.clone(), pdp);

        let source = SourceSpec::Physical {
            catalog: Some("memory".into()),
            schema: "default".into(),
            table: "qa_drop".into(),
        };
        let cols = [NewColumn {
            column_name: "orderpriority".into(),
            data_type: "varchar".into(),
            type_generic: "string".into(),
            is_temporal: false,
        }];
        let ds = st
            .datasets
            .create(
                ws,
                db_id,
                "QA dropped source",
                "",
                &source,
                &cols,
                Some(egret_core::UserId(owner)),
            )
            .await
            .expect("dataset")
            .id;

        let spec = json!({
            "metrics": [],
            "dimensions": [],
            "columns": ["orderpriority"],
            "filters": [],
            "orderby": [],
            "row_limit": 10,
            "rollup_groups": []
        });
        let chart = st
            .charts
            .create(
                ws,
                ds,
                "QA dropped source chart",
                "",
                "table",
                &json!({ "version": 2, "spec": spec, "settings": {} }),
                Some(owner),
            )
            .await
            .expect("chart")
            .id;

        let tok = st
            .sessions
            .create(egret_core::ids::UserId(owner), "test", "127.0.0.1")
            .await
            .expect("session")
            .token;

        let app = axum::Router::new()
            .merge(dataset_router())
            .merge(chart_router())
            .with_state(st);

        Some(Fx {
            app,
            db,
            slug,
            ws,
            db_id,
            owner,
            ds,
            chart,
            tok,
            stub,
        })
    }

    /// Point this fixture's database at a fresh Trino stub with a custom error.
    async fn serve_error(
        &self,
        message: &str,
        error_name: Option<&str>,
        error_location: Option<(u32, u32)>,
    ) -> tokio::task::JoinHandle<()> {
        let message = message.to_string();
        let error_name = error_name.map(str::to_string);
        let stub = axum::Router::new().route(
            "/v1/statement",
            axum::routing::post(move || {
                let message = message.clone();
                let error_name = error_name.clone();
                async move {
                    let mut error = json!({ "message": message });
                    if let Some(name) = error_name {
                        error["errorName"] = json!(name);
                    }
                    if let Some((line, column)) = error_location {
                        error["errorLocation"] = json!({
                            "lineNumber": line,
                            "columnNumber": column
                        });
                    }
                    axum::Json(json!({ "error": error }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port() as i32;
        let handle = tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });
        sqlx::query("UPDATE query.databases SET port = $1 WHERE id = $2")
            .bind(port)
            .bind(self.db_id)
            .execute(&self.db.pool)
            .await
            .unwrap();
        handle
    }

    async fn req(
        &self,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value, String) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("Cookie", format!("egret_session={}", self.tok));
        if body.is_some() {
            b = b.header("Content-Type", "application/json");
        }
        let body = body
            .map(|v| Body::from(v.to_string()))
            .unwrap_or_else(Body::empty);
        let resp = self
            .app
            .clone()
            .oneshot(b.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        let raw = String::from_utf8_lossy(&bytes).to_string();
        let json = serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "_raw": raw }));
        (status, json, raw)
    }

    fn assert_missing(&self, status: StatusCode, body: &serde_json::Value, raw: &str) {
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["code"], "source_table_missing", "{body}");
        assert_eq!(body["table"], MISSING_TABLE, "{body}");
        let error = body["error"].as_str().unwrap_or("");
        assert!(
            error.contains(MISSING_TABLE),
            "the error sentence names the table: {body}"
        );
        assert!(
            error.starts_with("line 1:15: "),
            "the Trino errorLocation position is carried: {body}"
        );
        for leak in [
            "Table '",
            "calculated_column_invalid",
            "the engine rejected the formula",
            "query failed",
        ] {
            assert!(
                !raw.contains(leak),
                "raw engine text leaked ({leak}): {raw}"
            );
        }
    }
}

fn spec_body(dataset_id: Uuid) -> serde_json::Value {
    json!({
        "dataset_id": dataset_id,
        "query_spec": {
            "metrics": [], "dimensions": [], "columns": ["orderpriority"],
            "filters": [], "orderby": [], "row_limit": 10, "rollup_groups": []
        }
    })
}

#[tokio::test]
async fn dataset_data_preview_maps_missing_table() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/datasets/{}/data", fx.slug, fx.ds),
            None,
        )
        .await;
    fx.stub.abort();
    fx.assert_missing(status, &body, &raw);
}

#[tokio::test]
async fn charts_run_maps_missing_table() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/run", fx.slug),
            Some(spec_body(fx.ds)),
        )
        .await;
    fx.stub.abort();
    fx.assert_missing(status, &body, &raw);
}

#[tokio::test]
async fn saved_chart_data_maps_missing_table() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/{}/data", fx.slug, fx.chart),
            None,
        )
        .await;
    fx.stub.abort();
    fx.assert_missing(status, &body, &raw);
}

#[tokio::test]
async fn dataset_create_maps_missing_table() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/datasets", fx.slug),
            Some(json!({
                "name": "QA dropped source create",
                "database_id": fx.db_id,
                "source": {
                    "kind": "physical",
                    "catalog": "memory",
                    "schema": "default",
                    "table": "qa_drop"
                }
            })),
        )
        .await;
    fx.stub.abort();
    fx.assert_missing(status, &body, &raw);
}

#[tokio::test]
async fn classification_uses_the_engine_error_name_not_only_message_text() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    // The engine's code says TABLE_NOT_FOUND even though the message carries none
    // of the wording a text heuristic would look for.
    let stub = fx
        .serve_error(
            "the requested object is unavailable",
            Some("TABLE_NOT_FOUND"),
            None,
        )
        .await;
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/run", fx.slug),
            Some(spec_body(fx.ds)),
        )
        .await;
    stub.abort();
    fx.stub.abort();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "source_table_missing", "{body}");
    assert_eq!(body["table"], "unknown", "{body}");
    assert!(
        !body["error"].as_str().unwrap_or("").contains("line "),
        "there is no position to invent: {body}"
    );
    assert!(
        !raw.contains("the requested object is unavailable"),
        "{raw}"
    );
}

/// A text-only engine error keeps the position it was written with, and a
/// permission error / unrelated "not found" is not mapped to
/// `source_table_missing`.
#[tokio::test]
async fn text_fallback_carries_the_position_and_refuses_unrelated_not_found() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let stub = fx
        .serve_error(
            "line 1:15: Table 'memory.default.qa_drop' does not exist",
            None,
            None,
        )
        .await;
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/run", fx.slug),
            Some(spec_body(fx.ds)),
        )
        .await;
    stub.abort();
    fx.assert_missing(status, &body, &raw);

    let stub = fx
        .serve_error(
            "Access denied: Table 'memory.default.qa_drop' does not exist",
            None,
            None,
        )
        .await;
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/charts/run", fx.slug),
            Some(spec_body(fx.ds)),
        )
        .await;
    stub.abort();
    fx.stub.abort();
    assert_ne!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_ne!(body["code"], "source_table_missing", "{body}");
    assert!(
        matches!(status, StatusCode::BAD_GATEWAY | StatusCode::BAD_REQUEST),
        "{status} {raw}"
    );
}

#[tokio::test]
async fn dataset_refresh_maps_missing_table() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let (status, body, raw) = fx
        .req(
            "POST",
            &format!("/ws/{}/datasets/{}/refresh", fx.slug, fx.ds),
            None,
        )
        .await;
    fx.stub.abort();
    fx.assert_missing(status, &body, &raw);
}
