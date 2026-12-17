//! Caller-level box plot query spec through `POST /ws/{ws}/charts/data`.
//!
//! That endpoint is build-only (SQL + database id, no engine execution), so it exercises the
//! whole API path — auth, Cedar, dataset/database resolution, `compile_chart_sql`, dialect
//! selection — without a live Trino or StarRocks.
//!
//! DB-gated: self-skips without DATABASE_URL ONLY under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS,
//! exactly like its neighbours.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    chart_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, NewColumn, SavedQueryRepo,
    SchemaService, SourceSpec,
};
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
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

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn seed_database(db: &Db, ws: Uuid, engine: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1,$2,'localhost',8080,$3) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(engine)
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .expect("insert database")
}

async fn seed_dataset(st: &BiState, ws: Uuid, db_id: Uuid, name: &str) -> Uuid {
    st.datasets
        .create(
            ws,
            db_id,
            name,
            "",
            &SourceSpec::Virtual {
                sql: "SELECT 'A' AS region, 1 AS amount, 'x' AS label".into(),
            },
            &[
                NewColumn {
                    column_name: "region".into(),
                    data_type: "varchar".into(),
                    type_generic: "string".into(),
                    is_temporal: false,
                },
                NewColumn {
                    column_name: "amount".into(),
                    data_type: "double".into(),
                    type_generic: "numeric".into(),
                    is_temporal: false,
                },
                NewColumn {
                    column_name: "label".into(),
                    data_type: "varchar".into(),
                    type_generic: "string".into(),
                    is_temporal: false,
                },
            ],
            None,
        )
        .await
        .expect("seed dataset")
        .id
}

async fn post_chart_data(
    app: &axum::Router,
    slug: &str,
    tok: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/ws/{slug}/charts/data"))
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
        .unwrap()
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

fn boxplot_body(dataset_id: Uuid, category: &str, value: &str) -> serde_json::Value {
    serde_json::json!({
        "dataset_id": dataset_id,
        "query_spec": {
            "metrics": [],
            "dimensions": [],
            "columns": [category, value],
            "filters": [],
            "orderby": [],
            "row_limit": 100,
            "rollup_groups": [],
            "boxplot": { "category": category, "value": value }
        }
    })
}

#[tokio::test]
async fn boxplot_query_spec_compiles_per_dialect_and_refuses_non_numeric_value() {
    let Some(url) = egret_test_db::url().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");

    let owner = seed_user(&db).await;
    let slug = format!("boxq-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Boxplot Query Test', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .expect("insert workspace");

    let caller = seed_user(&db).await;
    MemberRepo::new(db.clone())
        .add(
            egret_core::ids::WorkspaceId(ws),
            "user",
            caller,
            "ws_admin",
            egret_core::UserId(owner),
        )
        .await
        .expect("seed membership");

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let token = st
        .sessions
        .create(egret_core::ids::UserId(caller), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token;

    let trino_db = seed_database(&db, ws, "trino").await;
    let sr_db = seed_database(&db, ws, "starrocks").await;
    let trino_ds = seed_dataset(&st, ws, trino_db, "Orders Trino").await;
    let sr_ds = seed_dataset(&st, ws, sr_db, "Orders StarRocks").await;
    let app = chart_router().with_state(st);

    let (status, body) = post_chart_data(
        &app,
        &slug,
        &token,
        boxplot_body(trino_ds, "region", "amount"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sql = body["sql"].as_str().expect("sql");
    assert!(
        sql.contains("approx_percentile(CAST(__val AS DOUBLE), 0.25)"),
        "{sql}"
    );
    assert!(sql.contains("(\"amount\") IS NOT NULL"), "{sql}");
    assert!(sql.contains("LIMIT 100"), "{sql}");
    assert_eq!(sql.matches("LIMIT").count(), 1, "{sql}");

    let (status, body) =
        post_chart_data(&app, &slug, &token, boxplot_body(sr_ds, "region", "amount")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sql = body["sql"].as_str().expect("sql");
    assert!(
        sql.contains("percentile_approx(CAST(__val AS DOUBLE), 0.25)"),
        "{sql}"
    );
    assert!(sql.contains("`region`"), "{sql}");
    assert!(sql.contains("t.__cat <=> s.__cat"), "{sql}");

    let (status, body) = post_chart_data(
        &app,
        &slug,
        &token,
        boxplot_body(trino_ds, "region", "label"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|m| m.contains("boxplot value column must be numeric: label")),
        "{body}"
    );

    // A box plot aggregates its category and value columns itself; metrics, dimensions or a
    // rollup passed alongside `boxplot` are refused with a clear sentence instead of ignored.
    for (field, value) in [
        ("metrics", serde_json::json!(["revenue"])),
        ("dimensions", serde_json::json!(["region"])),
        ("rollup_groups", serde_json::json!([["region"]])),
    ] {
        let mut mixed = boxplot_body(trino_ds, "region", "amount");
        mixed["query_spec"][field] = value;
        let (status, body) = post_chart_data(&app, &slug, &token, mixed).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {body}");
        let msg = body["error"].as_str().unwrap_or_default();
        assert!(
            msg.contains("box plot query cannot also set") && msg.contains(field),
            "{field}: {body}"
        );
    }

    // The aggregate output aliases are prefixed, so a category named `min`/`q1`/... cannot collide.
    let (status, body) = post_chart_data(
        &app,
        &slug,
        &token,
        boxplot_body(trino_ds, "region", "amount"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sql = body["sql"].as_str().expect("sql");
    assert!(sql.contains("AS \"__box_min\""), "{sql}");
    assert!(sql.contains("AS \"__box_outliers_dropped\""), "{sql}");
    assert!(sql.contains("p.__cat AS \"region\""), "{sql}");

    // An old raw-records spec (no `boxplot` field) still compiles as before.
    let old = serde_json::json!({
        "dataset_id": trino_ds,
        "query_spec": {
            "metrics": [], "dimensions": [], "columns": ["region", "amount"],
            "filters": [], "orderby": [], "row_limit": 100, "rollup_groups": []
        }
    });
    let (status, body) = post_chart_data(&app, &slug, &token, old).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sql = body["sql"].as_str().expect("sql");
    assert!(!sql.contains("approx_percentile"), "{sql}");
    assert!(
        sql.contains("SELECT \"region\" AS \"region\", \"amount\" AS \"amount\""),
        "{sql}"
    );
}
