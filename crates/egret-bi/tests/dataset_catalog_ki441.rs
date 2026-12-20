//! KI-441 (S4): a physical dataset source without `catalog` (the OpenAPI contract makes it
//! optional) must not reach the engine as an empty quoted identifier. On Trino the connection's
//! default catalog (`options.catalog`) fills it in; with neither, the create/refresh answers 422
//! `source_catalog_missing` naming `catalog` instead of a 502. StarRocks has no catalog level and
//! is unaffected. DB-gated HTTP tests against a Trino coordinator stub.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    dataset_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, NewColumn, SavedQueryRepo,
    SchemaService, SourceSpec,
};
use egret_metastore::Db;
use serde_json::json;
use std::sync::{Arc, Mutex};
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

async fn call(
    app: &axum::Router,
    method: &str,
    uri: String,
    tok: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value, String) {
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
    let raw = String::from_utf8_lossy(&bytes).to_string();
    let json = serde_json::from_str(&raw).unwrap_or_else(|_| json!({ "_raw": raw }));
    (status, json, raw)
}

/// A Trino coordinator stub that records every statement POSTed and answers DESCRIBE/SELECT
/// with one column and one row.
async fn spawn_trino_stub() -> (i32, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let router = {
        let seen = seen.clone();
        axum::Router::new().route(
            "/v1/statement",
            axum::routing::post(move |body: axum::body::Bytes| {
                let seen = seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).to_string());
                    axum::Json(json!({
                        "columns": [
                            {"name": "Column", "type": "varchar"},
                            {"name": "Type", "type": "varchar"}
                        ],
                        "data": [["orderkey", "bigint"]]
                    }))
                }
            }),
        )
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port() as i32;
    let handle = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (port, seen, handle)
}

struct Fx {
    app: axum::Router,
    db: Db,
    st: BiState,
    slug: String,
    tok: String,
    seen: Arc<Mutex<Vec<String>>>,
    stub: tokio::task::JoinHandle<()>,
    ws: Uuid,
    db_id: Uuid,
    owner: Uuid,
}

impl Fx {
    async fn new() -> Option<Self> {
        let url = egret_test_db::url().await?;
        let db = Db::connect(&url, 5).await.expect("connect");
        db.migrate().await.expect("migrate");
        let owner = seed_user(&db).await;
        let slug = format!("ki441-{}", Uuid::new_v4().simple());
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'KI-441', $2, 'active') RETURNING id",
        )
        .bind(&slug)
        .bind(owner)
        .fetch_one(&db.pool)
        .await
        .expect("workspace");
        let editor = seed_user(&db).await;
        add_member(&db, ws, editor, "ws_editor").await;
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("CedarPdp"),
        );
        let st = build_state(db.clone(), pdp);
        let tok = st
            .sessions
            .create(egret_core::ids::UserId(editor), "test", "127.0.0.1")
            .await
            .expect("session")
            .token;
        let (port, seen, stub) = spawn_trino_stub().await;
        let db_id: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (name, engine, host, port, options, workspace_id) \
             VALUES ($1, 'trino', '127.0.0.1', $2, '{}'::jsonb, $3) RETURNING id",
        )
        .bind(format!("db-{}", Uuid::new_v4().simple()))
        .bind(port)
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .expect("database");
        let app = dataset_router().with_state(st.clone());
        Some(Self {
            app,
            db,
            st,
            slug,
            tok,
            seen,
            stub,
            ws,
            db_id,
            owner,
        })
    }

    async fn set_connection_catalog(&self, catalog: Option<&str>) {
        let options = match catalog {
            Some(c) => json!({ "catalog": c }),
            None => json!({}),
        };
        sqlx::query("UPDATE query.databases SET options = $1::jsonb WHERE id = $2")
            .bind(options)
            .bind(self.db_id)
            .execute(&self.db.pool)
            .await
            .expect("update options");
    }

    fn statements(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    fn uri(&self, path: &str) -> String {
        format!("/ws/{}{path}", self.slug)
    }
}

#[tokio::test]
async fn omitted_catalog_defaults_from_the_connection_and_valid_source_ok() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let db_id = fx.db_id;

    // Omitted catalog + connection default catalog → defaults to tpch, no empty identifier.
    fx.set_connection_catalog(Some("tpch")).await;
    let (status, body, _) = call(
        &fx.app,
        "POST",
        fx.uri("/datasets"),
        &fx.tok,
        Some(json!({
            "name": "omitted catalog",
            "database_id": db_id,
            "source": {"kind": "physical", "schema": "tiny", "table": "customer"}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["catalog"], "tpch", "{body}");
    let stmts = fx.statements();
    assert!(
        stmts
            .iter()
            .any(|s| s.contains(r#"DESCRIBE "tpch"."tiny"."customer""#)),
        "expected catalog-defaulted DESCRIBE, got {stmts:?}"
    );
    assert!(
        stmts.iter().all(|s| !s.contains(r#""""#)),
        "no empty quoted identifier may reach the engine: {stmts:?}"
    );
    let ds_id = body["id"].as_str().expect("dataset id");

    // Preview of the same dataset also uses the defaulted catalog.
    fx.seen.lock().unwrap().clear();
    let (status, body, _) = call(
        &fx.app,
        "POST",
        fx.uri(&format!("/datasets/{ds_id}/data")),
        &fx.tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stmts = fx.statements();
    assert!(
        stmts
            .iter()
            .any(|s| s.contains(r#""tpch"."tiny"."customer""#)),
        "preview must query the defaulted catalog: {stmts:?}"
    );

    // Control: an explicit catalog still works and is stored as given.
    fx.seen.lock().unwrap().clear();
    let (status, body, _) = call(
        &fx.app,
        "POST",
        fx.uri("/datasets"),
        &fx.tok,
        Some(json!({
            "name": "explicit catalog",
            "database_id": db_id,
            "source": {"kind": "physical", "catalog": "memory", "schema": "tiny", "table": "customer"}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["catalog"], "memory", "{body}");
    let stmts = fx.statements();
    assert!(
        stmts
            .iter()
            .any(|s| s.contains(r#"DESCRIBE "memory"."tiny"."customer""#)),
        "explicit catalog must be used: {stmts:?}"
    );

    // Null catalog behaves like omitted.
    fx.seen.lock().unwrap().clear();
    let (status, body, _) = call(
        &fx.app,
        "POST",
        fx.uri("/datasets"),
        &fx.tok,
        Some(json!({
            "name": "null catalog",
            "database_id": db_id,
            "source": {"kind": "physical", "catalog": null, "schema": "tiny", "table": "customer"}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["catalog"], "tpch", "{body}");

    // A physical source with a catalog stays OK on a connection with no default catalog.
    fx.set_connection_catalog(None).await;
    let (status, body, _) = call(
        &fx.app,
        "POST",
        fx.uri("/datasets"),
        &fx.tok,
        Some(json!({
            "name": "explicit on bare connection",
            "database_id": db_id,
            "source": {"kind": "physical", "catalog": "memory", "schema": "tiny", "table": "customer"}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["catalog"], "memory", "{body}");

    fx.stub.abort();
}

#[tokio::test]
async fn missing_catalog_everywhere_is_422_naming_the_field() {
    let Some(fx) = Fx::new().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let db_id = fx.db_id;
    fx.set_connection_catalog(None).await;
    fx.seen.lock().unwrap().clear();

    let (status, body, raw) = call(
        &fx.app,
        "POST",
        fx.uri("/datasets"),
        &fx.tok,
        Some(json!({
            "name": "no catalog anywhere",
            "database_id": db_id,
            "source": {"kind": "physical", "schema": "tiny", "table": "customer"}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert_eq!(body["code"], "source_catalog_missing", "{raw}");
    assert_eq!(body["field"], "catalog", "{raw}");
    let error = body["error"].as_str().unwrap_or("");
    assert!(error.contains("catalog"), "{error}");
    assert!(!raw.contains("Zero-length"), "{raw}");
    assert!(
        fx.statements().is_empty(),
        "no statement may reach the engine: {:?}",
        fx.statements()
    );

    // Refresh of a legacy dataset stored without a catalog follows the same rule.
    let cols = [NewColumn {
        column_name: "orderkey".into(),
        data_type: "bigint".into(),
        type_generic: "numeric".into(),
        is_temporal: false,
    }];
    let legacy = fx
        .st
        .datasets
        .create(
            fx.ws,
            db_id,
            "legacy_no_catalog",
            "",
            &SourceSpec::Physical {
                catalog: None,
                schema: "tiny".into(),
                table: "customer".into(),
            },
            &cols,
            Some(egret_core::UserId(fx.owner)),
        )
        .await
        .expect("legacy dataset")
        .id;
    let (status, body, raw) = call(
        &fx.app,
        "POST",
        fx.uri(&format!("/datasets/{legacy}/refresh")),
        &fx.tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert_eq!(body["code"], "source_catalog_missing", "{raw}");
    assert_eq!(body["field"], "catalog", "{raw}");
    assert!(fx.statements().is_empty(), "{:?}", fx.statements());

    // Control: with a connection default catalog the same legacy refresh succeeds.
    fx.set_connection_catalog(Some("tpch")).await;
    let (status, body, raw) = call(
        &fx.app,
        "POST",
        fx.uri(&format!("/datasets/{legacy}/refresh")),
        &fx.tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw} {body}");
    let stmts = fx.statements();
    assert!(
        stmts
            .iter()
            .any(|s| s.contains(r#"DESCRIBE "tpch"."tiny"."customer""#)),
        "refresh must default the catalog from the connection: {stmts:?}"
    );

    fx.stub.abort();
}
